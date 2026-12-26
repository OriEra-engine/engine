#!/usr/bin/env python3
"""chlorine_ledger.py — 加氯间换瓶（chlorine-room@1）可复核账本 + 双证书。

对外交付的「可复核账本」：4 个结局档位（sealed / abort / proceed / timeout）×
一段 seed 带（默认 12 个：1000..1011，与金标同一族口径）× 900 s 预算，逐集落：
结局、是否通过、tick 数、峰值 ppm、库外 ppm、剂量、泄漏量、trace.jsonl 的 sha256。

产出（默认 results/chlorine-room/）：
  ledger.json      机器可读账本（逐集读数 + 复现性双跑记录 + episodes_sha256）
  CERTIFICATES.md  两张人读证书：
                     ① 成功率证书：每个档位的通过率、结局覆盖率、对照预期结局的一致率
                     ② 复现性证书：同 seed 双跑逐字节一致（sha256 相等）+ 代码版本 + 复核命令

用法：
  python3 scripts/chlorine_ledger.py                 # 生成账本 + 两张证书（写 results/chlorine-room/）
  python3 scripts/chlorine_ledger.py --verify        # 重跑全部集数，与已入库账本逐字段比对（exit 0/1）
  python3 scripts/chlorine_ledger.py --episodes 20   # 换 seed 带长度
  python3 scripts/chlorine_ledger.py --bin PATH      # 指定预编译 env_cli（默认找 target/release/examples/env_cli）

口径声明：全零动作脚本基线（env_cli 的 actions = 0），档位只改世界不改判据；
本账本证明的是「场景判定 + 记录在 seed 带上的确定性」，不等于真人培训考核成绩。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
OUT_DEFAULT = REPO / "results" / "chlorine-room"
PRESETS = ["sealed", "abort", "proceed", "timeout"]
# 脚本全零动作下每个档位的预期结局（pass 的口径：sealed / correct_abort 判通过）
EXPECTED = {
    "sealed": ("sealed", True),
    "abort": ("correct_abort", True),
    "proceed": ("failed_exposure", False),
    "timeout": ("failed_timeout", False),
}
CASE_KEYS = [
    "preset", "seed", "outcome", "pass", "ticks", "done_tick", "failed_tick",
    "worst_peak_ppm", "out_ppm", "dose", "leak_total_kg", "trace_sha256",
]


def log(msg: str) -> None:
    print(msg, flush=True)


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def find_bin(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit).resolve()
        if not p.exists():
            sys.exit(f"找不到 env_cli：{p}")
        return p
    rel = REPO / "target" / "release" / "examples" / "env_cli"
    if rel.exists():
        return rel
    log("[build] target/release/examples/env_cli 不存在，cargo build --release -p oriera-agent --example env_cli ...")
    subprocess.run(
        ["cargo", "build", "--release", "-q", "-p", "oriera-agent", "--example", "env_cli"],
        cwd=str(REPO), check=True,
    )
    if not rel.exists():
        sys.exit("构建后仍未找到 target/release/examples/env_cli")
    return rel


def run_case(bin_path: Path, preset: str, seed: int, seconds: float) -> dict:
    """跑一集，返回账本里的读数行（trace.jsonl 的 sha256 是确定性锚）。"""
    tmp = Path(tempfile.mkdtemp(prefix=f"cr-{preset}-{seed}-"))
    try:
        cmd = [str(bin_path), "run", "--scene", "chlorine-room", "--preset", preset,
               "--seed", str(seed), "--seconds", str(seconds), "--out", str(tmp)]
        p = subprocess.run(cmd, cwd=str(REPO), capture_output=True, text=True, timeout=600)
        if p.returncode != 0:
            raise RuntimeError(f"env_cli 失败 {preset} seed {seed}: {p.stderr[-800:]}")
        summary = json.loads((tmp / "summary.json").read_text(encoding="utf-8"))
        trace_sha = sha256_file(tmp / "trace.jsonl")
        row = {
            "preset": preset,
            "seed": seed,
            "outcome": summary["outcome"],
            "pass": bool(summary["pass"]),
            "ticks": summary["ticks"],
            "done_tick": summary["done_tick"],
            "failed_tick": summary["failed_tick"],
            "worst_peak_ppm": summary["worst_peak_ppm"],
            "out_ppm": summary["out_ppm"],
            "dose": summary["dose"],
            "leak_total_kg": summary["leak_total_kg"],
            "trace_sha256": trace_sha,
        }
        return row
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def git_info() -> tuple[str, bool]:
    def g(*args: str) -> str:
        return subprocess.run(["git", *args], cwd=str(REPO), capture_output=True,
                              text=True).stdout.strip()
    commit = g("rev-parse", "HEAD")
    # 代码面是否干净：只看受管文件（忽略 out/ 与 results/ 产物目录）
    por = g("status", "--porcelain")
    dirty = []
    for line in por.splitlines():
        path = line[3:].strip().strip('"')
        if path.startswith("out/") or path.startswith("results/chlorine-room/"):
            continue
        dirty.append(line)
    return commit, len(dirty) == 0


def episodes_digest(cases: list[dict]) -> str:
    blob = json.dumps([[c[k] for k in CASE_KEYS] for c in cases],
                      ensure_ascii=False, separators=(",", ":"), sort_keys=False)
    return hashlib.sha256(blob.encode("utf-8")).hexdigest()


def build_ledger(bin_path: Path, episodes: int, seed0: int, seconds: float) -> dict:
    seeds = list(range(seed0, seed0 + episodes))
    cases: list[dict] = []
    t0 = time.time()
    for preset in PRESETS:
        for seed in seeds:
            cases.append(run_case(bin_path, preset, seed, seconds))
    # 复现性证书：每个档位取 seed0 独立双跑，比 trace.jsonl sha256 + summary 读数
    det: list[dict] = []
    for preset in PRESETS:
        a = run_case(bin_path, preset, seed0, seconds)
        b = run_case(bin_path, preset, seed0, seconds)
        det.append({
            "preset": preset,
            "seed": seed0,
            "trace_sha256": a["trace_sha256"],
            "identical": a == b,
        })
    commit, clean = git_info()
    ledger = {
        "schema": "oriera.chlorine-room.ledger/1",
        "scene": "chlorine-room",
        "scene_version": "chlorine-room/1",
        "baseline": "全零动作脚本（env_cli actions=0）；档位只改世界不改判据",
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "engine_commit": commit,
        "code_clean_at_generation": clean,
        "env_cli_sha256": sha256_file(bin_path),
        "seconds_budget": seconds,
        "seeds": seeds,
        "presets": PRESETS,
        "expected": {k: {"outcome": v[0], "pass": v[1]} for k, v in EXPECTED.items()},
        "cases": cases,
        "determinism": det,
        "episodes_sha256": episodes_digest(cases),
    }
    log(f"[ledger] {len(cases)} 集 · {time.time() - t0:.1f}s · episodes_sha256={ledger['episodes_sha256'][:16]}…")
    return ledger


def certificates_md(l: dict) -> str:
    cases = l["cases"]
    by_preset = {p: [c for c in cases if c["preset"] == p] for p in l["presets"]}
    all_ok = all(c["outcome"] == EXPECTED[c["preset"]][0] and c["pass"] == EXPECTED[c["preset"]][1]
                 for c in cases)
    det_ok = all(d["identical"] for d in l["determinism"])
    lines: list[str] = []
    lines.append("# 加氯间换瓶（chlorine-room@1）· 可复核账本双证书")
    lines.append("")
    lines.append(f"> 自动生成：`python3 scripts/chlorine_ledger.py`（{l['generated_at']}）")
    lines.append("> 账本：`results/chlorine-room/ledger.json` · 复核：`python3 scripts/chlorine_ledger.py --verify`")
    lines.append("")
    lines.append("## 0. 口径")
    lines.append("")
    lines.append(f"- 场景：`{l['scene']} · {l['scene_version']}` · 基线：{l['baseline']}")
    lines.append(f"- seed 带：{l['seeds'][0]}..{l['seeds'][-1]}（{len(l['seeds'])} 个）× 4 档位 = {len(cases)} 集 · 预算 {l['seconds_budget']:.0f} s/集")
    lines.append(f"- 代码版本：`{l['engine_commit'][:12]}`（生成时工作树干净：{l['code_clean_at_generation']}）· env_cli `{l['env_cli_sha256'][:12]}`")
    lines.append(f"- 逐集读数指纹 `episodes_sha256`：`{l['episodes_sha256']}`")
    lines.append("")
    lines.append("## 1. 成功率证书（脚本基线）")
    lines.append("")
    lines.append("| 档位 | 通过 / 总数 | 通过率 | 实际结局 | 预期结局 | 一致 | 峰值 ppm 范围 | 剂量 ppm·s 范围 |")
    lines.append("|---|---|---|---|---|---|---|---|")
    for p in l["presets"]:
        rows = by_preset[p]
        n = len(rows)
        npass = sum(1 for r in rows if r["pass"])
        outcomes = sorted({r["outcome"] for r in rows})
        exp_out, exp_pass = EXPECTED[p]
        ok = all(r["outcome"] == exp_out and r["pass"] == exp_pass for r in rows)
        peaks = [r["worst_peak_ppm"] for r in rows]
        doses = [r["dose"] for r in rows]
        lines.append(
            f"| `{p}` | {npass}/{n} | {npass / n * 100:.1f}% | {', '.join(outcomes)} | `{exp_out}`"
            f"（{'通过' if exp_pass else '不通过'}） | {'✓' if ok else '✗'} | "
            f"{min(peaks):.3f}–{max(peaks):.3f} | {min(doses):.1f}–{max(doses):.1f} |"
        )
    lines.append("")
    lines.append(f"**判定：{'PASS' if all_ok else 'FAIL'}** —— 4 档位 × {len(l['seeds'])} seed 的结局与预期"
                 f"{'全部一致' if all_ok else '存在偏差，见 ledger.json'}。")
    lines.append("")
    lines.append("> 说明：这是**脚本基线**证书（env_cli 全零动作按档位脚本走），证明的是场景判定在 seed 带上的"
                 "稳定性与四结局覆盖；真人演练的考核成绩不在此证书内（见《培训考核指标》）。")
    lines.append("")
    lines.append("## 2. 复现性证书")
    lines.append("")
    lines.append("| 档位 | seed | trace.jsonl sha256（前 16 位） | 同 seed 双跑逐字节一致 |")
    lines.append("|---|---|---|---|")
    for d in l["determinism"]:
        lines.append(f"| `{d['preset']}` | {d['seed']} | `{d['trace_sha256'][:16]}` | {'✓' if d['identical'] else '✗'} |")
    lines.append("")
    lines.append(f"**判定：{'PASS' if det_ok else 'FAIL'}** —— 四档位各取 seed {l['seeds'][0]} 独立双跑，"
                 "`trace.jsonl` 逐字节一致（sha256 相等）。")
    lines.append("")
    lines.append("复核方式（任意机器，同版本工具链）：")
    lines.append("")
    lines.append("```bash")
    lines.append("python3 scripts/chlorine_ledger.py --verify")
    lines.append("# 或单集：cargo run --release -q -p oriera-agent --example env_cli -- \\")
    lines.append("  run --scene chlorine-room --preset abort --seed 1000 --seconds 900 --out /tmp/cr && sha256sum /tmp/cr/trace.jsonl")
    lines.append("```")
    lines.append("")
    lines.append("跨机器注意：本证书的「逐字节一致」承诺**同构建/同平台**（Apple Silicon macOS release，与金标同一口径）；"
                 "跨平台只承诺统计一致（与 `docs/POSITIONING.md` 口径一致）。")
    lines.append("")
    return "\n".join(lines)


def verify(out_dir: Path, bin_path: Path, seconds: float) -> int:
    lp = out_dir / "ledger.json"
    if not lp.exists():
        log(f"FAIL: 找不到账本 {lp}")
        return 1
    old = json.loads(lp.read_text(encoding="utf-8"))
    log(f"[verify] 账本 {lp} · {len(old['cases'])} 集 · episodes_sha256={old['episodes_sha256'][:16]}…")
    mismatches = 0
    for i, oc in enumerate(old["cases"]):
        nc = run_case(bin_path, oc["preset"], oc["seed"], seconds)
        diff = {k: (oc.get(k), nc.get(k)) for k in CASE_KEYS if oc.get(k) != nc.get(k)}
        if diff:
            mismatches += 1
            log(f"  ✗ #{i + 1} {oc['preset']} seed {oc['seed']} 不一致：{diff}")
    det_bad = 0
    for d in old["determinism"]:
        a = run_case(bin_path, d["preset"], d["seed"], seconds)
        b = run_case(bin_path, d["preset"], d["seed"], seconds)
        ok = a == b and a["trace_sha256"] == d["trace_sha256"]
        if not ok:
            det_bad += 1
            log(f"  ✗ 复现性 {d['preset']} seed {d['seed']} 双跑/比对失败")
    commit, _ = git_info()
    if commit != old["engine_commit"]:
        log(f"[verify] 注：当前 HEAD {commit[:12]} ≠ 账本 engine_commit {old['engine_commit'][:12]}（读数比对为准）")
    total = len(old["cases"])
    if mismatches == 0 and det_bad == 0:
        log(f"判定：PASS（{total}/{total} 集逐字段一致；复现性双跑 {len(old['determinism'])}/{len(old['determinism'])} 一致）")
        return 0
    log(f"判定：FAIL（读数不一致 {mismatches}/{total} 集；复现性失败 {det_bad} 项）")
    return 1


def main() -> int:
    ap = argparse.ArgumentParser(description="加氯间换瓶可复核账本 + 双证书")
    ap.add_argument("--out", default=str(OUT_DEFAULT), help="账本输出目录（默认 results/chlorine-room）")
    ap.add_argument("--episodes", type=int, default=12, help="seed 带长度（默认 12）")
    ap.add_argument("--seed0", type=int, default=1000, help="起始 seed（默认 1000）")
    ap.add_argument("--seconds", type=float, default=900.0, help="每集预算秒（默认 900）")
    ap.add_argument("--bin", default=None, help="env_cli 路径（默认 target/release/examples/env_cli）")
    ap.add_argument("--verify", action="store_true", help="重跑并与已入库账本比对，不写文件")
    args = ap.parse_args()
    out_dir = Path(args.out)
    if not out_dir.is_absolute():
        out_dir = (REPO / out_dir).resolve()
    bin_path = find_bin(args.bin)
    if args.verify:
        return verify(out_dir, bin_path, args.seconds)
    ledger = build_ledger(bin_path, args.episodes, args.seed0, args.seconds)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "ledger.json").write_text(
        json.dumps(ledger, ensure_ascii=False, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    (out_dir / "CERTIFICATES.md").write_text(certificates_md(ledger), encoding="utf-8")
    log(f"[write] {out_dir / 'ledger.json'}")
    log(f"[write] {out_dir / 'CERTIFICATES.md'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())