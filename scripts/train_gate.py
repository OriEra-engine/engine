#!/usr/bin/env python3
"""train_gate.py — P2-⑨ 闭环回灌的一键闸门：采集 → 过成功集 → 训练 BC → 导出 ONNX
→ Rust `oriera-infer::OnnxPolicy` 固定 12 seed 评测（双跑确定性）→ Python Gym 桥
交叉复核 → 回归闸门 → 落库 `results/training-gate/...` + 证书。

两条路径（判据、产物、口径完全一致）：

  全量（默认，需要 torch / onnxruntime / 已编译 Rust 评测例）：
    ORT_DYLIB_PATH=.../libonnxruntime.1.24.1.dylib \
      python scripts/train_gate.py --run out/bc500

  校验（CI 用：不训练，重跑 Rust 12 seed 双跑，和落库报告对账）：
    ORT_DYLIB_PATH=.../libonnxruntime.1.24.1.dylib \
      python scripts/train_gate.py --verify
    # 本机如需把 Python Gym 桥也重跑对账：加 --with-python
    # 同平台逐集字段一致；跨平台（如 macOS arm64 vs Linux x86_64）ONNX Runtime
    # f32 内核差异可致边界 seed 翻转，此时要求仍过固定 12 seed ≥ 8/12 闸门。

首版闸门（TRAINING-PLAN.md M0-a，全部可复核）：
  1. holdout_mse < 0.01（原始动作空间，按样本顺序 90/10 切分）
  2. 固定 12 seed（course@v1 = [1000] ∪ [66538..66548]）闭环成功率 ≥ 8/12
  3. Rust ONNX 双跑逐位一致（deterministic = true）
  4. torch ↔ ONNX Runtime 对账 max_abs < 1e-4
  5. Rust ONNX 与 Python Gym 桥逐 seed 成功判定差 ≤ 1 集
  （另记：金标 dls-ik 参考 11/12；baseline_gate ≥ 0.90 的 verdict 直接取 Rust 报告）

口径：训练数据来自 `embodied_sim_collect --task pick_place --episodes 500 --seed0 10000`，
只保留采集报告里 success=true 的集（剔除 10% 左右的专家失败轨迹——失败集是 700 步
发散轨迹，混进 BC 会把状态-动作分布拉歪）；观测 21 维 + 第 22 维 `step / time_scale`
（步数相位特征）。21→5 的旧契约仍支持（`--time-feat` 不传即可），本闸门默认 22→5。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
sys.path.insert(0, str(HERE))
import run_manifest as rm  # noqa: E402

DEFAULT_MODEL_BIN = "target/release/examples/embodied_sim_onnx_policy"
DEFAULT_OUT_DIR = "results/training-gate/pick_place_bc_v1"
REFERENCE_PATH = "results/reference/c90869dc/course_v1.json"
GOLD_SPEC = "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json"

HOLDOUT_MSE_MAX = 0.01
MIN_SUCCESSES = 8
PARITY_MAX_ABS = 1e-4
PY_SUCCESS_MISMATCH_MAX = 1
REQUIRED_EPISODES = 12

TRAIN_DEFAULTS = {
    "epochs": 120,
    "batch": 256,
    "hidden": 256,
    "depth": 2,
    "lr": 3e-4,
    "device": "cpu",
    "seed": 0,
    "time_scale": 700.0,
}


def rel(path: Path | str) -> str:
    """仓库内路径写成 repo 相对 POSIX 串，报告跨机器可读。"""
    p = Path(path)
    try:
        return p.resolve().relative_to(REPO.resolve()).as_posix()
    except ValueError:
        return str(p)


def load_json(path: Path | str) -> dict | list:
    return json.loads(Path(path).read_text(encoding="utf-8"))


def write_json(path: Path | str, obj) -> None:
    p = Path(path)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def sha256_file(path: Path | str) -> str:
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def git_tracked_state() -> tuple[str, bool]:
    """代码提交与已跟踪文件是否脏；未跟踪的结果文件不计入 dirty。"""
    try:
        commit = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=REPO, text=True, stderr=subprocess.DEVNULL
        ).strip()
        porcelain = subprocess.check_output(
            ["git", "status", "--porcelain", "--untracked-files=no"],
            cwd=REPO,
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        return commit, bool(porcelain)
    except Exception:  # noqa: BLE001 — 没 git 也不该挡评测
        return "unknown", False


def run_cmd(cmd: list[str], *, echo: bool = True) -> None:
    if echo:
        print("$ " + " ".join(str(c) for c in cmd), flush=True)
    subprocess.run(cmd, cwd=REPO, check=True)


def resolve_under_repo(path: str | Path) -> Path:
    p = Path(path)
    return p if p.is_absolute() else REPO / p


def reference_meta() -> dict:
    ref = load_json(REPO / REFERENCE_PATH)
    return {
        "path": REFERENCE_PATH,
        "method": ref.get("method", "dls-ik"),
        "spec_hash": ref["spec_hash"],
        "protocol": ref["protocol"],
        "episodes": ref["episodes"],
        "successes": ref["successes"],
        "success_rate": ref["success_rate"],
    }


# ── 数据：按采集报告的 success 过滤 ────────────────────────────────────────


def prepare_success_filtered(raw_run: Path, work_dir: Path) -> dict:
    """读取原始采集目录，把 eval_report.runs[i].success=true 的 episode jsonl
    硬链接到 work_dir/dataset_ok/lerobot-v21/data/chunk-000/，返回数据口径块。"""
    ev_path = raw_run / "eval_report.json"
    ler = raw_run / "lerobot-v21"
    if not ev_path.is_file() or not (ler / "data").is_dir():
        raise SystemExit(
            f"✗ {raw_run} 不像采集输出（需要 eval_report.json 与 lerobot-v21/data/）；"
            "先跑 embodied_sim_collect --task pick_place --episodes 500 --seed0 10000"
        )
    ev = load_json(ev_path)
    runs = ev.get("runs") or []
    files = sorted(ler.glob("data/chunk-*/*.jsonl"))
    if not files or len(files) != len(runs):
        raise SystemExit(f"✗ 数据集文件数 {len(files)} != 采集报告 runs 数 {len(runs)}，无法按 success 对齐")

    dst_root = work_dir / "dataset_ok"
    if dst_root.exists():
        shutil.rmtree(dst_root)  # 仅清理脚本自制 scratch（work_dir/dataset_ok）
    dst_chunk = dst_root / "lerobot-v21" / "data" / "chunk-000"
    dst_chunk.mkdir(parents=True, exist_ok=True)

    kept = 0
    skipped = 0
    kept_samples = 0
    for src, row in zip(files, runs):
        with src.open(encoding="utf-8") as fh:
            n_lines = sum(1 for line in fh if line.strip())
        if n_lines != int(row.get("steps", -1)):
            raise SystemExit(
                f"✗ {src.name} 行数 {n_lines} != 报告 steps {row.get('steps')}，episode↔run 对齐不可信"
            )
        if row.get("success"):
            dst = dst_chunk / src.name
            try:
                os.link(src, dst)
            except OSError:
                shutil.copy2(src, dst)
            kept += 1
            kept_samples += n_lines
        else:
            skipped += 1

    raw_digest, raw_eps = rm.dataset_core_digest(ler)
    filt_digest, filt_eps = rm.dataset_core_digest(dst_root / "lerobot-v21")
    manifest_path = raw_run / "run_manifest.json"
    command_line = None
    if manifest_path.is_file():
        command_line = load_json(manifest_path).get("command_line")
    return {
        "raw_run": rel(raw_run),
        "raw_episodes": raw_eps,
        "raw_digest": raw_digest,
        "raw_collection_successes": ev.get("successes"),
        "raw_collection_success_rate": ev.get("success_rate"),
        "filter": "eval_report.runs[i].success == true（sorted episode_*.jsonl ↔ runs[i]）",
        "kept_episodes": filt_eps,
        "skipped_episodes": skipped,
        "kept_samples": kept_samples,
        "filtered_digest": filt_digest,
        "collection_command": command_line,
        "spec_hash": ev.get("spec_hash"),
        "protocol": ev.get("protocol"),
    }


# ── 三步执行 ───────────────────────────────────────────────────────────────


def run_training(filtered_root: Path, work_dir: Path, out_dir: Path, args) -> dict:
    train_json = out_dir / "train_report.json"
    model_path = out_dir / "bc.onnx"
    weights = work_dir / "bc.pt"
    cmd = [
        sys.executable,
        str(HERE / "train_tiny_models.py"),
        "--run",
        rel(filtered_root),
        "--model",
        "bc",
        "--epochs",
        str(args.epochs),
        "--batch",
        str(TRAIN_DEFAULTS["batch"]),
        "--hidden",
        str(args.hidden),
        "--depth",
        str(args.depth),
        "--lr",
        str(TRAIN_DEFAULTS["lr"]),
        "--seed",
        str(TRAIN_DEFAULTS["seed"]),
        "--device",
        str(args.device),
        "--normalize-io",
        "--cosine",
        "--time-feat",
        "--time-scale",
        str(args.time_scale),
        "--no-manifest",
        "--weights-out",
        rel(weights),
        "--export-onnx",
        rel(model_path),
        "--json",
        rel(train_json),
    ]
    run_cmd(cmd)
    return load_json(train_json)


def rust_eval_cmd(binary: str, model: Path, out: Path, *, time_feat: bool, time_scale: float, spec: str) -> list[str]:
    cmd = [
        binary,
        "--spec",
        spec,
        "--model",
        rel(model),
        "--verify-determinism",
        "full",
        "--out",
        str(out),
    ]
    if time_feat:
        cmd += ["--time-feat", "--time-scale", str(time_scale)]
    return cmd


def run_rust_eval(binary: str, model: Path, out: Path, train_report: dict, spec: str) -> dict:
    bin_path = resolve_under_repo(binary)
    if not bin_path.is_file():
        raise SystemExit(
            f"✗ 找不到 Rust 评测例 {binary}；先构建：\n"
            "  cargo build --release -p oriera-agent --features rigid3d,spec,urdf,onnx "
            "--example embodied_sim_onnx_policy"
        )
    cmd = rust_eval_cmd(
        binary,
        model,
        out,
        time_feat=bool(train_report.get("time_feat")),
        time_scale=float(train_report.get("time_scale") or TRAIN_DEFAULTS["time_scale"]),
        spec=spec,
    )
    run_cmd(cmd)
    return load_json(out)


def run_python_eval(model: Path, out: Path, time_scale: float) -> dict:
    cmd = [
        sys.executable,
        str(HERE / "eval_onnx_gym.py"),
        "--model",
        rel(model),
        "--time-scale",
        str(time_scale),
        "--out",
        rel(out),
    ]
    run_cmd(cmd)
    return load_json(out)


# ── 闸门判定 ───────────────────────────────────────────────────────────────


def compare_evals(rust: dict, py: dict) -> dict:
    rr = {int(x["seed"]): x for x in rust.get("runs", [])}
    pp = {int(x["seed"]): x for x in py.get("runs", [])}
    seeds = sorted(set(rr) & set(pp))
    success_mismatches = []
    step_mismatches = []
    max_reward_diff = 0.0
    for seed in seeds:
        a, b = rr[seed], pp[seed]
        if bool(a.get("success")) != bool(b.get("success")):
            success_mismatches.append(seed)
        if int(a.get("steps", -1)) != int(b.get("steps", -2)):
            step_mismatches.append(seed)
        max_reward_diff = max(
            max_reward_diff, abs(float(a.get("reward_sum", 0.0)) - float(b.get("reward_sum", 0.0)))
        )
    return {
        "seeds_compared": len(seeds),
        "same_seed_set": set(rr) == set(pp),
        "episodes_match": rust.get("episodes") == py.get("episodes"),
        "success_count_mismatch": abs(int(rust.get("successes", 0)) - int(py.get("successes", 0))),
        "success_mismatch_seeds": success_mismatches,
        "step_mismatch_seeds": step_mismatches,
        "max_reward_sum_abs_diff": round(max_reward_diff, 6),
    }


def build_gate_report(
    *,
    train_report: dict,
    rust_report: dict,
    py_report: dict | None,
    dataset: dict,
    args,
    engine_commit: str,
    engine_dirty: bool,
    model_path: Path,
    out_dir: Path,
) -> dict:
    ref = reference_meta()
    checks = []

    def add(cid: str, label: str, threshold: str, actual, passed: bool, note: str = "") -> None:
        checks.append(
            {
                "id": cid,
                "label": label,
                "threshold": threshold,
                "actual": actual,
                "passed": bool(passed),
                "note": note,
            }
        )

    holdout = float(train_report.get("holdout_mse", float("nan")))
    add("holdout_mse", "holdout 动作空间 MSE", f"< {HOLDOUT_MSE_MAX}", holdout, holdout < HOLDOUT_MSE_MAX)

    parity = train_report.get("onnx_parity_max_abs")
    add(
        "onnx_parity",
        "torch ↔ ONNX Runtime 对账 max_abs",
        f"< {PARITY_MAX_ABS}",
        parity,
        parity is not None and float(parity) < PARITY_MAX_ABS,
    )

    episodes = int(rust_report.get("episodes", 0))
    successes = int(rust_report.get("successes", 0))
    rate = float(rust_report.get("success_rate", 0.0))
    add(
        "closed_loop_success",
        "course@v1 固定 12 seed 闭环成功率",
        f"≥ {MIN_SUCCESSES}/{REQUIRED_EPISODES}",
        f"{successes}/{episodes} ({rate * 100:.1f}%)",
        episodes == REQUIRED_EPISODES and successes >= MIN_SUCCESSES,
    )

    det = rust_report.get("deterministic")
    add("determinism", "Rust ONNX 双跑逐位一致", "true", det, det is True)

    spec_ok = rust_report.get("spec_hash") == ref["spec_hash"]
    proto = rust_report.get("protocol") or {}
    proto_ok = (
        proto.get("id") == ref["protocol"]["id"]
        and proto.get("parameter_hash") == ref["protocol"]["parameter_hash"]
        and proto.get("episodes") == ref["episodes"]
        and proto.get("seed0") == ref["protocol"]["seed0"]
    )
    add(
        "same_ruler",
        "同一把尺子：spec_hash / protocol_hash / 12 seed",
        f"{ref['spec_hash']} · {ref['protocol']['parameter_hash']} · 12 seed",
        f"{rust_report.get('spec_hash')} · {proto.get('parameter_hash')} · {proto.get('episodes')} 集 seed0={proto.get('seed0')}",
        spec_ok and proto_ok,
    )

    py_cmp = None
    if py_report is not None:
        py_cmp = compare_evals(rust_report, py_report)
        add(
            "rust_python_agreement",
            "Rust ONNX ↔ Python Gym 桥逐 seed 成功判定差",
            f"≤ {PY_SUCCESS_MISMATCH_MAX} 集",
            f"{len(py_cmp['success_mismatch_seeds'])} 集不一致（共 {py_cmp['seeds_compared']} seed）",
            py_cmp["same_seed_set"]
            and py_cmp["episodes_match"]
            and len(py_cmp["success_mismatch_seeds"]) <= PY_SUCCESS_MISMATCH_MAX,
            f"step_mismatch_seeds={py_cmp['step_mismatch_seeds']} max_reward_diff={py_cmp['max_reward_sum_abs_diff']}",
        )

    overall = all(c["passed"] for c in checks)
    model_sha = sha256_file(model_path)

    report = {
        "schema": "oriera.training-gate/1",
        "gate": "P2-⑨ 闭环回灌 · M0-a 首版闸门",
        "verdict": "pass" if overall else "fail",
        "overall_pass": overall,
        "created_unix": int(time.time()),
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "engine_commit": engine_commit,
        "engine_tracked_dirty_at_run": engine_dirty,
        "spec_hash": rust_report.get("spec_hash"),
        "protocol": {
            "id": proto.get("id"),
            "parameter_hash": proto.get("parameter_hash"),
            "episodes": proto.get("episodes"),
            "seed0": proto.get("seed0"),
            "success_criteria": proto.get("success_criteria"),
            "gate": proto.get("gate"),
        },
        "reference": {
            "path": ref["path"],
            "method": ref["method"],
            "successes": ref["successes"],
            "episodes": ref["episodes"],
            "success_rate": ref["success_rate"],
            "note": "金标 dls-ik 基线；BC 首版闸门 8/12 = 其 70%，dls-ik hard90 仅作参考记录",
        },
        "dataset": dataset,
        "training": {
            "command_recipe": "python scripts/train_gate.py --run <collect-dir>",
            "epochs": train_report.get("epochs"),
            "batch": train_report.get("batch"),
            "hidden": train_report.get("hidden"),
            "depth": train_report.get("depth"),
            "lr": args.lr,
            "seed": train_report.get("seed"),
            "device": train_report.get("device"),
            "torch": train_report.get("torch"),
            "params": train_report.get("params"),
            "samples": train_report.get("samples"),
            "samples_train": train_report.get("samples_train"),
            "samples_holdout": train_report.get("samples_holdout"),
            "normalize_io": train_report.get("normalize_io"),
            "cosine": train_report.get("cosine"),
            "time_feat": train_report.get("time_feat"),
            "time_scale": train_report.get("time_scale"),
            "holdout_mse": holdout,
            "holdout_mse_norm": train_report.get("holdout_mse_norm"),
            "onnx_parity_max_abs": parity,
            "weight_sha256_16": train_report.get("weight_sha256_16"),
            "wall_s": train_report.get("wall_s"),
        },
        "model": {
            "path": rel(model_path),
            "onnx_sha256": model_sha,
            "onnx_bytes": model_path.stat().st_size,
            "input_dim": train_report.get("input_dim"),
            "output_dim": train_report.get("output_dim"),
            "input_contract": (
                "obs21 + step/700 (22→5)"
                if train_report.get("time_feat")
                else "obs21 (21→5)"
            ),
            "params": train_report.get("params"),
        },
        "checks": checks,
        "python_crosscheck": py_cmp,
        "rust_eval": {
            "report": rel(out_dir / "eval_rust_course_v1.json"),
            "successes": successes,
            "episodes": episodes,
            "success_rate": rate,
            "deterministic": det,
            "throughput_steps_per_s": rust_report.get("throughput_steps_per_s"),
            "baseline_gate": rust_report.get("baseline_gate"),
            "wilson95_once": rust_report.get("wilson95_once"),
        },
        "python_eval": (
            {
                "report": rel(out_dir / "eval_python_course_v1.json"),
                "successes": py_report.get("successes"),
                "episodes": py_report.get("episodes"),
                "success_rate": py_report.get("success_rate"),
                "onnxruntime": py_report.get("onnxruntime"),
            }
            if py_report is not None
            else None
        ),
        "verification_commands": [
            "ORT_DYLIB_PATH=<libonnxruntime 1.24.1> python scripts/train_gate.py --verify",
            "ORT_DYLIB_PATH=<libonnxruntime 1.24.1> python scripts/train_gate.py --verify --with-python",
        ],
    }
    return report


def write_certificate(out_dir: Path, gate: dict) -> None:
    rust = load_json(out_dir / "eval_rust_course_v1.json")
    runs = {int(r["seed"]): r for r in rust.get("runs", [])}
    lines = []
    lines.append("# P2-⑨ 闭环回灌 · 训练→ONNX→12 seed 闸门证书")
    lines.append("")
    verdict = "PASS" if gate["overall_pass"] else "FAIL"
    lines.append(f"**结论：{verdict}** · {gate['rust_eval']['successes']}/{gate['rust_eval']['episodes']} "
                 f"（{gate['rust_eval']['success_rate'] * 100:.1f}%） · 闸门 `{gate['schema']}`")
    lines.append("")
    lines.append("> 训练：500 集脚本专家采集（保留 {kept} 集成功集 / {samples} 帧）→ BC MLP "
                 "（22→256×2→5，{params:,} 参数）→ ONNX opset17 → "
                 "`oriera-infer::OnnxPolicy`（ONNX Runtime 真执行，单线程确定性）。".format(
                     kept=gate["dataset"]["kept_episodes"],
                     samples=gate["training"]["samples"],
                     params=gate["training"]["params"],
                 ))
    lines.append("> 协议：`course@v1`（12 seed：1000 + 66538..66548）· 金标 spec "
                 f"`{gate['spec_hash']}` · 同一把尺子对齐 `{gate['reference']['path']}`。")
    lines.append("")
    lines.append("## 闸门判定")
    lines.append("")
    lines.append("| 闸门 | 阈值 | 实测 | 结论 |")
    lines.append("|---|---|---|---|")
    for c in gate["checks"]:
        mark = "✓ PASS" if c["passed"] else "✗ FAIL"
        lines.append(f"| {c['label']} | {c['threshold']} | {c['actual']} | {mark} |")
    lines.append("")
    lines.append("参考：金标 dls-ik 基线 {}/{}（{:.1f}%）；本 BC 首版 {} / {}（{:.1f}%）".format(
        gate["reference"]["successes"], gate["reference"]["episodes"],
        gate["reference"]["success_rate"] * 100,
        gate["rust_eval"]["successes"], gate["rust_eval"]["episodes"],
        gate["rust_eval"]["success_rate"] * 100,
    ))
    lines.append("（BC 首版验收为 ≥ 8/12，即 dls-ik 的 70%；本次 Rust 报告的 dls-ik `baseline_gate` "
                 f"verdict = `{gate['rust_eval']['baseline_gate']['verdict']}`，threshold={gate['rust_eval']['baseline_gate']['threshold']}）。")
    lines.append("")
    lines.append("## 六元组与指纹")
    lines.append("")
    lines.append("| 项 | 值 |")
    lines.append("|---|---|")
    lines.append(f"| engine_commit（代码） | `{gate['engine_commit']}` |")
    lines.append(f"| spec_hash | `{gate['spec_hash']}` |")
    lines.append(f"| protocol | `{gate['protocol']['id']}` / `{gate['protocol']['parameter_hash']}` / {gate['protocol']['episodes']} 集 seed0={gate['protocol']['seed0']} / 判据 {gate['protocol']['success_criteria']} |")
    lines.append(f"| dataset 原始 | {gate['dataset']['raw_run']} · {gate['dataset']['raw_episodes']} 集 · digest `{gate['dataset']['raw_digest']}` |")
    lines.append(f"| dataset 过成功集 | {gate['dataset']['kept_episodes']} 集 / {gate['dataset']['kept_samples']} 帧 · digest `{gate['dataset']['filtered_digest']}` |")
    lines.append(f"| 过滤规则 | {gate['dataset']['filter']} |")
    lines.append(f"| torch / device | {gate['training']['torch']} / {gate['training']['device']} |")
    lines.append(f"| 训练 seed / 超参 | seed={gate['training']['seed']} · {gate['training']['epochs']} epochs · hidden={gate['training']['hidden']}×{gate['training']['depth']} · lr={gate['training']['lr']} · cosine={gate['training']['cosine']} · normalize_io={gate['training']['normalize_io']} · time_feat={gate['training']['time_feat']}（scale={gate['training']['time_scale']}） |")
    lines.append(f"| weight_sha256_16 | `{gate['training']['weight_sha256_16']}` |")
    lines.append(f"| model.onnx | `{gate['model']['path']}` · {gate['model']['onnx_bytes']} bytes · sha256 `{gate['model']['onnx_sha256']}` |")
    lines.append(f"| 推理契约 | `{gate['model']['input_contract']}` · {gate['model']['params']:,} params |")
    lines.append("")
    lines.append("## 固定 12 seed 逐集结果（Rust `OnnxPolicy`）")
    lines.append("")
    lines.append("| seed | success | at_end | steps | reward_sum |")
    lines.append("|---:|:---:|:---:|---:|---:|")
    for seed in sorted(runs):
        r = runs[seed]
        lines.append(f"| {seed} | {'✓' if r['success'] else '✗'} | {'✓' if r.get('success_at_end') else '✗'} | {r['steps']} | {r['reward_sum']} |")
    lines.append("")
    if gate.get("python_eval") and gate.get("python_crosscheck"):
        py = gate["python_eval"]
        cmp_py = gate["python_crosscheck"]
        lines.append(
            f"Python Gym 桥交叉复核：{py['successes']}/{py['episodes']} 集成功；"
            f"与 Rust 成功判定不一致 seed：{cmp_py['success_mismatch_seeds']}；"
            f"steps 不一致 seed：{cmp_py['step_mismatch_seeds']}；"
            f"reward_sum 最大差 {cmp_py['max_reward_sum_abs_diff']}。"
        )
    else:
        lines.append("Python Gym 桥交叉复核：本次跳过（--skip-python）。")
    lines.append("")
    lines.append("## 复现 / 校验")
    lines.append("")
    lines.append("```bash")
    lines.append("# 全量复跑（需要 torch、onnxruntime==1.24.1、已编译 Rust 评测例）")
    lines.append("# ORT_DYLIB_PATH=<.../libonnxruntime.1.24.1.dylib>")
    lines.append("python scripts/train_gate.py --run out/bc500")
    lines.append("")
    lines.append("# 只校验已提交产物（CI：不训练，Rust 双跑 + 同平台逐集对账）")
    lines.append("python scripts/train_gate.py --verify")
    lines.append("```")
    lines.append("")
    lines.append("## 边界与已知事实")
    lines.append("")
    lines.append("- **任务边界**：仅 `pick_place@v1` 桌面 4-DoF 金标 spec；成功率 11/12 不代表跨任务/跨 spec 泛化。")
    lines.append("- **相位特征契约**：第 22 维是 episode 内步数 / 700；部署节点需维护步数计数器（评测器已内置，与采集 `frame_index` 同口径）。")
    lines.append("- **专家数据**：脚本专家 DLS-IK 在 500 集里成功 472 集（94.4%）；失败集为 700 步发散轨迹，不进入 BC 训练。")
    lines.append("- **数值底座**：ONNX Runtime 钉 1.24.1（`ort` 2.0.0-rc.15 `load-dynamic` + api-24）；torch↔ORT 对账 max_abs = {}。".format(
        gate["training"]["onnx_parity_max_abs"]))
    lines.append("- **跨平台复核**：同平台双跑逐位一致；不同 OS/CPU 的 ONNX Runtime f32 内核不同，闭环轨迹会分叉——2026-12-27 GitHub Actions Linux x86_64 复跑 12/12（3,551 transitions），macOS arm64 落库 11/12（3,978 transitions）：成功率差 1 集（seed 66541 在 Linux 成功），且 12 集的 steps / reward_sum / fingerprint 均有跨平台浮点差异。CI `--verify` 校验重跑确定性 + 固定 12 seed ≥ 8/12 + spec/protocol/模型 sha，不把跨平台差异伪装成逐位相同。")
    lines.append("- 结果由 `scripts/train_gate.py` 自动生成；`results/training-gate/pick_place_bc_v1/` 随代码提交进仓，CI `training-gate` job 常驻 `--verify`。")
    lines.append("")
    (out_dir / "CERTIFICATES.md").write_text("\n".join(lines), encoding="utf-8")


# ── 全量流程 ───────────────────────────────────────────────────────────────


def cmd_full(args) -> int:
    out_dir = resolve_under_repo(args.out_dir)
    work_dir = resolve_under_repo(args.work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    raw_run = resolve_under_repo(args.run)
    engine_commit, engine_dirty = git_tracked_state()
    if engine_dirty:
        print("⚠ 工作区有已跟踪改动（engine_tracked_dirty_at_run=true），结果会如实记录", flush=True)

    print("① 过滤成功专家集 →", rel(work_dir / "dataset_ok"), flush=True)
    dataset = prepare_success_filtered(raw_run, work_dir)
    print(
        f"  原始 {dataset['raw_episodes']} 集（成功 {dataset['raw_collection_successes']}）"
        f" → 保留 {dataset['kept_episodes']} 集 / {dataset['kept_samples']} 帧"
        f" · digest {dataset['filtered_digest'][:16]}…",
        flush=True,
    )
    filtered_root = work_dir / "dataset_ok"

    print("② 训练 BC（22→5，标准化 + 余弦 + 步数相位）→ ONNX", flush=True)
    t0 = time.time()
    train_report = run_training(filtered_root, work_dir, out_dir, args)
    print(
        f"  holdout_mse={train_report['holdout_mse']} · parity={train_report.get('onnx_parity_max_abs')}"
        f" · params={train_report['params']} · {time.time() - t0:.0f}s",
        flush=True,
    )

    model_path = out_dir / "bc.onnx"
    print("③ Rust oriera-infer::OnnxPolicy 固定 12 seed（双跑确定性）", flush=True)
    rust_out = out_dir / "eval_rust_course_v1.json"
    rust_report = run_rust_eval(str(args.model_bin), model_path, rust_out, train_report, args.spec)

    py_report = None
    if not args.skip_python:
        print("④ Python Gym 桥 + onnxruntime 12 seed 交叉复核", flush=True)
        py_out = out_dir / "eval_python_course_v1.json"
        py_report = run_python_eval(
            model_path,
            py_out,
            float(train_report.get("time_scale") or TRAIN_DEFAULTS["time_scale"]),
        )
    else:
        print("④ 跳过 Python 桥（--skip-python）", flush=True)

    print("⑤ 闸门判定与落库", flush=True)
    gate = build_gate_report(
        train_report=train_report,
        rust_report=rust_report,
        py_report=py_report,
        dataset=dataset,
        args=args,
        engine_commit=engine_commit,
        engine_dirty=engine_dirty,
        model_path=model_path,
        out_dir=out_dir,
    )
    write_json(out_dir / "gate_report.json", gate)
    write_certificate(out_dir, gate)
    for c in gate["checks"]:
        print(f"  {'✓' if c['passed'] else '✗'} {c['label']}：{c['actual']}（阈值 {c['threshold']}）")
    print(f"  结论：{gate['verdict'].upper()} → {rel(out_dir)}", flush=True)
    return 0 if gate["overall_pass"] else 1


# ── 校验流程（CI / 复核） ──────────────────────────────────────────────────


def cmd_verify(args) -> int:
    out_dir = resolve_under_repo(args.out_dir)
    gate_path = out_dir / "gate_report.json"
    if not gate_path.is_file():
        raise SystemExit(f"✗ 缺少 {rel(gate_path)}；先跑全量流程")
    gate = load_json(gate_path)
    train = load_json(out_dir / "train_report.json")
    committed_rust = load_json(out_dir / "eval_rust_course_v1.json")
    committed_py = (
        load_json(out_dir / "eval_python_course_v1.json")
        if (out_dir / "eval_python_course_v1.json").is_file()
        else None
    )
    model_path = out_dir / "bc.onnx"
    failures: list[str] = []

    def check(ok: bool, label: str, detail: str = "") -> None:
        print(f"  {'✓' if ok else '✗'} {label}{('：' + detail) if detail else ''}", flush=True)
        if not ok:
            failures.append(label)

    print(f"校验 {rel(out_dir)}（不训练；重跑 Rust ONNX 双跑对账）", flush=True)
    check(bool(gate.get("overall_pass")) and gate.get("verdict") == "pass", "落库闸门 verdict=pass", str(gate.get("verdict")))
    check(model_path.is_file(), "bc.onnx 存在", rel(model_path))
    if model_path.is_file():
        sha = sha256_file(model_path)
        check(sha == train.get("onnx_sha256") == gate.get("model", {}).get("onnx_sha256"), "模型 sha256 三处一致", sha[:16] + "…")
    check(float(train.get("holdout_mse", 9)) < HOLDOUT_MSE_MAX, f"holdout_mse < {HOLDOUT_MSE_MAX}", str(train.get("holdout_mse")))
    parity = train.get("onnx_parity_max_abs")
    check(parity is not None and float(parity) < PARITY_MAX_ABS, f"torch↔ORT parity < {PARITY_MAX_ABS}", str(parity))

    ref = reference_meta()
    check(committed_rust.get("spec_hash") == ref["spec_hash"], "spec_hash = 金标", str(committed_rust.get("spec_hash")))
    proto = committed_rust.get("protocol") or {}
    check(
        proto.get("id") == ref["protocol"]["id"]
        and proto.get("parameter_hash") == ref["protocol"]["parameter_hash"]
        and committed_rust.get("episodes") == REQUIRED_EPISODES,
        "protocol = course@v1 固定 12 seed",
        f"{proto.get('id')} / {proto.get('parameter_hash')} / {committed_rust.get('episodes')} 集",
    )
    check(
        int(committed_rust.get("episodes", 0)) == REQUIRED_EPISODES
        and int(committed_rust.get("successes", 0)) >= MIN_SUCCESSES,
        f"落库成功率 ≥ {MIN_SUCCESSES}/{REQUIRED_EPISODES}",
        f"{committed_rust.get('successes')}/{committed_rust.get('episodes')}",
    )
    check(committed_rust.get("deterministic") is True, "落库 deterministic=true", str(committed_rust.get("deterministic")))

    # 重新跑 Rust 评测（关键：产物不是死的，模型与二进制都要真的能跑出同一结果）
    with tempfile.TemporaryDirectory(prefix="oriera-gate-verify-") as td:
        fresh_out = Path(td) / "eval_rust.json"
        try:
            cmd = rust_eval_cmd(
                str(args.model_bin),
                model_path,
                fresh_out,
                time_feat=bool(train.get("time_feat")),
                time_scale=float(train.get("time_scale") or TRAIN_DEFAULTS["time_scale"]),
                spec=args.spec,
            )
            print("$ " + " ".join(cmd), flush=True)
            subprocess.run(cmd, cwd=REPO, check=True)
            fresh = load_json(fresh_out)
        except Exception as exc:  # noqa: BLE001
            check(False, "重跑 Rust ONNX 评测例", str(exc))
            fresh = None

        if fresh is not None:
            fresh_proto = fresh.get("protocol") or {}
            fresh_spec_ok = fresh.get("spec_hash") == ref["spec_hash"]
            fresh_proto_ok = (
                fresh_proto.get("id") == ref["protocol"]["id"]
                and fresh_proto.get("parameter_hash") == ref["protocol"]["parameter_hash"]
                and fresh_proto.get("episodes") == ref["episodes"]
                and fresh_proto.get("seed0") == ref["protocol"]["seed0"]
            )
            a = committed_rust.get("runs", [])
            b = fresh.get("runs", [])
            fresh_seeds = [r.get("seed") for r in b]
            committed_seeds = [r.get("seed") for r in a]
            check(
                fresh_spec_ok and fresh_proto_ok and fresh_seeds == committed_seeds,
                "重跑同一把尺子（spec / protocol / 12 seed）",
                f"{fresh.get('spec_hash')} · {fresh_proto.get('parameter_hash')} · {len(b)} 集",
            )
            check(fresh.get("deterministic") is True, "重跑双跑逐位一致", str(fresh.get("deterministic")))
            fresh_gate_ok = (
                fresh.get("episodes") == REQUIRED_EPISODES
                and int(fresh.get("successes", 0)) >= MIN_SUCCESSES
                and fresh_spec_ok
                and fresh_proto_ok
                and fresh_seeds == committed_seeds
            )
            check(
                fresh_gate_ok,
                f"重跑成功率达标（≥ {MIN_SUCCESSES}/{REQUIRED_EPISODES}）",
                f"{fresh.get('successes')}/{fresh.get('episodes')}（落库 {committed_rust.get('successes')}/{committed_rust.get('episodes')}）",
            )
            keys = ["seed", "success", "success_once", "success_at_end", "steps", "reward_sum", "fingerprint_v1", "rand"]
            rows_same = len(a) == len(b) and all(
                all(x.get(k) == y.get(k) for k in keys) for x, y in zip(a, b)
            )
            if rows_same:
                check(True, "重跑 12 集逐集字段与落库一致", f"{len(a)} 集")
            else:
                diffs = {}
                for x, y in zip(a, b):
                    fields = [k for k in keys if x.get(k) != y.get(k)]
                    if fields:
                        diffs[str(x.get("seed"))] = fields
                drifted_fields = sorted({f for fs in diffs.values() for f in fs})
                check(
                    fresh_gate_ok and fresh.get("deterministic") is True,
                    "跨平台重跑差异仍过闸门（逐位一致限同平台）",
                    f"差异 seed={list(diffs)} · 字段={drifted_fields} · {fresh.get('successes')}/{fresh.get('episodes')}",
                )
            if committed_py is not None:
                cmp_c = compare_evals(committed_rust, committed_py)
                check(
                    cmp_c["same_seed_set"]
                    and cmp_c["episodes_match"]
                    and len(cmp_c["success_mismatch_seeds"]) <= PY_SUCCESS_MISMATCH_MAX,
                    f"落库 Python 桥与 Rust 成功判定差 ≤ {PY_SUCCESS_MISMATCH_MAX}",
                    f"不一致 seed={cmp_c['success_mismatch_seeds']} · steps 不一致={cmp_c['step_mismatch_seeds']}",
                )

        if args.with_python:
            if not (out_dir / "eval_python_course_v1.json").is_file():
                check(False, "落库 eval_python_course_v1.json 存在")
            else:
                fresh_py_out = Path(td) / "eval_python.json"
                try:
                    cmd = [
                        sys.executable,
                        str(HERE / "eval_onnx_gym.py"),
                        "--model",
                        rel(model_path),
                        "--time-scale",
                        str(train.get("time_scale") or TRAIN_DEFAULTS["time_scale"]),
                        "--out",
                        rel(fresh_py_out),
                    ]
                    print("$ " + " ".join(cmd), flush=True)
                    subprocess.run(cmd, cwd=REPO, check=True)
                    fresh_py = load_json(fresh_py_out)
                    keys = ["seed", "success", "success_at_end", "steps", "reward_sum"]
                    same_py = len(fresh_py.get("runs", [])) == len(committed_py.get("runs", [])) and all(
                        all(x.get(k) == y.get(k) for k in keys)
                        for x, y in zip(committed_py.get("runs", []), fresh_py.get("runs", []))
                    )
                    check(same_py, "重跑 Python 桥与落库逐集字段一致")
                    if fresh is not None:
                        cmp_f = compare_evals(fresh, fresh_py)
                        check(
                            cmp_f["same_seed_set"]
                            and len(cmp_f["success_mismatch_seeds"]) <= PY_SUCCESS_MISMATCH_MAX,
                            "重跑 Python 桥与重跑 Rust 成功判定一致",
                            f"不一致 seed={cmp_f['success_mismatch_seeds']}",
                        )
                except Exception as exc:  # noqa: BLE001
                    check(False, "重跑 Python Gym 桥", str(exc))

    if failures:
        print(f"\n✗ 校验失败（{len(failures)} 项）：" + "；".join(failures), flush=True)
        return 1
    print("\n✓ 校验通过：落库产物与重跑结果一致（模型/闸门/协议/双跑确定性；跨平台边界差异已列明）", flush=True)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="P2-⑨ 闭环回灌一键闸门（训练→ONNX→12 seed→回归闸门）")
    ap.add_argument("--verify", action="store_true", help="只校验已提交产物：重跑 Rust 双跑并逐集对账（CI 用）")
    ap.add_argument("--with-python", action="store_true", help="--verify 时顺带重跑 Python Gym 桥对账")
    ap.add_argument("--run", default="out/bc500", help="采集输出目录（含 eval_report.json 与 lerobot-v21/）；全量流程用")
    ap.add_argument("--out-dir", default=DEFAULT_OUT_DIR, help="闸门产物落库目录")
    ap.add_argument("--work-dir", default="out/gate-run", help="scratch：过滤后数据集与权重（不提交）")
    ap.add_argument("--model-bin", default=DEFAULT_MODEL_BIN, help="Rust ONNX 评测例二进制路径")
    ap.add_argument("--spec", default=GOLD_SPEC, help="评测 spec（默认金标桌面 pick）")
    ap.add_argument("--epochs", type=int, default=TRAIN_DEFAULTS["epochs"])
    ap.add_argument("--hidden", type=int, default=TRAIN_DEFAULTS["hidden"])
    ap.add_argument("--depth", type=int, default=TRAIN_DEFAULTS["depth"])
    ap.add_argument("--lr", type=float, default=TRAIN_DEFAULTS["lr"])
    ap.add_argument("--time-scale", type=float, default=TRAIN_DEFAULTS["time_scale"])
    ap.add_argument("--device", default=TRAIN_DEFAULTS["device"], choices=["cpu", "mps"])
    ap.add_argument("--skip-python", action="store_true", help="全量流程跳过 Python Gym 桥交叉复核（不推荐）")
    args = ap.parse_args()

    if args.verify:
        return cmd_verify(args)
    return cmd_full(args)


if __name__ == "__main__":
    raise SystemExit(main())