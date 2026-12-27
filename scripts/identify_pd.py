#!/usr/bin/env python3
"""P2-⑩ PD 参数辨识（TRAINING-PLAN §7.4 第五道检查）——离线辨识脚本。

引擎的驱动律已知（rigid3d 的 kp/kd 伺服），不必用神经网络去逼近它，直接回归：

    qdd ≈ a·(cmd − q) + b·qd + c        qdd = (qd[t+1] − qd[t]) / dt
    a = kp / I_eff（等效刚度/惯量比），b = −kd / I_eff（等效阻尼/惯量比）

每关节一路 OLS（含截距 c 吸收重力常值），12 集池化，纯 f64 正规方程求解。
**只依赖 Python 标准库**：一次 3×3 求解，毫秒级，不训练任何模型，不需要 torch/numpy。

用法（仓库根目录）：

    # 1) 采集全部档位（开环激励 9 档 + 接触闭环探索 4 档；约 10 秒）
    python3 scripts/identify_pd.py --collect --work /tmp/pd-identify

    # 2) 生成 evidence/pd-identify.json
    python3 scripts/identify_pd.py --work /tmp/pd-identify --out evidence/pd-identify.json

    # 3) 复核（静态判据 + 若采集目录在则逐项重算比对）
    python3 scripts/identify_pd.py --verify evidence/pd-identify.json --work /tmp/pd-identify

口径与边界（report-only，不设硬闸、不进 success、不改任何执行路径）：
  * 开环激励：`--excite`（Policy::Smoke 正弦，动作不看观测），周期 12 tick、幅值 0.15 rad；
    前 140 tick 为 settle，不计入回归（过渡段）。
  * 质量轴：mass ×0.90 / ×1.10 / ×2.00 —— j0 的 a 应随质量单调下降/上升；
  * 步长轴：dt ×0.95 / ×1.05 / ×1.30 —— **dt 用缩放后的真实步长**（eval_report 的 `dt`
    是名义值，真实缩放见 `randomization` 的 `perturb=dt_x0.9500`），否则会把缩放误当增益；
  * 接触轴：开环正弦从不接触方块 → friction/density 在自由空间逐位不可见；闭环 holding
    段回归仅作探索性记录（状态分布随参数漂移、非单调），**不纳入判据**。

证据里的 `engine_commit` / `source_tree_sha256` 标定测量时的源码；当前脚本只读
`embodied_sim_collect` 产出的 `lerobot-v21` JSONL、`eval_report.json`、`pd_report.json`。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

SCHEMA = "oriera.pd_identify/2"
SPEC_REL = "crates/oriera-embodied/specs/official/tabletop-4dof-pick.json"
BIN_REL = "target/release/examples/embodied_sim_collect"
GOLD_SPEC_HASH = "c90869dcf6a04875"

EPISODES = 12
SEED0 = 1000
EXCITE_PERIOD = 12
EXCITE_AMP = 0.15
SETTLE_SKIP = 140  # tick；Policy::Smoke 前 120 tick 在 home，再留 20 tick 余量

# 开环激励档位：name -> (args, human label)
OPEN_CONFIGS = [
    ("normal", [], "标称"),
    ("mass090", ["--mass-scale", "0.90"], "mass ×0.90"),
    ("mass110", ["--mass-scale", "1.10"], "mass ×1.10"),
    ("mass200", ["--mass-scale", "2.00"], "mass ×2.00"),
    ("dt095", ["--dt-scale", "0.95"], "dt ×0.95"),
    ("dt105", ["--dt-scale", "1.05"], "dt ×1.05"),
    ("dt130", ["--dt-scale", "1.30"], "dt ×1.30"),
    ("dens200", ["--density-scale", "2.00"], "density ×2.00"),
    ("fricn030", ["--friction-delta", "-0.30"], "friction −0.30"),
]

# 接触闭环探索档位（无 --excite；只看 holding == true 的转移）
CONTACT_CONFIGS = [
    ("normal", [], "标称"),
    ("dens200", ["--density-scale", "2.00"], "density ×2.00"),
    ("fricn030", ["--friction-delta", "-0.30"], "friction −0.30"),
    ("fricp030", ["--friction-delta", "+0.30"], "friction +0.30"),
]

# 判据阈值（j0 = 基座/肩关节；report-only）
THRESHOLDS = {
    "mass090_ratio_min": 1.03,   # +10% 质量 → kp/I 至少 +3%
    "mass110_ratio_max": 0.97,   # −10% 质量 → kp/I 至少 −3%
    "mass200_ratio_max": 0.80,   # +100% 质量 → kp/I 明显下降
    "dt095_ratio_min": 1.01,     # dt −5% → 至少 +1%
    "dt105_ratio_max": 0.99,     # dt +5% → 至少 −1%
    "min_j0_r2": 0.99,           # 判据档 j0 回归拟合优度下限
    "free_space_contact_abs_rel": 1e-6,
}

# R² 拟合质量门槛只压在目标量级档位（mass±10% / dt±5% + 标称）；
# mass200 / dt130 是超阈值压力档，只要求方向正确，不参与 R² 门槛。
QUALITY_CONFIGS = ["normal", "mass090", "mass110", "dt095", "dt105"]

# 测量时的引擎源码锚点（用于 source_tree_sha256；证据里的 commit 是 HEAD）
SOURCE_ANCHOR_FILES = [
    "crates/oriera-embodied/src/embodied_env/validity.rs",
    "crates/oriera-embodied/src/embodied_env/env.rs",
    "crates/oriera-embodied/src/embodied_env.rs",
    "crates/oriera-agent/examples/embodied_sim_collect.rs",
    "scripts/identify_pd.py",
]


# ───────────────────────────── 数据读取 / OLS ─────────────────────────────


def _episode_dir(run_dir: Path) -> Path:
    return run_dir / "lerobot-v21" / "data" / "chunk-000"


def _real_dt(run_dir: Path) -> tuple[float, float]:
    """返回 (真实步长, dt_scale)。eval_report.dt 是名义值，缩放藏在 randomization。"""
    rep = json.loads((run_dir / "eval_report.json").read_text(encoding="utf-8"))
    nominal = float(rep["dt"])
    rand = str(rep.get("randomization", ""))
    m = re.search(r"dt_x([0-9]+(?:\.[0-9]+)?)", rand)
    scale = float(m.group(1)) if m else 1.0
    return nominal * scale, scale


def _solve_3x3(m: list[list[float]], rhs: list[float]) -> list[float] | None:
    """高斯消元（列主元）解 3×3；与 Rust PdJointAccum::fit 同一算法。"""
    a = [list(m[i]) + [rhs[i]] for i in range(3)]
    for col in range(3):
        piv = max(range(col, 3), key=lambda r: abs(a[r][col]))
        if abs(a[piv][col]) < 1e-12:
            return None
        a[col], a[piv] = a[piv], a[col]
        d = a[col][col]
        for j in range(col, 4):
            a[col][j] /= d
        for r in range(3):
            if r == col:
                continue
            f = a[r][col]
            if f != 0.0:
                for j in range(col, 4):
                    a[r][j] -= f * a[col][j]
    beta = [a[i][3] for i in range(3)]
    return beta if all(abs(v) != float("inf") and v == v for v in beta) else None


class JointOLS:
    """单关节 3×3 正规方程累计器：y ≈ a·(cmd−q) + b·qd + c。"""

    def __init__(self) -> None:
        self.n = 0
        self.m = [[0.0] * 3 for _ in range(3)]
        self.rhs = [0.0, 0.0, 0.0]
        self.sum_y = 0.0
        self.sum_yy = 0.0

    def push(self, x: tuple[float, float, float], y: float) -> None:
        self.n += 1
        for i in range(3):
            self.rhs[i] += x[i] * y
            for j in range(3):
                self.m[i][j] += x[i] * x[j]
        self.sum_y += y
        self.sum_yy += y * y

    def fit(self) -> dict | None:
        if self.n < 3:
            return None
        beta = _solve_3x3(self.m, self.rhs)
        if beta is None:
            return None
        sse = self.sum_yy
        for i in range(3):
            sse -= 2.0 * beta[i] * self.rhs[i]
            for j in range(3):
                sse += beta[i] * self.m[i][j] * beta[j]
        sst = self.sum_yy - self.sum_y * self.sum_y / self.n
        r2 = max(-1.0, min(1.0, 1.0 - sse / sst)) if sst > 1e-12 else 0.0
        return {
            "a": beta[0],
            "b": beta[1],
            "intercept": beta[2],
            "r2": r2,
            "samples": self.n,
        }


def _read_rows(ep_file: Path) -> list[dict]:
    rows = []
    with ep_file.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def _accumulate_episode(
    accum: list[JointOLS],
    rows: list[dict],
    dt: float,
    skip: int,
    holding_only: bool,
) -> int:
    """把一集 qd 差分回折进各关节累计器；返回本集采纳的转移数。"""
    used = 0
    # 需要 t 与 t+1 两帧；最后一帧没有下一帧
    for k in range(max(skip, 0), len(rows) - 1):
        st = rows[k]["observation.state"]
        nx = rows[k + 1]["observation.state"]
        act = rows[k]["action"]
        if holding_only and float(st[18]) <= 0.5:
            continue
        dof = len(accum)
        if len(st) < 2 * dof or len(nx) < 2 * dof or len(act) < dof:
            continue
        for j in range(dof):
            q = float(st[j])
            qd = float(st[dof + j])
            qd_next = float(nx[dof + j])
            cmd = float(act[j])
            qdd = (qd_next - qd) / dt
            accum[j].push((cmd - q, qd, 1.0), qdd)
        used += 1
    return used


def analyze_run(run_dir: Path, skip: int, holding_only: bool = False) -> dict:
    """对单个采集目录做 12 集池化 OLS + 逐集离散度（可对 holding 段过滤）。"""
    if not (run_dir / "eval_report.json").exists():
        raise FileNotFoundError(f"缺 eval_report.json：{run_dir}")
    dt, dt_scale = _real_dt(run_dir)
    ep_files = sorted(_episode_dir(run_dir).glob("episode_*.jsonl"))
    if not ep_files:
        raise FileNotFoundError(f"缺 episode_*.jsonl：{_episode_dir(run_dir)}")

    # 取 DOF：从第一集第一行 action 长度推断（tabletop 为 4；夹爪是第 5 维）
    first = _read_rows(ep_files[0])
    if not first:
        raise ValueError(f"空 episode：{ep_files[0]}")
    dof = max(1, len(first[0]["action"]) - 1)

    pooled = [JointOLS() for _ in range(dof)]
    ep_stats = [[JointOLS() for _ in range(dof)] for _ in ep_files]
    per_ep_joints: list[list[dict | None]] = []
    transitions = 0
    for ei, ep in enumerate(ep_files):
        rows = first if ei == 0 else _read_rows(ep)
        used = _accumulate_episode(pooled, rows, dt, skip, holding_only)
        _accumulate_episode(ep_stats[ei], rows, dt, skip, holding_only)
        transitions += used
        per_ep_joints.append([acc.fit() for acc in ep_stats[ei]])

    joints = []
    for j in range(dof):
        fit = pooled[j].fit()
        if fit is None:
            joints.append(
                {
                    "joint": j,
                    "solved": False,
                    "a": 0.0,
                    "b": 0.0,
                    "intercept": 0.0,
                    "r2": 0.0,
                    "samples": pooled[j].n,
                }
            )
        else:
            joints.append({"joint": j, "solved": True, **fit})

    return {
        "dt_real": dt,
        "dt_scale": dt_scale,
        "episodes": len(ep_files),
        "transitions_pooled": transitions,
        "dof": dof,
        "joints": joints,
        "per_episode": per_ep_joints,
    }


def _episode_spread(analysis: dict, joint: int, key: str) -> float:
    vals = [
        float(ep[joint][key])
        for ep in analysis["per_episode"]
        if ep[joint] is not None and ep[joint].get("solved", True)
    ]
    if len(vals) < 2:
        return 0.0
    mean = sum(vals) / len(vals)
    return (sum((v - mean) ** 2 for v in vals) / (len(vals) - 1)) ** 0.5


def _rel_diff(a: float, b: float) -> float:
    if b == 0.0:
        return 0.0 if a == 0.0 else float("inf")
    return (a - b) / abs(b)


def build_config(run_dir: Path, label: str, args: list[str], baseline: dict | None) -> dict:
    an = analyze_run(run_dir, skip=SETTLE_SKIP, holding_only=False)
    joints = an["joints"]
    ratios_a = None
    ratios_b = None
    if baseline is not None:
        ratios_a = [
            _rel_diff(j["a"], b["a"]) + 1.0 for j, b in zip(joints, baseline["joints"])
        ]
        ratios_b = [
            _rel_diff(j["b"], b["b"]) + 1.0 for j, b in zip(joints, baseline["joints"])
        ]

    cfg = {
        "label": label,
        "args": args,
        "dt_real": an["dt_real"],
        "dt_scale": an["dt_scale"],
        "episodes": an["episodes"],
        "transitions_per_episode": an["transitions_pooled"] // an["episodes"],
        "samples_per_joint": joints[0]["samples"],
        "joints": joints,
    }
    if ratios_a is not None:
        cfg["ratio_a_vs_normal"] = ratios_a
        cfg["ratio_b_vs_normal"] = ratios_b
    cfg["episode_spread"] = {
        "j0_a_std": _episode_spread(an, 0, "a"),
        "j0_b_std": _episode_spread(an, 0, "b"),
        "j0_a_all_equal": len(
            {round(ep[0]["a"], 9) for ep in an["per_episode"] if ep[0] is not None}
        )
        == 1,
    }

    # Rust 在线报告交叉核对（同一逻辑，累计含 settle 过渡；差异应在 0.5% 内）
    online_path = run_dir / "pd_report.json"
    if online_path.exists():
        online = json.loads(online_path.read_text(encoding="utf-8"))
        oj = online.get("summary", {}).get("joints", [])
        if oj and oj[0].get("solved"):
            cfg["rust_online"] = {
                "schema": online.get("schema"),
                "transitions": online.get("summary", {}).get("transitions"),
                "j0_a": oj[0]["a"],
                "j0_b": oj[0]["b"],
                "j0_r2": oj[0]["r2"],
                "j0_a_rel_diff_vs_offline": _rel_diff(oj[0]["a"], joints[0]["a"]),
                "j0_b_rel_diff_vs_offline": _rel_diff(oj[0]["b"], joints[0]["b"]),
            }
    return cfg


# ───────────────────────────── 接触轴探索 ─────────────────────────────


def build_contact_section(contact_root: Path, open_configs: dict) -> dict:
    section: dict = {
        "status": "exploratory_only",
        "usable_as_criterion": False,
        "filter": "observation.state[18] > 0.5（holding == true）",
        "conclusion": (
            "自由空间开环激励对 friction/density 逐位不敏感（dens200/fricn030 的 a/b 与 normal 完全相同）："
            "无接触时摩擦不作用、密度只改被操作物体。闭环 holding==true 段的回归受策略轨迹随参数漂移、"
            "样本分布偏移影响，数值非单调且拟合不稳，不能作为判据；接触轴需专门的开环接触激励协议，"
            "本轮不纳入 j0 判据。"
        ),
    }
    # 自由空间不变性（用开环档位）
    inv = {}
    normal = open_configs["normal"]
    for name in ("dens200", "fricn030"):
        c = open_configs.get(name)
        if not c:
            continue
        inv[name] = {
            "j0_a_rel_diff": _rel_diff(c["joints"][0]["a"], normal["joints"][0]["a"]),
            "j0_b_rel_diff": _rel_diff(c["joints"][0]["b"], normal["joints"][0]["b"]),
            "all_joints_a_rel_diff": [
                _rel_diff(x["a"], y["a"])
                for x, y in zip(c["joints"], normal["joints"])
            ],
        }
    section["free_space_invariance"] = inv

    # 闭环 holding 段探索
    holding: dict = {}
    base_hold = None
    for name, _, _label in CONTACT_CONFIGS:
        d = contact_root / name
        if not (d / "eval_report.json").exists():
            continue
        an = analyze_run(d, skip=0, holding_only=True)
        joints = an["joints"]
        rec = {
            "holding_transitions": an["transitions_pooled"],
            "holding_transitions_per_episode": an["transitions_pooled"] // an["episodes"],
            "joints": joints,
        }
        if name == "normal":
            base_hold = rec
        holding[name] = rec
    if base_hold is not None:
        for name, rec in holding.items():
            rec["ratio_a_vs_normal"] = [
                _rel_diff(x["a"], y["a"]) + 1.0
                for x, y in zip(rec["joints"], base_hold["joints"])
            ]
            rec["ratio_b_vs_normal"] = [
                _rel_diff(x["b"], y["b"]) + 1.0
                for x, y in zip(rec["joints"], base_hold["joints"])
            ]
    section["holding_segments"] = holding
    return section


# ───────────────────────────── 判据 ─────────────────────────────


def evaluate_criterion(configs: dict) -> dict:
    n = configs["normal"]["joints"][0]
    m09 = configs["mass090"]["joints"][0]
    m11 = configs["mass110"]["joints"][0]
    m20 = configs["mass200"]["joints"][0]
    d095 = configs["dt095"]["joints"][0]
    d105 = configs["dt105"]["joints"][0]

    r = {
        "mass090": m09["a"] / n["a"] if n["a"] else 0.0,
        "mass110": m11["a"] / n["a"] if n["a"] else 0.0,
        "mass200": m20["a"] / n["a"] if n["a"] else 0.0,
        "dt095": d095["a"] / n["a"] if n["a"] else 0.0,
        "dt105": d105["a"] / n["a"] if n["a"] else 0.0,
    }
    delta = {k: (v - 1.0) * 100.0 for k, v in r.items()}
    checks: list[dict] = []

    def add(cid: str, observed, expect: str, ok: bool, detail: str = "") -> None:
        checks.append(
            {"id": cid, "observed": observed, "expect": expect, "pass": bool(ok), "detail": detail}
        )

    add(
        "mass090_ratio_min",
        round(r["mass090"], 6),
        f">= {THRESHOLDS['mass090_ratio_min']}",
        r["mass090"] >= THRESHOLDS["mass090_ratio_min"],
        f"质量 ×0.90 → j0 a {delta['mass090']:+.2f}%",
    )
    add(
        "mass110_ratio_max",
        round(r["mass110"], 6),
        f"<= {THRESHOLDS['mass110_ratio_max']}",
        r["mass110"] <= THRESHOLDS["mass110_ratio_max"],
        f"质量 ×1.10 → j0 a {delta['mass110']:+.2f}%",
    )
    add(
        "mass200_ratio_max",
        round(r["mass200"], 6),
        f"<= {THRESHOLDS['mass200_ratio_max']}",
        r["mass200"] <= THRESHOLDS["mass200_ratio_max"],
        f"质量 ×2.00 → j0 a {delta['mass200']:+.2f}%",
    )
    add(
        "mass_ratio_monotonic",
        [round(r["mass090"], 4), 1.0, round(r["mass110"], 4), round(r["mass200"], 4)],
        "mass090 > normal(1) > mass110 > mass200",
        r["mass090"] > 1.0 > r["mass110"] > r["mass200"],
        "j0 的质量方向单调",
    )
    add(
        "dt095_ratio_min",
        round(r["dt095"], 6),
        f">= {THRESHOLDS['dt095_ratio_min']}",
        r["dt095"] >= THRESHOLDS["dt095_ratio_min"],
        f"dt ×0.95（真实 dt 缩放）→ j0 a {delta['dt095']:+.2f}%",
    )
    add(
        "dt105_ratio_max",
        round(r["dt105"], 6),
        f"<= {THRESHOLDS['dt105_ratio_max']}",
        r["dt105"] <= THRESHOLDS["dt105_ratio_max"],
        f"dt ×1.05（真实 dt 缩放）→ j0 a {delta['dt105']:+.2f}%",
    )
    min_r2 = min(configs[k]["joints"][0]["r2"] for k in QUALITY_CONFIGS)
    add(
        "j0_r2_min",
        round(min_r2, 6),
        f">= {THRESHOLDS['min_j0_r2']}",
        min_r2 >= THRESHOLDS["min_j0_r2"],
        "normal / mass±10% / dt±5% 的 j0 拟合 R²（mass200 为超阈值压力档，"
        "R²=" + f"{configs['mass200']['joints'][0]['r2']:.4f}" + "，仅作方向参考）",
    )
    inv_ok = True
    inv_obs = {}
    for name in ("dens200", "fricn030"):
        if name not in configs:
            continue
        c = configs[name]["joints"]
        nn = configs["normal"]["joints"]
        worst = 0.0
        for x, y in zip(c, nn):
            worst = max(worst, abs(_rel_diff(x["a"], y["a"])), abs(_rel_diff(x["b"], y["b"])))
        inv_obs[name] = worst
        inv_ok = inv_ok and worst <= THRESHOLDS["free_space_contact_abs_rel"]
    add(
        "free_space_contact_invariance",
        {k: float(f"{v:.3g}") for k, v in inv_obs.items()},
        f"abs(rel) <= {THRESHOLDS['free_space_contact_abs_rel']}",
        inv_ok,
        "开环自由空间段 friction/density 与标称逐位一致（接触轴需单独协议）",
    )

    return {
        "id": "j0_pd_identify_separation@v1",
        "report_only": True,
        "target": "j0（基座/肩关节）的 a = kp/I_eff 相对标称比值；离线 skip=140 后池化 OLS",
        "thresholds": THRESHOLDS,
        "observed": {
            "j0_normal_a": n["a"],
            "j0_normal_b": n["b"],
            "j0_normal_r2": n["r2"],
            "ratio_a": {k: round(v, 6) for k, v in r.items()},
            "delta_pct": {k: round(v, 3) for k, v in delta.items()},
        },
        "checks": checks,
        "verdict": "pass" if all(c["pass"] for c in checks) else "fail",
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
            "  cargo build --release -p oriera-agent --example embodied_sim_collect \\\n"
            "    --features rigid3d,cam,spec,urdf"
        )
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True, exist_ok=True)

    base_open = [
        str(binary), "--task", "pick_place", "--spec", SPEC_REL,
        "--episodes", str(EPISODES), "--seed0", str(SEED0), "--gate", "report",
        "--excite", "--excite-period", str(EXCITE_PERIOD),
        "--excite-amp", str(EXCITE_AMP), "--pd-identify",
    ]
    for name, extra, _ in OPEN_CONFIGS:
        out = work / name
        _run(base_open + extra + ["--out", str(out)], repo)

    base_contact = [
        str(binary), "--task", "pick_place", "--spec", SPEC_REL,
        "--episodes", str(EPISODES), "--seed0", str(SEED0), "--gate", "report",
    ]
    for name, extra, _ in CONTACT_CONFIGS:
        out = work / "contact" / name
        _run(base_contact + extra + ["--out", str(out)], repo)


# ───────────────────────────── 证据装配 ─────────────────────────────


def _git(repo: Path, *args: str) -> str:
    try:
        r = subprocess.run(
            ["git", "-C", str(repo), *args], capture_output=True, text=True, check=False
        )
        return r.stdout.strip()
    except OSError:
        return ""


def _source_tree_sha256(repo: Path) -> str:
    h = hashlib.sha256()
    for rel in SOURCE_ANCHOR_FILES:
        p = repo / rel
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        if p.exists():
            h.update(p.read_bytes())
        h.update(b"\0")
    return h.hexdigest()


def build_evidence(repo: Path, work: Path, engine_commit: str | None = None) -> dict:
    configs: dict = {}
    for name, args, label in OPEN_CONFIGS:
        run = work / name
        if not run.exists():
            raise FileNotFoundError(f"缺采集目录：{run}（先 --collect）")
        configs[name] = build_config(
            run, label, args, configs.get("normal") if name != "normal" else None
        )
        if name != "normal":
            # baseline 已在 configs['normal'] 中，且 ratio 字段按它计算
            pass

    criterion = evaluate_criterion(configs)
    contact_root = work / "contact"
    contact = build_contact_section(contact_root, configs)

    spec_hash = json.loads(
        (work / "normal" / "eval_report.json").read_text(encoding="utf-8")
    ).get("spec_hash", "")
    protocol = json.loads(
        (work / "normal" / "eval_report.json").read_text(encoding="utf-8")
    ).get("protocol", {})

    commit = engine_commit or _git(repo, "rev-parse", "HEAD") or "unknown"
    dirty = bool(_git(repo, "status", "--porcelain"))
    version = "oriera-engine/0.13.0"

    return {
        "schema": SCHEMA,
        "supersedes": "oriera.pd_identify/1（commit 73939b3；旧引擎系数在当前引擎不可复现，已由本证据取代）",
        "method": (
            "开环正弦激励（--excite --excite-period 12 --excite-amp 0.15，前 140 tick settle 后"
            "取转移，12 集池化）；每关节单变量 OLS：qdd = a·(cmd−q) + b·qd + c，"
            "qdd=(qd_{t+1}−qd_t)/dt（dt 为缩放后的真实步长）；a=kp/I_eff，b=−kd/I_eff"
        ),
        "engine": {
            "version": version,
            "commit": commit,
            "dirty": dirty,
            "note": (
                "commit 为 P2-⑩ 远端首版提交（或测量时 HEAD）；dirty=true 表示测量源码"
                "含未提交/后续等价修复，实际测量源码以 source_tree_sha256 + source_anchor_files 为准"
            ),
            "source_tree_sha256": _source_tree_sha256(repo),
            "source_anchor_files": SOURCE_ANCHOR_FILES,
        },
        "protocol": {
            "task": "pick_place",
            "spec": SPEC_REL,
            "spec_hash": spec_hash,
            "spec_hash_expected": GOLD_SPEC_HASH,
            "episodes": EPISODES,
            "seed0": SEED0,
            "gate": "report",
            "collect_protocol": {
                "id": protocol.get("id"),
                "parameter_hash": protocol.get("parameter_hash"),
                "note": "--gate report + --excite/--pd-identify 是派生报告口径；不改 success 谓词",
            },
            "excitation": {
                "excite": True,
                "period_ticks": EXCITE_PERIOD,
                "amp_rad": EXCITE_AMP,
                "settle_ticks_skipped": SETTLE_SKIP,
                "policy": "Policy::Smoke（开环正弦，动作不看观测）",
            },
        },
        "criterion": criterion,
        "configs": configs,
        "contact_axis_exploratory": contact,
        "reproduce": {
            "collect": "python3 scripts/identify_pd.py --collect --work /tmp/pd-identify",
            "build": "python3 scripts/identify_pd.py --work /tmp/pd-identify --out evidence/pd-identify.json",
            "verify": "python3 scripts/identify_pd.py --verify evidence/pd-identify.json --work /tmp/pd-identify",
            "binary": BIN_REL,
            "note": "证据不依赖训练环境；只需 Python 标准库 + 已构建的 embodied_sim_collect",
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
    if crit.get("report_only") is not True:
        errs.append("criterion.report_only 必须为 true")
    if crit.get("verdict") != "pass":
        errs.append(f"criterion.verdict={crit.get('verdict')}（期望 pass）")
    for c in crit.get("checks", []):
        if c.get("pass") is not True:
            errs.append(f"criterion check 失败：{c.get('id')} observed={c.get('observed')}")
    if ev.get("protocol", {}).get("spec_hash") != GOLD_SPEC_HASH:
        errs.append("spec_hash 不是金标 c90869dcf6a04875")
    for name, _, _ in OPEN_CONFIGS:
        if name not in ev.get("configs", {}):
            errs.append(f"缺配置：{name}")
    # 关键分离度自检（与判据阈值无关的硬事实）
    cfgs = ev.get("configs", {})
    try:
        n_a = cfgs["normal"]["joints"][0]["a"]
        r09 = cfgs["mass090"]["joints"][0]["a"] / n_a
        r11 = cfgs["mass110"]["joints"][0]["a"] / n_a
        r095 = cfgs["dt095"]["joints"][0]["a"] / n_a
        r105 = cfgs["dt105"]["joints"][0]["a"] / n_a
        if not (r09 > 1.03 and r11 < 0.97):
            errs.append(f"mass±10% 分离度不足：{r09:.4f} / {r11:.4f}")
        if not (r095 > 1.01 and r105 < 0.99):
            errs.append(f"dt±5% 分离度不足：{r095:.4f} / {r105:.4f}")
    except (KeyError, IndexError, ZeroDivisionError, TypeError) as e:
        errs.append(f"证据字段缺失：{e}")
    return errs


def _verify_against_work(ev: dict, work: Path) -> list[str]:
    errs: list[str] = []
    for name, args, label in OPEN_CONFIGS:
        run = work / name
        if not run.exists():
            errs.append(f"缺采集目录：{run}")
            continue
        got = build_config(run, label, args, None)
        exp = ev["configs"].get(name)
        if exp is None:
            errs.append(f"证据缺配置：{name}")
            continue
        for gj, ej in zip(got["joints"], exp["joints"]):
            for k in ("a", "b", "intercept", "r2"):
                if not _close(float(gj[k]), float(ej[k])):
                    errs.append(f"{name} j{gj['joint']} {k} 重算 {gj[k]} != 证据 {ej[k]}")
            if int(gj["samples"]) != int(ej["samples"]):
                errs.append(f"{name} j{gj['joint']} samples 不一致")
        if got["transitions_per_episode"] != exp["transitions_per_episode"]:
            errs.append(f"{name} transitions_per_episode 不一致")
    # 接触探索段（若采集了）
    contact_root = work / "contact"
    if contact_root.exists() and "contact_axis_exploratory" in ev:
        got_contact = build_contact_section(contact_root, ev["configs"])
        exp_hold = ev.get("contact_axis_exploratory", {}).get("holding_segments", {})
        for name, rec in exp_hold.items():
            if name not in got_contact.get("holding_segments", {}):
                errs.append(f"接触探索缺 {name}")
                continue
            grec = got_contact["holding_segments"][name]
            if grec["holding_transitions"] != rec["holding_transitions"]:
                errs.append(f"接触探索 {name} holding_transitions 不一致")
            for gj, ej in zip(grec["joints"], rec["joints"]):
                for k in ("a", "b", "r2"):
                    if not _close(float(gj[k]), float(ej[k])):
                        errs.append(f"接触探索 {name} j{gj['joint']} {k} 不一致")
    return errs


def verify_evidence(ev_path: Path, work: Path | None, repo: Path) -> int:
    ev = json.loads(ev_path.read_text(encoding="utf-8"))
    errs = _verify_static(ev)
    if work is not None and work.exists():
        errs += _verify_against_work(ev, work)
        mode = "静态 + 采集目录逐项重算"
    else:
        mode = "仅静态（未提供/不存在 --work 采集目录）"
    if errs:
        print(f"✗ PD 证据复核失败（{mode}）：")
        for e in errs:
            print("  -", e)
        return 1
    crit = ev["criterion"]["observed"]
    print(f"✓ PD 证据复核通过（{mode}）")
    print(
        "  j0 a={:.2f} b={:.2f} R²={:.4f} | mass090 {:.4f} / mass110 {:.4f} / "
        "dt095 {:.4f} / dt105 {:.4f}".format(
            crit["j0_normal_a"],
            crit["j0_normal_b"],
            crit["j0_normal_r2"],
            crit["ratio_a"]["mass090"],
            crit["ratio_a"]["mass110"],
            crit["ratio_a"]["dt095"],
            crit["ratio_a"]["dt105"],
        )
    )
    return 0


# ───────────────────────────── CLI ─────────────────────────────


def main() -> int:
    ap = argparse.ArgumentParser(description="P2-⑩ PD 参数辨识（TRAINING-PLAN §7.4，report-only）")
    ap.add_argument("--repo", default=str(Path(__file__).resolve().parent.parent))
    ap.add_argument("--work", default="/tmp/pd-identify", help="采集/分析工作目录")
    ap.add_argument("--out", default="evidence/pd-identify.json", help="证据输出路径")
    ap.add_argument("--collect", action="store_true", help="重新采集全部档位（约 10s）")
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
        return verify_evidence(Path(args.verify), w, repo)

    if args.collect:
        collect_all(repo, work)

    if not work.exists():
        print(f"✗ 采集目录不存在：{work}（先 --collect）", file=sys.stderr)
        return 2

    ev = build_evidence(repo, work, args.engine_commit)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(ev, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")

    crit = ev["criterion"]
    obs = crit["observed"]
    print(f"✓ 已写出 {out}（schema {ev['schema']}）")
    print(
        "  j0: a={:.2f} b={:.2f} R²={:.4f} | 比值 mass090={:.4f} mass110={:.4f} "
        "mass200={:.4f} dt095={:.4f} dt105={:.4f}".format(
            obs["j0_normal_a"],
            obs["j0_normal_b"],
            obs["j0_normal_r2"],
            obs["ratio_a"]["mass090"],
            obs["ratio_a"]["mass110"],
            obs["ratio_a"]["mass200"],
            obs["ratio_a"]["dt095"],
            obs["ratio_a"]["dt105"],
        )
    )
    for c in crit["checks"]:
        print(f"  {'✓' if c['pass'] else '✗'} {c['id']}: {c['observed']}（{c['expect']}）")
    print(f"  判据 verdict: {crit['verdict']}（report-only；不设硬闸、不进 success）")
    return 0 if crit["verdict"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())