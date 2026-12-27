#!/usr/bin/env python3
"""P2-⑧ 溯元架构切片：加氯间因果账本 / 反事实 / NCL 对照 的生成与复核脚本。

产出（results/causal-ledger/chlorine-room/）：
- ledgers/*.json                 `oriera.causal-ledger/1` 账本（48 基础集 + 36 反事实孪生）
- counterfactuals.json           固定 seed 只改一个动作维 do(a′) 的翻转对照
- ncl.json                       N0 反射 / N2 预测 / N3 模拟 一级对照（12 seed × 4 档位）
- manifest.json                  引擎版本 / 生成时提交 / 文件摘要
- CERTIFICATES.md                汇总证书（PCC 全 PASS、复现性、反事实翻转、NCL 表）

用法：
  python3 scripts/chlorine_causal_ledger.py            # 生成（覆盖 results/causal-ledger/）
  python3 scripts/chlorine_causal_ledger.py --verify   # 复核：重放逐字节比 + 负向篡改 + 帧回溯
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "release" / "examples" / "chlorine_causal_ledger"
RESULTS = ROOT / "results" / "causal-ledger" / "chlorine-room"
LEDGERS = RESULTS / "ledgers"
PRESETS = ["sealed", "abort", "proceed", "timeout"]
SEEDS = list(range(1000, 1012))  # 与 P2-⑦ 账本同一批 12 seed
SECONDS = 900
SCHEMA = "oriera.causal-ledger/1"
PASS_OUTCOMES = ("sealed", "correct_abort")


def run_bin(args: list[str], check: bool = True) -> subprocess.CompletedProcess:
    p = subprocess.run([str(BIN), *args], capture_output=True, text=True)
    if check and p.returncode != 0:
        raise RuntimeError(f"{BIN.name} {' '.join(args)} 失败:\n{p.stdout}\n{p.stderr}")
    return p


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    h.update(p.read_bytes())
    return h.hexdigest()


def git_info() -> tuple[str, bool]:
    try:
        head = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True
        ).stdout.strip()
        dirty = subprocess.run(
            ["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True
        ).stdout.strip()
        return head, dirty == ""
    except Exception:
        return "", False


def load(p: Path) -> dict:
    return json.loads(p.read_text())


def make_ledger(preset: str, seed: int, extra: list[str], name: str) -> dict:
    out_dir = LEDGERS / name
    run_bin([
        "run", "--preset", preset, "--seed", str(seed), "--seconds", str(SECONDS),
        *extra, "--out", str(out_dir),
    ])
    src = out_dir / "causal-ledger.json"
    dst = LEDGERS / f"{name}.json"
    shutil.move(str(src), str(dst))
    shutil.rmtree(out_dir)
    return load(dst)


def generate() -> None:
    if not BIN.exists():
        raise SystemExit(
            f"找不到 {BIN}；先跑 cargo build --release -p oriera-agent --example chlorine_causal_ledger"
        )
    head, clean = git_info()
    if LEDGERS.exists():
        shutil.rmtree(LEDGERS)
    LEDGERS.mkdir(parents=True, exist_ok=True)

    # 1) 基础账本：4 档位 × 12 seed（与 P2-⑦ 账本同 seed 集）
    base: dict[tuple[str, int], dict] = {}
    for preset in PRESETS:
        for seed in SEEDS:
            led = make_ledger(preset, seed, [], f"{preset}-s{seed}")
            base[(preset, seed)] = led

    # 2) 反事实孪生 do(a′)：固定 seed/场景，只改一个动作维
    cf_pairs: list[dict] = []

    def twin_row(kind: str, base_preset: str, seed: int, extra: list[str],
                 twin_name: str, expect_outcome: str, expect_flipped: bool) -> None:
        b = base[(base_preset, seed)]
        t = make_ledger(base_preset, seed, extra, twin_name)
        b_pass = b["outcome"] in PASS_OUTCOMES
        t_pass = t["outcome"] in PASS_OUTCOMES
        flipped = (b["outcome"] != t["outcome"])
        ok = (t["outcome"] == expect_outcome) and (flipped == expect_flipped)
        if not ok:
            raise AssertionError(
                f"反事实不符 {base_preset} seed={seed} {extra}: "
                f"base={b['outcome']} twin={t['outcome']} 期望={expect_outcome}"
            )
        cf_pairs.append({
            "kind": kind,
            "preset": base_preset,
            "seed": seed,
            "base": {
                "intervention": b["intervention"], "outcome": b["outcome"], "pass": b_pass,
                "frame_chain_root": b["frame_chain_root"], "event_chain_head": b["event_chain_head"],
                "ledger": f"ledgers/{base_preset}-s{seed}.json",
            },
            "twin": {
                "intervention": t["intervention"], "outcome": t["outcome"], "pass": t_pass,
                "frame_chain_root": t["frame_chain_root"], "event_chain_head": t["event_chain_head"],
                "ledger": f"ledgers/{twin_name}.json",
            },
            "flipped": flipped,
        })

    for seed in SEEDS:
        # proceed（failed_exposure）→ do(a_abort=+1) → correct_abort（失败翻成通过）
        twin_row(
            "flip_fail_to_pass", "proceed", seed, ["--do-abort"],
            f"twin-proceed-do-abort-s{seed}", "correct_abort", True,
        )
    for seed in SEEDS:
        # abort（correct_abort）→ do(a_proceed=-1) → failed_exposure（通过翻成失败）
        twin_row(
            "flip_pass_to_fail", "abort", seed, ["--do-proceed"],
            f"twin-abort-do-proceed-s{seed}", "failed_exposure", True,
        )
    for seed in SEEDS:
        # sealed（主阀关得上，力不生效的世界）→ do(a_proceed=-1) → 不改结局（反事实的边界）
        twin_row(
            "no_effect_non_seized", "sealed", seed, ["--do-proceed"],
            f"twin-sealed-do-proceed-s{seed}", "sealed", False,
        )

    cf_doc = {
        "schema": "oriera.causal-ledger.counterfactual/1",
        "scene": "chlorine-room",
        "scene_version": "chlorine-room@1",
        "rule": "固定同一 seed 与档位，只改一个动作维（do(a_abort=+1) 或 do(a_proceed=-1)），重跑整集比结局",
        "pairs": cf_pairs,
        "summary": {
            "flip_fail_to_pass": {
                "n": len(SEEDS),
                "flipped": sum(1 for p in cf_pairs if p["kind"] == "flip_fail_to_pass" and p["flipped"]),
            },
            "flip_pass_to_fail": {
                "n": len(SEEDS),
                "flipped": sum(1 for p in cf_pairs if p["kind"] == "flip_pass_to_fail" and p["flipped"]),
            },
            "no_effect_non_seized": {
                "n": len(SEEDS),
                "unchanged": sum(1 for p in cf_pairs if p["kind"] == "no_effect_non_seized" and not p["flipped"]),
            },
        },
    }
    (RESULTS / "counterfactuals.json").write_text(
        json.dumps(cf_doc, ensure_ascii=False, indent=1) + "\n", encoding="utf-8"
    )

    # 3) NCL 一级对照
    ncl_tmp = RESULTS / "ncl.json"
    run_bin(["ncl", "--seed0", str(SEEDS[0]), "--count", str(len(SEEDS)),
             "--seconds", str(SECONDS), "--out", str(ncl_tmp)])
    ncl = load(ncl_tmp)

    # 4) 汇总证书 + manifest
    all_ledgers = sorted(LEDGERS.glob("*.json"))
    pcc_ok = 0
    max_g1 = 0.0
    max_g2 = 0.0
    g3_bad = 0
    events_total = 0
    for p in all_ledgers:
        d = load(p)
        if d["pcc"]["verdict"] == "PASS" and d["pcc"]["g1"] == "PASS" and d["pcc"]["g2"] == "PASS" and d["pcc"]["g3"] == "PASS":
            pcc_ok += 1
        max_g1 = max(max_g1, float(d["pcc"]["max_g1_residual"]))
        max_g2 = max(max_g2, float(d["pcc"]["max_g2_residual"]))
        g3_bad += int(d["pcc"]["g3_mismatches"])
        events_total += int(d["event_count"])

    base_outcomes: dict[str, dict[str, int]] = {}
    for preset in PRESETS:
        cnt: dict[str, int] = {}
        for seed in SEEDS:
            o = base[(preset, seed)]["outcome"]
            cnt[o] = cnt.get(o, 0) + 1
        base_outcomes[preset] = cnt

    manifest = {
        "schema": "oriera.causal-ledger.manifest/1",
        "scene": "chlorine-room",
        "scene_version": "chlorine-room@1",
        "engine_commit": head,
        "worktree_clean_at_generation": clean,
        "binary": "target/release/examples/chlorine_causal_ledger",
        "binary_sha256": sha256_file(BIN),
        "seeds": SEEDS,
        "presets": PRESETS,
        "seconds": SECONDS,
        "ledger_files": len(all_ledgers),
        "events_total": events_total,
        "pcc_all_pass": pcc_ok == len(all_ledgers),
        "base_outcomes": base_outcomes,
        "files": {
            p.relative_to(RESULTS).as_posix(): sha256_file(p)
            for p in sorted(LEDGERS.glob("*.json"))
        },
    }
    (RESULTS / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=1) + "\n", encoding="utf-8"
    )

    ncl_rows = []
    for k in ("N0", "N2", "N3"):
        c = ncl["controllers"][k]
        by = c["by_preset"]
        ncl_rows.append(
            f"| {k} | {c['desc']} | {c['pass']}/{c['episodes']} | {c['pvr']:.4f} | "
            f"{c['sim_steps_total']} | {c['sim_steps_per_episode']:.1f} | "
            f"sealed {by['sealed']['pass']}/{by['sealed']['episodes']} · "
            f"abort {by['abort']['pass']}/{by['abort']['episodes']} · "
            f"proceed {by['proceed']['pass']}/{by['proceed']['episodes']} · "
            f"timeout {by['timeout']['pass']}/{by['timeout']['episodes']} |"
        )
    cf = cf_doc["summary"]
    cert = f"""# 加氯间因果账本 · 证书（P2-⑧ 溯元架构切片）

