#!/usr/bin/env python3
"""P2-⑭ 接触轴确定性采集器辨识脚本（TRAINING-PLAN §7.8，report-only）。

与 P2-⑫ `identify_contact_pd.py` 完全同协议（12 集 × main/holdout、period 12、
amp 0.12 rad、skip 335、holding 过滤、j0 三档分离判据），差别只有：
  * 采集器是 `embodied_contact_collect_det.rs`：热路径 trig（sinf/cosf/atan2f/acosf/
    sqrtf）与 rapier3d 求解器路径（sinf/cosf/sincosf/acosf/asinf/powf/expf/log2f）
    全部固定为 libm 0.2.16 纯 Rust 实现（rigid3d-det → rapier3d/parry3d
    enhanced-determinism + 采集器二进制同名 C 符号覆盖），消除 glibc libm 按 CPU
    分派造成的跨主机 1 ulp 差异（P2-⑬ CI Linux vs 落库 Linux 曾 2.790pp > 2.5pp 预算）；
  * 证据 schema 为 `oriera.contact_pd_identify_det/1`，每个配置附
    `episode_manifest_sha256`（原始 demo JSONL 字节级 SHA-256），用于证明
    不同主机采集到的轨迹逐字节相同；
  * 原 `embodied_contact_collect.rs` / `identify_contact_pd.py` 保持冻结，
    P2-⑫/⑬ 证据不被改写。

用法（仓库根目录）：

    python3 scripts/identify_contact_pd_det.py --collect --work /tmp/contact-det
    python3 scripts/identify_contact_pd_det.py --work /tmp/contact-det \\
        --out evidence/contact-identify-det-vm.json --engine-commit <sha>
    python3 scripts/identify_contact_pd_det.py --verify \\
        evidence/contact-identify-det-vm.json --work /tmp/contact-det
"""

from __future__ import annotations

import argparse
import hashlib
import json
import platform
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import identify_contact_pd as base  # noqa: E402
import identify_pd as pd  # noqa: E402

SCHEMA = "oriera.contact_pd_identify_det/1"
SPEC_REL = base.SPEC_REL
GOLD_SPEC_HASH = base.GOLD_SPEC_HASH
BIN_REL = "target/release/examples/embodied_contact_collect_det"
COLLECTOR_REL = "crates/oriera-agent/examples/embodied_contact_collect_det.rs"
DETERMINISTIC_TRIG = "libm-0.2.16+rapier3d/enhanced-determinism"
SCRIPT_ANCHOR_FILES = [
    COLLECTOR_REL,
    "scripts/identify_contact_pd_det.py",
    "scripts/identify_contact_pd.py",
    "scripts/identify_pd.py",
]
EPISODES = base.EPISODES
EXCITE_PERIOD = base.EXCITE_PERIOD
EXCITE_AMP = base.EXCITE_AMP
HOLD_START_SKIP = base.HOLD_START_SKIP
SPLITS = base.SPLITS
CONTACT_CONFIGS = base.CONTACT_CONFIGS
THRESHOLDS = base.THRESHOLDS


def _script_sha256(repo: Path) -> str:
    h = hashlib.sha256()
    for rel in SCRIPT_ANCHOR_FILES:
        p = repo / rel
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        h.update(p.read_bytes() if p.exists() else b"")
        h.update(b"\0")
    return h.hexdigest()


