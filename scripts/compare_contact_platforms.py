#!/usr/bin/env python3
"""P2-⑬ 接触轴 PD 辨识跨平台对照（report-only）—— Linux x86_64 落库 vs macOS arm64。

用法：
    python3 scripts/compare_contact_platforms.py \
        evidence/contact-identify.json evidence/contact-identify-mac.json \
        --baseline-label "Linux x86_64（落库）" \
        --other-label "macOS arm64（本机）" \
        --out evidence/contact-platform-compare.json

背景（TRAINING-PLAN §7.5 / P2-⑫ 边界）：接触轴 j0 判据在单平台两带（main seed0 1000 /
holdout seed0 2000）已 12/12 pass，但接触轨道含接触求解，跨平台 f32 浮点与积分顺序
差异可能大于自由空间开环（P2-⑪ 的 2.2e-05%）。本脚本对齐两份
`oriera.contact_pd_identify/1` 证据的：
  1) 源码头 `source_tree_sha256` 与脚本头 `script_tree_sha256` 是否一致；
  2) spec_hash 是否同为金标 `c90869dcf6a04875`，协议参数（period 12 / amp 0.12 /
     skip 335 / 独立采集器路径）是否一致；
  3) 两平台各自 `j0_pd_contact_separation@v1` 判据是否 12/12 pass 且排序成立；
  4) main + holdout 共 8 个 配置档的 j0 a 相对差（≤5%）与 j0 比值差（≤2.5pp）。
对照判据 `contact_pd_platform_parity@v1` 仅验证接触轴诊断读数的跨平台稳定性，
不设硬闸、不进 success 谓词、不改任何执行路径；只依赖 Python 标准库。
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

SCHEMA_OUT = "oriera.contact_platform_compare/1"
SCHEMA_IN = "oriera.contact_pd_identify/1"
CRITERION_IN = "j0_pd_contact_separation@v1"
GOLD_SPEC_HASH = "c90869dcf6a04875"
COLLECTOR = "crates/oriera-agent/examples/embodied_contact_collect.rs"
CONFIGS = ("normal", "dens200", "fricn030", "fricp030")
SPLITS = (("main", 1000), ("holdout", 2000))
THRESHOLDS = {
    "source_tree_sha256": "equal",
    "script_tree_sha256": "equal",
    "spec_hash": GOLD_SPEC_HASH,
    "protocol_params": {
        "episodes": 12,
        "seed0": {"main": 1000, "holdout": 2000},
        "period_ticks": 12,
        "amp_rad": 0.12,
        "hold_start_skip_ticks": 335,
        "collector": COLLECTOR,
    },
    "baseline_criterion_verdict": "pass",
    "other_criterion_verdict": "pass",
    "max_j0_a_rel_diff_pct": 5.0,
    "max_j0_ratio_delta_pp": 2.5,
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
        "platform": e.get("platform"),
        "source_tree_sha256": e.get("source_tree_sha256"),
        "script_tree_sha256": e.get("script_tree_sha256"),
    }


def _protocol_params(ev: dict) -> dict:
    proto = ev.get("protocol", {})
    exc = proto.get("excitation", {})
    return {
        "episodes": proto.get("episodes"),
        "seed0": proto.get("seed0"),
        "period_ticks": exc.get("period_ticks"),
        "amp_rad": exc.get("amp_rad"),
        "hold_start_skip_ticks": exc.get("hold_start_skip_ticks"),
        "collector": exc.get("collector"),
    }


def _ordering(ev: dict) -> dict:
    out: dict = {}
    for split, _ in SPLITS:
        cfgs = ev.get("splits", {}).get(split, {}).get("configs", {})
        try:
            n = cfgs["normal"]["joints"][0]["a"]
            r = {k: cfgs[k]["joints"][0]["a"] / n for k in CONFIGS if k != "normal"}
            out[split] = {
                "ratios": {k: round(v, 6) for k, v in r.items()},
                "holds": bool(r["fricn030"] > 1.0 > r["fricp030"] > r["dens200"]),
            }
        except (KeyError, IndexError, ZeroDivisionError, TypeError):
            out[split] = {"ratios": {}, "holds": False}
    return out


def compare(base: dict, other: dict, base_label: str, other_label: str) -> dict:
    errs: list[str] = []
    for role, ev in (("baseline", base), ("other", other)):
        if ev.get("schema") != SCHEMA_IN:
            errs.append(f"{role} schema={ev.get('schema')} != {SCHEMA_IN}")
        if ev.get("criterion", {}).get("id") != CRITERION_IN:
            errs.append(f"{role} criterion.id != {CRITERION_IN}")
        if ev.get("protocol", {}).get("spec_hash") != GOLD_SPEC_HASH:
            errs.append(f"{role} spec_hash != {GOLD_SPEC_HASH}")

    be, oe = base.get("engine", {}), other.get("engine", {})
    source_equal = bool(
        be.get("source_tree_sha256") and be.get("source_tree_sha256") == oe.get("source_tree_sha256")
    )
    script_equal = bool(
        be.get("script_tree_sha256") and be.get("script_tree_sha256") == oe.get("script_tree_sha256")
    )
    spec_equal = (
        base.get("protocol", {}).get("spec_hash")
        == other.get("protocol", {}).get("spec_hash")
        == GOLD_SPEC_HASH
    )
    b_params, o_params = _protocol_params(base), _protocol_params(other)
    params_equal = b_params == o_params == THRESHOLDS["protocol_params"]
    base_verdict = base.get("criterion", {}).get("verdict")
    other_verdict = other.get("criterion", {}).get("verdict")
    b_ord, o_ord = _ordering(base), _ordering(other)
    ordering_both = all(b_ord[s]["holds"] and o_ord[s]["holds"] for s, _ in SPLITS)

    rows: dict = {}
    max_a_rel = 0.0
    max_ratio_delta_pp = 0.0
    worst_a_cfg = ""
    worst_ratio_cfg = ""
    for split, _seed0 in SPLITS:
        bcfgs = base.get("splits", {}).get(split, {}).get("configs", {})
        ocfgs = other.get("splits", {}).get(split, {}).get("configs", {})
        srows: dict = {}
        for name in CONFIGS:
            bc, oc = bcfgs.get(name), ocfgs.get(name)
            if bc is None or oc is None:
                errs.append(f"split {split} config {name} missing in one platform")
                continue
            bj, oj = bc["joints"][0], oc["joints"][0]
            bn = bcfgs.get("normal", {}).get("joints", [{}])[0].get("a")
            on = ocfgs.get("normal", {}).get("joints", [{}])[0].get("a")
            try:
                br = 1.0 if name == "normal" else bj["a"] / bn
                or_ = 1.0 if name == "normal" else oj["a"] / on
            except (ZeroDivisionError, TypeError):
                br, or_ = 1.0, 1.0
                errs.append(f"split {split} config {name} missing normal a")
            a_rel = _rel_pct(bj["a"], oj["a"])
            delta_pp = (or_ - br) * 100.0
            tag = f"{split}/{name}"
            if a_rel > max_a_rel:
                max_a_rel = a_rel
                worst_a_cfg = tag
            if abs(delta_pp) > max_ratio_delta_pp:
                max_ratio_delta_pp = abs(delta_pp)
                worst_ratio_cfg = tag
            srows[name] = {
                "j0_a_base": bj["a"],
                "j0_a_other": oj["a"],
                "j0_a_rel_diff_pct": round(a_rel, 6),
                "j0_b_base": bj["b"],
                "j0_b_other": oj["b"],
                "j0_r2_base": bj["r2"],
                "j0_r2_other": oj["r2"],
                "ratio_base": round(br, 8),
                "ratio_other": round(or_, 8),
                "ratio_delta_pp": round(delta_pp, 6),
                "holding_transitions_base": bc.get("holding_transitions"),
                "holding_transitions_other": oc.get("holding_transitions"),
            }
        rows[split] = srows

    checks: list[dict] = []

    def add(cid: str, observed, expect: str, ok: bool) -> None:
        checks.append({"id": cid, "observed": observed, "expect": expect, "pass": bool(ok)})

    add(
        "source_tree_sha256_equal",
        {"base": be.get("source_tree_sha256"), "other": oe.get("source_tree_sha256")},
        "equal",
        source_equal,
    )
    add(
        "script_tree_sha256_equal",
        {"base": be.get("script_tree_sha256"), "other": oe.get("script_tree_sha256")},
        "equal",
        script_equal,
    )
    add("spec_hash_equal", base.get("protocol", {}).get("spec_hash"), GOLD_SPEC_HASH, spec_equal)
    add(
        "protocol_params_equal",
        {"base": b_params, "other": o_params},
        "equal 且等于预注册协议（12 集 / main 1000 / holdout 2000 / period 12 / amp 0.12 / skip 335 / 独立采集器）",
        params_equal,
    )
    add("baseline_criterion_verdict", base_verdict, "pass", base_verdict == "pass")
    add("other_criterion_verdict", other_verdict, "pass", other_verdict == "pass")
    add(
        "ordering_both_platforms",
        {"baseline": {s: b_ord[s]["holds"] for s, _ in SPLITS}, "other": {s: o_ord[s]["holds"] for s, _ in SPLITS}},
        "fricn030 > normal(1) > fricp030 > dens200 两平台两带均成立",
        ordering_both,
    )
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
            "id": "contact_pd_platform_parity@v1",
            "report_only": True,
            "target": "接触轴 j0 a=kp/I_eff 与相对标称比值在两平台的差异",
            "thresholds": THRESHOLDS,
            "checks": checks,
            "verdict": verdict,
            "observed": {
                "max_j0_a_rel_diff_pct": round(max_a_rel, 6),
                "max_j0_ratio_delta_pp": round(max_ratio_delta_pp, 6),
                "worst_config_for_a_diff": worst_a_cfg,
                "worst_config_for_ratio_delta": worst_ratio_cfg,
                "baseline_criterion_verdict": base_verdict,
                "other_criterion_verdict": other_verdict,
                "ordering_baseline": {s: b_ord[s] for s, _ in SPLITS},
                "ordering_other": {s: o_ord[s] for s, _ in SPLITS},
            },
        },
        "baseline": {
            "label": base_label,
            "engine": _engine_meta(base),
            "platform_note": "evidence/contact-identify.json（Linux x86_64）",
        },
        "other": {
            "label": other_label,
            "engine": _engine_meta(other),
            "platform_note": "evidence/contact-identify-mac.json（macOS arm64）",
        },
        "source_tree_sha256_equal": source_equal,
        "script_tree_sha256_equal": script_equal,
        "spec_hash_equal": spec_equal,
        "protocol_params_equal": params_equal,
        "splits": rows,
        "errors": errs,
        "note": (
            "report-only：只验证接触轴 PD 辨识读数的跨平台稳定性，不设硬闸、不进 success、"
            "不改执行路径；阈值 5% / 2.5pp 按接触轨跨平台浮点与积分顺序差异的噪声预算"
            "预先给定，只锁 j0，j1–j3 不参与。边界提示：2.5pp 比值预算大于最紧判据边界"
            "余量（holdout/fricn030 macOS 1.856pp）；实测该档 delta 1.248pp、macOS 1.0486"
            " 仍高于 1.03，判据未翻转；若未来升格硬闸需收紧阈值或扩集。"
            "CI 复测补充（run 52116416540，commit 975b834）：CI Linux 与落库 Linux 同 arch"
            "对拍出现 4.698% / 2.790pp（main/dens200），ratio 超 2.5pp 预算 → 判据只对预注册"
            " pair 成立，不可外推为跨主机稳定；下一步先做同源主机确定性/扩集。"
        ),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="P2-⑬ 接触轴 PD 辨识跨平台对照（report-only）")
    ap.add_argument("baseline", help="基线证据 JSON（Linux x86_64 落库）")
    ap.add_argument("other", help="另一平台证据 JSON（macOS arm64）")
    ap.add_argument("--baseline-label", default="baseline")
    ap.add_argument("--other-label", default="other")
    ap.add_argument("--out", default="out/contact-platform-compare.json")
    args = ap.parse_args()

    base = json.loads(Path(args.baseline).read_text(encoding="utf-8"))
    other = json.loads(Path(args.other).read_text(encoding="utf-8"))
    res = compare(base, other, args.baseline_label, args.other_label)

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(res, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    c = res["criterion"]
    o = c["observed"]
    print(f"接触轴跨平台对照（{res['baseline']['label']} vs {res['other']['label']}）")
    print(
        f"  source_tree_sha256 equal={res['source_tree_sha256_equal']} · "
        f"script_tree_sha256 equal={res['script_tree_sha256_equal']} · "
        f"spec_hash equal={res['spec_hash_equal']} · 判据 {c['verdict']}"
    )
    print(
        f"  max j0 a rel diff = {o['max_j0_a_rel_diff_pct']:.4f}%"
        f"（{o['worst_config_for_a_diff']}）· max ratio delta = "
        f"{o['max_j0_ratio_delta_pp']:.4f}pp（{o['worst_config_for_ratio_delta']}）"
    )
    for split, srows in res["splits"].items():
        for name, r in srows.items():
            print(
                f"  {split:7s} {name:8s} a {r['j0_a_base']:8.3f} vs {r['j0_a_other']:8.3f} "
                f"({r['j0_a_rel_diff_pct']:.3f}%) · ratio {r['ratio_base']:.4f} vs "
                f"{r['ratio_other']:.4f} ({r['ratio_delta_pp']:+.3f}pp)"
            )
    for ch in c["checks"]:
        print(f"  {'PASS' if ch['pass'] else 'FAIL'} {ch['id']}: {ch['observed']}（{ch['expect']}）")
    for e in res["errors"]:
        print("  ERROR:", e)
    print(f"  → {out}")
    return 0 if c["verdict"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())