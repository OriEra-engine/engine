#!/usr/bin/env python3
"""P2-⑭ 接触轴确定性采集器跨主机对拍（report-only）。

输入：两份 `oriera.contact_pd_identify_det/1` 证据（libm 固定 trig 采集器）。
判据 `contact_pd_host_determinism@v1`（report-only；10 项）：
  * source_tree_sha256 / script_tree_sha256 / spec_hash / 协议参数（含 deterministic_trig）
    完全一致；
  * 两份证据各自 `j0_pd_contact_separation@v1` 12/12 pass、两带排序成立；
  * main+holdout 共 8 个配置档的原始 demo JSONL 字节级 `episode_manifest_sha256` 全等；
  * 8 档 j0 a 相对差 ≤0.01% 且 j0 比值差 ≤0.01pp（字节全等时应为 0）。
只验证采集/辨识的确定性，不设执行路径硬闸、不进 success 谓词；纯标准库。

用法：
    python3 scripts/compare_contact_determinism.py \
        evidence/contact-identify-det-vm.json evidence/contact-identify-det-ci.json \
        --baseline-label "Linux x86_64 云主机" --other-label "Linux x86_64 CI" \
        --out evidence/contact-det-host-compare.json
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

SCHEMA_OUT = "oriera.contact_determinism_compare/1"
SCHEMA_IN = "oriera.contact_pd_identify_det/1"
CRITERION_IN = "j0_pd_contact_separation@v1"
GOLD_SPEC_HASH = "c90869dcf6a04875"
COLLECTOR = "crates/oriera-agent/examples/embodied_contact_collect_det.rs"
DET_TRIG = "libm-0.2.16+rapier3d/enhanced-determinism"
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
        "deterministic_trig": DET_TRIG,
    },
    "baseline_criterion_verdict": "pass",
    "other_criterion_verdict": "pass",
    "episode_manifests_equal": "8/8",
    "max_j0_a_rel_diff_pct": 0.01,
    "max_j0_ratio_delta_pp": 0.01,
}


def _rel_pct(a: float, b: float) -> float:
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
        "deterministic_trig": exc.get("deterministic_trig"),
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
        if ev.get("determinism", {}).get("trig") != DET_TRIG:
            errs.append(f"{role} determinism.trig != {DET_TRIG}")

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
    manifests_equal_count = 0
    manifests_total = 0
    for split, _seed0 in SPLITS:
        bcfgs = base.get("splits", {}).get(split, {}).get("configs", {})
        ocfgs = other.get("splits", {}).get(split, {}).get("configs", {})
        srows: dict = {}
        for name in CONFIGS:
            bc, oc = bcfgs.get(name), ocfgs.get(name)
            if bc is None or oc is None:
                errs.append(f"split {split} config {name} missing in one host")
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
            mb = bc.get("episode_manifest_sha256", "")
            mo = oc.get("episode_manifest_sha256", "")
            meq = bool(mb and mo and mb == mo)
            manifests_total += 1
            if meq:
                manifests_equal_count += 1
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
                "episode_manifest_base_sha256": mb,
                "episode_manifest_other_sha256": mo,
                "manifest_equal": meq,
            }
        rows[split] = srows

    manifests_all = manifests_total == 8 and manifests_equal_count == 8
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
        "equal 且等于预注册协议（12 集 / main 1000 / holdout 2000 / period 12 / amp 0.12 / skip 335 / det collector / libm-0.2.16+rapier3d/enhanced-determinism）",
        params_equal,
    )
    add("baseline_criterion_verdict", base_verdict, "pass", base_verdict == "pass")
    add("other_criterion_verdict", other_verdict, "pass", other_verdict == "pass")
    add(
        "ordering_both_hosts",
        {"baseline": {s: b_ord[s]["holds"] for s, _ in SPLITS}, "other": {s: o_ord[s]["holds"] for s, _ in SPLITS}},
        "fricn030 > normal(1) > fricp030 > dens200 两主机两带均成立",
        ordering_both,
    )
    add(
        "episode_manifests_equal",
        f"{manifests_equal_count}/{manifests_total}",
        "8/8（原始 demo JSONL 字节级 SHA-256 全等）",
        manifests_all,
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
            "id": "contact_pd_host_determinism@v1",
            "report_only": True,
            "target": "接触轴确定性采集器在 Linux x86_64 两主机间的字节级一致性与 j0 读数差",
            "thresholds": THRESHOLDS,
            "checks": checks,
            "verdict": verdict,
            "observed": {
                "max_j0_a_rel_diff_pct": round(max_a_rel, 6),
                "max_j0_ratio_delta_pp": round(max_ratio_delta_pp, 6),
                "worst_config_for_a_diff": worst_a_cfg,
                "worst_config_for_ratio_delta": worst_ratio_cfg,
                "manifest_equal_count": manifests_equal_count,
                "manifest_total": manifests_total,
                "baseline_criterion_verdict": base_verdict,
                "other_criterion_verdict": other_verdict,
                "ordering_baseline": {s: b_ord[s] for s, _ in SPLITS},
                "ordering_other": {s: o_ord[s] for s, _ in SPLITS},
            },
        },
        "baseline": {
            "label": base_label,
            "engine": _engine_meta(base),
            "evidence": "contact-identify-det-vm.json",
        },
        "other": {
            "label": other_label,
            "engine": _engine_meta(other),
            "evidence": "contact-identify-det-ci.json",
        },
        "source_tree_sha256_equal": source_equal,
        "script_tree_sha256_equal": script_equal,
        "spec_hash_equal": spec_equal,
        "protocol_params_equal": params_equal,
        "splits": rows,
        "errors": errs,
        "note": (
            "report-only：只验证 P2-⑭ 确定性采集器（libm 固定 trig）的跨主机可复现性；"
            "8 档原始 demo JSONL manifest 全等是核心断言，j0 统计差阈值 0.01% / 0.01pp "
            "仅作冗余守卫；不设执行路径硬闸、不进 success 谓词。"
        ),
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="P2-⑭ 接触轴确定性采集器跨主机对拍（report-only）")
    ap.add_argument("baseline", help="基线证据 JSON（det schema，Linux 云主机）")
    ap.add_argument("other", help="另一主机证据 JSON（det schema，Linux CI）")
    ap.add_argument("--baseline-label", default="baseline")
    ap.add_argument("--other-label", default="other")
    ap.add_argument("--out", default="out/contact-det-compare.json")
    args = ap.parse_args()

    base = json.loads(Path(args.baseline).read_text(encoding="utf-8"))
    other = json.loads(Path(args.other).read_text(encoding="utf-8"))
    res = compare(base, other, args.baseline_label, args.other_label)

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(res, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    c = res["criterion"]
    o = c["observed"]
    print(f"接触轴确定性跨主机对拍（{res['baseline']['label']} vs {res['other']['label']}）")
    print(
        f"  source_tree_sha256 equal={res['source_tree_sha256_equal']} · "
        f"script_tree_sha256 equal={res['script_tree_sha256_equal']} · "
        f"spec_hash equal={res['spec_hash_equal']} · 判据 {c['verdict']}"
    )
    print(
        f"  manifests equal = {o['manifest_equal_count']}/{o['manifest_total']} · "
        f"max j0 a rel diff = {o['max_j0_a_rel_diff_pct']:.6f}%"
        f"（{o['worst_config_for_a_diff']}）· max ratio delta = "
        f"{o['max_j0_ratio_delta_pp']:.6f}pp（{o['worst_config_for_ratio_delta']}）"
    )
    for split, srows in res["splits"].items():
        for name, r in srows.items():
            print(
                f"  {split:7s} {name:8s} manifest_equal={r['manifest_equal']} · "
                f"a {r['j0_a_base']:8.3f} vs {r['j0_a_other']:8.3f} "
                f"({r['j0_a_rel_diff_pct']:.4f}%) · ratio {r['ratio_base']:.5f} vs "
                f"{r['ratio_other']:.5f} ({r['ratio_delta_pp']:+.4f}pp)"
            )
    print("  checks:")
    for ch in c["checks"]:
        print(f"    {'PASS' if ch['pass'] else 'FAIL'} {ch['id']}: {ch['observed']}（{ch['expect']}）")
    print(f"  → {out}")
    return 0 if c["verdict"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())