#!/usr/bin/env python3
"""TRAINING-PLAN M0·b — dynamics residual probe (D1).

Trains a small MLP that predicts `Δobs` from `(obs_t, action_t)`:

    f: R^26 -> R^21     26 = 21 obs + 5 action      21 = Δ21 obs

and exports it as a packed f32 blob that `crates/oriera-embodied` embeds
(`assets/residual_probe_v1.bin`) so `validity.rs` can score a rollout's
dynamics consistency **in pure Rust, report-only**.

Why a residual model at all: `validity.rs` only owns *geometric*
admissibility (intersect / support / reachable — three static gates on
the scene). Nothing checks whether the *trajectory* is dynamically
consistent. A residual probe turns each step into a scalar "how much
does this transition deviate from the transitions this engine produced
under nominal physics" — which is exactly what a perturbation test needs
to detect mass / friction / timestep tampering.

Reproduce (one command, from the repo root):

    python3 scripts/train_residual_probe.py --run /tmp/native-run

Writes:
    crates/oriera-embodied/assets/residual_probe_v1.bin       (weights)
    crates/oriera-embodied/assets/residual_probe_v1.meta.json (six-tuple)
    <evidence>/residual-train.json                            (this run)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import subprocess
import sys
import time
from pathlib import Path

import numpy as np

OBS_DIM = 21
ACT_DIM = 5


# --------------------------------------------------------------------------
# provenance
# --------------------------------------------------------------------------


def git(*args: str, cwd: Path) -> str:
    try:
        return subprocess.run(
            ["git", *args], cwd=cwd, capture_output=True, text=True, check=True
        ).stdout.strip()
    except Exception:
        return ""


def engine_commit(repo: Path) -> str:
    sha = git("rev-parse", "HEAD", cwd=repo)
    dirty = git("status", "--porcelain", cwd=repo)
    if not sha:
        return "unknown"
    return sha + ("-dirty" if dirty else "")


def dataset_core_digest(run: Path) -> str:
    """Hash of the *data core*: every episode jsonl, in sorted order.

    Not the whole tree — camera PNGs and meta bookkeeping are excluded so
    the digest answers "is this the same trajectory data" rather than
    "is this the same directory".
    """
    files = sorted((run / "lerobot-v21" / "data").rglob("*.jsonl"))
    if not files:
        raise SystemExit(f"no episode jsonl under {run}/lerobot-v21/data")
    h = hashlib.sha256()
    for f in files:
        h.update(f.name.encode())
        h.update(b"\0")
        h.update(hashlib.sha256(f.read_bytes()).digest())
    return h.hexdigest()


def spec_hash_of(run: Path) -> str:
    for name in ("lerobot-v21/meta/oriera_receipt.json", "run_manifest.json"):
        p = run / name
        if not p.exists():
            continue
        try:
            d = json.loads(p.read_text())
        except Exception:
            continue
        for key in ("spec_hash", "spec_hash_hex"):
            if isinstance(d.get(key), str):
                return d[key]
        prov = d.get("provenance") or {}
        if isinstance(prov.get("spec_hash"), str):
            return prov["spec_hash"]
    return "unknown"


# --------------------------------------------------------------------------
# data
# --------------------------------------------------------------------------


def load_episodes(run: Path) -> list[tuple[np.ndarray, np.ndarray, np.ndarray]]:
    """→ [(obs[T,21], act[T,5], delta[T-1,21])] per episode, in file order."""
    out = []
    for f in sorted((run / "lerobot-v21" / "data").rglob("*.jsonl")):
        obs, act = [], []
        with f.open() as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                row = json.loads(line)
                obs.append(row["observation.state"])
                act.append(row["action"])
        o = np.asarray(obs, dtype=np.float32)
        a = np.asarray(act, dtype=np.float32)
        if o.shape[0] < 3:
            continue
        if o.shape[1] != OBS_DIM or a.shape[1] != ACT_DIM:
            raise SystemExit(f"{f.name}: unexpected dims obs={o.shape} act={a.shape}")
        d = o[1:] - o[:-1]  # within-episode only: no boundary pair
        out.append((o, a, d))
    return out


# 探针的**声明域**：只对"物体运动可由观测决定"的转移打分。
#   * 夹持位翻转（holding 0↔1）= 混合系统的模式切换，接触力不在观测里；
#   * 竖直位移 >0.02 m/step（≈1.2 m/s）= 自由飞行/下落，而 obs 没有物体
#     速度与姿态 → 弹道在原理上不可观测。
# 两条都是"观测缺什么"的直接推论，与告警落点无关（阈值先于测量设定）。
HOLDING_IDX = 18
HEIGHT_IDX = 19
BALLISTIC_DH = 0.02
TABLE_MIN_H = 0.45


def domain_mask(obs: np.ndarray) -> np.ndarray:
    """长度 T-1 的布尔掩码：True = 落在探针声明域内（可打分）。

    域 = 台面作业：未发生夹持模式切换、未抛飞（|Δobj_h| ≤ 2cm/step）、
    物体始终不低于台面（obj_h ≥ 0.45m）。三条都是"观测/几何能说什么"
    的边界，不是"告警落在哪"的事后挑选。
    """
    flip = np.abs(np.diff(obs[:, HOLDING_IDX])) > 0.5
    dh = np.diff(obs[:, HEIGHT_IDX])
    off_table = obs[:-1, HEIGHT_IDX].min(axis=0) < TABLE_MIN_H
    off_table = np.minimum(obs[:-1, HEIGHT_IDX], obs[1:, HEIGHT_IDX]) < TABLE_MIN_H
    return ~(flip | (np.abs(dh) > BALLISTIC_DH) | off_table)


def build_matrix(eps, which):
    """→ (X, Y, domain_mask)。X/Y 含全部转移（训练用全部），
    domain_mask 只用于**标定**（阈值只在声明域内的转移上取分位数）。"""
    xs, ys, ms = [], [], []
    for i in which:
        o, a, d = eps[i]
        xs.append(np.concatenate([o[:-1], a[:-1]], axis=1))
        ys.append(d)
        ms.append(domain_mask(o))
    return np.concatenate(xs, 0), np.concatenate(ys, 0), np.concatenate(ms, 0)


# --------------------------------------------------------------------------
# model
# --------------------------------------------------------------------------


def build_torch(hidden: tuple[int, int], seed: int):
    import torch
    from torch import nn

    torch.manual_seed(seed)
    return nn.Sequential(
        nn.Linear(OBS_DIM + ACT_DIM, hidden[0]),
        nn.ReLU(),
        nn.Linear(hidden[0], hidden[1]),
        nn.ReLU(),
        nn.Linear(hidden[1], OBS_DIM),
    )


def export_blob(model, in_mu, in_sd, out_mu, out_sd, alert_rms, alert_median, path: Path) -> int:
    """Pack weights as little-endian f32 with a self-describing header.

    Layout (all LE), version 3:
        magic  b"ORRP" | u16 version=3 | u16 n_layers=3
        u32 dims[4] = (26, h0, h1, 21)
        f32 alert_rms alert_median          <- 两个标定阈值随权重走
        f32 in_mu[26] in_sd[26] out_mu[21] out_sd[21]
        per layer: W[out,in] then b[out]

    v3 vs v2: 多一个**集级**阈值（域内转移中位数的上限）。逐转移阈值管
    瞬变诊断，集级阈值管"整集尺度漂移"——扰动类故障属于后者。
    两者都随权重走：引擎侧不抄任何常量，重训即生效。
    """
    import torch

    layers = []
    for m in model:
        if isinstance(m, torch.nn.Linear):
            layers.append((m.weight.detach().cpu().numpy().astype("<f4"),
                           m.bias.detach().cpu().numpy().astype("<f4")))
    dims = [OBS_DIM + ACT_DIM, layers[0][0].shape[0], layers[1][0].shape[0], OBS_DIM]
    with path.open("wb") as fh:
        fh.write(b"ORRP")
        fh.write(np.uint16(3).tobytes())
        fh.write(np.uint16(len(layers)).tobytes())
        fh.write(np.asarray(dims, dtype="<u4").tobytes())
        fh.write(np.float32(alert_rms).astype("<f4").tobytes())
        fh.write(np.float32(alert_median).astype("<f4").tobytes())
        for arr in (in_mu, in_sd, out_mu, out_sd):
            fh.write(np.asarray(arr, dtype="<f4").tobytes())
        for w, b in layers:
            fh.write(w.tobytes())
            fh.write(b.tobytes())
    return path.stat().st_size


def numpy_forward(blob: Path, x: np.ndarray) -> np.ndarray:
    """Re-implementation of the Rust forward pass — proves the blob parses
    the same way on both sides before we ever compile Rust."""
    raw = blob.read_bytes()
    assert raw[:4] == b"ORRP"
    ver = int(np.frombuffer(raw[4:6], "u2")[0])
    nl = int(np.frombuffer(raw[6:8], "u2")[0])
    dims = np.frombuffer(raw[8:24], "<u4").astype(int)
    off = 24
    if ver >= 2:
        off += 4  # alert_rms
    if ver >= 3:
        off += 4  # alert_median
    def take(n):
        nonlocal off
        a = np.frombuffer(raw[off:off + 4 * n], "<f4").astype(np.float32)
        off += 4 * n
        return a
    in_mu, in_sd = take(dims[0]), take(dims[0])
    out_mu, out_sd = take(OBS_DIM), take(OBS_DIM)
    h = ((x - in_mu) / in_sd).astype(np.float32)
    for i in range(nl):
        w = take(dims[i + 1] * dims[i]).reshape(dims[i + 1], dims[i])
        b = take(dims[i + 1])
        h = h @ w.T + b
        if i < nl - 1:
            h = np.maximum(h, 0.0)
    return h * out_sd + out_mu, ver


# --------------------------------------------------------------------------
# main
# --------------------------------------------------------------------------


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--run", default="/tmp/native-run", help="collect run dir")
    ap.add_argument("--repo", default=str(Path(__file__).resolve().parents[1]))
    ap.add_argument("--epochs", type=int, default=300)
    ap.add_argument("--batch", type=int, default=256)
    ap.add_argument("--lr", type=float, default=1e-3)
    ap.add_argument("--hidden", default="128,128")
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--holdout", type=int, default=2, help="episodes held out (tail)")
    ap.add_argument("--device", default="cpu", choices=["cpu", "mps"])
    ap.add_argument("--out", default=None, help="evidence json path")
    ap.add_argument("--blob", default=None)
    ap.add_argument("--meta", default=None)
    ap.add_argument("--tag", default="v1")
    ap.add_argument(
        "--runs-root",
        default=None,
        help="run manifest 落盘根目录（默认 runs/，或 $ORIERA_RUNS_ROOT）",
    )
    ap.add_argument("--parent-run", default=None, help="由哪次 run 派生（续训/微调）")
    ap.add_argument(
        "--dataset-name",
        default=None,
        help="manifest 里数据集的名字（默认取 --run 目录名）",
    )
    ap.add_argument(
        "--no-manifest",
        action="store_true",
        help="不写 runs/<run_id>/manifest.json（只影响留档，不影响训练）",
    )
    ap.add_argument(
        "--balance-floor",
        type=float,
        default=1.0,
        help=(
            "对「物体已离台」的转移（obj_height<0.3）加权。标称台面转移占 97%，"
            "失败集里物体滚到地板的那段被淹没——不加权时探针只会说‘没见过’，"
            "而不是‘不像这台引擎’。1.0 = 不加权。"
        ),
    )
    args = ap.parse_args()

    import torch

    repo = Path(args.repo).resolve()
    run = Path(args.run).resolve()
    # resolve()：下面 result["blob"]["path"] 要 blob.relative_to(repo)，传相对路径时
    # 未解析的 Path 会抛 "not in the subpath"，这里先归一。
    blob = (
        Path(args.blob).resolve()
        if args.blob
        else repo / f"crates/oriera-embodied/assets/residual_probe_{args.tag}.bin"
    )
    meta = Path(args.meta) if args.meta else repo / f"crates/oriera-embodied/assets/residual_probe_{args.tag}.meta.json"
    ev = Path(args.out) if args.out else Path("evidence/residual-train.json")
    ev.parent.mkdir(parents=True, exist_ok=True)
    blob.parent.mkdir(parents=True, exist_ok=True)

    hidden = tuple(int(v) for v in args.hidden.split(","))
    eps = load_episodes(run)
    n = len(eps)
    if n <= args.holdout:
        raise SystemExit(f"need more than {args.holdout} episodes, got {n}")
    train_idx = list(range(n - args.holdout))
    hold_idx = list(range(n - args.holdout, n))
    xtr, ytr, mtr = build_matrix(eps, train_idx)
    xho, yho, mho = build_matrix(eps, hold_idx)

    in_mu = xtr.mean(0)
    in_sd = np.maximum(xtr.std(0), 1e-6)
    out_mu = ytr.mean(0)
    out_sd = np.maximum(ytr.std(0), 1e-6)

    Xtr = torch.from_numpy((xtr - in_mu) / in_sd).to(args.device)
    Ytr = torch.from_numpy((ytr - out_mu) / out_sd).to(args.device)
    # 逐样本权重：离台（obj_height<0.3，列 19）的转移加 `--balance-floor` 倍。
    floor_mask = xtr[:, 19] < 0.3
    w = np.ones(xtr.shape[0], dtype=np.float32)
    if args.balance_floor != 1.0:
        w[floor_mask] = args.balance_floor
    Wtr = torch.from_numpy(w).to(args.device)
    Xho = torch.from_numpy((xho - in_mu) / in_sd).to(args.device)
    Yho = torch.from_numpy((yho - out_mu) / out_sd).to(args.device)

    dev = torch.device(args.device)
    model = build_torch(hidden, args.seed).to(dev)
    nparams = sum(p.numel() for p in model.parameters())
    opt = torch.optim.Adam(model.parameters(), lr=args.lr)
    lossf = torch.nn.MSELoss()

    t0 = time.perf_counter()
    best = float("inf")
    best_state = {k: v.detach().clone() for k, v in model.state_dict().items()}
    g = torch.Generator(device="cpu").manual_seed(args.seed)
    epoch_ms = []
    for ep in range(args.epochs):
        te = time.perf_counter()
        perm = torch.randperm(Xtr.shape[0], generator=g)
        model.train()
        for i in range(0, Xtr.shape[0], args.batch):
            idx = perm[i:i + args.batch]
            opt.zero_grad()
            if args.balance_floor == 1.0:
                loss = lossf(model(Xtr[idx]), Ytr[idx])
            else:
                se = ((model(Xtr[idx]) - Ytr[idx]) ** 2).mean(dim=1)
                loss = (se * Wtr[idx]).sum() / Wtr[idx].sum().clamp_min(1e-9)
            loss.backward()
            opt.step()
        model.eval()
        with torch.no_grad():
            h = lossf(model(Xho), Yho).item()
        epoch_ms.append((time.perf_counter() - te) * 1000.0)
        if h < best - 1e-7:
            best = h
            best_state = {k: v.detach().clone() for k, v in model.state_dict().items()}
    wall = time.perf_counter() - t0
    model.load_state_dict(best_state)
    model.eval()

    # --- score distribution, in normalized units (dimensionless)
    def score_of(predn, ytrue):
        resid = predn - (ytrue - out_mu) / out_sd
        return np.sqrt((resid ** 2).mean(axis=1))

    with torch.no_grad():
        pred_h0 = model(Xho).cpu().numpy()
    s_hold0 = score_of(pred_h0, yho)
    # 标定只在**声明域内**：域外（模式切换 / 弹道）本来就不该进入阈值统计，
    # 否则一次自由落体会把阈值抬到看不见任何扰动。
    s_in = s_hold0[mho]
    p995 = float(np.quantile(s_in, 0.995))
    thr = round(max(p995 * 1.5, float(s_in.mean()) + 4 * float(s_in.std())), 3)

    # 集级判据：留出集里每集"域内转移的中位数"的最大值 × 2——中位数对
    # 单个接触瞬变不敏感，整集尺度漂移（扰动）才会把它顶上去。
    ep_med = []
    off = 0
    for i in hold_idx:
        n = len(eps[i][2])
        seg = s_hold0[off:off + n]
        seg_m = mho[off:off + n]
        if seg_m.any():
            ep_med.append(float(np.median(seg[seg_m])))
        off += n
    thr_med = round(max(ep_med) * 2.0, 3) if ep_med else round(thr * 0.5, 3)

    # --- export（阈值进 blob）+ 与 numpy（Rust 等价）前向交叉验证
    size = export_blob(model, in_mu, in_sd, out_mu, out_sd, thr, thr_med, blob)
    with torch.no_grad():
        pred_t = model(Xho).cpu().numpy()
    pred_np, ver = numpy_forward(blob, xho)
    check_err = float(np.abs((pred_np - out_mu) / out_sd - pred_t).max())

    # pred_np 是**反归一化后**的 Δobs；打分必须在归一化空间比较，
    # 故先归一化再减。
    s_hold = score_of((pred_np - out_mu) / out_sd, yho)
    pred_tr, _ = numpy_forward(blob, xtr)
    s_train = score_of((pred_tr - out_mu) / out_sd, ytr)

    # ── 跨语言对拍夹具：一条**真实**转移（训集第 0 集第 40 步）────────
    # 不用合成输入：探针的输入归一化把 ee/obj 维的 σ 压到 1e-4 量级，
    # 任意伪造的 0.5 rad 会在归一化空间里变成 1e4 级外推——那种夹具测的
    # 是"外推行为"，不是"两侧解析同一份权重"。
    fx_o, fx_a, _ = eps[train_idx[0]]
    k = min(40, fx_o.shape[0] - 2)
    parity_obs = [round(float(v), 7) for v in fx_o[k]]
    parity_act = [round(float(v), 7) for v in fx_a[k]]
    parity_next = [round(float(v), 7) for v in fx_o[k + 1]]
    p_pred, _ = numpy_forward(
        blob,
        np.concatenate([parity_obs, parity_act]).reshape(1, -1).astype(np.float32),
    )
    p_res = (
        p_pred[0]
        - (np.asarray(parity_next, dtype=np.float32) - np.asarray(parity_obs, dtype=np.float32))
    ) / out_sd
    parity = {
        "obs": parity_obs,
        "act": parity_act,
        "next": parity_next,
        "rms": round(float(np.sqrt((p_res ** 2).mean())), 6),
        "worst_dim": int(np.abs(p_res).argmax()),
        "worst": round(float(np.abs(p_res).max()), 6),
        "source": f"train episode #{train_idx[0]} step {k}",
        "note": "Rust validity 测试读这份夹具、用同一 blob 打分并在此值 ±2e-3 内对拍",
    }

    sha = hashlib.sha256(blob.read_bytes()).hexdigest()
    six = {
        "engine_commit": engine_commit(repo),
        "spec_hash": spec_hash_of(run),
        "dataset_core_digest": dataset_core_digest(run),
        "seed": args.seed,
        "weights_sha256": sha,
        "toolchain": f"python{platform.python_version()}/torch{torch.__version__}/{args.device}/numpy{np.__version__}",
    }
    result = {
        "tag": args.tag,
        "model": "residual_delta_mlp",
        "six_tuple": six,
        "shape": {"in": OBS_DIM + ACT_DIM, "out": OBS_DIM, "hidden": list(hidden)},
        "params": nparams,
        "data": {
            "run": str(run),
            "episodes": n,
            "train_episodes": train_idx,
            "holdout_episodes": hold_idx,
            "train_samples": int(xtr.shape[0]),
            "holdout_samples": int(xho.shape[0]),
        },
        "train": {
            "balance_floor": args.balance_floor,
            "floor_transitions_train": int(floor_mask.sum()),
            "epochs": args.epochs,
            "batch": args.batch,
            "lr": args.lr,
            "device": args.device,
            "wall_s": round(wall, 2),
            "ms_per_epoch": round(float(np.mean(epoch_ms)), 2),
            "samples_per_s": int(xtr.shape[0] * args.epochs / max(wall, 1e-9)),
            "holdout_mse_norm": round(best, 6),
        },
        "score": {
            "unit": "normalized rms over 21 Δobs dims (dimensionless)",
            "train_mean": round(float(s_train.mean()), 4),
            "train_p995": round(float(np.quantile(s_train, 0.995)), 4),
            "holdout_mean": round(float(s_hold.mean()), 4),
            "holdout_p995": round(p995, 4),
            "holdout_max": round(float(s_hold.max()), 4),
            "alert_threshold": thr,
            "alert_median_threshold": thr_med,
            "in_domain_transitions_holdout": int(mho.sum()),
            "holdout_episode_medians": [round(v, 4) for v in ep_med],
            "domain": "翻转 holding / |Δobj_height|>0.02 / obj_h<0.45m 的转移不计分（模式切换、弹道、地板流形）",
            "calibration": "thr = max(1.5 * in-domain holdout p995, mean+4σ); thr_med = 2 × max(holdout episode medians) — frozen BEFORE touching the 12 golden episodes",
        },
        "blob": {
            "path": str(blob.relative_to(repo)),
            "bytes": size,
            "version": ver,
            "numpy_vs_torch_max_err_normalized": round(check_err, 8),
        },
        "parity": parity,
        "residual_rms_physical": {
            "note": "per-dim RMS of the residual back in raw units",
            "holdout": [round(float(v), 6) for v in
                        np.sqrt((((pred_np - out_mu) / out_sd * out_sd + out_mu) - yho) ** 2).mean(0)],
        },
        "reproduce": (
            f"python3 scripts/train_residual_probe.py --run {run} "
            f"--epochs {args.epochs} --batch {args.batch} --lr {args.lr} "
            f"--hidden {args.hidden} --seed {args.seed} --device {args.device} --tag {args.tag}"
        ),
    }
    ev.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")
    meta.write_text(json.dumps({
        "tag": args.tag,
        "shape": result["shape"],
        "params": nparams,
        "alert_threshold": thr,
        "alert_median_threshold": thr_med,
        "parity": parity,
        "score_unit": result["score"]["unit"],
        "six_tuple": six,
        "note": "generated by scripts/train_residual_probe.py — do not hand-edit",
    }, indent=2, ensure_ascii=False) + "\n")

    if not args.no_manifest:
        # 留档不参与训练：任何异常都只打印一行，绝不让一次跑完的训练因为写档案失败而丢结果。
        try:
            import run_manifest as rm

            # 数据实际装在 `run/lerobot-v21/data`（load_episodes 也这么找），
            # manifest 里记的必须是真正含 data/chunk-* 的那一层，否则 verify 重算不出摘要。
            data_root = run / "lerobot-v21" if (run / "lerobot-v21" / "data").is_dir() else run

            cfg = {
                "tag": args.tag,
                "epochs": args.epochs,
                "batch": args.batch,
                "lr": args.lr,
                "hidden": list(hidden),
                "holdout": args.holdout,
                "device": args.device,
                "balance_floor": args.balance_floor,
            }
            where = rm.write_manifest(
                runs_root=args.runs_root or os.environ.get("ORIERA_RUNS_ROOT", "runs"),
                repo=repo,
                dataset=rm.dataset_info(
                    data_root, name=f"sim-jsonl:{args.dataset_name or run.name}"
                ),
                seed=args.seed,
                config=cfg,
                metrics={
                    "params": nparams,
                    "holdout_mse_norm": result["train"]["holdout_mse_norm"],
                    "holdout_p95_score": result["score"]["holdout_p995"],
                    "alert_threshold": result["score"]["alert_threshold"],
                    "wall_s": result["train"]["wall_s"],
                },
                weights=blob,
                parent_run=args.parent_run,
                tag=args.tag,
            )
            print(f"manifest：{where}")
        except Exception as exc:  # noqa: BLE001 — 留档失败不该让训练白跑
            print(f"[manifest] 跳过（不影响训练结果）：{exc}")

    print(json.dumps({k: result[k] for k in
                      ("six_tuple", "params", "train", "score", "blob")},
                     indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
