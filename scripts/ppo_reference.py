#!/usr/bin/env python3
"""SB3 PPO 外部基线：训练/评测 → 金标 `course@v1` 12 集参考归档。

P0-2「基准他证」要求外部策略成绩入 `results/reference/`。本脚本把
LAB-GUIDE §5 的 SB3 PPO 路线做成可复跑的一等参考：

  # 训练 100k 步并评测 / 归档（需要 stable-baselines3 + numpy + oriera_sim cdylib）
  uv pip install --python <venv>/bin/python stable-baselines3
  python scripts/ppo_reference.py --steps 100000 --seed 7

  # 不训练，只校验已归档模型与 `results/reference/<spec8>/ppo_course_v1.json`
  python scripts/ppo_reference.py --verify

评测口径与金标 dls-ik / P2-⑨ BC-ONNX 完全同尺：
  `pick_place@v1` · `course@v1` 固定 12 集（1000, 66538..66548）· 金标 spec
  `crates/oriera-embodied/specs/official/tabletop-4dof-pick.json` · 判据 v1。

口径边界（别拿这个数字当"PPO 能学会"）：
  - vanilla SB3 PPO（MlpPolicy 默认超参，seed=7）在 pick_place 上已知学不会
    （抓取奖励鸿沟，LAB-GUIDE §5）；本归档把 0/12 作为**外部负基线**钉在榜上。
  - 训练环境用 `OrieraEnv(spec=...)` 默认 normalized 动作空间（±1×action_scale）；
    评测同环境同动作模式，与 `train_ppo.py` 的 LAB-GUIDE 路线一致。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
sys.path.insert(0, str(HERE))

GOLD_SPEC = "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json"
GOLD_PROTOCOL = "course@v1"
GOLD_PROTOCOL_HASH = "aa75f55bdad047c1"
GOLD_SEEDS = [1000] + list(range(66538, 66549))
DEFAULT_COLLECT_BIN = "target/release/examples/embodied_sim_collect"
CHUNK_STEPS = 20_000  # train_ppo.py --eval-every 默认：SB3 每轮向上取整到 n_steps(2048)


def rel(path: Path | str) -> str:
    p = Path(path)
    try:
        return p.resolve().relative_to(REPO.resolve()).as_posix()
    except ValueError:
        return str(p)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def spec_hash_of(spec: Path, collect_bin: Path) -> str:
    if not collect_bin.is_file():
        raise SystemExit(
            f"✗ 缺少采集二进制 {rel(collect_bin)}；先构建：\n"
            "  cargo build --release -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf"
        )
    r = subprocess.run(
        [str(collect_bin), "--validate", str(spec)],
        cwd=REPO,
        capture_output=True,
        text=True,
        check=True,
    )
    m = re.search(r"spec_hash ([0-9a-f]{16})", r.stdout + r.stderr)
    if not m:
        raise SystemExit(f"✗ --validate 没输出 spec_hash：{r.stdout}{r.stderr}")
    return m.group(1)


def wilson95(successes: int, n: int) -> list[float]:
    if n <= 0:
        return [0.0, 0.0]
    z = 1.959963984540054
    p = successes / n
    denom = 1.0 + z * z / n
    center = (p + z * z / (2.0 * n)) / denom
    half = z * math.sqrt(p * (1.0 - p) / n + z * z / (4.0 * n * n)) / denom
    lo = 0.0 if successes == 0 else max(0.0, center - half)
    hi = 1.0 if successes == n else min(1.0, center + half)
    return [lo, hi]


def workspace_version() -> str:
    try:
        txt = (REPO / "Cargo.toml").read_text(encoding="utf-8")
        m = re.search(r'^version\s*=\s*"([^"]+)"', txt, re.M)
        return m.group(1) if m else "unknown"
    except OSError:
        return "unknown"


def evaluate(model, env, seeds: list[int]) -> tuple[list[dict], float]:
    rows = []
    t0 = time.time()
    for seed in seeds:
        obs, _ = env.reset(seed=seed)
        done = False
        total = 0.0
        steps = 0
        success_once = False
        success_at_end = False
        while not done:
            action, _ = model.predict(obs, deterministic=True)
            obs, r, term, trunc, info = env.step(action)
            total += float(r)
            steps += 1
            ok = bool(info.get("success", False))
            success_once = success_once or ok
            success_at_end = ok
            done = bool(term) or bool(trunc)
        rows.append(
            {
                "seed": int(seed),
                "success": bool(success_at_end),
                "success_once": bool(success_once),
                "success_at_end": bool(success_at_end),
                "steps": int(steps),
                "reward_sum": round(total, 6),
            }
        )
    return rows, round(time.time() - t0, 3)


def summarize(rows: list[dict]) -> dict:
    n = len(rows)
    succ = sum(1 for r in rows if r["success"])
    once = sum(1 for r in rows if r["success_once"])
    at_end = sum(1 for r in rows if r["success_at_end"])
    return {
        "episodes": n,
        "successes": succ,
        "success_rate": succ / n if n else 0.0,
        "success_once_rate": once / n if n else 0.0,
        "success_at_end_rate": at_end / n if n else 0.0,
        "wilson95_once": wilson95(once, n),
        "wilson95_at_end": wilson95(at_end, n),
    }


def make_env(spec: Path):
    from oriera_gym import OrieraEnv

    return OrieraEnv(spec=str(spec))


def load_reference(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def write_reference(path: Path, obj: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def cmd_verify(args, spec: Path, spec_hash: str, ref_path: Path, model_path: Path) -> int:
    from stable_baselines3 import PPO

    if not ref_path.is_file():
        raise SystemExit(f"✗ 缺少参考归档 {rel(ref_path)}")
    ref = load_reference(ref_path)
    if not model_path.is_file():
        raise SystemExit(f"✗ 缺少模型 {rel(model_path)}")
    fails: list[str] = []

    def check(ok: bool, label: str, detail: str = "") -> None:
        print(f"  {'✓' if ok else '✗'} {label}{('：' + detail) if detail else ''}", flush=True)
        if not ok:
            fails.append(label)

    print(f"校验 {rel(ref_path)}（不训练，重跑 SB3 PPO 固定 12 seed）", flush=True)
    sha = sha256_file(model_path)
    check(ref.get("spec_hash") == spec_hash, "spec_hash = 金标", str(ref.get("spec_hash")))
    check(ref.get("method") == "ppo-sb3", "method = ppo-sb3", str(ref.get("method")))
    proto = ref.get("protocol") or {}
    check(
        proto.get("id") == GOLD_PROTOCOL
        and proto.get("parameter_hash") == GOLD_PROTOCOL_HASH
        and proto.get("episodes") == 12
        and proto.get("seed0") == 1000,
        "protocol = course@v1 固定 12 seed",
        f"{proto.get('id')} / {proto.get('parameter_hash')} / {proto.get('episodes')} 集",
    )
    check(ref.get("train", {}).get("model_sha256") == sha, "模型 sha256 与归档一致", sha[:16] + "…")
    model = PPO.load(str(model_path), device="cpu")
    env = make_env(spec)
    rows, wall = evaluate(model, env, GOLD_SEEDS)
    try:
        again, _ = evaluate(model, env, GOLD_SEEDS)
    finally:
        env.close()
    summary = summarize(rows)
    check(rows == again, "重跑双跑逐集字段一致", f"{len(rows)} 集")
    check(rows == ref.get("runs"), "重跑 12 集逐集字段与归档一致", f"{len(rows)} vs {len(ref.get('runs', []))} 集")
    for key in ("episodes", "successes", "success_rate", "success_once_rate", "success_at_end_rate"):
        check(summary[key] == ref.get(key), f"重跑 {key} 一致", f"{summary[key]}")
    print(f"  重跑评测耗时 {wall}s", flush=True)
    if fails:
        print(f"\n✗ 校验失败（{len(fails)} 项）：" + "；".join(fails), flush=True)
        return 1
    print("\n✓ 校验通过：外部基线归档与重跑逐集一致", flush=True)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="SB3 PPO 外部基线：course@v1 金标参考归档")
    ap.add_argument("--spec", default=GOLD_SPEC, help="金标 spec 路径")
    ap.add_argument("--steps", type=int, default=100_000, help="名义训练步数（SB3 按 n_steps=2048 取整）")
    ap.add_argument("--seed", type=int, default=7, help="SB3 PPO seed（默认 7，与 LAB-GUIDE 对齐）")
    ap.add_argument("--out-dir", default="out/ppo-reference", help="训练临时输出目录")
    ap.add_argument("--reference-out", default=None, help="参考 JSON 路径（默认 results/reference/<spec8>/ppo_course_v1.json）")
    ap.add_argument("--model", default=None, help="现有 ppo_model.zip（给定时跳过训练，直接评测归档）")
    ap.add_argument("--model-out", default=None, help="归档模型 zip 路径（默认与 reference 同目录 ppo_course_v1_model.zip）")
    ap.add_argument("--verify", action="store_true", help="只校验已归档的模型与参考 JSON")
    ap.add_argument("--collect-bin", default=DEFAULT_COLLECT_BIN, help="embodied_sim_collect 二进制（用于 --validate 取 spec_hash）")
    args = ap.parse_args()

    spec = (REPO / args.spec).resolve() if not Path(args.spec).is_absolute() else Path(args.spec)
    if not spec.is_file():
        raise SystemExit(f"✗ 找不到 spec：{spec}")
    collect_bin = (REPO / args.collect_bin).resolve() if not Path(args.collect_bin).is_absolute() else Path(args.collect_bin)
    spec_hash = spec_hash_of(spec, collect_bin)
    ref_path = (
        Path(args.reference_out)
        if args.reference_out
        else REPO / "results" / "reference" / spec_hash[:8] / "ppo_course_v1.json"
    )
    if not ref_path.is_absolute():
        ref_path = (REPO / ref_path).resolve()
    model_path = (
        Path(args.model_out)
        if args.model_out
        else (Path(args.model) if args.model else ref_path.parent / "ppo_course_v1_model.zip")
    )
    if not model_path.is_absolute():
        model_path = (REPO / model_path).resolve()

    if args.verify:
        return cmd_verify(args, spec, spec_hash, ref_path, model_path)

    try:
        import stable_baselines3
        from stable_baselines3 import PPO
        import torch
    except Exception as exc:  # noqa: BLE001
        raise SystemExit(
            f"✗ 缺依赖：{exc}\n  uv pip install --python {sys.executable} stable-baselines3"
        ) from None

    out_dir = (REPO / args.out_dir).resolve() if not Path(args.out_dir).is_absolute() else Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    env = make_env(spec)
    obs, info = env.reset(seed=args.seed)
    task_phrase = info.get("task", "pick up the cube and place it at the target")
    train_wall = 0.0
    if args.model:
        model = PPO.load(str(Path(args.model)), device="cpu")
        actual_steps = int(model.num_timesteps)
        model_src = Path(args.model)
        trained_now = False
    else:
        t0 = time.time()
        model = PPO("MlpPolicy", env, verbose=0, seed=args.seed)
        # 与 train_ppo.py 一致：按 eval_every=20k 分段（每段向上取整到 n_steps 的倍数）
        chunks = max(1, args.steps // CHUNK_STEPS)
        for _ in range(chunks):
            model.learn(total_timesteps=CHUNK_STEPS, reset_num_timesteps=False)
        actual_steps = int(model.num_timesteps)
        train_wall = round(time.time() - t0, 3)
        model.save(str(out_dir / "ppo_model"))
        model_src = out_dir / "ppo_model.zip"
        trained_now = True

    rows, eval_wall = evaluate(model, env, GOLD_SEEDS)
    rows2, _ = evaluate(model, env, GOLD_SEEDS)
    env.close()
    deterministic = rows == rows2
    summary = summarize(rows)

    model_path.parent.mkdir(parents=True, exist_ok=True)
    if model_src.resolve() != model_path.resolve():
        shutil.copyfile(model_src, model_path)
    ref = {
        "schema": "oriera.external_policy_reference/1",
        "method": "ppo-sb3",
        "family": "sb3-ppo-mlp",
        "task_id": "pick_place@v1",
        "task": task_phrase,
        "spec_hash": spec_hash,
        "spec": rel(spec),
        "backend": "oriera-gym + rigid3d",
        "engine": f"oriera-engine/{workspace_version()}",
        "protocol": {
            "id": GOLD_PROTOCOL,
            "parameter_hash": GOLD_PROTOCOL_HASH,
            "episodes": 12,
            "seed0": 1000,
            "success_criteria": "v1",
            "gate": "hard90",
            "seeds": GOLD_SEEDS,
        },
        **summary,
        "deterministic": deterministic,
        "runs": rows,
        "train": {
            "algo": "PPO",
            "policy": "MlpPolicy",
            "sb3_version": stable_baselines3.__version__,
            "torch_version": torch.__version__,
            "seed": args.seed,
            "nominal_steps": args.steps,
            "actual_timesteps": actual_steps,
            "eval_every_steps": CHUNK_STEPS,
            "trained_in_this_run": trained_now,
            "train_wall_s": train_wall,
            "model_path": rel(model_path),
            "model_sha256": sha256_file(model_path),
            "model_bytes": model_path.stat().st_size,
            "env": "OrieraEnv(spec=tabletop-4dof-pick, action_mode=normalized)",
            "hyperparams": "SB3 PPO defaults: n_steps=2048, batch=64, lr=3e-4, gamma=0.99, gae_lambda=0.95, clip_range=0.2",
        },
        "eval": {
            "env": "OrieraEnv(spec=tabletop-4dof-pick, action_mode=normalized)",
            "deterministic_predict": True,
            "seeds": GOLD_SEEDS,
            "eval_wall_s": eval_wall,
            "double_run_identical": deterministic,
        },
        "gate": None,
        "notes": (
            "外部策略首条：vanilla SB3 PPO（MlpPolicy 默认超参，seed=7，100k 名义步）"
            "在 pick_place 上 0/12，与 LAB-GUIDE §5 已知结论一致；作为外部负基线归档，"
            "不设硬闸、不改 success 谓词。对照：同尺 course@v1 金标 dls-ik 11/12、P2-⑨ BC-ONNX 11/12。"
        ),
        "created_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    write_reference(ref_path, ref)
    print(f"训练实际 {actual_steps} 步（名义 {args.steps}，{train_wall}s） · 评测 {eval_wall}s")
    print(f"course@v1 12 集：{summary['successes']}/{summary['episodes']}（{summary['success_rate'] * 100:.1f}%）")
    print(f"  ✓ 双跑逐集一致：{deterministic}")
    print(f"  ✓ 参考：{rel(ref_path)}")
    print(f"  ✓ 模型：{rel(model_path)}（{model_path.stat().st_size} B，sha256 {ref['train']['model_sha256'][:16]}…）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
