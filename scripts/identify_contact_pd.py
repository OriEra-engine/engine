#!/usr/bin/env python3
"""P2-⑫ 接触轴专用开环接触激励协议（TRAINING-PLAN §7.5，report-only）——离线辨识脚本。

P2-⑩ 的 `--excite` 是自由空间正弦（机械臂从不接触方块），friction/density 逐位不可见；
旧接触探索直接拿闭环 holding 段做回归，轨迹随参数漂移、拟合 R² 低（j1 0.22–0.49）。
本脚本使用采集 CLI 的 `--contact-excite` 协议：pick_place 前 5 个脚本相位
（接近/下降/夹取/抬升/搬到目标上方，共 335 tick）之后保持夹爪闭合，在目标上方
保持姿态叠加周期 12 tick、幅值 0.12 rad 的开环正弦关节抖动，再从 tick 335 起只取
`holding == true` 的转移做同一 OLS：

    qdd ≈ a·(cmd − q) + b·qd + c        qdd = (qd[t+1] − qd[t]) / dt
    a = kp / I_eff（等效刚度/惯量比），b = −kd / I_eff（等效阻尼/惯量比）

两个 seed 带（纯标准库、零训练）：
  * main：seed0=1000（12 集）——幅值在 0.03/0.06/0.09/0.12 里做 pilot 后选定 0.12；
  * holdout：seed0=2000（12 集）——只用同一预注册阈值做一次验证，不参与调参。

判据 `j0_pd_contact_separation@v1`（**report-only**，不设硬闸、不进 success、不改执行路径）：
  dens200 j0 a 比值 <= 0.90；fricn030 >= 1.03；fricp030 <= 0.96；
  排序 fricn030 > normal(1) > fricp030 > dens200；四档 j0 R² >= 0.88；
  四档 holding 转移 >= 2000；main 与 holdout 同时满足。

用法（仓库根目录）：

    python3 scripts/identify_contact_pd.py --collect --work /tmp/contact-pd
    python3 scripts/identify_contact_pd.py --work /tmp/contact-pd --out evidence/contact-identify.json
    python3 scripts/identify_contact_pd.py --verify evidence/contact-identify.json --work /tmp/contact-pd
"""

from __future__ import annotations

import argparse
import hashlib
import json
import platform
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import identify_pd as pd  # noqa: E402  （复用 OLS / 读行 / 源码锚点）

SCHEMA = "oriera.contact_pd_identify/1"
SPEC_REL = pd.SPEC_REL
BIN_REL = "target/release/examples/embodied_contact_collect"
GOLD_SPEC_HASH = pd.GOLD_SPEC_HASH

EPISODES = 12
EXCITE_PERIOD = 12
EXCITE_AMP = 0.12
# pick_place 前 5 相位：70 + 60 + 40 + 70 + 95 = 335 tick，之后进入保持+抖动段
HOLD_START_SKIP = 335
SPLITS = [
    ("main", 1000, "threshold selection / main（pilot 选 amp=0.12）"),
    ("holdout", 2000, "one-shot validation（同阈值复核，不参与调参）"),
]

# 接触轴四档（与 P2-⑩ 旧探索档位同名，便于对读）
CONTACT_CONFIGS = [
    ("normal", [], "标称"),
    ("dens200", ["--density-scale", "2.00"], "density ×2.00"),
    ("fricn030", ["--friction-delta", "-0.30"], "friction −0.30"),
    ("fricp030", ["--friction-delta", "+0.30"], "friction +0.30"),
]

# 预注册阈值（report-only；main 上选定，holdout 原样验证）
THRESHOLDS = {
    "dens200_ratio_max": 0.90,
    "fricn030_ratio_min": 1.03,
    "fricp030_ratio_max": 0.96,
    "min_j0_r2": 0.88,
    "min_holding_transitions": 2000,
}

