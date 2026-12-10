#!/usr/bin/env python3
"""verify_episode_success.py — 独立成功判定器（不 import 引擎，不复用引擎谓词）。

为什么要它：`success` 这个基准标签目前只有一个来源——引擎自己的任务谓词
（`crates/oriera-embodied/src/embodied_env/tasks.rs:435-439`），经 Gym 桥
（`scripts/oriera_gym.py:146-148`）原样透传，基线控制器也是引擎自带的
IK 相位机。学术评审对这条链的原话是：

    "Your success rates are produced by your own simulator and your own
     controller; the verifier never re-runs the simulation."

本脚本把标签从"引擎自报"变成"任何人在无 Rust 工具链的机器上都能重算"：
只用采集落盘的 `observation.state`（21 维，列名见
`crates/oriera-embodied/src/embodied_env.rs:93-115`）+ spec 里的任务参数，
重新判一遍区域谓词，再与引擎回执逐集对账。

判定口径（与 tasks.rs 的 pick_place 谓词同构，但这里是独立实现）：

    d  = hypot(obj_rel_x - goal_rel_x, obj_rel_z - goal_rel_z)   # 水平面
    ok = d < goal_xz_tol  and  goal_y_min < obj_height < goal_y_max
    episode_success = 该集任意一帧 ok（success_once，与 terminate_on_success 一致）

观测列下标（OBS_NAMES 顺序）：12 obj_rel_x · 14 obj_rel_z · 15 goal_rel_x ·
17 goal_rel_z · 19 obj_height。

用法：
    python3 scripts/verify_episode_success.py --run out/my-run
    python3 scripts/verify_episode_success.py --run out/my-run --json out/oracle.json
    python3 scripts/verify_episode_success.py --run out/my-run --quiet   # 只跑退出码

退出码：0 逐集一致；1 有不一致（点名集号与余量）；2 输入不全。
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

OBJ_X, OBJ_Z = 12, 14
GOAL_X, GOAL_Z = 15, 17
OBJ_H = 19


def load_jsonl(path: Path) -> list[dict]:
    rows = []
    with path.open(encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def read_params(spec_path: Path) -> dict:
    spec = json.loads(spec_path.read_text(encoding="utf-8"))
    params = spec.get("task", {}).get("params", {})
    missing = [k for k in ("goal_xz_tol", "goal_y_min", "goal_y_max") if k not in params]
    if missing:
        raise SystemExit(f"spec {spec_path} 缺任务参数 {missing}")
    return {
        "task_id": spec.get("task", {}).get("id"),
        "goal_xz_tol": float(params["goal_xz_tol"]),
        "goal_y_min": float(params["goal_y_min"]),
        "goal_y_max": float(params["goal_y_max"]),
    }


def judge_episode(rows: list[dict], p: dict) -> dict:
    """返回 success_once / 首次成功帧 / 最小余量（越小越贴边）。"""
    first_ok = None
    best_margin = -math.inf  # 余量 = tol - d（同时要求高度带成立，否则记负无穷）
    for i, row in enumerate(rows):
        obs = row.get("observation.state") or []
        if len(obs) <= OBJ_H:
            raise SystemExit(f"观测维度不足：{len(obs)}（期望 21）")
        d = math.hypot(obs[OBJ_X] - obs[GOAL_X], obs[OBJ_Z] - obs[GOAL_Z])
        h = obs[OBJ_H]
        in_band = p["goal_y_min"] < h < p["goal_y_max"]
        ok = in_band and d < p["goal_xz_tol"]
        if in_band:
            best_margin = max(best_margin, p["goal_xz_tol"] - d)
        if ok and first_ok is None:
            first_ok = i
    return {
        "success_once": first_ok is not None,
        "first_success_frame": first_ok,
        "frames": len(rows),
        "best_margin_m": None if best_margin == -math.inf else round(best_margin, 6),
    }


# 落盘的 episode 有 J 两种布局，取决于 `jsonl_to_lerobot_v21.py` 有没有跑过：
# 引擎直出是 data/chunk-*/episode_XXXXXX.jsonl；转换之后 jsonl 会被归档进
# raw_jsonl/、data/ 下换成 parquet。CI 里转换步先跑，所以这里必须两种都认，
# 否则「本地绿、CI 红」——本脚本刻意不依赖 pyarrow。
EPISODE_LAYOUTS = (
    ("data/chunk-*/*.jsonl", "data/chunk（引擎直出，未转换）"),
    ("raw_jsonl/*.jsonl", "raw_jsonl（转换后源码存档）"),
)


def find_episode_files(root: Path) -> tuple[list[Path], str]:
    for pattern, label in EPISODE_LAYOUTS:
        files = sorted(root.glob(pattern))
        if files:
            return files, label
    return [], ""


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--run", required=True, help="采集输出目录（含 lerobot-v21/ 与 eval_report.json）")
    ap.add_argument("--spec", default="", help="spec 文件；默认用 run 里落盘的 meta/oriera_spec.json")
    ap.add_argument("--json", default="", help="对账结果落盘路径")
    ap.add_argument("--quiet", action="store_true")
    args = ap.parse_args()

    run = Path(args.run)
    root = run / "lerobot-v21" if (run / "lerobot-v21").is_dir() else run
    spec_path = Path(args.spec) if args.spec else root / "meta/oriera_spec.json"
    if not spec_path.exists():
        print(f"FAIL: 找不到 spec：{spec_path}", file=sys.stderr)
        return 2

    p = read_params(spec_path)
    episodes, layout = find_episode_files(root)
    if not episodes:
        parquet = sorted(root.glob("data/chunk-*/*.parquet"))
        msg = f"FAIL: {root} 下既没有 data/chunk-*/*.jsonl 也没有 raw_jsonl/*.jsonl"
        if parquet:
            msg += (
                f"；只找到 {len(parquet)} 个 parquet——那是 v2.1 转换后的布局，"
                "本脚本不依赖 pyarrow，请保留 raw_jsonl/ 或指向未转换目录"
            )
        print(msg, file=sys.stderr)
        return 2

    eval_path = run / "eval_report.json"
    engine_runs = None
    if eval_path.exists():
        engine_runs = json.loads(eval_path.read_text(encoding="utf-8")).get("runs", [])

    results, mismatches = [], []
    for idx, path in enumerate(episodes):
        rows = load_jsonl(path)
        verdict = judge_episode(rows, p)
        verdict["episode_jsonl"] = path.name
        # 与引擎对账：按 jsonl 文件名里的 episode_index 取 run（缺则按顺序）
        engine, seed = None, None
        try:
            ep_idx = int(path.stem.rsplit("_", 1)[1])
        except (IndexError, ValueError):
            ep_idx = idx
        if engine_runs is not None:
            chosen = next((r for i, r in enumerate(engine_runs) if i == ep_idx), None)
            if chosen is None and ep_idx < len(engine_runs):
                chosen = engine_runs[ep_idx]
            if chosen is not None:
                engine, seed = bool(chosen.get("success")), chosen.get("seed")
        verdict.update({"episode_index": ep_idx, "seed": seed, "engine_success": engine})
        if engine is not None and engine != verdict["success_once"]:
            mismatches.append(verdict)
        results.append(verdict)

    total = len(results)
    oracle_ok = sum(1 for r in results if r["success_once"])
    engine_ok = sum(1 for r in results if r["engine_success"]) if engine_runs else None

    if not args.quiet:
        print(f"spec: {spec_path}")
        print(f"episodes 布局: {layout}")
        print(f"task: {p['task_id']}  tol={p['goal_xz_tol']}m  height_band=({p['goal_y_min']}, {p['goal_y_max']})")
        print(f"episodes: {total}")
        head = f"{'ep':>3} {'seed':>6} {'oracle':>7} {'engine':>7} {'first_ok':>9} {'margin_m':>9}"
        print(head)
        for r in results:
            print(
                f"{r['episode_index']:>3} {str(r['seed']):>6} {str(r['success_once']):>7} "
                f"{str(r['engine_success']):>7} {str(r['first_success_frame']):>9} {str(r['best_margin_m']):>9}"
            )
        print(f"\noracle 成功 {oracle_ok}/{total}" + (f" · engine 成功 {engine_ok}/{total}" if engine_ok is not None else ""))
        if mismatches:
            for m in mismatches:
                print(
                    f"FAIL: ep{m['episode_index']}（seed {m['seed']}）标签不一致 — "
                    f"oracle={m['success_once']} engine={m['engine_success']} "
                    f"首次成功帧={m['first_success_frame']} 余量={m['best_margin_m']}m"
                )
        else:
            print("逐集标签一致 ✓（独立重算 == 引擎回执）")

    if args.json:
        out = Path(args.json)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(
            json.dumps(
                {
                    "run": str(run),
                    "layout": layout,
                    "spec": str(spec_path),
                    "params": p,
                    "episodes": results,
                    "oracle_successes": oracle_ok,
                    "engine_successes": engine_ok,
                    "mismatches": [m["episode_index"] for m in mismatches],
                    "independent": True,
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )
        print(f"报告：{out}")

    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
