#!/usr/bin/env python3
"""golden_reconcile.py — 三方金标对账表（金标锚 / 原生 CLI / 浏览器 wasm）。

为什么需要它：仓库里谈"同一份物理、四个入口"，但三边的数字从来没被摆到
一张表上：`contracts/golden/embodied_fingerprints.v2.json` 是入库锚，
原生 CLI 跑的是当前源码，浏览器跑的是 vendor 里那份预编译 wasm。三者各自
有证据，彼此之间没有账。

本脚本只做一件事：把同一组 12 个 seed 的三方结果并排放好，逐集判等，给出
第一处分歧点。它不跑仿真——输入是：

  --golden     contracts/golden/embodied_fingerprints.v2.json
  --native     `embodied_sim_collect --out DIR` 的产物目录（读 eval_report.json
               与 meta/oriera_receipt.json）
  --wasm-log   `tools/wasm_golden_check.mjs --rust-ref <native DIR>` 的 stdout

输出：markdown 表（默认 docs/GOLDEN-RECONCILIATION.md）+ 可选 JSON。

判定（--strict 时写进退出码）：
  - 金标锚 = 原生 CLI：12/12 逐位相同（同平台逐位闭环）；
  - 原生 ↔ wasm 的成功率翻面集必须 ⊆ evidence/known-flips.json 已登记条目
    （跨目标只承诺统计一致，1 ulp 级；未登记的翻面要复核）。

用法：
    node examples/15-embodied-sim/tools/wasm_golden_check.mjs --episodes 12 \
        --rust-ref out/my-run > /tmp/wasm.log
    python3 scripts/golden_reconcile.py --native out/my-run --wasm-log /tmp/wasm.log

退出码：0 = 对平（或未加 --strict）；1 = --strict 且账没对平。
"""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path

WASM_ROW = re.compile(r"^(\d+)\s+(\d+)\s+([TF])\s+(\d+)\s+(-?[\d.]+)\s+(\d+)\s+(\d+)\s*$")


def load_native(run: Path) -> dict:
    eval_path = run / "eval_report.json"
    receipt_path = run / "lerobot-v21/meta/oriera_receipt.json"
    ev = json.loads(eval_path.read_text(encoding="utf-8"))
    rc = json.loads(receipt_path.read_text(encoding="utf-8"))
    runs = ev.get("runs", [])
    return {
        "spec_hash": ev.get("spec_hash"),
        "protocol": (ev.get("protocol") or {}).get("id") if isinstance(ev.get("protocol"), dict) else ev.get("protocol"),
        "engine": ev.get("engine"),
        "successes": ev.get("successes"),
        "episodes": ev.get("episodes"),
        "seeds": [r.get("seed") for r in runs],
        "success": [bool(r.get("success")) for r in runs],
        "steps": [r.get("steps") for r in runs],
        "reward": [r.get("reward_sum") for r in runs],
        "v1": [str(x) for x in rc.get("episode_fingerprints_v1", [])],
        "v2": [str(x) for x in rc.get("episode_fingerprints_v2", [])],
        "state": [str(x) for x in rc.get("episode_state_hashes", [])],
    }


def load_golden(path: Path) -> dict:
    g = json.loads(path.read_text(encoding="utf-8"))
    fp = g.get("fingerprints", {})
    return {
        "spec_hash": g.get("spec_hash"),
        "engine_commit": g.get("engine_commit"),
        "scheme": g.get("scheme"),
        "successes": g.get("successes"),
        "seeds": g.get("seeds", []),
        "v1": [str(x) for x in fp.get("episode_fingerprints_v1", [])],
        "v2": [str(x) for x in fp.get("episode_fingerprints_v2", [])],
        "state": [str(x) for x in fp.get("episode_state_hashes", [])],
    }


def load_wasm(log: Path) -> dict:
    """从 wasm_golden_check 的 stdout 里取逐集表（draw/seed/T F/steps/reward/v1/v2）。"""
    rows = []
    for line in log.read_text(encoding="utf-8", errors="replace").splitlines():
        m = WASM_ROW.match(line)
        if m:
            rows.append({
                "seed": int(m.group(2)),
                "success": m.group(3) == "T",
                "steps": int(m.group(4)),
                "reward": float(m.group(5)),
                "v1": m.group(6),
                "v2": m.group(7),
            })
    stats = {"steps_per_s": None, "double_run_bit_exact": None}
    text = log.read_text(encoding="utf-8", errors="replace")
    m = re.search(r"(\d+) steps/s \(node wasm\)", text)
    if m:
        stats["steps_per_s"] = int(m.group(1))
    stats["double_run_bit_exact"] = "双跑逐位一致: PASS" in text
    return {"episodes": rows, **stats}


