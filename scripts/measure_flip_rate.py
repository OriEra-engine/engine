#!/usr/bin/env python3
"""measure_flip_rate.py — 同一个 N 集在 k 种扰动下的成功率与 flip_rate。

`flip_rate` = 同一 N 集、同一 spec 下，两个构建/扰动配置之间**结局不同**的集数占比
（SSD-1 §9.2 的定义）。它衡量的是"判据离边界有多近"，不是"谁的物理对"——
所以在报告里必须和样本量一起出现。

三种"扰动"在本工具里的含义：

| 族 | 怎么产生 | 为什么它能翻面 |
| --- | --- | --- |
| `ulp` | `--perturb-ulp ix,iy,iz`：reset 时对 `props[0]` 初始摆放按 IEEE-754 位模式 ±k ulp | 1 ulp 的初始差在接触事件上被放大（`DETERMINISM.md` 66546） |
| `target`（跨目标） | `--wasm-glue DIR`：对参照格的每个 seed 跑一次 `dump_episode_trace.mjs`；或把已有报告当 `--cell name=report.json` 喂进来 | 不同目标 = 不同浮点求值顺序（`nalgebra` gemm 分块 vs 标量） |
| `build`（en-d） | 另一份二进制（`--run name:BIN`），例如临时开 `rapier3d/enhanced-determinism` 重编的那份 | 同一份代码、不同浮点求值路径 |

用法（默认三格：identity / ulp+1 / ulp−1）：

    python3 scripts/measure_flip_rate.py --out evidence/flip-rate-pick-place.json

接跨目标格（已有报告时，不重跑 wasm）：

    python3 scripts/measure_flip_rate.py --cell wasm=out/wasm/eval_report.json

显式指定扰动与二进制：

    python3 scripts/measure_flip_rate.py \\
        --perturb identity=0,0,0 --perturb ulp+x=1,0,0 \\
        --run end:/path/to/en-d-bin --out /tmp/fr.json
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

SCHEMA = "oriera.flip-rate/1"
DEFAULT_BIN = "target/release/examples/embodied_sim_collect"
DEFAULT_TASK = "pick_place"
DEFAULT_EPISODES = 12
DEFAULT_SEED0 = 1000
# 判定 `flip_rate` 的警戒线：SSD-1 G-04 写死「劣于 1/12 即红」，本轮 report-only。
ALERT_FLIP_RATE = 1 / 12


def run_cell(
    bin_path: Path,
    task: str,
    episodes: int,
    seed0: int,
    ulp: tuple[int, int, int],
    out_dir: Path,
    extra: list[str],
) -> dict:
    """跑一格，读回它的 eval_report。"""
    if out_dir.exists():
        subprocess.run(["rm", "-rf", str(out_dir)], check=True)
    cmd = [
        str(bin_path),
        "--task",
        task,
        "--episodes",
        str(episodes),
        "--seed0",
        str(seed0),
        "--out",
        str(out_dir),
        "--gate",
        "report",
        "--perturb-ulp",
        ",".join(str(v) for v in ulp),
        *extra,
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True)
    report_path = out_dir / "eval_report.json"
    if not report_path.exists():
        raise SystemExit(
            f"格 {out_dir.name} 没跑出 eval_report（exit {proc.returncode}）\n"
            f"--- stdout ---\n{proc.stdout[-2000:]}\n--- stderr ---\n{proc.stderr[-2000:]}"
        )
    return json.loads(report_path.read_text(encoding="utf-8"))


def cell_from_report(name: str, report: dict, source: str, ulp=None) -> dict:
    runs = report.get("runs", [])
    return {
        "name": name,
        "source": source,
        "perturb_ulp": list(ulp) if ulp else None,
        "spec_hash": report.get("spec_hash"),
        "episodes": len(runs),
        "successes": sum(1 for r in runs if r["success"]),
        "success_rate": report.get("success_rate"),
        "success_once_rate": report.get("success_once_rate"),
        "success_at_end_rate": report.get("success_at_end_rate"),
        "per_episode": [
            {
                "seed": r["seed"],
                "success": r["success"],
                "steps": r["steps"],
                "reward_sum": r["reward_sum"],
            }
            for r in runs
        ],
    }


def compare(a: dict, b: dict) -> dict:
    """两格的逐集对照：只比两边都有的 seed（跨目标格可能少集）。"""
    sa = {e["seed"]: e for e in a["per_episode"]}
    sb = {e["seed"]: e for e in b["per_episode"]}
    shared = sorted(set(sa) & set(sb))
    flips = [s for s in shared if sa[s]["success"] != sb[s]["success"]]
    return {
        "a": a["name"],
        "b": b["name"],
        "shared_episodes": len(shared),
        "only_in_a": sorted(set(sa) - set(sb)),
        "only_in_b": sorted(set(sb) - set(sa)),
        "flips": flips,
        "flip_rate": (len(flips) / len(shared)) if shared else None,
        "agreement": ((len(shared) - len(flips)) / len(shared)) if shared else None,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="N 集 × k 扰动的成功率与 flip_rate")
    ap.add_argument("--out", help="结果 JSON 的落点")
    ap.add_argument("--task", default=DEFAULT_TASK)
    ap.add_argument("--episodes", type=int, default=DEFAULT_EPISODES)
    ap.add_argument("--seed0", type=int, default=DEFAULT_SEED0)
    ap.add_argument("--bin", default=DEFAULT_BIN, help="native 采集器二进制（默认 release）")
    ap.add_argument(
        "--perturb",
        action="append",
        metavar="NAME=IX,IY,IZ",
        help="要跑的扰动格（可重复）；缺省 identity / ulp+1 / ulp-1",
    )
    ap.add_argument(
        "--run",
        action="append",
        metavar="NAME[:BIN]",
        help="另一份二进制的同一组扰动（en-d 构建用；不给 BIN 用 --bin）",
    )
    ap.add_argument(
        "--cell",
        action="append",
        metavar="NAME=REPORT.json",
        help="把已有 eval_report 当一格（跨目标/历史对照，不重跑）",
    )
    ap.add_argument(
        "--collect-arg",
        action="append",
        metavar="ARG",
        help="透传给采集器的额外参数（如 --spec FILE / --set k=v），可重复",
    )
    ap.add_argument(
        "--wasm-spec",
        help="wasm 侧的 spec 文件（缺省 = wasm 工具内置的默认 spec）",
    )
    ap.add_argument(
        "--wasm-glue",
        metavar="DIR",
        help="wasm glue 目录：对参照格的每个 seed 跑一次 node 导出，作为跨目标格",
    )
    ap.add_argument(
        "--wasm-tool",
        default="examples/15-embodied-sim/tools/dump_episode_trace.mjs",
        help="wasm 逐集导出脚本",
    )
    ap.add_argument("--reference", default="identity", help="算 flip_rate 的参照格")
    ap.add_argument("--workdir", default="out/flip-rate")
    ap.add_argument("--keep", action="store_true", help="保留各格的采集目录")
    args = ap.parse_args(argv)

    bin_path = Path(args.bin)
    if not bin_path.exists():
        raise SystemExit(
            f"找不到采集器 {bin_path}——先 `cargo build --release -p oriera-agent "
            f"--example embodied_sim_collect --features rigid3d,cam,spec,urdf`"
        )

    perturb_specs: list[tuple[str, tuple[int, int, int]]] = []
    for spec in args.perturb or ["identity=0,0,0", "ulp+1=1,1,1", "ulp-1=-1,-1,-1"]:
        name, _, vec = spec.partition("=")
        parts = [int(v) for v in vec.split(",")]
        if len(parts) != 3:
            raise SystemExit(f"扰动要三个整数：{spec}")
        perturb_specs.append((name.strip(), (parts[0], parts[1], parts[2])))

    work = Path(args.workdir)
    cells: list[dict] = []
    variants: list[tuple[str, Path]] = [("native", bin_path)] + [
        (r.partition(":")[0], Path(r.partition(":")[2]) if ":" in r else bin_path)
        for r in (args.run or [])
    ]
    for vname, vbin in variants:
        for pname, ulp in perturb_specs:
            name = pname if vname == "native" else f"{vname}/{pname}"
            out_dir = work / vname / pname
            out_dir.parent.mkdir(parents=True, exist_ok=True)
            report = run_cell(
                vbin,
                args.task,
                args.episodes,
                args.seed0,
                ulp,
                out_dir,
                list(args.collect_arg or []),
            )
            cell = cell_from_report(name, report, f"{vbin} --perturb-ulp {ulp}", ulp)
            cell["binary"] = str(vbin)
            cells.append(cell)
            print(
                f"  ✓ {name}: 成功率 {cell['success_rate']:.1%}"
                f"（{cell['successes']}/{cell['episodes']}）"
            )
            if not args.keep and out_dir.exists():
                subprocess.run(["rm", "-rf", str(out_dir)], check=True)

    if args.wasm_glue:
        ref_cell = next((c for c in cells if c["name"] == args.reference), None)
        if ref_cell is None:
            raise SystemExit(f"--wasm-glue 要先有参照格 {args.reference}")
        tool = Path(args.wasm_tool)
        if not tool.exists():
            raise SystemExit(f"--wasm-tool 不存在：{tool}")
        runs = []
        wasm_dir = work / "wasm"
        wasm_dir.mkdir(parents=True, exist_ok=True)
        for ep in ref_cell["per_episode"]:
            seed = ep["seed"]
            out = wasm_dir / f"{seed}.jsonl"
            proc = subprocess.run(
                [
                    "node",
                    str(tool),
                    "--glue",
                    args.wasm_glue,
                    *(["--spec", args.wasm_spec] if args.wasm_spec else []),
                    "--seed",
                    str(seed),
                    "--out",
                    str(out),
                ],
                capture_output=True,
                text=True,
            )
            # 摘要行进 stderr（sink 行进 stdout），两边都扫。
            summary_text = f"{proc.stdout}\n{proc.stderr}"
            line = next(
                (l for l in summary_text.splitlines() if l.startswith("# seed=")), ""
            )
            if "success=" not in line:
                raise SystemExit(f"wasm seed {seed} 没给出结局：{proc.stdout[-800:]}{proc.stderr[-800:]}")
            fields = dict(
                kv.split("=", 1) for kv in line.lstrip("# ").split() if "=" in kv
            )
            runs.append(
                {
                    "seed": seed,
                    "success": fields["success"] == "true",
                    "steps": int(fields["steps"]),
                    "reward_sum": float(fields["reward_sum"]),
                }
            )
        cell = {
            "name": "wasm",
            "source": f"node {tool} --glue {args.wasm_glue}",
            "perturb_ulp": None,
            "spec_hash": None,
            "episodes": len(runs),
            "successes": sum(1 for r in runs if r["success"]),
            "success_rate": (sum(1 for r in runs if r["success"]) / len(runs)) if runs else None,
            "success_once_rate": None,
            "success_at_end_rate": None,
            "per_episode": runs,
        }
        cells.append(cell)
        print(f"  ✓ wasm: 成功率 {cell['success_rate']:.1%}（{cell['successes']}/{cell['episodes']}）")

    for spec in args.cell or []:
        name, _, path = spec.partition("=")
        p = Path(path)
        if not p.exists():
            raise SystemExit(f"--cell {name}：报告不存在 {p}")
        cells.append(
            cell_from_report(name.strip(), json.loads(p.read_text(encoding="utf-8")), str(p))
        )
        print(f"  ✓ {name.strip()}: 读回 {p}")

    ref = next((c for c in cells if c["name"] == args.reference), None)
    if ref is None:
        raise SystemExit(f"参照格 {args.reference} 不在结果里：{[c['name'] for c in cells]}")

    pairs = [compare(ref, c) for c in cells if c is not ref]
    worst = max(
        (p["flip_rate"] for p in pairs if p["flip_rate"] is not None), default=0.0
    )
    payload = {
        "schema": SCHEMA,
        "task": args.task,
        "episodes": args.episodes,
        "seed0": args.seed0,
        "reference": args.reference,
        "alert_flip_rate": ALERT_FLIP_RATE,
        "spec_hashes": sorted({c.get("spec_hash") for c in cells if c.get("spec_hash")}),
        "cells": cells,
        "pairwise": pairs,
        "flip_rate_max": worst,
        "over_alert": worst > ALERT_FLIP_RATE,
        "note": (
            "flip_rate 只描述『判据离边界多近』，不描述物理对错；"
            "跨目标格只比两边都有的 seed。SSD-1 G-04 的硬阈值 = 1/12，本轮 report-only。"
        ),
    }
    text = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    if args.out:
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text, encoding="utf-8")
        print(f"  ✓ {out}")
        print(
            f"  · flip_rate_max = {worst:.3f}"
            f"{'（越过 1/12 警戒线，report-only 不拦）' if payload['over_alert'] else '（在 1/12 以内）'}"
        )
    else:
        print(text)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