def _episode_manifest_sha256(run_dir: Path) -> str:
    h = hashlib.sha256()
    for ep in sorted(pd._episode_dir(run_dir).glob("episode_*.jsonl")):
        h.update(ep.name.encode("utf-8"))
        h.update(b"\0")
        h.update(ep.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def _git(repo: Path, *args: str) -> str:
    try:
        r = subprocess.run(
            ["git", "-C", str(repo), *args], capture_output=True, text=True, check=False
        )
        return r.stdout.strip()
    except OSError:
        return ""


def _run(cmd: list[str], cwd: Path) -> None:
    print("·", " ".join(cmd))
    r = subprocess.run(cmd, cwd=str(cwd))
    if r.returncode != 0:
        raise SystemExit(f"采集失败（exit {r.returncode}）：{' '.join(cmd)}")


def collect_all(repo: Path, work: Path) -> None:
    binary = repo / BIN_REL
    if not binary.exists():
        raise SystemExit(
            f"找不到 {binary}；先构建：\n"
            "  cargo build --release -p oriera-agent --example embodied_contact_collect_det \\\n"
            "    --features rigid3d,cam,spec,urdf"
        )
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True, exist_ok=True)
    for split, seed0, _ in SPLITS:
        base_cmd = [
            str(binary), "--spec", SPEC_REL,
            "--episodes", str(EPISODES), "--seed0", str(seed0),
            "--period", str(EXCITE_PERIOD), "--amp", str(EXCITE_AMP),
        ]
        for name, extra, _ in CONTACT_CONFIGS:
            _run(base_cmd + extra + ["--out", str(work / split / name)], repo)


def build_config(run_dir: Path, label: str, args: list[str], seed0: int, baseline: dict | None) -> dict:
    cfg = base.build_config(run_dir, label, args, seed0, baseline)
    rep = json.loads((run_dir / "eval_report.json").read_text(encoding="utf-8"))
    cp = rep.get("contact_protocol", {})
    if cp.get("deterministic_trig") != DETERMINISTIC_TRIG:
        raise AssertionError(
            f"{run_dir} 不是确定性采集器产物（contact_protocol.deterministic_trig="
            f"{cp.get('deterministic_trig')!r}，期望 {DETERMINISTIC_TRIG!r}）"
        )
    cfg["deterministic_trig"] = DETERMINISTIC_TRIG
    cfg["episode_manifest_sha256"] = _episode_manifest_sha256(run_dir)
    return cfg


