#!/usr/bin/env python3
"""train_tiny_models.py — M1 上的两个最小模型（BC 策略 / 动力学残差）。

这不是要取代 lerobot / SB3，而是给"这台 M1 到底能训什么"一个实测答案：
读 `embodied_sim_collect` 直接产出的 lerobot-v21 jsonl（无需 parquet/lerobot 依赖），
用 torch 训两个小网络，打印每 epoch 耗时、吞吐、loss 与权重哈希。

  bc        : (B,21) -> (B,5)     行为克隆，替代 dls-ik 脚本基线的最小闭环
  residual  : (B,26) -> (B,21)    前向动力学残差，物理一致性/连续性的在线探针

输入观测列（OBS_NAMES，crates/oriera-embodied/src/embodied_env.rs:93-115）：
  q(4) qd(4) gripper ee(3) obj_rel(3) goal_rel(3) holding obj_height dist_ee_obj

用法：
    python scripts/train_tiny_models.py --run out/my-run --model bc --epochs 200
    python scripts/train_tiny_models.py --run out/my-run --model residual --device cpu
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import time
from pathlib import Path

import torch
import torch.nn as nn


def load_episodes(root: Path) -> list[dict]:
    import json as _json

    eps = []
    for path in sorted(root.glob("data/chunk-*/*.jsonl")):
        obs, act = [], []
        with path.open(encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                row = _json.loads(line)
                obs.append(row["observation.state"])
                act.append(row["action"])
        if obs:
            eps.append({"name": path.name, "obs": obs, "act": act})
    return eps


def build_bc(eps: list[dict], device: torch.device):
    x = torch.tensor([o for e in eps for o in e["obs"]], dtype=torch.float32, device=device)
    y = torch.tensor([a for e in eps for a in e["act"]], dtype=torch.float32, device=device)
    return x, y


def build_residual(eps: list[dict], device: torch.device):
    xs, ys = [], []
    for e in eps:
        for t in range(len(e["obs"]) - 1):
            xs.append(e["obs"][t] + e["act"][t])
            ys.append([b - a for a, b in zip(e["obs"][t], e["obs"][t + 1])])
    return (
        torch.tensor(xs, dtype=torch.float32, device=device),
        torch.tensor(ys, dtype=torch.float32, device=device),
    )


class MLP(nn.Module):
    def __init__(self, n_in: int, n_out: int, hidden: int, depth: int = 2):
        super().__init__()
        layers, d = [], n_in
        for _ in range(depth):
            layers += [nn.Linear(d, hidden), nn.SiLU()]
            d = hidden
        layers.append(nn.Linear(d, n_out))
        self.net = nn.Sequential(*layers)

    def forward(self, x):
        return self.net(x)


def weight_hash(model: nn.Module) -> str:
    h = hashlib.sha256()
    for p in model.state_dict().values():
        h.update(p.detach().cpu().numpy().tobytes())
    return h.hexdigest()[:16]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--run", required=True, help="采集输出目录（含 lerobot-v21/）")
    ap.add_argument("--model", choices=["bc", "residual"], default="bc")
    ap.add_argument("--epochs", type=int, default=200)
    ap.add_argument("--batch", type=int, default=256)
    ap.add_argument("--hidden", type=int, default=256)
    ap.add_argument("--depth", type=int, default=2)
    ap.add_argument("--lr", type=float, default=3e-4)
    ap.add_argument("--device", default="mps", choices=["mps", "cpu"])
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--json", default="")
    ap.add_argument("--runs-root", default=None, help="run manifest 落盘根目录（默认 runs/）")
    ap.add_argument("--parent-run", default=None, help="由哪次 run 派生")
    ap.add_argument("--no-manifest", action="store_true", help="不写 run manifest")
    args = ap.parse_args()

    torch.manual_seed(args.seed)
    root = Path(args.run)
    root = root / "lerobot-v21" if (root / "lerobot-v21").is_dir() else root
    eps = load_episodes(root)
    if not eps:
        raise SystemExit(f"{root} 下没有 data/chunk-*/*.jsonl")

    device = torch.device(args.device)
    if device.type == "mps" and not torch.backends.mps.is_available():
        raise SystemExit("MPS 不可用")

    x, y = (build_bc(eps, device) if args.model == "bc" else build_residual(eps, device))
    n, n_in, n_out = x.shape[0], x.shape[1], y.shape[1]
    # 90/10 切分（按样本顺序切，不洗牌——留一个"最后一集"式的时序留出更贴近真实）
    cut = int(n * 0.9)
    x_tr, y_tr, x_te, y_te = x[:cut], y[:cut], x[cut:], y[cut:]

    model = MLP(n_in, n_out, args.hidden, args.depth).to(device)
    params = sum(p.numel() for p in model.parameters())
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr)
    lossf = nn.MSELoss()

    t0 = time.perf_counter()
    steps_per_epoch = max(1, math.ceil(cut / args.batch))
    for ep in range(args.epochs):
        perm = torch.randperm(cut, device=device)
        tot = 0.0
        for i in range(0, cut, args.batch):
            idx = perm[i : i + args.batch]
            pred = model(x_tr[idx])
            loss = lossf(pred, y_tr[idx])
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            tot += loss.item() * len(idx)
        if ep == 0 or (ep + 1) % max(1, args.epochs // 5) == 0:
            with torch.no_grad():
                te = lossf(model(x_te), y_te).item()
            print(f"epoch {ep + 1:>4}/{args.epochs}  train_mse={tot / cut:.6f}  holdout_mse={te:.6f}")
    wall = time.perf_counter() - t0

    with torch.no_grad():
        final = lossf(model(x_te), y_te).item()
    seen = args.epochs * cut
    report = {
        "model": args.model,
        "device": args.device,
        "torch": torch.__version__,
        "params": params,
        "samples": int(n),
        "samples_train": int(cut),
        "samples_holdout": int(n - cut),
        "input_dim": int(n_in),
        "output_dim": int(n_out),
        "epochs": args.epochs,
        "batch": args.batch,
        "hidden": args.hidden,
        "depth": args.depth,
        "wall_s": round(wall, 2),
        "samples_per_s": round(seen / wall, 1),
        "ms_per_epoch": round(1000 * wall / args.epochs, 2),
        "holdout_mse": round(final, 6),
        "weight_sha256_16": weight_hash(model),
        "seed": args.seed,
    }
    print(json.dumps(report, ensure_ascii=False, indent=2))
    if args.json:
        p = Path(args.json)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"报告：{p}")

    if not args.no_manifest:
        # 权重在这里**落成文件**（torch.save），因为 manifest 的 weights.sha256 要能
        # 被 verify_run.py 重算——只记一个内存里的哈希，事后没人能复核。
        try:
            import os
            import sys

            sys.path.insert(0, str(Path(__file__).resolve().parent))
            import run_manifest as rm

            repo = rm.repo_root()
            runs_root = args.runs_root or os.environ.get("ORIERA_RUNS_ROOT", "runs")
            root_abs = (Path(runs_root) if Path(runs_root).is_absolute() else repo / runs_root)
            stash = root_abs / "_weights"
            stash.mkdir(parents=True, exist_ok=True)
            wpath = stash / f"{args.model}-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}-{os.getpid()}.pt"
            torch.save(model.state_dict(), wpath)

            where = rm.write_manifest(
                runs_root=runs_root,
                repo=repo,
                dataset=rm.dataset_info(root, name=f"sim-jsonl:{root.name}"),
                seed=args.seed,
                config={
                    "model": args.model,
                    "epochs": args.epochs,
                    "batch": args.batch,
                    "hidden": args.hidden,
                    "depth": args.depth,
                    "lr": args.lr,
                    "device": args.device,
                },
                metrics={
                    "params": params,
                    "holdout_mse": report["holdout_mse"],
                    "weight_sha256_16": report["weight_sha256_16"],
                    "wall_s": report["wall_s"],
                },
                weights=wpath,
                parent_run=args.parent_run,
                tag=args.model,
            )
            print(f"manifest：{where}")
        except Exception as exc:  # noqa: BLE001 — 留档失败不该让训练白跑
            print(f"[manifest] 跳过（不影响训练结果）：{exc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
