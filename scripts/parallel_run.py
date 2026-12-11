#!/usr/bin/env python3
"""parallel_run.py — 固定同一批 seed，一条命令跑完 v1 / v2 两套 spec，追加台账。

为什么要有这个文件：v2 判据要不要切对外口径，答案不能是「感觉更严」，得是**同一批题、
两把尺子**上的逐集读数。而「同一批题」在 v1/v2 之间并不自动成立——退化滤器按判据版本
行为不同的那段历史（见 docs/SUCCESS-OBSERVABILITY.md §9.5、§10.1），会让 v2 在自己的
`--seed0/--episodes` 下悄悄抽到另一批 seed。所以本脚本做三件事：

1. **钉死题面**：一场跑里 v2 的 seed 列表必须与 v1 逐项相同；12 集规模时还必须等于冻结
   课程集 `1000, 66538..66548`。对不上直接 FAIL，不接受「差不多」。
2. **两把尺子同场读**：v1 / v2 各自按自己的判据终止，给出 success_once / success_at_end /
   步数；再跑一份 `terminate_on_success=false` 的等长轨迹，用 `recompute_success.py`
   在同一份物理上打两套分，给出**首成功 tick** 与「多等多少 tick」。
3. **记账**：一行一条 JSON 追加到 `evidence/parallel-runs/index.jsonl`，字段含义见
   同目录 `README.md`；两次以上台账的判读由 `scripts/parallel_exit_check.py` 做。

默认**不跑扰动**（ulp ±1 很慢）：扰动族要用 `--perturb` 显式打开，或单独用
`scripts/measure_flip_rate.py` 跑完把结果并进台账的 `flip_rate` 字段。

用法：

    python3 scripts/parallel_run.py                     # 12 集双口径，追加台账
    python3 scripts/parallel_run.py --episodes 2        # smoke（CI 用，2 集）
    python3 scripts/parallel_run.py --perturb           # 额外跑 ulp ±1，记 flip_rate
    python3 scripts/parallel_run.py --no-perturb        # 显式关掉（默认即关）
    python3 scripts/parallel_run.py --dry-run           # 只打印，不写台账
    python3 scripts/parallel_run.py --ledger /tmp/x.jsonl --no-append

退出码：0 正常；1 题面对不上 / 采集失败；2 参数错误。
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_BIN = REPO / "target/release/examples/embodied_sim_collect"
DEFAULT_SPEC_V1 = REPO / "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json"
DEFAULT_SPEC_V2 = REPO / "crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json"
DEFAULT_LEDGER = REPO / "evidence/parallel-runs/index.jsonl"
SCHEMA = "oriera.parallel-run/1"

# 冻结课程集：course@v1 12 集（1000 + 退化重抽位移带）。见 evidence/course-set-degenerate-filter.json。
COURSE_SET = [1000] + list(range(66538, 66549))
COURSE_EPISODES = len(COURSE_SET)


def sh(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=REPO, text=True, capture_output=True, **kw)


def die(msg: str, code: int = 1) -> None:
    print(f"FAIL: {msg}", file=sys.stderr)
    sys.exit(code)


def first_line(cmd: list[str]) -> str:
    proc = sh(cmd)
    return (proc.stdout or proc.stderr).strip().splitlines()[0] if proc.returncode == 0 else "unknown"


def git_state() -> dict:
    head = sh(["git", "rev-parse", "HEAD"]).stdout.strip()
    short = sh(["git", "rev-parse", "--short=12", "HEAD"]).stdout.strip()
    dirty = bool(sh(["git", "status", "--porcelain"]).stdout.strip())
    return {"commit": head, "short": short, "dirty": dirty}


def toolchain(recompute_py: str = "") -> dict:
    """`python` 是本脚本的解释器，`recompute_python` 是离线重算用的那个（要 numpy）。"""
    return {
        "rustc": first_line(["rustc", "--version"]),
        "cargo": first_line(["cargo", "--version"]),
        "python": f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}",
        "recompute_python": recompute_py,
        "profile": "release",
        "features": "rigid3d,cam,spec,urdf",
    }


def recompute_python() -> str:
    """`recompute_success.py` 依赖 numpy；优先用仓库旁的训练 venv。"""
    cands = [
        os.environ.get("PARALLEL_RUN_PY", ""),
        str(REPO.parent / ".venv-train/bin/python"),
        str(REPO / ".venv/bin/python"),
        sys.executable,
    ]
    for c in cands:
        if not c:
            continue
        if sh([c, "-c", "import numpy"]).returncode == 0:
            return c
    die("找不到能 import numpy 的解释器（recompute_success.py 需要）；可用 PARALLEL_RUN_PY 指定")


def collect(
    bin_path: Path,
    out_dir: Path,
    episodes: int,
    seed0: int,
    spec: Path | None,
    extra: list[str],
    trace: bool = False,
) -> dict:
    if out_dir.exists():
        subprocess.run(["rm", "-rf", str(out_dir)], check=True)
    cmd = [str(bin_path), "--episodes", str(episodes), "--seed0", str(seed0)]
    cmd += ["--spec", str(spec)] if spec else ["--task", "pick_place"]
    cmd += ["--out", str(out_dir), "--gate", "report"]
    if trace:
        cmd += ["--trace", str(out_dir / "trace.jsonl")]
    cmd += extra
    proc = sh(cmd)
    report = out_dir / "eval_report.json"
    if not report.exists():
        die(
            f"采集没产出 eval_report（{out_dir.name}，exit {proc.returncode}）\n"
            f"--- stdout ---\n{proc.stdout[-1500:]}\n--- stderr ---\n{proc.stderr[-1500:]}"
        )
    return json.loads(report.read_text(encoding="utf-8"))


def rows_of(report: dict) -> dict[int, dict]:
    return {r["seed"]: r for r in report["runs"]}


def check_seeds(episodes: int, seed0: int, v1: dict, v2: dict, seeds_arg: str) -> list[int]:
    s1, s2 = sorted(rows_of(v1)), sorted(rows_of(v2))
    if s1 != s2:
        die(
            "题面不一致：v1 与 v2 抽到的 seed 不同 → "
            f"only_v1={sorted(set(s1) - set(s2))} only_v2={sorted(set(s2) - set(s1))}。"
            "两族 MUST 跑同一批 seed（退化滤器按判据版本改过集就会这样）"
        )
    if episodes == COURSE_EPISODES and seed0 == COURSE_SET[0] and s1 != COURSE_SET:
        die(f"12 集规模但 seed 列表不是冻结课程集：{s1} != {COURSE_SET}")
    if seeds_arg:
        want = [int(x) for x in seeds_arg.replace(" ", "").split(",") if x]
        if s1 != sorted(want):
            die(f"--seeds 指定了 {sorted(want)}，实际跑出 {s1}")
    return s1


def perturb_cell(bin_path: Path, work: Path, name: str, episodes: int, seed0: int,
                 spec: Path | None, ulp: str) -> dict:
    rep = collect(bin_path, work / name, episodes, seed0, spec, ["--perturb-ulp", ulp])
    return {r["seed"]: bool(r["success"]) for r in rep["runs"]}


def flip_set(a: dict[int, bool], b: dict[int, bool]) -> list[int]:
    return sorted(s for s in set(a) & set(b) if a[s] != b[s])


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="固定同一批 seed，跑 v1/v2 双口径并追加台账")
    ap.add_argument("--episodes", type=int, default=COURSE_EPISODES)
    ap.add_argument("--seed0", type=int, default=COURSE_SET[0])
    ap.add_argument("--seeds", default="", help="显式 seed 列表（逗号分隔）；给了就按它校验实际结果")
    ap.add_argument("--bin", default=str(DEFAULT_BIN))
    ap.add_argument("--spec-v1", default=str(DEFAULT_SPEC_V1))
    ap.add_argument("--spec-v2", default=str(DEFAULT_SPEC_V2))
    ap.add_argument("--workdir", default="out/parallel-run")
    ap.add_argument("--ledger", default=str(DEFAULT_LEDGER))
    ap.add_argument("--no-append", action="store_true", help="只打印，不追加台账")
    ap.add_argument("--dry-run", action="store_true", help="--no-append 的别名")
    ap.add_argument("--perturb", action="store_true", help="额外跑 reset ±1 ulp，记 flip_rate（慢）")
    ap.add_argument("--no-perturb", action="store_true", help="显式关掉扰动（默认即关）")
    ap.add_argument("--note", default="", help="台账里记一句这次为什么跑")
    args = ap.parse_args(argv)

    if args.perturb and args.no_perturb:
        die("--perturb 与 --no-perturb 不能同时给", 2)
    if args.episodes < 1:
        die("--episodes 必须 ≥ 1", 2)

    bin_path = Path(args.bin)
    if not bin_path.exists():
        die(
            f"找不到采集器 {bin_path}；先跑：\n"
            "  cargo build -q --release -p oriera-agent --example embodied_sim_collect "
            "--features rigid3d,cam,spec,urdf"
        )
    spec_v1, spec_v2 = Path(args.spec_v1), Path(args.spec_v2)
    for p in (spec_v1, spec_v2):
        if not p.exists():
            die(f"spec 不存在：{p}", 2)

    work = Path(args.workdir)
    work.mkdir(parents=True, exist_ok=True)
    print(f"[1/3] v1 终止口径（{args.episodes} 集，seed0={args.seed0}）")
    v1 = collect(bin_path, work / "v1-term", args.episodes, args.seed0, None, [])
    print(f"      v1 {v1['task_id']} {v1['successes']}/{v1['episodes']}（{v1['success_rate']:.1%}）")

    print(f"[2/3] v2 终止口径（同一个 spec 家族，同一个 seed0/episodes）")
    v2 = collect(bin_path, work / "v2-term", args.episodes, args.seed0, spec_v2, [])
    print(f"      v2 {v2['task_id']} {v2['successes']}/{v2['episodes']}（{v2['success_rate']:.1%}）")

    seeds = check_seeds(args.episodes, args.seed0, v1, v2, args.seeds)
    if args.episodes == COURSE_EPISODES:
        print(f"      题面校验：{len(seeds)} 个 seed 与冻结课程集逐项一致")

    print("[3/3] 等长非终止轨迹（同一份物理，两把尺子）")
    paired = collect(
        bin_path, work / "paired", args.episodes, args.seed0, None,
        ["--set", "task.params.terminate_on_success=false"], trace=True,
    )
    rc_path = work / "paired" / "recompute.json"
    py = recompute_python()
    proc = sh([
        py, "scripts/recompute_success.py",
        "--trace", str(work / "paired" / "trace.jsonl"), "--json", str(rc_path),
    ])
    if not rc_path.exists():
        die(f"离线重算失败：\n{proc.stdout[-1200:]}\n{proc.stderr[-1200:]}")
    rc = json.loads(rc_path.read_text(encoding="utf-8"))
    if rc["summary"]["ruler_check"]["still_max_mismatch"] != 0:
        die("静止计数尺子与引擎不同刻度（still_max_mismatch != 0），读数不可用")

    per_noterm = {e["seed"]: e for e in rc["per_episode"]}
    r1, r2 = rows_of(v1), rows_of(v2)
    per_episode = []
    for s in seeds:
        n = per_noterm.get(s, {})
        per_episode.append({
            "seed": s,
            "v1": {
                "success": bool(r1[s]["success"]),
                "steps": r1[s]["steps"],
                "first_success_tick": n.get("v1", {}).get("first_step"),
                "at_end_noterm": n.get("v1", {}).get("at_end"),
            },
            "v2": {
                "success": bool(r2[s]["success"]),
                "steps": r2[s]["steps"],
                "first_success_tick": n.get("v2", {}).get("first_step"),
                "at_end_noterm": n.get("v2", {}).get("at_end"),
                "release_first_tick": n.get("v2", {}).get("release_first_step"),
                "rest_window_ticks": n.get("v2", {}).get("rest_window"),
                "still_at_first": n.get("v2", {}).get("still_at_first"),
                "delay_vs_v1_ticks": n.get("v2", {}).get("delay_vs_v1"),
            },
        })

    v1_ok = {e["seed"]: e["v1"]["success"] for e in per_episode}
    v2_ok = {e["seed"]: e["v2"]["success"] for e in per_episode}
    flips = flip_set(v1_ok, v2_ok)
    losses = sorted(s for s in seeds if v1_ok[s] and not v2_ok[s])
    gains = sorted(s for s in seeds if v2_ok[s] and not v1_ok[s])
    lost_at_end_v1 = sorted(e["seed"] for e in per_episode if e["v1"]["first_success_tick"] is not None
                            and e["v1"]["at_end_noterm"] is False)
    lost_at_end_v2 = sorted(e["seed"] for e in per_episode if e["v2"]["first_success_tick"] is not None
                            and e["v2"]["at_end_noterm"] is False)

    flip_rate = None
    perturbation = None
    if args.perturb:
        print("      + 扰动族（reset ±1 ulp，慢）")
        cells = {}
        for fam, spec in (("v1", None), ("v2", spec_v2)):
            base = {s: (v1_ok if fam == "v1" else v2_ok)[s] for s in seeds}
            for tag, ulp in (("ulp+1", "1,1,1"), ("ulp-1", "-1,-1,-1")):
                got = perturb_cell(bin_path, work, f"{fam}-{tag}", args.episodes, args.seed0, spec, ulp)
                f = flip_set(base, got)
                cells.setdefault(fam, {})[tag] = {
                    "flips": f,
                    "flip_rate": len(f) / len(set(base) & set(got)) if got else None,
                }
                print(f"        {fam} {tag}: 翻 {f or '∅'}")
        all_rates = [c["flip_rate"] for fam in cells.values() for c in fam.values() if c["flip_rate"] is not None]
        flip_rate = max(all_rates) if all_rates else None
        perturbation = cells

    entry = {
        "schema": SCHEMA,
        "date": datetime.now(timezone.utc).astimezone().isoformat(timespec="seconds"),
        "git": git_state(),
        "toolchain": toolchain(py),
        "spec_hash_v1": v1.get("spec_hash"),
        "spec_hash_v2": v2.get("spec_hash"),
        "task_id_v1": v1.get("task_id"),
        "task_id_v2": v2.get("task_id"),
        "episodes": len(seeds),
        "seed0": args.seed0,
        "seeds": seeds,
        "seed_source": "course@v1 冻结集（1000 + 66538..66548）"
        if seeds == COURSE_SET
        else f"非课程集规模（{len(seeds)} 集），v1/v2 逐项相同",
        "terminating": {
            "v1": {
                "successes": v1["successes"],
                "success_rate": v1["success_rate"],
                "successes_once": v1.get("successes_once"),
                "successes_at_end": v1.get("successes_at_end"),
            },
            "v2": {
                "successes": v2["successes"],
                "success_rate": v2["success_rate"],
                "successes_once": v2.get("successes_once"),
                "successes_at_end": v2.get("successes_at_end"),
            },
        },
        "paired_noterm": {
            "spec_hash": rc.get("spec_hash"),
            "terminate_on_success": rc.get("terminate_on_success"),
            "summary": {k: rc["summary"][k] for k in ("v1", "v2", "v1_vs_v2", "degenerate_seeds", "spawn_in_zone_seeds")},
            "at_end_lost_seeds_v1": lost_at_end_v1,
            "at_end_lost_seeds_v2": lost_at_end_v2,
        },
        "per_episode": per_episode,
        "summary": {
            "flips": flips,
            "losses": losses,
            "gains": gains,
            "flip_rate_v1_v2": len(flips) / len(seeds) if seeds else None,
        },
        "flip_rate": flip_rate,
        "perturbation": perturbation,
        "note": args.note,
    }

    print("\n  seed | v1 成/步/首成 | v2 成/步/首成 | 多等")
    for e in per_episode:
        a, b = e["v1"], e["v2"]
        print(
            f"  {e['seed']} | {'成' if a['success'] else '败'}/{a['steps']}/{a['first_success_tick']} "
            f"| {'成' if b['success'] else '败'}/{b['steps']}/{b['first_success_tick']} "
            f"| {b['delay_vs_v1_ticks']}"
        )
    print(
        f"\n  v1 {v1['successes']}/{len(seeds)} · v2 {v2['successes']}/{len(seeds)} · "
        f"翻转 {flips or '∅'} · 逐集损失 {losses or '∅'} · 救回 {gains or '∅'}"
    )
    print(f"  非终止口径 at_end 未保持：v1 {lost_at_end_v1 or '∅'} · v2 {lost_at_end_v2 or '∅'}")
    if flip_rate is not None:
        print(f"  flip_rate_max = {flip_rate:.3f}")

    ledger = Path(args.ledger)
    if args.no_append or args.dry_run:
        print("\n（--no-append/--dry-run：不写台账）")
        return 0
    ledger.parent.mkdir(parents=True, exist_ok=True)
    with ledger.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(entry, ensure_ascii=False) + "\n")
    print(f"\n台账：{ledger}（追加 1 行，共 {sum(1 for _ in ledger.open())} 行）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
