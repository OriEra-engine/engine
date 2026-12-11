#!/usr/bin/env python3
"""recompute_success.py — 只用 trace 离线重算成功判据（不重跑仿真）。

输入是一份 `embodied_sim_collect --trace` 写出的 JSONL（`step=-1` 是 reset 态，
其后每行是「动作 k 执行之后」的状态）加它旁边的 `<trace>.meta.json`。工具把
判据在 trace 上**重新实现一遍**，因此同一个集可以同时按多套判据口径打分：

- `v1`（瞬时区判据）：`d_obj_goal < goal_xz_tol && goal_y_min < obj_y < goal_y_max`
  —— 就是 `pick_place@v1` 的 `success()`，历史金标用的口径。
- `v3`（v2 + 撤离）：`v2 && d_ee_obj >= clear_dist`，与 `pick_place@v3` 的
  `success()` 同构——「放完还得把手拿开」，否则手臂贴着方块也算成功、回撤时把
  方块扫出区（seed 1000）。
- `v2`（区判据 + 释放 + 静止）：`obj_in_zone && grip < release_below &&
  still_steps >= rest_steps`，与 `pick_place@v2` 的 `success()` 同构（`obj_in_zone`
  = v1 那半个区判据，`released_and_resting` = 另半个）。其中 `still_steps` 由本
  脚本从相邻 tick 的物体中心位移**重算**（`@v2` 的计数器语义：速度 < `rest_speed`
  记一 tick，动一 tick 归零），并用 trace 里记录的 `still` 列做自校验——
  `still_max_mismatch == 0` 才说明这把尺子和引擎同刻度。

为什么必须离线：判据是纯函数 `(state) -> bool`，状态已经在 trace 里；重算一遍
比改代码重跑便宜几个数量级，而且**不需要动 success 谓词**（SSD-1 的"先造尺子、
后改契约"）。代价是：如果轨迹本身被 `terminate_on_success=true` 在首次成功处
切断，`at_end` 只是"切断前最后一 tick"，不是"整集结束态"——每集都带
`truncated_by_terminate` 标志，读 `at_end` 前先看它。

用法：
    # 逐集双口径 + v1/v2 对照（表格打到 stdout）
    python3 scripts/recompute_success.py --trace out/course/trace.jsonl --markdown

    # 落成可提交的 JSON（CI / 台账用），并和另一次跑做对照
    python3 scripts/recompute_success.py --trace out/a/trace.jsonl --json evidence/recompute-a.json

    # 只问"v2 套到这批 v1 轨迹上会怎样"（不给 --trace 之外的参数即可，
    # v2 常量全从 meta 的 task_params 里读）
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np

SCHEMA = "oriera.success-recompute/1"

# 缺省常量：与 crates/oriera-embodied/src/embodied_env/tasks.rs 的同名常量一致。
# 只在 meta 缺键时兜底——正常路径必须走 meta（那是 env 真正比较的数）。
REST_SPEED_DEFAULT = 0.01
REST_STEPS_DEFAULT = 10
RELEASE_BELOW_DEFAULT = 0.5
CLEAR_DIST_DEFAULT = 0.08


def f32(x) -> np.float32:
    return np.float32(x)


def load_rows(path: Path) -> list[dict]:
    rows: list[dict] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line:
            rows.append(json.loads(line))
    if not rows:
        raise SystemExit(f"空 trace：{path}")
    return rows


def load_meta(trace: Path, meta_path: Path | None) -> dict:
    path = meta_path or trace.with_suffix(trace.suffix + ".meta.json")
    if not path.exists():
        raise SystemExit(
            f"缺 meta：{path}（`--trace` 会写边车；老 trace 请用 --meta 指定或重跑一次）"
        )
    meta = json.loads(path.read_text(encoding="utf-8"))
    if meta.get("schema") != "oriera.trace-meta/1":
        raise SystemExit(f"meta schema 不是 oriera.trace-meta/1：{meta.get('schema')}")
    return meta


def split_episodes(rows: list[dict]) -> list[list[dict]]:
    """按 `ep` 切块，块内保持文件顺序（首行是 `step=-1` 的 reset 态）。"""
    episodes: list[list[dict]] = []
    cur_ep, cur = None, []
    for r in rows:
        if r["ep"] != cur_ep:
            if cur:
                episodes.append(cur)
            cur, cur_ep = [r], r["ep"]
        else:
            cur.append(r)
    if cur:
        episodes.append(cur)
    return episodes


def speed_and_still(block: list[dict], dt: float, rest_speed: float) -> list[int]:
    """按引擎的口径重算 `still_steps`（f32、逐分量平方后按 x→y→z 相加）。

    返回与 `block` 对齐的列表：`block[0]`（reset 行）恒为 0，其后每行是
    「执行该 tick 之后」的计数器值。
    """
    out = [0]
    still = 0
    prev = f32(block[0]["cube"][0]), f32(block[0]["cube"][1]), f32(block[0]["cube"][2])
    dt32 = f32(dt)
    for row in block[1:]:
        cur = f32(row["cube"][0]), f32(row["cube"][1]), f32(row["cube"][2])
        dx, dy, dz = cur[0] - prev[0], cur[1] - prev[1], cur[2] - prev[2]
        sq = f32(f32(dx * dx + dy * dy) + dz * dz)
        speed = f32(np.sqrt(sq) / dt32)
        still = still + 1 if bool(speed < f32(rest_speed)) else 0
        out.append(still)
        prev = cur
    return out


def judge_episode(block: list[dict], meta: dict) -> dict:
    """一集的逐口径读数。`block[0]` 是 reset 态（不参与判据）。"""
    params = meta.get("task_params", {})
    tol = float(params.get("goal_xz_tol", 0.09))
    y_min = float(params.get("goal_y_min", 0.5))
    y_max = float(params.get("goal_y_max", 0.62))
    rest_speed = float(params.get("rest_speed", REST_SPEED_DEFAULT))
    rest_steps = int(params.get("rest_steps", REST_STEPS_DEFAULT))
    release_below = float(params.get("release_below", RELEASE_BELOW_DEFAULT))
    clear_dist = float(params.get("clear_dist", CLEAR_DIST_DEFAULT))
    dt = float(meta.get("dt", 1.0 / 60.0))

    still = speed_and_still(block, dt, rest_speed)
    recorded = [int(r.get("still", 0)) for r in block]
    still_mismatch = sum(1 for a, b in zip(still, recorded) if a != b)

    v1: list[bool] = []
    v2: list[bool] = []
    v3: list[bool] = []
    v2_release: list[bool] = []  # 只问「松爪了没」，不含区判据与静止
    for i, row in enumerate(block):
        if i == 0:  # reset 态不是转移，判据不评
            v1.append(False)
            v2.append(False)
            v3.append(False)
            v2_release.append(False)
            continue
        y = float(row["cube"][1])
        d = float(row["d_obj_goal"])
        in_zone = bool(d < tol and y_min < y < y_max)
        v1.append(in_zone)
        grip = row.get("grip")
        released = bool(grip is not None and float(grip) < release_below)
        v2_release.append(released)
        v2_ok = bool(in_zone and released and still[i] >= rest_steps)
        v2.append(v2_ok)
        clear = row.get("d_ee_obj")
        v3.append(bool(v2_ok and clear is not None and float(clear) >= clear_dist))

    def first(pred: list[bool]) -> int | None:
        for i, ok in enumerate(pred):
            if ok:
                return int(block[i]["step"])
        return None

    def longest_run(pred: list[bool]) -> int:
        best = run = 0
        for ok in pred:
            run = run + 1 if ok else 0
            best = max(best, run)
        return best

    # 「松爪」时刻取**最后一次** 未松 → 松 的下降沿（成功之前）：episode 开头
    # 夹爪本来就张着，第一次 `grip < release_below` 描述的是初始态而不是松爪，
    # 用它算静态窗会把整集长度当成窗口。
    first_v2 = first(v2)

    def last_release_before(limit: int | None) -> int | None:
        seen = None
        upto = len(block) if limit is None else limit
        for i in range(2, upto):
            if v2_release[i] and not v2_release[i - 1]:
                seen = int(block[i]["step"])
        return seen

    release_first = last_release_before(first_v2)

    still_at_first = next(
        (still[i] for i in range(1, len(block)) if v2[i]), None
    )
    seed = block[0].get("seed")
    ticks = len(block) - 1
    # 退化集：生成即入区，`evaluate` 按 `step < 5` 剔除；`--trace` 照样会把它写进
    # 文件（写的时候还不知道要剔除），这里按同一规则认出来并排除出统计。
    degenerate = bool(ticks < 5 and block[-1].get("terminated"))
    # 非终止轨迹（`terminate_on_success=false`）里集不会「在 5 步内结束」，退化
    # 剔除因此失效；用同一意图的物理判据复刻：前 5 个 tick 就已在区里 = 生成即入区。
    spawn_in_zone = bool(any(v1[1:6]))
    return {
        "seed": seed,
        "degenerate": degenerate,
        "spawn_in_zone": spawn_in_zone,
        "ticks": ticks,
        "truncated_by_terminate": bool(block[-1].get("terminated")),
        "still_max_mismatch": still_mismatch,
        "still_max_recorded": max(recorded) if recorded else 0,
        "v1": {
            "once": any(v1),
            "at_end": v1[-1],
            "first_step": first(v1),
            "success_ticks": sum(v1),
            "longest_run": longest_run(v1),
        },
        "v2": {
            "once": any(v2),
            "at_end": v2[-1],
            "first_step": first(v2),
            "success_ticks": sum(v2),
            "longest_run": longest_run(v2),
            # 「多等了多久」：松爪那一 tick、成立时静止计数（应 = rest_steps）、
            # 以及相对 v1 首次成立晚了多少 tick（v1 没成功 = null）。
            "release_first_step": release_first,
            "still_at_first": still_at_first,
            "rest_window": (
                int(block[first(v2)]["step"]) - release_first  # type: ignore[index]
                if first(v2) is not None and release_first is not None
                else None
            ),
            "delay_vs_v1": (
                int(first(v2)) - int(first(v1))
                if first(v2) is not None and first(v1) is not None
                else None
            ),
        },
        "v3": {
            "once": any(v3),
            "at_end": v3[-1],
            "first_step": first(v3),
            "success_ticks": sum(v3),
            "longest_run": longest_run(v3),
            "delay_vs_v2": (
                int(first(v3)) - int(first(v2))
                if first(v3) is not None and first(v2) is not None
                else None
            ),
            # v2 判成那一刻末端到方块的距离（v3 要求 ≥ clear_dist）
            "clear_at_v2_first": (
                float(block[first(v2)]["d_ee_obj"])  # type: ignore[index]
                if first(v2) is not None and block[first(v2)].get("d_ee_obj") is not None
                else None
            ),
            "clear_dist": clear_dist,
        },
    }


def summarize(all_eps: list[dict]) -> dict:
    degenerate = [e for e in all_eps if e["degenerate"]]
    eps = [e for e in all_eps if not e["degenerate"]]
    n = len(eps)
    out = {
        "episodes": n,
        "degenerate_seeds": [e["seed"] for e in degenerate],
        "blocks_in_trace": len(all_eps),
    }
    for key in ("v1", "v2", "v3"):
        once = sum(1 for e in eps if e[key]["once"])
        at_end = sum(1 for e in eps if e[key]["at_end"])
        out[key] = {
            "successes_once": once,
            "successes_at_end": at_end,
            "success_once_rate": once / n if n else 0.0,
            "success_at_end_rate": at_end / n if n else 0.0,
        }
    # v1→v2 的对照只有在「轨迹没被首次成功切断」时才有意义：v2 需要成功后再静止
    # `rest_steps` 个 tick，`terminate_on_success=true` 的轨迹根本不会走到那里。
    comparable = [e for e in eps if not e["truncated_by_terminate"]]
    out["v1_vs_v2"] = {
        "comparable": bool(comparable) and len(comparable) == n,
        "comparable_episodes": len(comparable),
        "flips": [
            {
                "seed": e["seed"],
                "v1_once": e["v1"]["once"],
                "v2_once": e["v2"]["once"],
            }
            for e in comparable
            if e["v1"]["once"] != e["v2"]["once"]
        ],
        "flip_rate": (
            sum(1 for e in comparable if e["v1"]["once"] != e["v2"]["once"])
            / len(comparable)
            if comparable
            else None
        ),
        "note": (
            "同轨迹双口径"
            if comparable and len(comparable) == n
            else "轨迹被 terminate_on_success 截断，v2 需要成功后的静止窗——用 "
            "--set task.params.terminate_on_success=false 的轨迹才可比"
        ),
    }
    out["v2_vs_v3"] = {
        "flips": [
            {
                "seed": e["seed"],
                "v2_once": e["v2"]["once"],
                "v3_once": e["v3"]["once"],
                "clear_at_v2_first": e["v3"]["clear_at_v2_first"],
            }
            for e in comparable
            if e["v2"]["once"] != e["v3"]["once"]
        ],
        "flip_rate": (
            sum(1 for e in comparable if e["v2"]["once"] != e["v3"]["once"])
            / len(comparable)
            if comparable
            else None
        ),
        "clear_dist": (eps[0]["v3"]["clear_dist"] if eps else None),
    }
    spawn = [e for e in eps if e["spawn_in_zone"]]
    out["spawn_in_zone_seeds"] = [e["seed"] for e in spawn]
    if spawn:
        rest = [e for e in eps if not e["spawn_in_zone"]]
        out["excluding_spawn_in_zone"] = {
            "episodes": len(rest),
            "v1_successes_once": sum(1 for e in rest if e["v1"]["once"]),
            "v2_successes_once": sum(1 for e in rest if e["v2"]["once"]),
            "note": "终止模式下这些集会被当退化集重抽（`evaluate` 的 step<5 规则）",
        }
    mism = [e["still_max_mismatch"] for e in eps]
    out["ruler_check"] = {
        "still_max_mismatch": max(mism) if mism else 0,
        "ok": all(m == 0 for m in mism),
        "note": "still 计数与引擎记录逐 tick 对齐；非 0 说明尺子与引擎不同刻度",
    }
    return out


def markdown(eps: list[dict], summary: dict, meta: dict) -> str:
    head = (
        "| seed | ticks | v1 once | v1 at_end | v1 首 tick | v2 once | v2 at_end "
        "| v2 首 tick | v3 once | v3 at_end | v3 首 tick | v1 run | v2 run | v3 run | 截断 |\n"
        "|---:|---:|:--:|:--:|---:|:--:|:--:|---:|:--:|:--:|---:|---:|---:|---:|:--:|\n"
    )

    def cell(v: bool) -> str:
        return "✅" if v else "—"

    body = "".join(
        f"| {e['seed']} | {e['ticks']} | {cell(e['v1']['once'])} | {cell(e['v1']['at_end'])} "
        f"| {e['v1']['first_step'] if e['v1']['first_step'] is not None else '—'} "
        f"| {cell(e['v2']['once'])} | {cell(e['v2']['at_end'])} "
        f"| {e['v2']['first_step'] if e['v2']['first_step'] is not None else '—'} "
        f"| {cell(e['v3']['once'])} | {cell(e['v3']['at_end'])} "
        f"| {e['v3']['first_step'] if e['v3']['first_step'] is not None else '—'} "
        f"| {e['v1']['longest_run']} | {e['v2']['longest_run']} | {e['v3']['longest_run']} "
        f"| {'是' if e['truncated_by_terminate'] else '否'} |\n"
        for e in eps
    )
    s = summary
    tail = (
        f"\n- 退化集（按引擎规则剔除）：{s['degenerate_seeds'] or '无'}"
        f"（trace 里共 {s['blocks_in_trace']} 块，计分 {s['episodes']} 集）\n"
        f"- 口径：`{meta.get('task_id')}`（`class={meta.get('task_class')}`、"
        f"判据 `{meta.get('success_criteria')}`、`terminate_on_success="
        f"{meta.get('terminate_on_success')}`）· spec_hash `{meta.get('spec_hash')}`\n"
        f"- v1 `once {s['v1']['successes_once']}/{s['episodes']}`"
        f"（{s['v1']['success_once_rate']:.1%}）· at_end `{s['v1']['successes_at_end']}"
        f"/{s['episodes']}`（{s['v1']['success_at_end_rate']:.1%}）\n"
        f"- v3 `once {s['v3']['successes_once']}/{s['episodes']}`"
        f"（{s['v3']['success_once_rate']:.1%}）· at_end `{s['v3']['successes_at_end']}"
        f"/{s['episodes']}`（{s['v3']['success_at_end_rate']:.1%}）· clear_dist "
        f"{s['v2_vs_v3']['clear_dist']}\n"
        f"- v2 `once {s['v2']['successes_once']}/{s['episodes']}`"
        f"（{s['v2']['success_once_rate']:.1%}）· at_end `{s['v2']['successes_at_end']}"
        f"/{s['episodes']}`（{s['v2']['success_at_end_rate']:.1%}）\n"
        + (
            f"- v1→v2 翻转 {len(s['v1_vs_v2']['flips'])}/{s['v1_vs_v2']['comparable_episodes']}"
            f"（flip_rate {s['v1_vs_v2']['flip_rate']:.3f}）"
            f"{'：' + str([f['seed'] for f in s['v1_vs_v2']['flips']]) if s['v1_vs_v2']['flips'] else ''}\n"
            if s["v1_vs_v2"]["comparable"]
            else f"- v1→v2 不可比：{s['v1_vs_v2']['note']}\n"
        )
        + (
            f"- v2→v3 翻转 {len(s['v2_vs_v3']['flips'])}/{s['v1_vs_v2']['comparable_episodes']}"
            f"（flip_rate {s['v2_vs_v3']['flip_rate']:.3f}）"
            f"{'：' + str([f['seed'] for f in s['v2_vs_v3']['flips']]) if s['v2_vs_v3']['flips'] else ''}\n"
            if s["v1_vs_v2"]["comparable"]
            else f"- v2→v3 不可比：{s['v1_vs_v2']['note']}\n"
        )
        + (
            f"- spawn-in-goal（终止模式下会重抽）：{s['spawn_in_zone_seeds']}"
            f"；排除后 v1 once {s['excluding_spawn_in_zone']['v1_successes_once']}"
            f"/{s['excluding_spawn_in_zone']['episodes']}、v2 once "
            f"{s['excluding_spawn_in_zone']['v2_successes_once']}"
            f"/{s['excluding_spawn_in_zone']['episodes']}\n"
            if s.get("spawn_in_zone_seeds")
            else ""
        )
        + f"- 尺子自检：`still_max_mismatch = {s['ruler_check']['still_max_mismatch']}`"
        f"（{'对齐' if s['ruler_check']['ok'] else '不对齐，读数不可用'}）\n"
    )
    return head + body + tail


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="用 trace 离线重算成功判据（不重跑仿真）")
    ap.add_argument("--trace", required=True, help="`--trace` 写出的 JSONL")
    ap.add_argument("--meta", help="边车 meta（缺省 <trace>.meta.json）")
    ap.add_argument("--json", help="把结果写成 JSON 到这个路径")
    ap.add_argument("--markdown", action="store_true", help="把逐集对照表打到 stdout")
    args = ap.parse_args(argv)

    trace = Path(args.trace)
    meta = load_meta(trace, Path(args.meta) if args.meta else None)
    eps = [judge_episode(block, meta) for block in split_episodes(load_rows(trace))]
    summary = summarize(eps)

    if not summary["ruler_check"]["ok"]:
        print(
            "警告：still 重算与 trace 记录不一致——判据输入对不上，先别用这些读数",
            file=sys.stderr,
        )

    if args.markdown:
        print(markdown(eps, summary, meta))

    if args.json:
        payload = {
            "schema": SCHEMA,
            "trace": str(trace),
            "task_id": meta.get("task_id"),
            "task_class": meta.get("task_class"),
            "success_criteria": meta.get("success_criteria"),
            "terminate_on_success": meta.get("terminate_on_success"),
            "spec_hash": meta.get("spec_hash"),
            "reset_ulp": meta.get("reset_ulp"),
            "params": {
                k: meta.get("task_params", {}).get(k)
                for k in (
                    "goal_xz_tol",
                    "goal_y_min",
                    "goal_y_max",
                    "rest_speed",
                    "rest_steps",
                    "release_below",
                    "clear_dist",
                )
            },
            "summary": summary,
            "per_episode": eps,
        }
        out = Path(args.json)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"  ✓ {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