# 与 P2-⑩ 共用的引擎源码锚点（source_tree_sha256 与 evidence/pd-identify.json 对齐）
ENGINE_ANCHOR_FILES = pd.SOURCE_ANCHOR_FILES
# 本证据依赖的脚本锚点（脚本内容变化也进指纹）
SCRIPT_ANCHOR_FILES = [
    "crates/oriera-agent/examples/embodied_contact_collect.rs",
    "scripts/identify_contact_pd.py",
    "scripts/identify_pd.py",
]


# ───────────────────────────── 采集 / 分析 ─────────────────────────────


def _script_sha256(repo: Path) -> str:
    h = hashlib.sha256()
    for rel in SCRIPT_ANCHOR_FILES:
        p = repo / rel
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        if p.exists():
            h.update(p.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def _holding_stats(run_dir: Path, skip: int) -> tuple[int, int, list[int]]:
    """返回 (pooled holding 转移数, 有贡献的集数, 逐集转移数[含 0])。"""
    ep_files = sorted(pd._episode_dir(run_dir).glob("episode_*.jsonl"))
    per_ep: list[int] = []
    pooled = 0
    for ep in ep_files:
        rows = pd._read_rows(ep)
        used = 0
        for k in range(max(skip, 0), len(rows) - 1):
            st = rows[k]["observation.state"]
            nx = rows[k + 1]["observation.state"]
            act = rows[k]["action"]
            if float(st[18]) <= 0.5:
                continue
            dof = max(1, len(act) - 1)
            if len(st) < 2 * dof or len(nx) < 2 * dof or len(act) < dof:
                continue
            used += 1
        per_ep.append(used)
        pooled += used
    return pooled, sum(1 for v in per_ep if v > 0), per_ep


def build_config(
    run_dir: Path, label: str, args: list[str], seed0: int, baseline: dict | None
) -> dict:
    rep = json.loads((run_dir / "eval_report.json").read_text(encoding="utf-8"))
    an = pd.analyze_run(run_dir, skip=HOLD_START_SKIP, holding_only=True)
    joints = an["joints"]
    pooled, contributing, per_ep = _holding_stats(run_dir, HOLD_START_SKIP)
    if pooled != an["transitions_pooled"]:
        raise AssertionError(
            f"{run_dir} holding 转移统计不一致：{pooled} vs {an['transitions_pooled']}"
        )
    ratios_a = None
    ratios_b = None
    if baseline is not None:
        ratios_a = [
            pd._rel_diff(j["a"], b["a"]) + 1.0 for j, b in zip(joints, baseline["joints"])
        ]
        ratios_b = [
            pd._rel_diff(j["b"], b["b"]) + 1.0 for j, b in zip(joints, baseline["joints"])
        ]

    cfg = {
        "label": label,
        "args": args,
        "seed0": seed0,
        "eval_report_seed0": rep.get("protocol", {}).get("seed0"),
        "episodes": an["episodes"],
        "dt_real": an["dt_real"],
        "dt_scale": an["dt_scale"],
        "hold_start_skip_ticks": HOLD_START_SKIP,
        "holding_transitions": pooled,
        "holding_transitions_per_episode": pooled // max(1, an["episodes"]),
        "contributing_episodes": contributing,
        "holding_transitions_per_episode_list": per_ep,
        "samples_per_joint": joints[0]["samples"],
        "joints": joints,
    }
    if ratios_a is not None:
        cfg["ratio_a_vs_normal"] = ratios_a
        cfg["ratio_b_vs_normal"] = ratios_b
    cfg["episode_spread"] = {
        "j0_a_std": pd._episode_spread(an, 0, "a"),
        "j0_b_std": pd._episode_spread(an, 0, "b"),
    }
    cfg["eval_report"] = {
        "success_rate": rep.get("success_rate"),
        "success_once_rate": rep.get("success_once_rate"),
        "note": "接触协议不追逐 success（--gate report）；success_rate 仅随包记录，不入判据",
    }
    return cfg


def evaluate_split(configs: dict) -> dict:
    n = configs["normal"]["joints"][0]
    d2 = configs["dens200"]["joints"][0]
    fn = configs["fricn030"]["joints"][0]
    fp = configs["fricp030"]["joints"][0]
    ratios = {
        "dens200": d2["a"] / n["a"] if n["a"] else 0.0,
        "fricn030": fn["a"] / n["a"] if n["a"] else 0.0,
        "fricp030": fp["a"] / n["a"] if n["a"] else 0.0,
    }
    r2 = {
        name: configs[name]["joints"][0]["r2"]
        for name, _, _ in CONTACT_CONFIGS
    }
    hy = {
        name: configs[name]["holding_transitions"]
        for name, _, _ in CONTACT_CONFIGS
    }
    contrib = {
        name: configs[name]["contributing_episodes"]
        for name, _, _ in CONTACT_CONFIGS
    }
    min_r2 = min(r2.values())
    min_hy = min(hy.values())

    checks: list[dict] = []

    def add(cid: str, observed, expect: str, ok: bool, detail: str = "") -> None:
        checks.append(
            {
                "id": cid,
                "observed": observed,
                "expect": expect,
                "pass": bool(ok),
                "detail": detail,
            }
        )

    add(
        "dens200_ratio_max",
        round(ratios["dens200"], 6),
        f"<= {THRESHOLDS['dens200_ratio_max']}",
        ratios["dens200"] <= THRESHOLDS["dens200_ratio_max"],
        "density ×2.00（夹持中）→ j0 a 下降（等效惯量增大）",
    )
    add(
        "fricn030_ratio_min",
        round(ratios["fricn030"], 6),
        f">= {THRESHOLDS['fricn030_ratio_min']}",
        ratios["fricn030"] >= THRESHOLDS["fricn030_ratio_min"],
        "friction −0.30（夹持中）→ j0 a 上升（接触负载变轻）",
    )
    add(
        "fricp030_ratio_max",
        round(ratios["fricp030"], 6),
        f"<= {THRESHOLDS['fricp030_ratio_max']}",
        ratios["fricp030"] <= THRESHOLDS["fricp030_ratio_max"],
        "friction +0.30（夹持中）→ j0 a 下降（接触阻尼/负载变重）",
    )
    order_ok = (
        ratios["fricn030"] > 1.0 > ratios["fricp030"] > ratios["dens200"]
    )
    add(
        "contact_ordering",
        {
            "fricn030": round(ratios["fricn030"], 4),
            "normal": 1.0,
            "fricp030": round(ratios["fricp030"], 4),
            "dens200": round(ratios["dens200"], 4),
        },
        "fricn030 > normal(1) > fricp030 > dens200",
        order_ok,
        "三档接触扰动在 j0 上的方向与排序",
    )
    add(
        "j0_r2_min",
        round(min_r2, 6),
        f">= {THRESHOLDS['min_j0_r2']}",
        min_r2 >= THRESHOLDS["min_j0_r2"],
        "四档 j0 回归拟合优度下限（保持+抖动段，skip=335，holding 过滤）",
    )
    add(
        "holding_transitions_min",
        min_hy,
        f">= {THRESHOLDS['min_holding_transitions']}",
        min_hy >= THRESHOLDS["min_holding_transitions"],
        "四档 holding 转移数下限（保证回归样本量）",
    )
    return {
        "checks": checks,
        "verdict": "pass" if all(c["pass"] for c in checks) else "fail",
        "observed": {
            "j0_normal_a": n["a"],
            "j0_normal_b": n["b"],
            "j0_normal_r2": n["r2"],
            "ratio_a": {k: round(v, 6) for k, v in ratios.items()},
            "delta_pct": {k: round((v - 1.0) * 100.0, 3) for k, v in ratios.items()},
            "j0_r2": {k: round(v, 6) for k, v in r2.items()},
            "holding_transitions": hy,
            "contributing_episodes": contrib,
        },
    }


def evaluate_criterion(splits: dict) -> dict:
    per_split = {}
    all_checks: list[dict] = []
    for split, _, _ in SPLITS:
        res = evaluate_split(splits[split]["configs"])
        per_split[split] = res
        for c in res["checks"]:
            all_checks.append(
                {**c, "id": f"{split}_{c['id']}", "split": split}
            )
    return {
        "id": "j0_pd_contact_separation@v1",
        "report_only": True,
        "target": (
            "j0（基座/肩关节）在 keep-grasp 开环接触激励（--contact-excite, "
            "period 12, amp 0.12, skip 335, holding 过滤）下的 a = kp/I_eff "
            "相对标称比值；main(seed0 1000) 与 holdout(seed0 2000) 同阈值"
        ),
        "thresholds": THRESHOLDS,
        "checks": all_checks,
        "observed": {
            split: per_split[split]["observed"] for split, _, _ in SPLITS
        },
        "splits": {
            split: {"verdict": per_split[split]["verdict"]} for split, _, _ in SPLITS
        },
        "verdict": "pass" if all(c["pass"] for c in all_checks) else "fail",
    }


# ───────────────────────────── 采集 ─────────────────────────────


def _run(cmd: list[str], cwd: Path) -> None:
    print("·", " ".join(cmd))
    r = subprocess.run(cmd, cwd=str(cwd))
    if r.returncode != 0:
        raise SystemExit(f"采集失败（exit {r.returncode}）：{' '.join(cmd)}")


def collect_all(repo: Path, work: Path) -> None:
    binary = repo / BIN_REL
    if not binary.exists():
        raise SystemExit(
            f"找不到 {binary}；先构建：\n"
            "  cargo build --release -p oriera-agent --example embodied_contact_collect \\\n"
            "    --features rigid3d,cam,spec,urdf"
        )
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True, exist_ok=True)
    for split, seed0, _ in SPLITS:
        base = [
            str(binary), "--spec", SPEC_REL,
            "--episodes", str(EPISODES), "--seed0", str(seed0),
            "--period", str(EXCITE_PERIOD), "--amp", str(EXCITE_AMP),
        ]
        for name, extra, _ in CONTACT_CONFIGS:
            out = work / split / name
            _run(base + extra + ["--out", str(out)], repo)