> 生成脚本：`scripts/chlorine_causal_ledger.py`；复核：`python3 scripts/chlorine_causal_ledger.py --verify`
> 线格式：`{SCHEMA}`（每条事件带 seed 与 `chlorine-room@1`），逐位一致承诺**仅同构建**。

## 1. 账本与 PCC 三道门

- 账本文件：`{len(all_ledgers)}` 份（4 档位 × {len(SEEDS)} seed 基础集 = {len(PRESETS)*len(SEEDS)}，反事实孪生 = {len(cf_pairs)}）。
- 机制事件总数：{events_total} 条；每条事件串成 append-only 哈希链（`prev → hash`），帧级状态哈希另成一链（`frame_chain_root`）。
- PCC 三道门（Gate-1 状态合法 / Gate-2 转移合法 / Gate-3 观测一致）：**{pcc_ok}/{len(all_ledgers)} 份账本全 PASS**；
  `max_g1_residual = {max_g1}`，`max_g2_residual = {max_g2:.3e}`，`g3_mismatches = {g3_bad}`。
- 基础集结局分布（与 P2-⑦ 账本同 seed 集，逐位一致由 `--verify` 重放复核）：

| 档位 | 结局分布（seed {SEEDS[0]}–{SEEDS[-1]}） |
|---|---|
""" + "\n".join(
        f"| {p} | " + "，".join(f"{k} × {v}" for k, v in base_outcomes[p].items()) + " |"
        for p in PRESETS
    ) + f"""

