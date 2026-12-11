#!/usr/bin/env python3
"""parallel_exit_check.py — 判 `evidence/parallel-runs/index.jsonl` 是否够格谈「切对外口径」。

这是 SSD-1 **DT-5**（切换对外口径的退出条件）的机检实现。条款原文在
`docs/STANDARD-SUCCESS-AND-DETERMINISM.md` §5 → DT-5；本脚本逐条断言：

  DT-5.1 题面冻结   窗口内每条台账的 `seeds` / `spec_hash_v1` / `spec_hash_v2`
                    完全相同；12 集规模时 `seeds` 必须等于冻结课程集
                    `1000, 66538..66548`（防止「静默换集」）。
  DT-5.2 无新增翻转  每条 `summary.flips` 为空；窗口内并集也为空
                    （`flips` = 同一 seed 上 v1 与 v2 结局不同）。
  DT-5.3 无逐集损失  每条 `summary.losses` 为空（v1 成、v2 败）。
  DT-5.4 差值稳定可解释
                    每条 `at_end_lost_seeds_v2 == at_end_lost_seeds_v1`
                    （同一份物理上「首成功后又在末 tick 掉出区」必须是同一批 seed，
                    否则说明两族读的不是同一条轨迹），
                    且集数 ≤ max(1, round(0.1 × episodes))；
                    窗口内各条的 `at_end_lost_seeds_v2` 必须相同（稳定）。
  DT-5.5 两个不同迭代 窗口内至少 2 条，且 `git.commit` 或日期不同
                    （同一天同 commit 连跑两次不算两个迭代）。

退出码：0 全过（允许讨论）；1 有断言失败；2 台账不可用（不存在 / 空 / schema 不符）。
`--allow-empty` 时台账为空返回 0 并标注「未达条件」，供 report-only 冒烟腿使用。

用法：
    python3 scripts/parallel_exit_check.py
    python3 scripts/parallel_exit_check.py --window 2 --json out/parallel-exit.json
    python3 scripts/parallel_exit_check.py --allow-empty     # CI 冒烟腿
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_LEDGER = REPO / "evidence/parallel-runs/index.jsonl"
SCHEMA = "oriera.parallel-run/1"
COURSE_SET = [1000] + list(range(66538, 66549))
COURSE_EPISODES = len(COURSE_SET)


def load(path: Path) -> list[dict]:
    if not path.exists():
        raise SystemExit(f"台账不存在：{path}（先跑 scripts/parallel_run.py）")
    rows = []
    for i, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as exc:
            raise SystemExit(f"{path}:{i} 不是 JSON：{exc}")
        if row.get("schema") != SCHEMA:
            raise SystemExit(f"{path}:{i} schema 是 {row.get('schema')!r}，期望 {SCHEMA!r}")
        rows.append(row)
    return rows


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="SSD-1 DT-5：并行运行台账的退出条件机检")
    ap.add_argument("--ledger", default=str(DEFAULT_LEDGER))
    ap.add_argument("--window", type=int, default=2, help="连续两个迭代 = 2 条")
    ap.add_argument("--json", default="", help="结果落盘路径")
    ap.add_argument("--allow-empty", action="store_true", help="台账为空时算通过（report-only 冒烟腿）")
    args = ap.parse_args(argv)

    rows = load(Path(args.ledger))
    report: dict = {
        "ledger": str(args.ledger),
        "entries_total": len(rows),
        "window": args.window,
        "checks": {},
        "failures": [],
        "verdict": None,
    }
    fails = report["failures"]

    if not rows:
        if args.allow_empty:
            report["verdict"] = "EMPTY（台账尚未有记录，未达条件）"
            print("SKIP: 台账为空（--allow-empty）")
            return finish(report, args.json, 0)
        print("FAIL: 台账为空，无法判定")
        return finish(report, args.json, 2)
    if len(rows) < args.window:
        fails.append(f"台账只有 {len(rows)} 条，少于窗口 {args.window} 条（「连续两个迭代」不成立）")

    win = rows[-args.window:]
    report["window_entries"] = [
        {"date": r.get("date"), "git": (r.get("git") or {}).get("short"),
         "episodes": r.get("episodes"), "flips": (r.get("summary") or {}).get("flips"),
         "losses": (r.get("summary") or {}).get("losses")}
        for r in win
    ]

    # DT-5.1 题面冻结
    seeds0 = win[0].get("seeds")
    same_seeds = all(r.get("seeds") == seeds0 for r in win)
    same_hashes = all(r.get("spec_hash_v1") == win[0].get("spec_hash_v1")
                      and r.get("spec_hash_v2") == win[0].get("spec_hash_v2") for r in win)
    course_ok = True
    if seeds0 and len(seeds0) == COURSE_EPISODES:
        course_ok = sorted(seeds0) == COURSE_SET
    report["checks"]["DT-5.1"] = {"same_seeds": same_seeds, "same_spec_hashes": same_hashes,
                                  "seeds": seeds0, "equals_course_set": course_ok,
                                  "pass": same_seeds and same_hashes and course_ok}
    if not same_seeds:
        fails.append("DT-5.1 题面冻结：窗口内 seeds 不一致（换题了）")
    if not same_hashes:
        fails.append("DT-5.1 题面冻结：窗口内 spec_hash 变了（换判据/换 spec 需重新起窗口）")
    if seeds0 and not course_ok:
        fails.append(f"DT-5.1 题面冻结：{len(seeds0)} 集台账的 seeds 不是冻结课程集")

    # DT-5.2 无新增翻转
    per_flips = [(r.get("summary") or {}).get("flips") or [] for r in win]
    union = sorted({s for f in per_flips for s in f})
    report["checks"]["DT-5.2"] = {"per_entry": per_flips, "union": union, "pass": not union}
    if union:
        fails.append(f"DT-5.2 无新增翻转：翻转集 {union}")

    # DT-5.3 无逐集损失
    per_losses = [(r.get("summary") or {}).get("losses") or [] for r in win]
    lost = sorted({s for f in per_losses for s in f})
    report["checks"]["DT-5.3"] = {"per_entry": per_losses, "union": lost, "pass": not lost}
    if lost:
        fails.append(f"DT-5.3 无逐集损失：v1 成 v2 败的集 {lost}")

    # DT-5.4 at_end 与 once 的差值稳定且可解释
    gaps, symmetric, bounded = [], True, True
    for r in win:
        pn = r.get("paired_noterm") or {}
        a, b = pn.get("at_end_lost_seeds_v1") or [], pn.get("at_end_lost_seeds_v2") or []
        episodes = r.get("episodes") or 0
        limit = max(1, round(0.1 * episodes))
        gaps.append(b)
        if sorted(a) != sorted(b):
            symmetric = False
        if len(b) > limit:
            bounded = False
    stable = len({tuple(sorted(g)) for g in gaps}) <= 1
    report["checks"]["DT-5.4"] = {
        "at_end_lost_v2_per_entry": gaps,
        "same_as_v1": symmetric,
        "within_bound": bounded,
        "stable_across_window": stable,
        "pass": symmetric and bounded and stable,
    }
    if not symmetric:
        fails.append("DT-5.4 差值可解释：at_end 未保持的 seed 在两族间不一致（不是同一份物理）")
    if not bounded:
        fails.append("DT-5.4 差值可解释：at_end 未保持的集数超过 episodes/10 的容差")
    if not stable:
        fails.append(f"DT-5.4 差值稳定：窗口内 at_end 未保持的集在变：{gaps}")

    # DT-5.5 两个不同迭代
    keys = [((r.get("git") or {}).get("commit"), (r.get("date") or "")[:10]) for r in win]
    distinct = len({k[0] for k in keys}) > 1 or len({k[1] for k in keys}) > 1
    report["checks"]["DT-5.5"] = {"distinct_iterations": distinct, "pass": distinct and len(win) >= 2}
    if not distinct:
        fails.append("DT-5.5 两个不同迭代：窗口内是同一个 commit 的同一天多次跑，不算两个迭代")

    ok = not fails
    report["verdict"] = "ALLOW_DISCUSSION（五条全过，可进入切口径评审）" if ok else "BLOCKED"
    print("DT-5 退出条件检查：")
    for k, v in report["checks"].items():
        print(f"  {k}: {'PASS' if v.get('pass') else 'FAIL'}")
    for f in fails:
        print(f"  FAIL → {f}")
    print(f"\n结论：{report['verdict']}")
    return finish(report, args.json, 0 if ok else 1)


def finish(report: dict, json_path: str, code: int) -> int:
    if json_path:
        p = Path(json_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"报告：{p}")
    return code


if __name__ == "__main__":
    sys.exit(main())
