#!/usr/bin/env python3
"""pick_place_table.py — 一条命令跑 12 集，直接打印一张人看的表（v1 / v2 / v3 并排）。

不写 JSON、不写台账：这里要回答的是「这三套判据在同样的 12 集上到底发生了什么」——
每集成没成、第几 tick 判成、跑了多少步、没成的话卡在哪一步。

三族的判据（`crates/oriera-embodied/src/embodied_env/tasks.rs`）：

- `v1` 瞬时区判据：方块在容差内就算成功，手臂还在不在、夹爪松没松都不问。
- `v2` v1 + 松爪 + 静止窗：`grip < release_below` 且 `still_steps >= rest_steps`。
- `v3` v2 + 撤离：再加 `d_ee_obj >= clear_dist`（默认 0.08 m）——放完还得把手
  拿开。v2 判成那一刻末端离方块只有 ~3 cm，随后回撤把方块扫出区（seed 1000：
  420 tick 判成、末尾 0.213 m 出区）。

表的「步数」取自**终止口径**（`terminate_on_success=true`，判成即停）；
「首成功 tick」「静止窗」「失败原因」取自同一批 seed 的**等长轨迹**
（`terminate_on_success=false`，跑满 700 tick）—— 两条轨迹物理逐 tick 相同，
只是前者在判成那一 tick 就切断。离线打分用 `scripts/recompute_success.py`
（同一份 trace 上三族各打一遍分），它的静止计数会与 trace 里引擎记录的 `still`
列逐 tick 对齐，对不上会直接报错。

用法：

    python3 scripts/pick_place_table.py              # v1/v2/v3 三列，12 集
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
SPECS = REPO / "crates/oriera-embodied/specs/official"
SPEC_V1 = SPECS / "tabletop-4dof-pick.json"
SPEC_V2 = SPECS / "tabletop-4dof-pick-v2.json"
SPEC_V3 = SPECS / "tabletop-4dof-pick-v3.json"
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


def collect(out_dir: Path, episodes: int, seed0: int, spec: Path, extra: list[str],
            trace: bool = False) -> dict:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    cmd = [str(DEFAULT_BIN), "--episodes", str(episodes), "--seed0", str(seed0)]
    cmd += ["--spec", str(spec), "--out", str(out_dir), "--gate", "report"]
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
    """从一集的 trace 行里抽出回答「卡在哪」需要的量。"""
    band = [r for r in ep["rows"] if r["d_obj_goal"] < r["goal_tol"]]
    released = [r for r in band if r["grip"] < ep["release_below"]]
    still_ok = [r for r in released if r["still"] >= ep["rest_steps"]]
    return {
        "d_min": min(r["d_obj_goal"] for r in ep["rows"]),
        "in_zone_ticks": len(band),
        "first_v2": still_ok[0]["step"] if still_ok else None,
        "clear_at_v2": still_ok[0]["d_ee_obj"] if still_ok else None,
        "clear_max_after_v2": (
            max(r["d_ee_obj"] for r in still_ok) if still_ok else None
        ),
        "d_at_end": ep["rows"][-1]["d_obj_goal"],
    }


def reason(v3_ok: bool, ep: dict | None) -> str:
    """失败原因：按「离成功最远的那一步没过」给一句人话（v3 口径）。"""
    if v3_ok:
        return "—"
    if not ep or not ep["rows"]:
        return "轨迹缺失"
    d = digest(ep)
    if d["in_zone_ticks"] == 0:
        return f"方块从未进目标区（最近 {d['d_min']:.3f} m > 容差 {ep['goal_tol']:.3f}）"
    if d["first_v2"] is None:
        return "已进区，但松爪/静止窗没同时满足"
    if d["clear_max_after_v2"] < ep["clear_dist"]:
        return (
            f"v2 判成时手臂没退开（d_ee_obj {d['clear_at_v2']:.3f} < "
            f"{ep['clear_dist']:.3f} m，之后最近 {d['clear_max_after_v2']:.3f}），"
            f"末 tick 出区 {d['d_at_end']:.3f} m"
        )
    return f"撤离够了但末 tick 又出区（{d['d_at_end']:.3f} m）"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="pick_place v1/v2/v3 的 12 集人读表")
    ap.add_argument("--episodes", type=int, default=len(COURSE_SET))
    ap.add_argument("--seed0", type=int, default=COURSE_SET[0])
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

    fams = {}
    for name, spec in (("v1", SPEC_V1), ("v2", SPEC_V2), ("v3", SPEC_V3)):
        print(f"跑 {name} 终止口径（{args.episodes} 集，seed0={args.seed0}）…", file=sys.stderr)
        fams[name] = collect(work / name, args.episodes, args.seed0, spec, [])
    print("跑等长轨迹并离线打分（首成功 tick / 静止窗 / 卡点）…", file=sys.stderr)
    paired = collect(
        work / "paired", args.episodes, args.seed0, SPEC_V3,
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

    rows = {}
    for name in ("v1", "v2", "v3"):
        for r in fams[name]["runs"]:
            rows.setdefault(r["seed"], {})[name] = {
                "success": bool(r["success"]),
                "steps": r["steps"],
            }
    for e in rc["per_episode"]:
        slot = rows.setdefault(e["seed"], {})
        for name in ("v1", "v2", "v3"):
            slot[f"{name}_first"] = e[name]["first_step"]
        slot["rest_window"] = e["v2"].get("rest_window")
        slot["at_end_noterm"] = e["v3"].get("at_end")

    # 失败原因用 trace 自己算（recompute 只给判据结论，不给「卡在哪一步」）
    trace = work / "paired" / "trace.jsonl"
    per_seed: dict[int, dict] = {}
    for line in trace.read_text(encoding="utf-8").splitlines():
        d = json.loads(line)
        per_seed.setdefault(d["seed"], {"rows": [], "goal_tol": d["goal_tol"],
                                        "rest_steps": rc["params"]["rest_steps"],
                                        "release_below": rc["params"]["release_below"],
                                        "clear_dist": rc["params"]["clear_dist"]})
        if d["step"] >= 0:  # step=-1 是 reset 那一帧，不算 tick
            per_seed[d["seed"]]["rows"].append(d)

    seeds = sorted(rows)
    print()
    print(f"pick_place v1/v2/v3 · {len(seeds)} 集（seed0={args.seed0}）· release · "
          f"spec_hash v3 {fams['v3']['spec_hash']}")
    print("（「首成功」= 700 tick 等长轨迹上首次满足该族判据的 tick；"
          "「步数」= v3 终止口径成功即停；三族物理逐 tick 相同）")
    print()

    cols = [("seed", 7), ("v1", 6), ("v2", 6), ("v3", 10),
            ("v1 首", 7), ("v2 首", 7), ("v3 首", 7),
            ("v3 步数", 8), ("静止窗", 8), ("失败原因（v3）", 62)]
    print("  ".join(pad(c, w) for c, w in cols))
    print("  ".join("-" * w for _, w in cols))

    def cell(name: str, s: int) -> str:
        r = rows[s].get(name)
        if not r:
            return "—"
        return "成功" if r["success"] else "失败"

    def tick(s: int, name: str) -> str:
        v = rows[s].get(f"{name}_first")
        return str(v) if v is not None else "—"

    for s in seeds:
        r = rows[s]
        d = per_seed.get(s)
        why = reason(r["v3"]["success"], d) if d else "轨迹缺失"
        line = [
            (str(s), 7),
            (cell("v1", s), 6),
            (cell("v2", s), 6),
            (cell("v3", s), 10),
            (tick(s, "v1"), 7),
            (tick(s, "v2"), 7),
            (tick(s, "v3"), 7),
            (str(r["v3"]["steps"]), 8),
            (str(r.get("rest_window") if r.get("rest_window") is not None else "—"), 8),
            (why, 62),
        ]
        print("  ".join(pad(c, w) for c, w in line))

    print()
    n = len(seeds)
    parts = []
    for name in ("v1", "v2", "v3"):
        k = sum(1 for s in seeds if rows[s][name]["success"])
        parts.append(f"{name} {k}/{n}（{k / n:.1%}）")
    print("汇总（终止口径）：" + " · ".join(parts))
    flips = [s for s in seeds if rows[s]["v2"]["success"] != rows[s]["v3"]["success"]]
    print(f"      v2→v3 结局不同的集：{flips or '∅'}"
          f"（flip_rate {len(flips) / n:.4f}）")
    held = sum(1 for s in seeds if rows[s].get("at_end_noterm"))
    print(f"      700 tick 跑满仍在区内（v3）：{held}/{n}")
    print("（对外口径仍用 v1；本表只作技术对照，v2/v3 判据不进对外成功率）")

    if not keep:
        shutil.rmtree(work, ignore_errors=True)
    else:
        print(f"\n采集目录保留在：{work}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