def build_evidence(repo: Path, work: Path, engine_commit: str | None = None) -> dict:
    split_out: dict = {}
    for split, seed0, role in SPLITS:
        configs: dict = {}
        for name, args, label in CONTACT_CONFIGS:
            run = work / split / name
            if not run.exists():
                raise FileNotFoundError(f"缺采集目录：{run}（先 --collect）")
            configs[name] = build_config(
                run, label, args, seed0, configs.get("normal") if name != "normal" else None
            )
        split_out[split] = {"seed0": seed0, "role": role, "configs": configs}
    criterion = base.evaluate_criterion(split_out)

    rep = json.loads((work / "main" / "normal" / "eval_report.json").read_text(encoding="utf-8"))
    commit = engine_commit or _git(repo, "rev-parse", "HEAD") or "unknown"
    dirty = bool(
        _git(
            repo, "status", "--porcelain", "--",
            "crates", "scripts", "docs", "README.md", ".github",
            "Cargo.toml", "Cargo.lock",
        )
    )
    return {
        "schema": SCHEMA,
        "method": (
            "P2-⑭ 接触轴确定性采集器（embodied_contact_collect_det，协议与 P2-⑫ 相同："
            "pick_place 前 5 相位 335 tick，之后夹爪保持闭合 + 目标上方开环正弦抖动 "
            "period 12 / amp 0.12 rad，tick≥335 取 holding==true 转移做 j0 OLS）："
            "采集器热路径与 rapier3d 求解器路径的 f32 超越函数全部固定为 libm 0.2.16 纯 Rust 实现"
            "（rigid3d-det → rapier3d/parry3d enhanced-determinism + 可执行文件同名 C 符号覆盖），"
            "消除 glibc libm 按 CPU 分派的 1 ulp 跨主机差异；每配置附原始 demo JSONL 字节级 manifest。"
        ),
        "related": [
            "evidence/contact-identify.json（P2-⑫ glibc 版 Linux 证据，保持冻结）",
            "evidence/contact-platform-compare.json（P2-⑬ glibc 版 Linux vs macOS，9/9 pass）",
            "evidence/contact-identify-ci.json + contact-host-variance-compare.json（P2-⑬ 同 arch 跨主机 FAIL 记录）",
        ],
        "engine": {
            "version": "oriera-engine/0.13.0",
            "commit": commit,
            "dirty": dirty,
            "platform": f"{platform.system()} {platform.machine()}",
            "note": (
                "commit 为测量时 HEAD；dirty=true 表示引擎/脚本/文档/CI/Cargo 含未提交更改"
                "（证据 JSON 写入本身不计）；实际测量源码以 source_tree_sha256/script_tree_sha256 为准"
            ),
            "source_tree_sha256": pd._source_tree_sha256(repo),
            "source_anchor_files": pd.SOURCE_ANCHOR_FILES,
            "script_tree_sha256": _script_sha256(repo),
            "script_anchor_files": SCRIPT_ANCHOR_FILES,
        },
        "determinism": {
            "trig": DETERMINISTIC_TRIG,
            "functions": [
                "sinf",
                "cosf",
                "sincosf",
                "atan2f",
                "acosf",
                "asinf",
                "powf",
                "expf",
                "log2f",
                "sqrtf",
            ],
            "collector": COLLECTOR_REL,
            "note": (
                "libm-0.2.16 + rapier3d/parry3d enhanced-determinism（simba/libm_force、glamx/libm、"
                "scalar-math）+ 采集器二进制同名 C 符号覆盖（sinf/cosf/sincosf/acosf/asinf/atan2f/"
                "powf/expf/log2f）；覆盖后二进制不再导入任何 glibc 数学符号"
            ),
        },
        "protocol": {
            "task": "pick_place",
            "spec": SPEC_REL,
            "spec_hash": rep.get("spec_hash", ""),
            "spec_hash_expected": GOLD_SPEC_HASH,
            "episodes": EPISODES,
            "seed0": {"main": 1000, "holdout": 2000},
            "gate": "report",
            "collect_protocol": {
                "id": rep.get("protocol", {}).get("id"),
                "note": "接触轴确定性采集器复刻 course@v1 的 12 集种子带与退化重抽；不跑 success 闸门",
            },
            "excitation": {
                "contact_excite": True,
                "collector": COLLECTOR_REL,
                "policy": "embodied_contact_collect_det：pick_place 前 5 相位 335 tick + 目标上方保持 + 开环正弦抖动（libm trig）",
                "period_ticks": EXCITE_PERIOD,
                "amp_rad": EXCITE_AMP,
                "hold_start_skip_ticks": HOLD_START_SKIP,
                "holding_filter": "observation.state[18] > 0.5（holding == true）",
                "deterministic_trig": DETERMINISTIC_TRIG,
                "parameter_selection": "与 P2-⑫ 相同（amp 0.12 在 main 选定，holdout 不参与调参）",
            },
        },
        "criterion": criterion,
        "splits": split_out,
        "reproduce": {
            "collect": "python3 scripts/identify_contact_pd_det.py --collect --work /tmp/contact-det",
            "build": (
                "python3 scripts/identify_contact_pd_det.py --work /tmp/contact-det "
                "--out evidence/contact-identify-det-vm.json"
            ),
            "verify": (
                "python3 scripts/identify_contact_pd_det.py --verify "
                "evidence/contact-identify-det-vm.json --work /tmp/contact-det"
            ),
            "binary": BIN_REL,
            "note": "证据不依赖训练环境；只需 Python 标准库 + 已构建的 embodied_contact_collect_det",
        },
    }


def _close(a: float, b: float, rel_tol: float = 1e-6, abs_tol: float = 1e-9) -> bool:
    return abs(a - b) <= max(abs_tol, rel_tol * max(abs(a), abs(b)))


