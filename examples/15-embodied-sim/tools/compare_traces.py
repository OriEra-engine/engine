#!/usr/bin/env python3
"""compare_traces.py — 两份逐 step 轨迹的逐分量对拍（原生 vs wasm）。

输入是两份同形 JSONL（见 `dump_episode_trace.mjs` 头注与
`embodied_sim_collect --trace`）：第 1 行 `step=-1` 是 reset 态，其后每行是
「动作 k 执行之后」的状态。

为什么要按 **f32 往返**取整再比：原生用 `{:?}` 写 f32（最短往返），wasm 用
JS Number 写（f32→double 精确），但两边都是十进制串——直接按 double 相减会
把"同一个 f32 的两种十进制写法"算成差异（实测造出过 3.8e-9 的假差）。全部
round 回 f32 之后，差异才是真的。

用法：
    python3 examples/15-embodied-sim/tools/compare_traces.py \
        --native /tmp/trace-nat/trace.jsonl --wasm /tmp/trace-wasm.jsonl
    # 加 --markdown 直接吐 docs 里用的表格
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np

# obs 布局（crates/oriera-embodied/src/embodied_env.rs / wasm layout()）
OBS_NAMES = [
    "base_yaw.pos", "shoulder.pos", "elbow.pos", "wrist_pitch.pos",
    "base_yaw.vel", "shoulder.vel", "elbow.vel", "wrist_pitch.vel",
    "gripper.pos", "ee.x", "ee.y", "ee.z",
    "obj_rel.x", "obj_rel.y", "obj_rel.z",
    "goal_rel.x", "goal_rel.y", "goal_rel.z",
    "holding", "obj_height", "dist_ee_obj",
]
I_HOLD = OBS_NAMES.index("holding")


def load(path: Path) -> list[dict]:
    return [json.loads(l) for l in Path(path).read_text(encoding="utf-8").splitlines() if l.strip()]


def arr(rows: list[dict], key: str) -> np.ndarray:
    """取向量列并按 f32 往返（未取整的十进制差不是差异）。"""
    return np.array([r[key] for r in rows], dtype=np.float32).astype(np.float64)


def main() -> int:
    ap = argparse.ArgumentParser(description="逐分量对拍两份 embodied 轨迹")
    ap.add_argument("--native", required=True)
    ap.add_argument("--wasm", required=True)
    ap.add_argument("--tol", type=float, default=1e-6, help="分歧判定阈值（默认 1e-6）")
    ap.add_argument("--markdown", action="store_true")
    args = ap.parse_args()

    nat = load(Path(args.native))
    was = load(Path(args.wasm))
    # 只比到两边共同覆盖的步数（原生落地就收，wasm 跑满）
    n = min(len(nat), len(was))
    nat, was = nat[:n], was[:n]

    N_obs, W_obs = arr(nat, "obs"), arr(was, "obs")
    N_act = np.array([r["action"] or [np.nan] * 5 for r in nat], dtype=np.float32).astype(np.float64)
    W_act = np.array([r["action"] or [np.nan] * 5 for r in was], dtype=np.float32).astype(np.float64)
    N_cube, W_cube = arr(nat, "cube"), arr(was, "cube")
    N_goal, W_goal = arr(nat, "goal"), arr(was, "goal")

    d = np.abs(N_obs - W_obs)
    obj_d = np.linalg.norm(N_cube - W_cube, axis=1)

    print(f"# 行数 原生 {len(load(Path(args.native)))} / wasm {len(load(Path(args.wasm)))}"
          f" → 比较前 {n} 行（-1 = reset）")
    print(f"# 原生成功={bool(nat[-1]['terminated'])} steps={len(load(Path(args.native))) - 1} · "
          f"wasm 末行成功={bool(load(Path(args.wasm))[-1]['terminated'])} "
          f"steps={len(load(Path(args.wasm))) - 1}")

    # ── reset 态 ──────────────────────────────────────────────────
    print("\n## reset 态（action=None 那一行）逐分量")
    print("| # | 分量 | native | wasm | \\|Δ\\| | ≈ulp |")
    print("|---|---|---|---|---|---|")
    for i in range(N_obs.shape[1]):
        if d[0, i] == 0:
            continue
        ulp = abs(d[0, i] / np.spacing(np.float32(abs(N_obs[0, i]) or 1e-30)))
        print(f"| {i} | `{OBS_NAMES[i]}` | {N_obs[0, i]:.9g} | {W_obs[0, i]:.9g} | "
              f"{d[0, i]:.3e} | {ulp:.0f} |")
    print(f"\nreset 完全相同分量：{int((d[0] == 0).sum())}/{N_obs.shape[1]}")

    # ── 首个超阈分歧 ──────────────────────────────────────────────
    mask = d > args.tol
    print(f"\n## 首个超过 {args.tol:g} 的分歧")
    if mask.any():
        s, c = np.argwhere(mask)[0]
        print(f"- 步：**{nat[s]['step']}**（0 起，行 = 动作 k 执行之后；-1 = reset）")
        print(f"- 分量：`{OBS_NAMES[c]}`（#{c}）native={N_obs[s, c]:.9g} wasm={W_obs[s, c]:.9g} "
              f"|Δ|={d[s, c]:.3e}")
        before = d[:s]
        print(f"- 该步之前 21 分量最大差：{before.max() if before.size else 0:.3e}"
              f"，reset 态最大差 {d[0].max():.3e}"
              f" → {'从一开始( reset )就有差、只是还没到阈值' if d[0].max() > 0 else 'reset 态逐位相同'}")
    else:
        print("无")

    # ── 阈值穿越表 ────────────────────────────────────────────────
    print("\n## 分歧何时到量级（首次穿越）")
    print("| 阈值 | 首次 step | 分量 | \\|Δ\\| |")
    print("|---|---|---|---|")
    for thr in (0.0, 1e-9, 1e-7, 1e-6, 1e-5, 1e-4, 1e-3, 1e-2):
        hit = np.argwhere(d > thr)
        if not len(hit):
            continue
        s, c = hit[0]
        label = "任意差异" if thr == 0 else f"{thr:g}"
        print(f"| {label} | {nat[s]['step']} | `{OBS_NAMES[c]}` | {d[s, c]:.3e} |")

    # ── 曲线（对数间隔采样）──
    mx = d.max(axis=1)
    print("\n## 收敛/发散曲线（max|Δ|，抽点）")
    picks = sorted({0, 1, 2, 5, 10, 20, 40, 60, 73, 74, 100, 136, 160, 197, 220, 246, 260, 300,
                    341} & set(range(len(mx))))
    print("| step | max\\|Δ\\|obs | 物体位置差 | 夹爪 holding |")
    print("|---|---|---|---|")
    for i in picks:
        print(f"| {nat[i]['step']} | {mx[i]:.3e} | {obj_d[i]:.3e} | "
              f"{'同' if N_obs[i, I_HOLD] == W_obs[i, I_HOLD] else '异'} |")

    # ── 夹爪/接触 ────────────────────────────────────────────────
    hdiff = np.argwhere(N_obs[:, I_HOLD] != W_obs[:, I_HOLD]).ravel()
    if len(hdiff):
        i = int(hdiff[0])
        print(f"\n## 夹爪 holding 首次不同：step {nat[i]['step']}"
              f"（native={N_obs[i, I_HOLD]:.0f} wasm={W_obs[i, I_HOLD]:.0f}），"
              f"此时物体位置差 {obj_d[i] * 1000:.2f} mm；"
              f"首次 >1mm 在 step {nat[int(np.argmax(obj_d > 1e-3))]['step'] if (obj_d > 1e-3).any() else -1}")
    print(f"动作 max|Δ|：{np.nanmax(np.abs(N_act - W_act)):.3e}"
          f"（步 {nat[int(np.nanargmax(np.abs(N_act - W_act).max(axis=1)))]['step']}）")

    # ── 成功判定余量 ──────────────────────────────────────────────
    TOL_XZ, Y_MIN, Y_MAX = 0.09, 0.5, 0.62   # spec: tabletop-4dof-pick.json task.params
    print("\n## 成功判定余量（native 落地那一行）")
    for r in nat[-2:]:
        d3 = float(np.linalg.norm(np.float32(r["cube"]) - np.float32(r["goal"])))
        print(f"- step {r['step']}: d_obj_goal={d3:.6f} 距 0.09 还差 "
              f"{TOL_XZ - d3:+.6f} m；obj_y={r['cube'][1]:.6f}"
              f"（带内余量 {r['cube'][1] - Y_MIN:+.4f} / {Y_MAX - r['cube'][1]:+.4f}）；"
              f"terminated={r['terminated']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