# ───────────────────────────── 证据装配 ─────────────────────────────


def _git(repo: Path, *args: str) -> str:
    try:
        r = subprocess.run(
            ["git", "-C", str(repo), *args], capture_output=True, text=True, check=False
        )
        return r.stdout.strip()
    except OSError:
        return ""


def build_evidence(repo: Path, work: Path, engine_commit: str | None = None) -> dict:
    split_out: dict = {}
    for split, seed0, role in SPLITS:
        configs: dict = {}
        for name, args, label in CONTACT_CONFIGS:
            run = work / split / name
            if not run.exists():
                raise FileNotFoundError(f"缺采集目录：{run}（先 --collect）")
            configs[name] = build_config(
                run, label, args, seed0, configs.get("normal") if name != "normal" else None
            )
        split_out[split] = {
            "seed0": seed0,
            "role": role,
            "configs": configs,
        }
    criterion = evaluate_criterion(split_out)

    normal_dir = work / "main" / "normal"
    rep = json.loads((normal_dir / "eval_report.json").read_text(encoding="utf-8"))
    spec_hash = rep.get("spec_hash", "")
    protocol = rep.get("protocol", {})
    commit = engine_commit or _git(repo, "rev-parse", "HEAD") or "unknown"
    # dirty 只看引擎源码/脚本/文档/CI；证据 JSON 自身的写入不算源码脏。
    dirty = bool(
        _git(
            repo,
            "status",
            "--porcelain",
            "--",
            "crates",
            "scripts",
            "docs",
            "README.md",
            ".github",
            "Cargo.toml",
            "Cargo.lock",
        )
    )
    version = "oriera-engine/0.13.0"

    return {
        "schema": SCHEMA,
        "method": (
            "接触轴专用开环激励（独立采集器 embodied_contact_collect，period 12 tick / amp 0.12 rad，"
            "不修改 embodied_sim_collect 与 P2-⑩/⑪ 源码锚点）："
            "pick_place 前 5 相位（335 tick）夹取并搬到目标上方后，夹爪保持闭合，"
            "绕保持姿态叠加开环正弦关节抖动；从 tick 335 起取 holding==true 的转移，"
            "每关节 OLS：qdd = a·(cmd−q) + b·qd + c，qdd=(qd_{t+1}−qd_t)/dt"
        ),
        "related": [
            "evidence/pd-identify.json（P2-⑩ 自由空间开环 + 旧 closed-loop holding 探索）",
            "evidence/pd-platform-compare.json（P2-⑪ 自由空间跨平台对照，仅覆盖开环 9 档）",
        ],
        "engine": {
            "version": version,
            "commit": commit,
            "dirty": dirty,
            "platform": f"{platform.system()} {platform.machine()}",
            "note": (
                "commit 为测量时 HEAD；dirty=true 表示引擎/脚本/文档/CI 源码含未提交更改"
                "（证据 JSON 写入本身不计）；实际测量源码以 source_tree_sha256/script_tree_sha256 为准"
            ),
            "source_tree_sha256": pd._source_tree_sha256(repo),
            "source_anchor_files": ENGINE_ANCHOR_FILES,
            "script_tree_sha256": _script_sha256(repo),
            "script_anchor_files": SCRIPT_ANCHOR_FILES,
        },
        "protocol": {
            "task": "pick_place",
            "spec": SPEC_REL,
            "spec_hash": spec_hash,
            "spec_hash_expected": GOLD_SPEC_HASH,
            "episodes": EPISODES,
            "seed0": {"main": 1000, "holdout": 2000},
            "gate": "report",
            "collect_protocol": {
                "id": protocol.get("id"),
                "note": "独立采集器 embodied_contact_collect 复刻 course@v1 的 12 集种子带与退化重抽；不跑 success 闸门",
            },
            "excitation": {
                "contact_excite": True,
                "collector": "crates/oriera-agent/examples/embodied_contact_collect.rs",
                "policy": "embodied_contact_collect：pick_place 前 5 相位 335 tick + 目标上方保持 + 开环正弦抖动",
                "period_ticks": EXCITE_PERIOD,
                "amp_rad": EXCITE_AMP,
                "hold_start_skip_ticks": HOLD_START_SKIP,
                "holding_filter": "observation.state[18] > 0.5（holding == true）",
                "parameter_selection": (
                    "amp 在 seed0 1000 上 pilot 扫描 0.03/0.06/0.09/0.12（j0 R² 与四档分离度），"
                    "选定 0.12；holdout seed0 2000 只用同一阈值做一次验证，未参与调参"
                ),
            },
        },
        "criterion": criterion,
        "splits": split_out,
        "reproduce": {
            "collect": "python3 scripts/identify_contact_pd.py --collect --work /tmp/contact-pd",
            "build": (
                "python3 scripts/identify_contact_pd.py --work /tmp/contact-pd "
                "--out evidence/contact-identify.json"
            ),
            "verify": (
                "python3 scripts/identify_contact_pd.py --verify "
                "evidence/contact-identify.json --work /tmp/contact-pd"
            ),
            "binary": BIN_REL,
            "note": "证据不依赖训练环境；只需 Python 标准库 + 已构建的 embodied_contact_collect",
        },
    }


