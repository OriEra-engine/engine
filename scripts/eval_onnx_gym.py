#!/usr/bin/env python3
"""eval_onnx_gym.py — 用 `scripts/oriera_gym.py`（PyO3 `oriera_sim`）跑 ONNX 策略的固定 12 seed。

P2-⑨ 闭环回灌的 Python 侧交叉复核：Rust 侧 `embodied_sim_onnx_policy`
走 `oriera-infer::OnnxPolicy`（ONNX Runtime 真执行），本脚本走 Gymnasium
桥 + Python `onnxruntime`，同 spec、同 12 seed、同 21→5 策略张量；
逐 seed 成功率应当一致（差 > 1 集 = 不允许切换）。

动作口径（TRAINING-PLAN §1）：
  模型输出 = 采集数据里的 `action`：4 个关节目标角（rad）+ 夹爪 0..1；
  用 `OrieraEnv(..., action_mode="cmd")` 原样送进引擎（与 Rust 12 seed 同口径）。

用法：
  python scripts/eval_onnx_gym.py --model out/.../bc.onnx --out out/.../gym_eval.json
  （需先构建 PyO3 桥：`cargo build --release -p oriera-agent --features python-extension`，
    macOS 用 `cargo rustc ... -- -C link-arg=-undefined -C link-arg=dynamic_lookup`，
    再把 target/release/liboriera_agent.dylib（Linux 为 liboriera_agent.so）复制为
    target/release/oriera_sim.so —— `scripts/oriera_gym.py` 只认
    target/release/oriera_sim.so / oriera_sim.pyd。）

输入契约：ONNX 输入第二维 = 21 → 直接喂 obs21；= 22 → 自动追加第 22 维
`step / --time-scale`（与 `train_tiny_models.py --time-feat` 对应；步数计数器在
闭环节点里维护，与采集数据的 frame_index 同口径：动作用当前步 t 的特征）。
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from oriera_gym import OrieraEnv  # noqa: E402
from pick_place_table import COURSE_SET  # noqa: E402


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True, help="ONNX 策略（obs[1,21] → act[1,5]，原始 cmd 空间）")
    ap.add_argument("--spec", default="crates/oriera-embodied/specs/official/tabletop-4dof-pick.json")
    ap.add_argument("--out", required=True)
    ap.add_argument("--seeds", default="", help="逗号分隔覆盖固定 12 seed（默认 COURSE_SET）")
    ap.add_argument("--time-scale", type=float, default=700.0, help="输入 22 维时步数特征的归一化尺度")
    args = ap.parse_args()

    import onnxruntime as ort

    sess = ort.InferenceSession(args.model, providers=["CPUExecutionProvider"])
    in_name = sess.get_inputs()[0].name
    out_name = sess.get_outputs()[0].name
    in_shape = sess.get_inputs()[0].shape
    in_dim = int(in_shape[1])
    if in_dim not in (21, 22):
        raise SystemExit(f"不支持的 ONNX 输入维度 {in_shape}（只认 obs21 或 obs21+step=22）")
    time_feat = in_dim == 22
    if time_feat and args.time_scale <= 0:
        raise SystemExit("--time-scale 必须 > 0")
    print(f"  ONNX 输入 {in_name}{in_shape}（time_feat={time_feat}, time_scale={args.time_scale}）", flush=True)
    # action_mode="cmd"：与 Rust 评测 / 采集数据同口径（原始关节目标 + 夹爪 0..1），
    # 不走默认 normalized 的 ±1 裁剪（专家 j0/j2 会超过 ±2 rad）。
    env = OrieraEnv(spec=args.spec, action_mode="cmd")
    seeds = [int(s) for s in args.seeds.split(",") if s.strip()] if args.seeds else list(COURSE_SET)

    runs = []
    for seed in seeds:
        obs, _info = env.reset(seed=seed)
        steps = 0
        once = False
        at_end = False
        reward_sum = 0.0
        terminated = truncated = False
        while steps < 700 and not terminated and not truncated:
            base = np.asarray(obs, dtype=np.float32).reshape(-1)
            if time_feat:
                base = np.concatenate([base, np.array([steps / args.time_scale], dtype=np.float32)])
            x = base.reshape(1, -1)
            raw = sess.run([out_name], {in_name: x})[0][0].astype(np.float32)
            obs, r, terminated, truncated, info = env.step(raw)
            reward_sum += float(r)
            steps += 1
            succ = bool(info.get("success", False))
            once = once or succ
            at_end = succ
        runs.append({
            "seed": seed,
            "success": once,
            "success_at_end": at_end,
            "steps": steps,
            "reward_sum": round(reward_sum, 3),
        })
        print(f"  seed {seed}: success={once} at_end={at_end} steps={steps}", flush=True)

    successes = sum(1 for r in runs if r["success"])
    report = {
        "backend": "python-oriera-gym+onnxruntime",
        "onnxruntime": ort.__version__,
        "model": args.model,
        "model_sha256": __import__("hashlib").sha256(Path(args.model).read_bytes()).hexdigest(),
        "input_dim": in_dim,
        "output_dim": int(sess.get_outputs()[0].shape[1]),
        "time_feat": time_feat,
        "time_scale": args.time_scale if time_feat else None,
        "spec": args.spec,
        "seeds": seeds,
        "episodes": len(runs),
        "successes": successes,
        "success_rate": successes / max(1, len(runs)),
        "runs": runs,
    }
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"  ✓ Python 桥：{successes}/{len(runs)} → {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())