def _verify_static(ev: dict) -> list[str]:
    errs: list[str] = []
    if ev.get("schema") != SCHEMA:
        errs.append(f"schema={ev.get('schema')} != {SCHEMA}")
    crit = ev.get("criterion", {})
    if crit.get("id") != "j0_pd_contact_separation@v1":
        errs.append(f"criterion.id={crit.get('id')}（期望 j0_pd_contact_separation@v1）")
    if crit.get("report_only") is not True or crit.get("verdict") != "pass":
        errs.append("criterion 必须 report_only=true 且 verdict=pass")
    if len(crit.get("checks", [])) != 12 or any(c.get("pass") is not True for c in crit.get("checks", [])):
        errs.append("criterion 12 项检查未全 PASS")
    proto = ev.get("protocol", {})
    if proto.get("spec_hash") != GOLD_SPEC_HASH:
        errs.append("spec_hash 不是金标 c90869dcf6a04875")
    exc = proto.get("excitation", {})
    if (
        exc.get("contact_excite") is not True
        or exc.get("collector") != COLLECTOR_REL
        or exc.get("period_ticks") != EXCITE_PERIOD
        or exc.get("amp_rad") != EXCITE_AMP
        or exc.get("hold_start_skip_ticks") != HOLD_START_SKIP
        or exc.get("deterministic_trig") != DETERMINISTIC_TRIG
    ):
        errs.append("protocol.excitation 不是 det collector / period 12 / amp 0.12 / skip 335 / libm")
    det = ev.get("determinism", {})
    if det.get("trig") != DETERMINISTIC_TRIG or det.get("collector") != COLLECTOR_REL:
        errs.append("determinism 元数据不是 libm-0.2.16+rapier3d/enhanced-determinism / det collector")
    for split, seed0, _ in SPLITS:
        s = ev.get("splits", {}).get(split)
        if not s:
            errs.append(f"缺 split：{split}")
            continue
        if s.get("seed0") != seed0:
            errs.append(f"{split}.seed0={s.get('seed0')}（期望 {seed0}）")
        cfgs = s.get("configs", {})
        for name, _, _ in CONTACT_CONFIGS:
            c = cfgs.get(name)
            if not c:
                errs.append(f"{split} 缺配置：{name}")
                continue
            ms = c.get("episode_manifest_sha256", "")
            if not (isinstance(ms, str) and len(ms) == 64 and all(ch in "0123456789abcdef" for ch in ms)):
                errs.append(f"{split}/{name} 缺 episode_manifest_sha256")
            if c.get("deterministic_trig") != DETERMINISTIC_TRIG:
                errs.append(f"{split}/{name} 缺 deterministic_trig")
        try:
            if cfgs["normal"]["eval_report_seed0"] != seed0:
                errs.append(f"{split} eval_report seed0 不一致")
            res = base.evaluate_split(cfgs)
            if res["verdict"] != "pass":
                errs.append(f"{split} 按证据读数重算判据未通过")
        except (KeyError, IndexError, ZeroDivisionError, TypeError) as e:
            errs.append(f"{split} 证据字段缺失：{e}")
    if "scripts/identify_contact_pd_det.py" not in ev.get("reproduce", {}).get("verify", ""):
        errs.append("reproduce 未指向 scripts/identify_contact_pd_det.py")
    return errs