# ───────────────────────────── 复核 ─────────────────────────────


def _close(a: float, b: float, rel_tol: float = 1e-6, abs_tol: float = 1e-9) -> bool:
    return abs(a - b) <= max(abs_tol, rel_tol * max(abs(a), abs(b)))


def _verify_static(ev: dict) -> list[str]:
    errs: list[str] = []
    if ev.get("schema") != SCHEMA:
        errs.append(f"schema={ev.get('schema')} != {SCHEMA}")
    crit = ev.get("criterion", {})
    if crit.get("id") != "j0_pd_contact_separation@v1":
        errs.append(f"criterion.id={crit.get('id')}（期望 j0_pd_contact_separation@v1）")
    if crit.get("report_only") is not True:
        errs.append("criterion.report_only 必须为 true")
    if crit.get("verdict") != "pass":
        errs.append(f"criterion.verdict={crit.get('verdict')}（期望 pass）")
    if len(crit.get("checks", [])) != 12:
        errs.append(f"criterion.checks 数量={len(crit.get('checks', []))}（期望 12）")
    for c in crit.get("checks", []):
        if c.get("pass") is not True:
            errs.append(f"criterion check 失败：{c.get('id')} observed={c.get('observed')}")
    proto = ev.get("protocol", {})
    if proto.get("spec_hash") != GOLD_SPEC_HASH:
        errs.append("spec_hash 不是金标 c90869dcf6a04875")
    exc = proto.get("excitation", {})
    if (
        exc.get("contact_excite") is not True
        or exc.get("collector") != "crates/oriera-agent/examples/embodied_contact_collect.rs"
        or exc.get("period_ticks") != EXCITE_PERIOD
        or exc.get("amp_rad") != EXCITE_AMP
        or exc.get("hold_start_skip_ticks") != HOLD_START_SKIP
    ):
        errs.append("protocol.excitation 不是 contact-excite / period 12 / amp 0.12 / skip 335")
    for split, seed0, _ in SPLITS:
        s = ev.get("splits", {}).get(split)
        if not s:
            errs.append(f"缺 split：{split}")
            continue
        if s.get("seed0") != seed0:
            errs.append(f"{split}.seed0={s.get('seed0')}（期望 {seed0}）")
        cfgs = s.get("configs", {})
        for name, _, _ in CONTACT_CONFIGS:
            if name not in cfgs:
                errs.append(f"{split} 缺配置：{name}")
        try:
            if cfgs["normal"]["eval_report_seed0"] != seed0:
                errs.append(f"{split} eval_report seed0 不一致")
            # 重新从配置读数计算判据，防手改 JSON
            res = evaluate_split(cfgs)
            if res["verdict"] != "pass":
                errs.append(f"{split} 按证据读数重算判据未通过")
        except (KeyError, IndexError, ZeroDivisionError, TypeError) as e:
            errs.append(f"{split} 证据字段缺失：{e}")
    if "scripts/identify_contact_pd.py" not in ev.get("reproduce", {}).get("verify", ""):
        errs.append("reproduce 未指向 scripts/identify_contact_pd.py")
    return errs