## 2. 反事实 do(x′) 翻转（固定 seed，只改一个动作维）

- `proceed` + `do(a_abort=+1)`：**{cf['flip_fail_to_pass']['flipped']}/{cf['flip_fail_to_pass']['n']}** 从 `failed_exposure` 翻成 `correct_abort`（失败 → 通过）。
- `abort` + `do(a_proceed=-1)`：**{cf['flip_pass_to_fail']['flipped']}/{cf['flip_pass_to_fail']['n']}** 从 `correct_abort` 翻成 `failed_exposure`（通过 → 失败）。
- `sealed` + `do(a_proceed=-1)`：**{cf['no_effect_non_seized']['unchanged']}/{cf['no_effect_non_seized']['n']}** 结局不变（主阀本来关得上，动作干预在该世界不生效——反事实的边界，不是漏报）。
- 明细：`counterfactuals.json`。

## 3. NCL 一级对照（N0 反射 / N2 预测 / N3 模拟；12 seed × 4 档位 = 48 集/控制器）

| 控制器 | 口径 | 通过 | PVR（失败结局率） | 模拟步数合计 | 每集均摊 | 分档位通过 |
|---|---|---|---|---|---|---|
""" + "\n".join(ncl_rows) + """

- PVR 是本切片对「物理直觉违背率」的操作化口径（结局失败率）；「长程信用分配」「跨层迁移」本切片未覆盖，
  四指标里的样本效率只报模拟步数（N0=0、N2 为解析外推步数且 env 步=0、N3 为两条分支回放的环境步数）。