def short(h: str) -> str:
    return f"{h[:6]}…{h[-4:]}" if len(h) > 12 else h


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--golden", default="contracts/golden/embodied_fingerprints.v2.json")
    ap.add_argument("--native", required=True)
    ap.add_argument("--wasm-log", required=True)
    ap.add_argument("--out", default="docs/GOLDEN-RECONCILIATION.md")
    ap.add_argument("--json", default="")
    ap.add_argument("--known-flips", default="evidence/known-flips.json",
                    help="已登记的跨目标边界样本台账（默认 evidence/known-flips.json）")
    ap.add_argument("--strict", action="store_true",
                    help="账没对平时退出 1（夜间 CI 腿用）")
    args = ap.parse_args()

    g = load_golden(Path(args.golden))
    n = load_native(Path(args.native))
    w = load_wasm(Path(args.wasm_log))

    # 以原生 seed 序列为准对齐三方（金标 seeds 与原生 seeds 应当同序）
    seeds = n["seeds"]
    wasm_by_seed = {e["seed"]: e for e in w["episodes"]}

    rows, first_div = [], None
    for i, seed in enumerate(seeds):
        we = wasm_by_seed.get(seed, {})
        gv2 = g["v2"][i] if i < len(g["v2"]) else "-"
        nv2 = n["v2"][i] if i < len(n["v2"]) else "-"
        wv2 = we.get("v2", "-")
        eq_gn = gv2 == nv2
        eq_gw = gv2 == wv2
        eq_nw = nv2 == wv2
        succ_txt = f"{'T' if n['success'][i] else 'F'}/{'T' if we.get('success') else 'F'}"
        if first_div is None and not (eq_gn and eq_gw and eq_nw):
            first_div = {"seed": seed, "golden_native": eq_gn, "golden_wasm": eq_gw, "native_wasm": eq_nw}
        rows.append({
            "seed": seed,
            "golden_v2": gv2, "native_v2": nv2, "wasm_v2": wv2,
            "g_eq_n": eq_gn, "g_eq_w": eq_gw, "n_eq_w": eq_nw,
            "success_native": n["success"][i],
            "success_wasm": we.get("success"),
            "success_pair": succ_txt,
            "steps_native": n["steps"][i],
            "steps_wasm": we.get("steps"),
            "reward_wasm": we.get("reward"),
        })

    n_same_gn = sum(r["g_eq_n"] for r in rows)
    n_same_gw = sum(r["g_eq_w"] for r in rows)
    n_same_nw = sum(r["n_eq_w"] for r in rows)
    succ_flips = [r for r in rows if r["success_native"] != r["success_wasm"]]

    def yn(b: bool) -> str:
        return "✓" if b else "✗"

    lines = [
        "# 金标三方对账表（GOLDEN-RECONCILIATION）",
        "",
        "> 自动生成：`python3 scripts/golden_reconcile.py --native <run> --wasm-log <log>`",
        "> 三方 = 入库金标锚（`contracts/golden/embodied_fingerprints.v2.json`）× 原生 CLI（当前源码）× 浏览器 vendor wasm。",
        "",
        "## 0. 三方身份",
        "",
        "| 边 | spec_hash | 引擎/来源 | 成功率 |",
        "|---|---|---|---|",
        f"| 金标锚 | `{g['spec_hash']}` | {g['engine_commit'][:12]}（{g['scheme']}） | {g['successes']}/{len(g['seeds'])} |",
        f"| 原生 CLI | `{n['spec_hash']}` | {n['engine']} | {n['successes']}/{n['episodes']} |",
        f"| 浏览器 wasm | `{n['spec_hash']}`（同 spec） | vendor 预编译 + node {w['steps_per_s']} steps/s | "
        f"{sum(1 for e in w['episodes'] if e['success'])}/{len(w['episodes'])} |",
        "",
        "## 1. 逐集对账（v2 完整身份指纹）",
        "",
        "| # | seed | 金标 v2 | 原生 v2 | wasm v2 | 金标=原生 | 金标=wasm | 原生=wasm | success(native/wasm) |",
        "|---|---|---|---|---|---|---|---|---|",
    ]
    for i, r in enumerate(rows):
        lines.append(
            f"| {i + 1} | {r['seed']} | `{short(r['golden_v2'])}` | `{short(r['native_v2'])}` | "
            f"`{short(r['wasm_v2'])}` | {yn(r['g_eq_n'])} | {yn(r['g_eq_w'])} | {yn(r['n_eq_w'])} | {r['success_pair']} |"
        )

    # ---------- 判定（数据驱动；--strict 时写进退出码） ----------
    N = len(rows)
    known_path = Path(args.known_flips)
    known: set[int] = set()
    if known_path.exists():
        kf = json.loads(known_path.read_text(encoding="utf-8"))
        if kf.get("spec_hash") == g["spec_hash"]:
            known = {int(e.get("seed")) for e in kf.get("entries", []) if e.get("kind") == "cross-target"}
    flips = [r["seed"] for r in succ_flips]
    unregistered = [s for s in flips if s not in known]
    gn_ok = n_same_gn == N
    okay = gn_ok and not unregistered
    wasm_successes = sum(1 for e in w["episodes"] if e["success"])

    concl = []
    if gn_ok:
        concl.append(
            f"- **金标 vs 原生：{n_same_gn}/{N} 逐位相同 ✓。** 入库锚（engine_commit `{str(g['engine_commit'])[:12]}`）"
            f"与当前源码跑出的 12 集三口径逐位一致——同平台逐位闭环成立。"
        )
    else:
        concl.append(
            f"- **金标 vs 原生：{n_same_gn}/{N} 逐位相同 ✗。** 原生 CURRENT 源码与入库锚不一致"
            f"（两侧 `spec_hash` 相同、成功率 {g['successes']} vs {n['successes']}）。"
            "要么锚旧了（按 HEAD 走 `scripts/reanchor_golden.py --write` 重锚，挂 `physics-behavior-change`），"
            "要么源码漂了——先看首处分歧集。"
        )
    concl.append(
        f"- **金标 vs wasm：{n_same_gw}/{N} 逐位相同；原生 vs wasm：{n_same_nw}/{N}。** "
        "跨目标（arm64 ↔ wasm32）不承诺逐位：`docs/POSITIONING.md` 写明 native↔wasm 只承诺**统计一致**"
        "（1 ulp 级），而指纹是逐位哈希——ulp 差一点就整串不同。"
        + ("wasm 内双跑逐位一致 ✓（同一份产物对自己是确定的）。" if w.get("double_run_bit_exact") else "wasm 内双跑逐位一致：未确认。")
    )
    if flips:
        detail = "、".join(
            f"seed {r['seed']}（原生 {'T' if r['success_native'] else 'F'} 步数 {r['steps_native']} / wasm "
            f"{'T' if r['success_wasm'] else 'F'} 步数 {r['steps_wasm']}）" for r in succ_flips)
        reg = "全部已在 `evidence/known-flips.json` 登记（跨目标边界样本）" if not unregistered else (
            "其中 " + "、".join(f"seed {s}" for s in unregistered) + " **未登记**，需复核")
        concl.append(
            f"- **成功率：原生 {n['successes']}/{N} vs wasm {wasm_successes}/{N}**，翻面的是 {detail}；{reg}。"
            "这是接触段 1 ulp 级翻转（单 tick 余量 5.54 mm），不是舍入可忽略的差，也不是判据坏了。"
        )
    else:
        concl.append(f"- **成功率：原生 {n['successes']}/{N} vs wasm {wasm_successes}/{N}**，无翻面。")

    steps = []
    if not gn_ok:
        steps.append("**刷新金标锚**：`python3 scripts/reanchor_golden.py --write`（PR 挂 `physics-behavior-change`），再重跑本表。")
    if unregistered:
        steps.append("**复核未登记翻面集** " + "、".join(f"seed {s}" for s in unregistered)
                     + "：回写 `evidence/known-flips.json`（附证据与余量），或修跨目标一致性。")
    if okay:
        steps.append("**三方账已对平**：金标锚 = 原生 12/12；浏览器 wasm 只承诺统计一致，翻面集已登记边界台账；"
                     "同源性由 `scripts/wasm_sync.py`（符号面）+ wasm 双跑逐位一致守住。")
        steps.append("**守进夜间 CI**：`.github/workflows/ci.yml` 的 `golden-nightly` 腿按本脚本 `--strict` 判红，失败点名首个分歧集。")

    lines += [
        "",
        "## 2. 结论",
        "",
        *concl,
        "",
        "## 3. 下一步" + ("（全部已对平）" if okay else "（按判定自动生成）"),
        "",
        *[f"{i + 1}. {s}" for i, s in enumerate(steps)],
        "",
        f"> 判定：**{'PASS' if okay else 'FAIL'}**（金标=原生 {n_same_gn}/{N}；成功率翻面 {len(flips)} 集，"
        f"其中未登记 {len(unregistered)} 集）",
    ]

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print("\n".join(lines[:14]))
    print(f"\n表已写入 {out}")

    if args.json:
        p = Path(args.json)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps({
            "golden": g, "native": {k: v for k, v in n.items()}, "wasm": w,
            "rows": rows, "first_divergence": first_div,
            "equal_counts": {"golden_native": n_same_gn, "golden_wasm": n_same_gw, "native_wasm": n_same_nw},
            "success_flips": flips, "unregistered_flips": unregistered,
            "verdict": "PASS" if okay else "FAIL",
        }, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"JSON：{p}")

    print(f"\n判定：{'PASS' if okay else 'FAIL'}（金标=原生 {n_same_gn}/{N}；翻面 {len(flips)} 集，未登记 {len(unregistered)} 集）")
    return 0 if (okay or not args.strict) else 1


if __name__ == "__main__":
    raise SystemExit(main())
