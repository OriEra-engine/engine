#!/usr/bin/env python3
"""P2-⑪ PD 参数辨识跨平台对照（report-only）—— macOS arm64 落库 vs Linux x86_64 CI。

用法：
    python3 scripts/compare_pd_platforms.py \
        evidence/pd-identify.json out/pd-identify-linux.json \
        --baseline-label "macOS arm64（落库）" \
        --other-label "Linux x86_64（CI）" \
        --out out/pd-platform-compare.json

背景（TRAINING-PLAN §7.4 / P2-⑩ 边界）：j0 判据在 mass±10% 上分离约 ±5.7%，
在 dt±5% 上只有约 ±1.7%；因此跨平台 f32 浮点差可能吞掉 dt 档信号。本脚本对齐
两份 `oriera.pd_identify/2` 证据的：
  1) 源码头 `source_tree_sha256` 是否一致（确保比较的是同一份源码）；
  2) spec_hash 是否同为金标 `c90869dcf6a04875`；
  3) 另一平台自身判据 verdict 是否 pass；
  4) j0 a 的相对差（< 2%）与 j0 比值差（< 0.5 个百分点，绝对值）。
对照判据 `pd_platform_parity@v1` 仅用于验证 PD 诊断读数的跨平台稳定性，
不设硬闸、不进 success 谓词、不改任何执行路径；只依赖 Python 标准库。
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

SCHEMA_OUT = "oriera.pd_platform_compare/1"
SCHEMA_IN = "oriera.pd_identify/2"
GOLD_SPEC_HASH = "c90869dcf6a04875"
THRESHOLDS = {
    "source_tree_sha256": "equal",
    "spec_hash": GOLD_SPEC_HASH,
    "other_criterion_verdict": "pass",
    "max_j0_a_rel_diff_pct": 2.0,
    "max_j0_ratio_delta_pp": 0.5,
}


def _rel_pct(a: float, b: float) -> float:
    """|b - a| / |a| * 100"""
    if a == 0.0:
        return 0.0 if b == 0.0 else float("inf")
    return abs(b - a) / abs(a) * 100.0


def _engine_meta(ev: dict) -> dict:
    e = ev.get("engine", {})
    return {
        "version": e.get("version"),
        "commit": e.get("commit"),
        "dirty": e.get("dirty"),
        "source_tree_sha256": e.get("source_tree_sha256"),
    }


def compare(base: dict, other: dict, base_label: str, other_label: str) -> dict:
    errs: list[str] = []
    for role, ev in (("baseline", base), ("other", other)):
        if ev.get("schema") != SCHEMA_IN:
            errs.append(f"{role} schema={ev.get('schema')} != {SCHEMA_IN}")
        if ev.get("protocol", {}).get("spec_hash") != GOLD_SPEC_HASH:
            errs.append(f"{role} spec_hash != {GOLD_SPEC_HASH}")

    base_sha = base.get("engine", {}).get("source_tree_sha256")
    other_sha = other.get("engine", {}).get("source_tree_sha256")
    source_equal = bool(base_sha and base_sha == other_sha)
    spec_equal = base.get("protocol", {}).get("spec_hash") == other.get(
        "protocol", {}
    ).get("spec_hash") == GOLD_SPEC_HASH
    other_verdict = other.get("criterion", {}).get("verdict")
    base_verdict = base.get("criterion", {}).get("verdict")

    rows: dict = {}
    max_a_rel = 0.0
    max_ratio_delta_pp = 0.0
    worst_cfg = ""
    base_cfgs = base.get("configs", {})
    other_cfgs = other.get("configs", {})
    for name in sorted(set(base_cfgs) | set(other_cfgs)):
        bc = base_cfgs.get(name)
        oc = other_cfgs.get(name)
        if bc is None or oc is None:
            errs.append(f"config {name} missing in one platform")
            continue
        bj = bc["joints"][0]
        oj = oc["joints"][0]
        br = bc.get("ratio_a_vs_normal", [1.0])[0]
        or_ = oc.get("ratio_a_vs_normal", [1.0])[0]
        a_rel = _rel_pct(bj["a"], oj["a"])
        delta_pp = (or_ - br) * 100.0
        if abs(delta_pp) > max_ratio_delta_pp:
            max_ratio_delta_pp = abs(delta_pp)
            worst_cfg = name
        max_a_rel = max(max_a_rel, a_rel)
        rows[name] = {
            "j0_a_base": bj["a"],
            "j0_a_other": oj["a"],
            "j0_a_rel_diff_pct": round(a_rel, 6),
            "j0_b_base": bj["b"],
            "j0_b_other": oj["b"],
            "j0_r2_base": bj["r2"],
            "j0_r2_other": oj["r2"],
            "ratio_base": br,
            "ratio_other": or_,
            "ratio_delta_pp": round(delta_pp, 6),
        }

    checks: list[dict] = []

    def add(cid: str, observed, expect: str, ok: bool) -> None:
        checks.append(
            {"id": cid, "observed": observed, "expect": expect, "pass": bool(ok)}
        )

    add(
        "source_tree_sha256_equal",
        {"base": base_sha, "other": other_sha},
        "equal",
        source_equal,
    )
    add("spec_hash_equal", base.get("protocol", {}).get("spec_hash"), GOLD_SPEC_HASH, spec_equal)
    add("baseline_criterion_verdict", base_verdict, "pass", base_verdict == "pass")
    add("other_criterion_verdict", other_verdict, "pass", other_verdict == "pass")
    add(
        "j0_a_rel_diff_max_pct",
        round(max_a_rel, 6),
        f"<= {THRESHOLDS['max_j0_a_rel_diff_pct']}",
        max_a_rel <= THRESHOLDS["max_j0_a_rel_diff_pct"],
    )
    add(
        "j0_ratio_delta_max_pp",
        round(max_ratio_delta_pp, 6),
        f"<= {THRESHOLDS['max_j0_ratio_delta_pp']}",
        max_ratio_delta_pp <= THRESHOLDS["max_j0_ratio_delta_pp"],
    )

    verdict = "pass" if all(c["pass"] for c in checks) and not errs else "fail"
    return {
        "schema": SCHEMA_OUT,
        "criterion": {
            "id": "pd_platform_parity@v1",
            "report_only": True,
            "target": "j0 a=kp/I_eff 与相对标称比值在两平台的差异",
            "thresholds": THRESHOLDS,
            "checks": checks,
            "verdict": verdict,
            "observed": {
                "max_j0_a_rel_diff_pct": round(max_a_rel, 6),
                "max_j0_ratio_delta_pp": round(max_ratio_delta_pp, 6),
                "worst_config_for_ratio_delta": worst_cfg,
                "base_criterion_verdict": base_verdict,
                "other_criterion_verdict": other_verdict,
            },
        },
        "baseline": {
            "label": base_label,
            "engine": _engine_meta(base),
            "platform_note": "macOS arm64 落库（evidence/pd-identify.json）",
        },
        "other": {
            "label": other_label,
            "engine": _engine_meta(other),
            "platform_note": "Linux x86_64 CI（out/pd-identify-linux.json）",
        },
        "source_tree_sha256_equal": source_equal,
        "spec_hash_equal": spec_equal,
        "configs": rows,
        "errors": errs,
        "note": (
            "report-only：只验证 PD 辨识读数的跨平台稳定性，不设硬闸、不进 success、"
            "不改执行路径；阈值 2% / 0.5pp 按 dt±5% 分离度 ~1.7% 的噪声预算预先给定。"
        ),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="P2-⑪ PD 辨识跨平台对照（report-only）")
    ap.add_argument("baseline", help="基线证据 JSON（macOS arm64 落库）")
    ap.add_argument("other", help="另一平台证据 JSON（Linux x86_64 CI）")
    ap.add_argument("--baseline-label", default="baseline")
    ap.add_argument("--other-label", default="other")
    ap.add_argument("--out", default="out/pd-platform-compare.json")
    args = ap.parse_args()

    base = json.loads(Path(args.baseline).read_text(encoding="utf-8"))
    other = json.loads(Path(args.other).read_text(encoding="utf-8"))
    res = compare(base, other, args.baseline_label, args.other_label)

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(res, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    c = res["criterion"]
    o = c["observed"]
    print(f"PD 跨平台对照（{res['baseline']['label']} vs {res['other']['label']}）")
    print(
        f"  source_tree_sha256 equal={res['source_tree_sha256_equal']} · "
        f"spec_hash equal={res['spec_hash_equal']} · 判据 {c['verdict']}"
    )
    print(
        f"  max j0 a rel diff = {o['max_j0_a_rel_diff_pct']:.4f}% · "
        f"max ratio delta = {o['max_j0_ratio_delta_pp']:.4f}pp"
        f"（{o['worst_config_for_ratio_delta']}）· "
        f"other criterion = {o['other_criterion_verdict']}"
    )
    for name, r in res["configs"].items():
        print(
            f"  {name:9s} a {r['j0_a_base']:8.3f} vs {r['j0_a_other']:8.3f} "
            f"({r['j0_a_rel_diff_pct']:.4f}%) · ratio {r['ratio_base']:.4f} vs "
            f"{r['ratio_other']:.4f} ({r['ratio_delta_pp']:+.4f}pp)"
        )
    for ch in c["checks"]:
        print(f"  {'PASS' if ch['pass'] else 'FAIL'} {ch['id']}: {ch['observed']}（{ch['expect']}）")
    for e in res["errors"]:
        print("  ERROR:", e)
    print(f"  → {out}")
    return 0 if c["verdict"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())