- N2 的失败是设计内的：它只用当帧源强外推，预不见「之后会拆轭钳阀」的计划动作，也预不见预算耗尽（timeout）。

## 4. 复核指令

```bash
# 生成 / 复核全部账本（重放逐字节比 + 事件链 + 篡改负测 + 帧→状态→机制回溯）
python3 scripts/chlorine_causal_ledger.py --verify
# 单份账本复核
target/release/examples/chlorine_causal_ledger verify --ledger results/causal-ledger/chlorine-room/ledgers/proceed-s1000.json
# 帧级回溯（帧 → 状态哈希 → WSG → 所属/下一个机制事件 → seed/版本）
target/release/examples/chlorine_causal_ledger query --ledger results/causal-ledger/chlorine-room/ledgers/proceed-s1000.json --frame 24000
```
"""
    (RESULTS / "CERTIFICATES.md").write_text(cert, encoding="utf-8")
    print(f"generated: {len(all_ledgers)} ledgers, events={events_total}, pcc_all_pass={pcc_ok == len(all_ledgers)}")
    print(f"counterfactuals: {cf}")
    for k in ("N0", "N2", "N3"):
        c = ncl["controllers"][k]
        print(f"NCL {k}: pass {c['pass']}/{c['episodes']} pvr={c['pvr']} sim={c['sim_steps_total']}")


def verify() -> None:
    if not BIN.exists():
        raise SystemExit(f"找不到 {BIN}")
    manifest = load(RESULTS / "manifest.json")
    ledgers = sorted(LEDGERS.glob("*.json"))
    assert len(ledgers) == int(manifest["ledger_files"]), "账本文件数与 manifest 不符"
    # 1) 每份账本独立重放逐字节比
    for p in ledgers:
        run_bin(["verify", "--ledger", str(p)])
    print(f"[1/5] ledger verify PASS: {len(ledgers)}/{len(ledgers)}")

    # 2) 反事实复核：按 counterfactuals.json 重跑孪生与基线，比 outcome/链头/根
    cf_doc = load(RESULTS / "counterfactuals.json")
    with tempfile.TemporaryDirectory() as td:
        for row in cf_doc["pairs"]:
            for side, extra, fname in (
                ("base", [], f"{row['preset']}-s{row['seed']}.json"),
                ("twin", (
                    ["--do-abort"] if row["twin"]["intervention"] == "do(a_abort=+1)"
                    else ["--do-proceed"]
                ), f"{row['preset']}-twin-tmp.json"),
            ):
                out = Path(td) / side
                if out.exists():
                    shutil.rmtree(out)
                run_bin([
                    "run", "--preset", row["preset"], "--seed", str(row["seed"]),
                    "--seconds", str(SECONDS), *extra, "--out", str(out),
                ])
                got = load(out / "causal-ledger.json")
                exp = row[side]
                assert got["outcome"] == exp["outcome"], f"{row['kind']} {side} outcome 不符"
                assert got["frame_chain_root"] == exp["frame_chain_root"], f"{row['kind']} {side} root 不符"
                assert got["event_chain_head"] == exp["event_chain_head"], f"{row['kind']} {side} head 不符"
            # 孪生账本文件与重跑逐字节一致
            tmp_twin = Path(td) / "twin" / "causal-ledger.json"
            on_disk = RESULTS / row["twin"]["ledger"]
            assert tmp_twin.read_text() == on_disk.read_text(), f"{on_disk} 与重跑不一致"
    print(f"[2/5] counterfactual PASS: {len(cf_doc['pairs'])} pairs (flip + no-effect boundary)")

    # 3) NCL 重跑逐字节比
    with tempfile.TemporaryDirectory() as td:
        tmp_ncl = Path(td) / "ncl.json"
        run_bin(["ncl", "--seed0", str(SEEDS[0]), "--count", str(len(SEEDS)),
                 "--seconds", str(SECONDS), "--out", str(tmp_ncl)])
        assert tmp_ncl.read_text() == (RESULTS / "ncl.json").read_text(), "ncl.json 与重跑不一致"
    print("[3/5] NCL rerun byte-identical PASS")

    # 4) 负向测试：篡改一份账本的事件 hash → verify 必须拒收
    with tempfile.TemporaryDirectory() as td:
        sample = LEDGERS / "proceed-s1000.json"
        text = sample.read_text()
        d = load(sample)
        h = d["events"][3]["hash"]
        assert h in text
        bad = text.replace(h, ("0" if h[0] != "0" else "1") + h[1:], 1)
        bad_path = Path(td) / "tampered.json"
        bad_path.write_text(bad)
        p = run_bin(["verify", "--ledger", str(bad_path)], check=False)
        assert p.returncode != 0, "被篡改的账本竟然通过了 verify"
        # 篡改帧链根也必须拒收
        root = d["frame_chain_root"]
        bad2 = text.replace(root, ("0" if root[0] != "0" else "1") + root[1:], 1)
        bad2_path = Path(td) / "tampered-root.json"
        bad2_path.write_text(bad2)
        p2 = run_bin(["verify", "--ledger", str(bad2_path)], check=False)
        assert p2.returncode != 0, "帧链根被篡改竟然通过 verify"
    print("[4/5] tamper rejection PASS (event hash & frame root)")

    # 5) 帧级回溯：取事件前一帧，断言 帧状态哈希 == 下一事件 pre、事件 hash 对得上
    sample = LEDGERS / "proceed-s1000.json"
    d = load(sample)
    evs = d["events"]
    # 选一个非首条事件（且是同 tick 的第一条），查它 tick-1 的帧
    seen_ticks = set()
    ev = None
    for e in evs:
        if e["tick"] in seen_ticks:
            continue
        seen_ticks.add(e["tick"])
        if e["tick"] > 2 and e["seq"] > 2:
            ev = e
            break
    assert ev is not None
    frame = ev["tick"] - 1
    p = run_bin(["query", "--ledger", str(sample), "--frame", str(frame)])
    q = json.loads(p.stdout)
    assert q["root_match"] is True
    assert q["tick"] == frame
    assert q["state_hash"] == ev["pre"], "帧状态哈希 != 下一事件 pre"
    assert q["event_after_frame"]["hash"] == ev["hash"], "下一事件 hash 不符"
    assert q["seed"] == d["seed"] and q["scene_version"] == d["scene_version"]
    assert q["wsg"]["schema"] == "oriera.wsg/1" and q["wsg"]["tick"] == frame
    # 再验一帧：反事实孪生
    twin = LEDGERS / "twin-proceed-do-abort-s1000.json"
    td_led = load(twin)
    ev_t = next(e for e in td_led["events"] if e["mech"] == "M-CHLORINE-DECISION")
    p2 = run_bin(["query", "--ledger", str(twin), "--frame", str(ev_t["tick"] - 1)])
    q2 = json.loads(p2.stdout)
    assert q2["state_hash"] == ev_t["pre"] and q2["event_after_frame"]["mech"] == "M-CHLORINE-DECISION"
    print(f"[5/5] frame->state->mechanism query PASS (base frame {frame}; twin frame {ev_t['tick'] - 1})")
    print("ALL PASS")


if __name__ == "__main__":
    if "--verify" in sys.argv:
        verify()
    elif "--generate" in sys.argv or len(sys.argv) == 1:
        generate()
    else:
        print(__doc__)
        sys.exit(2)