def _verify_against_work(ev: dict, work: Path) -> list[str]:
    errs: list[str] = []
    for split, seed0, _ in SPLITS:
        cfgs = ev["splits"][split]["configs"]
        for name, args, label in CONTACT_CONFIGS:
            run = work / split / name
            if not run.exists():
                errs.append(f"缺采集目录：{run}")
                continue
            got = build_config(run, label, args, seed0, None)
            exp = cfgs.get(name)
            if exp is None:
                errs.append(f"{split} 证据缺配置：{name}")
                continue
            for gj, ej in zip(got["joints"], exp["joints"]):
                for k in ("a", "b", "intercept", "r2"):
                    if not _close(float(gj[k]), float(ej[k])):
                        errs.append(
                            f"{split}/{name} j{gj['joint']} {k} 重算 {gj[k]} != 证据 {ej[k]}"
                        )
                if int(gj["samples"]) != int(ej["samples"]):
                    errs.append(f"{split}/{name} j{gj['joint']} samples 不一致")
            for k in ("holding_transitions", "contributing_episodes", "samples_per_joint"):
                if int(got[k]) != int(exp[k]):
                    errs.append(f"{split}/{name} {k} 重算 {got[k]} != 证据 {exp[k]}")
    return errs


def verify_evidence(ev_path: Path, work: Path | None) -> int:
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    errs = _verify_static(ev)
    if work is not None and work.exists():
        errs += _verify_against_work(ev, work)
        mode = "静态 + 采集目录逐项重算"
    else:
        mode = "仅静态（未提供/不存在 --work 采集目录）"
    if errs:
        print(f"✗ 接触轴 PD 证据复核失败（{mode}）：")
        for e in errs:
            print("  -", e)
        return 1
    obs = ev["criterion"]["observed"]
    print(f"✓ 接触轴 PD 证据复核通过（{mode}）")
    for split, seed0, _ in SPLITS:
        o = obs[split]
        print(
            "  {}（seed0 {}）: j0 a={:.2f} R²={:.4f} | dens200 {:.4f} / fricn030 {:.4f} / "
            "fricp030 {:.4f}".format(
                split,
                seed0,
                o["j0_normal_a"],
                o["j0_normal_r2"],
                o["ratio_a"]["dens200"],
                o["ratio_a"]["fricn030"],
                o["ratio_a"]["fricp030"],
            )
        )
    return 0