def _verify_against_work(ev: dict, work: Path) -> list[str]:
    errs: list[str] = []
    for split, seed0, _ in SPLITS:
        cfgs = ev["splits"][split]["configs"]
        for name, args, label in CONTACT_CONFIGS:
            run = work / split / name
            if not run.exists():
                errs.append(f"缺采集目录：{run}")
                continue
            got = build_config(run, label, args, seed0, None)
            exp = cfgs.get(name)
            if exp is None:
                errs.append(f"{split} 证据缺配置：{name}")
                continue
            for gj, ej in zip(got["joints"], exp["joints"]):
                for k in ("a", "b", "intercept", "r2"):
                    if not _close(float(gj[k]), float(ej[k])):
                        errs.append(f"{split}/{name} j{gj['joint']} {k} 重算 {gj[k]} != 证据 {ej[k]}")
                if int(gj["samples"]) != int(ej["samples"]):
                    errs.append(f"{split}/{name} j{gj['joint']} samples 不一致")
            for k in ("holding_transitions", "contributing_episodes", "samples_per_joint"):
                if int(got[k]) != int(exp[k]):
                    errs.append(f"{split}/{name} {k} 重算 {got[k]} != 证据 {exp[k]}")
            if got["episode_manifest_sha256"] != exp.get("episode_manifest_sha256"):
                errs.append(f"{split}/{name} episode_manifest_sha256 重算不一致")
    return errs


def verify_evidence(ev_path: Path, work: Path | None) -> int:
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    errs = _verify_static(ev)
    if work is not None and work.exists():
        errs += _verify_against_work(ev, work)
        mode = "静态 + 采集目录逐项重算/字节 manifest"
    else:
        mode = "仅静态（未提供/不存在 --work 采集目录）"
    if errs:
        print(f"✗ 接触轴确定性证据复核失败（{mode}）：")
        for e in errs:
            print("  -", e)
        return 1
    obs = ev["criterion"]["observed"]
    print(f"✓ 接触轴确定性证据复核通过（{mode}）")
    for split, seed0, _ in SPLITS:
        o = obs[split]
        print(
            "  {}（seed0 {}）: j0 a={:.2f} R²={:.4f} | dens200 {:.4f} / fricn030 {:.4f} / "
            "fricp030 {:.4f}".format(
                split, seed0, o["j0_normal_a"], o["j0_normal_r2"],
                o["ratio_a"]["dens200"], o["ratio_a"]["fricn030"], o["ratio_a"]["fricp030"],
            )
        )
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(
        description="P2-⑭ 接触轴确定性采集器 PD 辨识（TRAINING-PLAN §7.8，report-only）"
    )
    ap.add_argument("--repo", default=str(Path(__file__).resolve().parent.parent))
    ap.add_argument("--work", default="/tmp/contact-det", help="采集/分析工作目录")
    ap.add_argument("--out", default="evidence/contact-identify-det-vm.json", help="证据输出路径")
    ap.add_argument("--collect", action="store_true", help="重新采集 main+holdout（约 30s）")
    ap.add_argument("--engine-commit", default=None, help="证据中记录的引擎提交（默认 git HEAD）")
    ap.add_argument("--verify", metavar="EVIDENCE", help="复核已有证据 JSON")
    args = ap.parse_args()
    repo = Path(args.repo).resolve()
    work = Path(args.work).resolve()
    out = Path(args.out)
    if not out.is_absolute():
        out = repo / out
    if args.verify:
        w = work if work.exists() else None
        return verify_evidence(Path(args.verify), w)
    if args.collect:
        collect_all(repo, work)
    if not work.exists():
        print(f"✗ 采集目录不存在：{work}（先 --collect）", file=sys.stderr)
        return 2
    ev = build_evidence(repo, work, args.engine_commit)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(ev, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    crit = ev["criterion"]
    print(f"✓ 已写出 {out}（schema {ev['schema']}）")
    for split, seed0, _ in SPLITS:
        o = crit["observed"][split]
        print(
            "  {}（seed0 {}）: j0 a={:.2f} R²={:.4f} | 比值 dens200={:.4f} fricn030={:.4f} "
            "fricp030={:.4f} | holding 转移 {}".format(
                split, seed0, o["j0_normal_a"], o["j0_normal_r2"],
                o["ratio_a"]["dens200"], o["ratio_a"]["fricn030"], o["ratio_a"]["fricp030"],
                o["holding_transitions"],
            )
        )
    print(f"  判据 verdict: {crit['verdict']}（report-only；不设硬闸、不进 success）")
    return 0 if crit["verdict"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())