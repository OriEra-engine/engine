#!/usr/bin/env python3
"""pick_place_table.py — 跑 `pick_place@v2` 12 集，直接打印一张人看的表。

不写 JSON、不写台账：这里要回答的是「这套判据在这 12 集上到底发生了什么」——
每集成没成、第几 tick 判成、跑了多少步、没成的话卡在哪一步。

默认跑 `pick_place@v2`（`tabletop-4dof-pick-v2.json`：区判据 + 松爪 + 静止窗）；
`--v1` 加一列 v1 历史对照（瞬时区判据），只作对照，不改任何口径。

表里的「步数」取自**终止口径**（`terminate_on_success=true`，成功即停）；
「首成功 tick」与「静止窗」「失败原因」取自同一批 seed 的**等长轨迹**
（`terminate_on_success=false`，跑满 700 tick）—— 两条轨迹的物理逐 tick 相同，
只是前者在判成那一 tick 就切断。离线打分用 `scripts/recompute_success.py`，
它的静止计数会与 trace 里引擎记录的 `still` 列逐 tick 对齐，对不上会直接报错。

用法：

    python3 scripts/pick_place_table.py              # v2，12 集
    python3 scripts/pick_place_table.py --v1         # 加 v1 历史对照列
    python3 scripts/pick_place_table.py --episodes 2 # 少跑几集（看表长什么样）
    python3 scripts/pick_place_table.py --out out/table-2026-12-11   # 保留采集目录

退出码：0 正常；1 采集/重算失败；2 参数错误。
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import unicodedata
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_BIN = REPO / "target/release/examples/embodied_sim_collect"
SPEC_V1 = REPO / "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json"
SPEC_V2 = REPO / "crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json"
COURSE_SET = [1000] + list(range(66538, 66549))


def sh(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=REPO, text=True, capture_output=True, **kw)


def die(msg: str, code: int = 1) -> None:
    print(f"错误：{msg}", file=sys.stderr)
    sys.exit(code)


def width(s: str) -> int:
    """终端显示宽度（中文按 2 列算），否则表格会歪。"""
    return sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in s)


def pad(s: str, w: int) -> str:
    return s + " " * max(0, w - width(s))


def recompute_python() -> str:
    for c in [
        os.environ.get("ORIERA_PY", ""),
        str(REPO.parent / ".venv-train/bin/python"),
        str(REPO / ".venv/bin/python"),
        sys.executable,
    ]:
        if c and sh([c, "-c", "import numpy"]).returncode == 0:
            return c
    die("找不到能 import numpy 的解释器（离线重算要用）；可用 ORIERA_PY 指定（需能 import numpy）")


def collect(out_dir: Path, episodes: int, seed0: int, spec: Path | None, extra: list[str],
            trace: bool = False) -> dict:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    cmd = [str(DEFAULT_BIN), "--episodes", str(episodes), "--seed0", str(seed0)]
    cmd += ["--spec", str(spec)] if spec else ["--task", "pick_place"]
    cmd += ["--out", str(out_dir), "--gate", "report"]
    if trace:
        cmd += ["--trace", str(out_dir / "trace.jsonl")]
    cmd += extra
    proc = sh(cmd)
    report = out_dir / "eval_report.json"
    if not report.exists():
        die(
            f"采集失败（{out_dir.name}，exit {proc.returncode}）\n"
            f"--- stdout ---\n{proc.stdout[-1500:]}\n--- stderr ---\n{proc.stderr[-1500:]}"
        )
    return json.loads(report.read_text(encoding="utf-8"))


def digest(ep: dict) -> dict:
    """从一份 episode 的行里抽出回答「卡在哪」需要的量。"""
    band = [r for r in ep["rows"] if r["d_obj_goal"] < r["goal_tol"]]
    released = [r for r in band if r["grip"] < ep["release_below"]]
    still_max = max((r["still"] for r in released), default=0)
    return {
        "d_min": min(r["d_obj_goal"] for r in ep["rows"]),
        "in_zone_ticks": len(band),
        "first_in_zone": band[0]["step"] if band else None,
        "first_release": released[0]["step"] if released else None,
        "still_max_after_release": still_max,
    }


def reason(row: dict, ep: dict) -> str:
    """失败原因：按「离成功最远的那一步没过」给一句人话。"""
    if row["v2"]["success"]:
        return "—"
    if not ep or not ep["rows"]:
        return "轨迹缺失"
    r = digest(ep)
    if r["in_zone_ticks"] == 0:
        return f"方块从未进目标区（最近 {r['d_min']:.3f} m > 容差 {ep['goal_tol']:.3f}）"
    if r["first_release"] is None:
        return "已进区但夹爪始终没松"
    if r["still_max_after_release"] < ep["rest_steps"]:
        return f"松爪后没停稳（最长 still {r['still_max_after_release']}/{ep['rest_steps']} tick）"
    return "首成功后又在末 tick 出区"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="pick_place@v2 的 12 集人读表")
    ap.add_argument("--episodes", type=int, default=len(COURSE_SET))
    ap.add_argument("--seed0", type=int, default=COURSE_SET[0])
    ap.add_argument("--v1", action="store_true", help="加 v1 历史对照列")
    ap.add_argument("--out", default="", help="保留采集目录（默认用临时目录并在结束时删掉）")
    ap.add_argument("--bin", default=str(DEFAULT_BIN))
    args = ap.parse_args(argv)

    if not Path(args.bin).exists():
        die(
            f"找不到采集器 {args.bin}；先构建：\n"
            "  cargo build -q --release -p oriera-agent --example embodied_sim_collect "
            "--features rigid3d,cam,spec,urdf"
        )
    keep = Path(args.out) if args.out else None
    work = keep or Path(subprocess.run(["mktemp", "-d"], text=True, capture_output=True).stdout.strip())

    print(f"跑 pick_place@v2（{args.episodes} 集，seed0={args.seed0}）…", file=sys.stderr)
    v2 = collect(work / "v2", args.episodes, args.seed0, SPEC_V2, [])
    v1 = collect(work / "v1", args.episodes, args.seed0, None, []) if args.v1 else None
    print("跑等长轨迹并离线打分（首成功 tick / 静止窗 / 卡点）…", file=sys.stderr)
    paired = collect(
        work / "paired", args.episodes, args.seed0, SPEC_V2,
        ["--set", "task.params.terminate_on_success=false"], trace=True,
    )
    rc_path = work / "paired" / "recompute.json"
    proc = sh([
        recompute_python(), "scripts/recompute_success.py",
        "--trace", str(work / "paired" / "trace.jsonl"), "--json", str(rc_path),
    ])
    if not rc_path.exists():
        die(f"离线重算失败：\n{proc.stdout[-1200:]}\n{proc.stderr[-1200:]}")
    rc = json.loads(rc_path.read_text(encoding="utf-8"))
    if rc["summary"]["ruler_check"]["still_max_mismatch"] != 0:
        die("静止计数尺子与引擎不同刻（still_max_mismatch != 0），表不可信")

    # 逐集：终止口径的 success/steps + 等长轨迹上算出来的首成功 tick
    rows = {}
    for r in v2["runs"]:
        rows.setdefault(r["seed"], {})["v2"] = {"success": bool(r["success"]), "steps": r["steps"]}
    for r in (v1["runs"] if v1 else []):
        rows.setdefault(r["seed"], {})["v1"] = {"success": bool(r["success"]), "steps": r["steps"]}
    for e in rc["per_episode"]:
        slot = rows.setdefault(e["seed"], {})
        slot["first_v2"] = e["v2"]["first_step"]
        slot["first_v1"] = e["v1"]["first_step"]
        slot["rest_window"] = e["v2"].get("rest_window")
        slot["release_tick"] = e["v2"].get("release_first_step")
        slot["at_end_noterm"] = e["v2"].get("at_end")

    # 失败原因用 trace 自己算（recompute 只给判据结论，不给「卡在哪一步」）
    trace = work / "paired" / "trace.jsonl"
    per_seed: dict[int, dict] = {}
    for line in trace.read_text(encoding="utf-8").splitlines():
        d = json.loads(line)
        per_seed.setdefault(d["seed"], {"rows": [], "goal_tol": d["goal_tol"],
                                        "rest_steps": rc["params"]["rest_steps"],
                                        "release_below": rc["params"]["release_below"]})
        if d["step"] >= 0:  # step=-1 是 reset 那一帧，不算 tick
            per_seed[d["seed"]]["rows"].append(d)

    seeds = sorted(rows)
    print()
    title = f"pick_place@v2 · {len(seeds)} 集（seed0={args.seed0}）· release · spec_hash {v2['spec_hash']}"
    print(title)
    print("（「步数」= 成功即停的终止口径；「首成功 tick」与「静止窗」取自同一批 seed 的 700 tick 等长轨迹，物理逐 tick 相同）")
    print()

    cols = [("seed", 7), ("v2 结果", 8), ("首成功 tick", 12), ("步数", 6), ("静止窗", 8)]
    if args.v1:
        cols += [("v1 结果", 8), ("v1 步数", 8)]
    cols += [("失败原因（v2）", 40)]
    print("  ".join(pad(c, w) for c, w in cols))
    print("  ".join("-" * w for _, w in cols))
    ok = 0
    for s in seeds:
        r = rows[s]
        d = per_seed.get(s)
        failure = reason(r, d) if d else "轨迹缺失"
        line = [
            (str(s), 7),
            ("成功" if r["v2"]["success"] else "失败", 8),
            (str(r.get("first_v2") if r.get("first_v2") is not None else "—"), 12),
            (str(r["v2"]["steps"]), 6),
            (str(r.get("rest_window") if r.get("rest_window") is not None else "—"), 8),
        ]
        if args.v1:
            line += [
                ("成功" if r["v1"]["success"] else "失败", 8),
                (str(r["v1"]["steps"]), 8),
            ]
        line += [(failure, 40)]
        print("  ".join(pad(c, w) for c, w in line))
        ok += 1 if r["v2"]["success"] else 0

    held = sum(1 for s in seeds if rows[s].get("at_end_noterm"))
    rate = ok / len(seeds) if seeds else 0.0
    print()
    print(f"汇总：v2 {ok}/{len(seeds)}（{rate:.1%}）；首成功后跑到 700 tick 仍在区内：{held}/{len(seeds)}")
    if args.v1:
        ok1 = sum(1 for s in seeds if rows[s]["v1"]["success"])
        flips = [s for s in seeds if rows[s]["v1"]["success"] != rows[s]["v2"]["success"]]
        print(f"      v1 {ok1}/{len(seeds)}（{ok1 / len(seeds):.1%}）；v1/v2 结局不同的集：{flips or '∅'}")
    print("（对外口径仍用 v1；本表只作技术对照，v2 判据不进对外成功率）")

    if not keep:
        shutil.rmtree(work, ignore_errors=True)
    else:
        print(f"\n采集目录保留在：{work}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