# ───────────────────────────── CLI ─────────────────────────────


def main() -> int:
    ap = argparse.ArgumentParser(
        description="P2-⑫ 接触轴专用开环接触激励 PD 辨识（TRAINING-PLAN §7.5，report-only）"
    )
    ap.add_argument("--repo", default=str(Path(__file__).resolve().parent.parent))
    ap.add_argument("--work", default="/tmp/contact-pd", help="采集/分析工作目录")
    ap.add_argument(
        "--out", default="evidence/contact-identify.json", help="证据输出路径"
    )
    ap.add_argument("--collect", action="store_true", help="重新采集 main+holdout（约 30s）")
    ap.add_argument("--engine-commit", default=None, help="证据中记录的引擎提交（默认 git HEAD）")
    ap.add_argument("--verify", metavar="EVIDENCE", help="复核已有证据 JSON")
    args = ap.parse_args()

    repo = Path(args.repo).resolve()
    work = Path(args.work).resolve()
    out = Path(args.out)
    if not out.is_absolute():
        out = repo / out

    if args.verify:
        w = work if work.exists() else None
        return verify_evidence(Path(args.verify), w)

    if args.collect:
        collect_all(repo, work)

    if not work.exists():
        print(f"✗ 采集目录不存在：{work}（先 --collect）", file=sys.stderr)
        return 2

    ev = build_evidence(repo, work, args.engine_commit)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(ev, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    crit = ev["criterion"]
    print(f"✓ 已写出 {out}（schema {ev['schema']}）")
    for split, seed0, _ in SPLITS:
        o = crit["observed"][split]
        print(
            "  {}（seed0 {}）: j0 a={:.2f} R²={:.4f} | 比值 dens200={:.4f} fricn030={:.4f} "
            "fricp030={:.4f} | holding 转移 {}".format(
                split,
                seed0,
                o["j0_normal_a"],
                o["j0_normal_r2"],
                o["ratio_a"]["dens200"],
                o["ratio_a"]["fricn030"],
                o["ratio_a"]["fricp030"],
                o["holding_transitions"],
            )
        )
    for c in crit["checks"]:
        print(f"  {'✓' if c['pass'] else '✗'} {c['id']}: {c['observed']}（{c['expect']}）")
    print(f"  判据 verdict: {crit['verdict']}（report-only；不设硬闸、不进 success）")
    return 0 if crit["verdict"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())