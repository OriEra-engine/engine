#!/usr/bin/env python3
"""ssd_gates.py — SSD-1 §6 的四道门，脚本化、**report-only** 上线。

四道门都只测"看起来无争议的事实"，阈值按标准写死在这里（改阈值 = 改标准，
要单独一条提交）：

| ID | 断言 | 标准里的原话 |
| --- | --- | --- |
| G-02 | 改 `goal_xz_tol` 0.09 → 0.0901 后 `spec_hash != c90869dcf6a04875`；不改时相等 | §6 G-02 |
| G-03 | 同 seed 带/不带 `--trace`：`lerobot-v21/` 逐字节相同 + `eval_report.fingerprints` 相同 | §6 G-03 |
| G-05 | `evidence/known-flips.json`：每条有 seed/spec_hash/证据路径/review 日期；条目 ≤ `floor(N/12)`；路径存在 | §6 G-05 |
| G-08 | `eval_report.success_rate` == 逐集布尔均值（1e-12）；`n=1` 时报告必须标注 | §6 G-08 |

**report-only 的含义**：脚本永远 exit 0（除非 `--strict`），把 PASS/FAIL 写进
`--json` 与 stdout，CI 只收集不拦。连续 3 次越过警戒线再升级为硬门——这是标准
§6 的升级路径，不是"放宽"。

用法：
    python3 scripts/ssd_gates.py                      # 四道全跑，人话摘要
    python3 scripts/ssd_gates.py --json out/ssd-gates.json
    python3 scripts/ssd_gates.py --only G-02,G-08 --strict
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

SCHEMA = "oriera.ssd-gates/1"

# 标准里写死的数字（§6 表 + §5 的 spec）。改这里等于改标准。
SPEC_HASH_BASELINE = "c90869dcf6a04875"
SPEC_PATH = "crates/oriera-embodied/specs/tabletop-4dof-pick.json"
GATE_SEED = 66546
FLOAT_TOL = 1e-12
KNOWN_FLIPS = "evidence/known-flips.json"

DEFAULT_BIN = "target/release/examples/embodied_sim_collect"
FEATURES = "rigid3d,cam,spec,urdf"


def sha256_tree(root: Path) -> dict[str, str]:
    """目录下每个文件的 (相对路径 → sha256)，用于逐字节比较两次采集。"""
    out: dict[str, str] = {}
    for path in sorted(root.rglob("*")):
        if path.is_file():
            out[str(path.relative_to(root))] = hashlib.sha256(
                path.read_bytes()
            ).hexdigest()
    return out


def run_collect(bin_path: Path, args: list[str], cwd: Path) -> tuple[str, int]:
    proc = subprocess.run(
        [str(bin_path), *args], cwd=str(cwd), capture_output=True, text=True
    )
    return f"{proc.stdout}\n{proc.stderr}", proc.returncode


def parse_spec_hash(text: str) -> str | None:
    m = re.search(r"spec_hash ([0-9a-f]{16})", text)
    return m.group(1) if m else None


def collect_args(out: Path, extra: list[str]) -> list[str]:
    return [
        "--task",
        "pick_place",
        "--episodes",
        "1",
        "--seed",
        str(GATE_SEED),
        "--out",
        str(out),
        "--gate",
        "report",
        "--verify-determinism",
        "off",
        "--no-cam",
        *extra,
    ]


# --------------------------------------------------------------------- G-02


def gate_g02(bin_path: Path, work: Path) -> dict:
    """容差入 contract：改一个容差位，`spec_hash` 必须变；还原必须相等。"""
    base_out = work / "g02-base"
    tweak_out = work / "g02-tweak"
    base_text, _ = run_collect(bin_path, collect_args(base_out, []), work)
    tweak_text, _ = run_collect(
        bin_path,
        collect_args(tweak_out, ["--set", "task.params.goal_xz_tol=0.0901"]),
        work,
    )
    base = parse_spec_hash(base_text)
    tweak = parse_spec_hash(tweak_text)
    checks = {
        "baseline_is_the_documented_hash": base == SPEC_HASH_BASELINE,
        "tweaked_changes_hash": tweak is not None and tweak != base,
    }
    return {
        "id": "G-02",
        "name": "容差入 contract",
        "status": "pass" if all(checks.values()) else "fail",
        "metrics": {"baseline": base, "tweaked": tweak},
        "checks": checks,
        "detail": (
            f"goal_xz_tol 0.09 → 0.0901：{base} → {tweak}"
            if all(checks.values())
            else f"哈希没按预期变（baseline={base}, tweaked={tweak}）"
        ),
    }


# --------------------------------------------------------------------- G-03


def gate_g03(bin_path: Path, work: Path) -> dict:
    """trace 旁路无副作用：带/不带 `--trace` 的数据集与指纹必须一模一样。"""
    plain = work / "g03-plain"
    traced = work / "g03-trace"
    run_collect(bin_path, collect_args(plain, []), work)
    run_collect(
        bin_path,
        collect_args(traced, ["--trace", str(traced / "trace.jsonl")]),
        work,
    )
    ds_plain = sha256_tree(plain / "lerobot-v21")
    ds_traced = sha256_tree(traced / "lerobot-v21")
    rep_plain = json.loads((plain / "eval_report.json").read_text(encoding="utf-8"))
    rep_traced = json.loads((traced / "eval_report.json").read_text(encoding="utf-8"))
    differing = sorted(
        {k for k in set(ds_plain) | set(ds_traced) if ds_plain.get(k) != ds_traced.get(k)}
    )
    checks = {
        "dataset_bytes_identical": not differing,
        "fingerprints_identical": rep_plain.get("fingerprints")
        == rep_traced.get("fingerprints"),
        "trace_written": (traced / "trace.jsonl").exists(),
        "trace_meta_written": (traced / "trace.jsonl.meta.json").exists(),
    }
    return {
        "id": "G-03",
        "name": "trace 旁路无副作用",
        "status": "pass" if all(checks.values()) else "fail",
        "metrics": {
            "files_compared": len(ds_plain),
            "differing_files": differing[:8],
            "fingerprints": rep_traced.get("fingerprints"),
        },
        "checks": checks,
        "detail": (
            f"{len(ds_plain)} 个数据集文件逐字节相同，指纹相同"
            if not differing
            else f"数据集有 {len(differing)} 个文件不同：{differing[:3]}"
        ),
    }


# --------------------------------------------------------------------- G-05


def gate_g05(root: Path, work: Path) -> dict:
    """边界样本台账：字段齐全、路径真的存在、条目数不超过 floor(N/12)。"""
    path = root / KNOWN_FLIPS
    if not path.exists():
        return {
            "id": "G-05",
            "name": "边界样本台账",
            "status": "fail",
            "metrics": {},
            "checks": {"ledger_exists": False},
            "detail": f"缺 {KNOWN_FLIPS}",
        }
    ledger = json.loads(path.read_text(encoding="utf-8"))
    entries = ledger.get("entries", [])
    episodes = int(ledger.get("episodes", 12))
    cap = max(1, episodes // 12)
    missing_fields = [
        i
        for i, e in enumerate(entries)
        if not all(k in e for k in ("seed", "spec_hash", "evidence", "reviewed"))
    ]
    missing_paths = [
        e["evidence"] for e in entries if not (root / e["evidence"]).exists()
    ]
    checks = {
        "entries_with_required_fields": not missing_fields,
        "evidence_paths_exist": not missing_paths,
        "within_cap": len(entries) <= cap,
    }
    return {
        "id": "G-05",
        "name": "边界样本台账",
        "status": "pass" if all(checks.values()) else "fail",
        "metrics": {
            "entries": len(entries),
            "cap": cap,
            "seeds": [e.get("seed") for e in entries],
            "missing_fields_index": missing_fields,
            "missing_paths": missing_paths,
        },
        "checks": checks,
        "detail": (
            f"{len(entries)} 条（上限 {cap}），字段与证据路径齐全"
            if all(checks.values())
            else f"{len(entries)} 条（上限 {cap}）；缺字段 {missing_fields}；缺路径 {missing_paths}"
        ),
    }


# --------------------------------------------------------------------- G-08


def gate_g08(bin_path: Path, work: Path, report: Path | None) -> dict:
    """成功率口径：`success_rate` 必须严格等于逐集布尔的均值。"""
    if report is None:
        out = work / "g08"
        run_collect(
            bin_path,
            [
                "--task",
                "pick_place",
                "--episodes",
                "12",
                "--seed0",
                "1000",
                "--out",
                str(out),
                "--gate",
                "report",
                "--verify-determinism",
                "off",
                "--no-cam",
            ],
            work,
        )
        report = out / "eval_report.json"
    rep = json.loads(Path(report).read_text(encoding="utf-8"))
    runs = rep.get("runs", [])
    n = len(runs)
    mean = (sum(1 for r in runs if r["success"]) / n) if n else 0.0
    rate = rep.get("success_rate")
    checks = {
        "has_runs": n > 0,
        "rate_matches_mean": rate is not None and abs(rate - mean) <= FLOAT_TOL,
        "reports_sample_size": rep.get("episodes") == n,
        # n=1：标准要求 MUST 标注「不构成成功率」，缺标注就是口径漏洞。
        "n1_is_labelled": n > 1 or bool(rep.get("success_rate_note")),
    }
    once = rep.get("success_once_rate")
    at_end = rep.get("success_at_end_rate")
    return {
        "id": "G-08",
        "name": "成功率口径",
        "status": "pass" if all(checks.values()) else "fail",
        "metrics": {
            "episodes": n,
            "success_rate": rate,
            "mean_of_booleans": mean,
            "success_once_rate": once,
            "success_at_end_rate": at_end,
            "terminate_on_success": rep.get("terminate_on_success"),
            "success_criteria": rep.get("success_criteria"),
        },
        "checks": checks,
        "detail": (
            f"{n} 集：success_rate={rate:.6f} == 逐集均值 {mean:.6f}"
            if checks["rate_matches_mean"]
            else f"口径不一致：success_rate={rate} vs 均值 {mean:.6f}"
        ),
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="SSD-1 四道门（report-only）")
    ap.add_argument("--bin", default=DEFAULT_BIN, help="采集器二进制")
    ap.add_argument("--json", help="结果 JSON 落点")
    ap.add_argument("--report", help="G-08 直接读一份已有 eval_report（省一次采集）")
    ap.add_argument("--only", help="只跑指定门，逗号分隔（G-02,G-03,G-05,G-08）")
    ap.add_argument("--strict", action="store_true", help="有 FAIL 时 exit 1（默认不拦）")
    args = ap.parse_args(argv)

    root = Path(__file__).resolve().parents[1]
    bin_path = Path(args.bin)
    if not bin_path.is_absolute():
        bin_path = root / bin_path
    if not bin_path.exists():
        raise SystemExit(
            f"找不到采集器 {bin_path}——先 `cargo build --release -p oriera-agent "
            f"--example embodied_sim_collect --features {FEATURES}`"
        )
    want = [g.strip() for g in args.only.split(",")] if args.only else None

    gates: list[dict] = []
    with tempfile.TemporaryDirectory(prefix="ssd-gates-") as tmp:
        work = Path(tmp)
        if not want or "G-02" in want:
            gates.append(gate_g02(bin_path, work))
        if not want or "G-03" in want:
            gates.append(gate_g03(bin_path, work))
        if not want or "G-05" in want:
            gates.append(gate_g05(root, work))
        if not want or "G-08" in want:
            gates.append(gate_g08(bin_path, work, Path(args.report) if args.report else None))

    failed = [g for g in gates if g["status"] != "pass"]
    for g in gates:
        mark = "✓" if g["status"] == "pass" else "✗"
        print(f"  {mark} {g['id']} {g['name']}：{g['detail']}")
    payload = {
        "schema": SCHEMA,
        "mode": "report-only",
        "bin": str(bin_path),
        "gates": gates,
        "summary": {
            "total": len(gates),
            "pass": len(gates) - len(failed),
            "fail": len(failed),
            "failed_ids": [g["id"] for g in failed],
        },
    }
    if args.json:
        out = Path(args.json)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"  ✓ {out}")

    if failed and args.strict:
        return 1
    if failed:
        print(
            f"  · report-only：{len(failed)} 道门 FAIL，按 SSD-1 §6 只记录不拦"
            "（连续 3 次越线才升级为必备门）"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
