#!/usr/bin/env python3
"""run_manifest.py — 为每一次训练运行留一份**可复算**的档案（schema v1）。

为什么要有这个：训练脚本跑完了会打印 loss、会写 evidence json，但两天后
"这份权重是哪个提交、哪版 torch、哪份数据、什么命令产出的"没人答得上来。
答不上来，就没法说"同一条命令再跑一次应该得到同一份权重"，也就没法判断
某次数值变化是改进了还是环境漂移了。

manifest 只记**能重算的东西**：

    schema / run_id / created_at
    git{commit, branch, dirty}          # 权重属于哪一版代码
    build{rustc, cargo, os, arch}       # 哪个编译器（指纹漂移的第一嫌疑人）
    python{version, lock_sha256}        # 哪个解释器 + 哪份依赖锁
    dataset{name, core_digest, episodes, path}
    seed / config_hash / command
    metrics{...}                        # 报告用，不参与校验
    weights{sha256, bytes, path}        # 校验的主目标
    parent_run                          # 由哪次运行派生（微调/续训）

落盘：

    runs/<run_id>/manifest.json         # 一份完整档案
    runs/index.jsonl                    # 追加一行摘要，便于 grep / 排序

`runs/` 被 .gitignore 忽略（它是产出不是源码）；`runs/README.md` 与本文的
schema 说明要提交——说明是契约，产物不是。

数据集摘要（core_digest）刻意与 scripts/train_residual_probe.py 里原有的
`dataset_core_digest` 保持同一算法：对 `data/chunk-*/*.jsonl` 按名字排序后，
逐文件喂 `名字 \\0 sha256(内容)`。这样历史 evidence 里的摘要和 manifest 里的
能直接对比，不用"换算"。

CLI（调试用，训练脚本走的是 import）：

    python scripts/run_manifest.py digest /tmp/probe-band3   # 打印数据摘要
    python scripts/run_manifest.py show runs/<run_id>        # 打印一份档案
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import shlex
import subprocess
import sys
import time
from pathlib import Path

SCHEMA = 1

# manifest 里必须有、且 verify_run.py 会逐项检查的键。少了就是档案不完整，
# 不是"这次没数据"——宁可写 null，也不要整段缺失。
REQUIRED_KEYS = (
    "schema",
    "run_id",
    "created_at",
    "git",
    "build",
    "python",
    "dataset",
    "seed",
    "config_hash",
    "command",
    "metrics",
    "weights",
    "parent_run",
)


# ── 小工具 ────────────────────────────────────────────────────────────


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with Path(path).open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _run(cmd: list[str], cwd: Path | None = None) -> str | None:
    """跑一条命令拿 stdout 首行；失败返回 None（不抛——工具链缺失不该炸训练）。"""
    try:
        out = subprocess.run(
            cmd, cwd=str(cwd) if cwd else None, capture_output=True, text=True, timeout=30
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if out.returncode != 0:
        return None
    return out.stdout.strip().splitlines()[0] if out.stdout.strip() else ""


def _version_of(text: str | None) -> str | None:
    """`rustc 1.100.1 (20ddd0171 2026-11-25)` → `1.100.1`。"""
    if not text:
        return None
    parts = text.split()
    return parts[1] if len(parts) > 1 else text


def repo_root(start: Path | None = None) -> Path:
    """从脚本位置向上找含 Cargo.toml 的目录；找不到就用 cwd。"""
    here = (start or Path(__file__).resolve().parent).resolve()
    for cand in [here, *here.parents]:
        if (cand / "Cargo.toml").is_file():
            return cand
    return Path.cwd()


# ── 各字段的采集 ──────────────────────────────────────────────────────


def git_state(repo: Path) -> dict:
    """commit / branch / dirty。

    dirty 是布尔而不是完整 diff：manifest 不该因为改了注释就变几十 KB，
    但"这份权重产自一个还有未提交改动的树"这件事必须记下来——否则事后拿
    commit 去 checkout 重跑，永远对不上。
    """
    commit = _run(["git", "rev-parse", "HEAD"], cwd=repo)
    branch = _run(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=repo)
    porcelain = _run(["git", "status", "--porcelain"], cwd=repo)
    return {
        "commit": commit,
        "branch": branch,
        # porcelain 为空字符串 = 干净；None = git 命令本身失败（不是仓库/没装）
        "dirty": None if porcelain is None else bool(porcelain),
    }


def build_info() -> dict:
    return {
        "rustc": _version_of(_run(["rustc", "--version"])),
        "cargo": _version_of(_run(["cargo", "--version"])),
        "os": platform.system().lower() or None,
        "arch": platform.machine() or None,
    }


def python_info(repo: Path) -> dict:
    lock = repo / "uv.lock"
    return {
        "version": platform.python_version(),
        "lock_sha256": sha256_file(lock) if lock.is_file() else None,
    }


def dataset_core_digest(run_dir: Path) -> tuple[str | None, int]:
    """(`core_digest`, 集数)。算法与 train_residual_probe.dataset_core_digest 一致。"""
    run_dir = Path(run_dir)
    files = sorted(run_dir.glob("data/chunk-*/*.jsonl"))
    if not files:
        return None, 0
    h = hashlib.sha256()
    for path in files:
        h.update(path.name.encode())
        h.update(b"\0")
        h.update(hashlib.sha256(path.read_bytes()).digest())
    return h.hexdigest(), len(files)


def dataset_info(run_dir: Path | None, name: str | None = None) -> dict:
    if run_dir is None:
        return {"name": name, "core_digest": None, "episodes": 0, "path": None}
    run_dir = Path(run_dir).resolve()
    digest, episodes = dataset_core_digest(run_dir)
    return {
        "name": name or run_dir.name,
        "core_digest": digest,
        "episodes": episodes,
        "path": str(run_dir),
    }


def config_hash(cfg: dict) -> str:
    """超参的规范哈希：键排序、紧凑分隔符，跨机器同值同串。"""
    blob = json.dumps(cfg, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return "sha256:" + hashlib.sha256(blob.encode("utf-8")).hexdigest()


def weights_info(path: Path | None, repo: Path | None = None) -> dict:
    if path is None:
        return {"sha256": None, "bytes": None, "path": None}
    path = Path(path).resolve()
    rel: str = str(path)
    if repo is not None:
        try:
            rel = str(path.relative_to(Path(repo).resolve()))
        except ValueError:
            rel = str(path)
    return {
        "sha256": sha256_file(path) if path.is_file() else None,
        "bytes": path.stat().st_size if path.is_file() else None,
        "path": rel,
    }


def resolve_weights_path(manifest: dict, repo: Path | None = None) -> Path | None:
    """manifest 里的 weights.path 可能是仓库相对路径，也可能是绝对路径。"""
    raw = (manifest.get("weights") or {}).get("path")
    if not raw:
        return None
    p = Path(raw)
    if p.is_absolute():
        return p
    return (repo or repo_root()) / p


def canonical_command(argv: list[str] | None = None) -> str:
    """`python3 scripts/train_x.py --seed 0` 形式。

    刻意用 `python3` 而不是 sys.executable 的绝对路径：换台机器 venv 路径
    必然不同，写进去只会让两份 manifest 看起来"不一样"，而它们其实一样。
    """
    argv = list(sys.argv if argv is None else argv)
    if not argv:
        return ""
    script = Path(argv[0]).name
    return " ".join(["python3", script, *[shlex.quote(a) for a in argv[1:]]])


def new_run_id(prefix: str | None = None) -> str:
    """`20261210T113000Z-4f9c` —— 可排序，且带随机尾巴避免同秒撞车。"""
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    tail = os.urandom(2).hex()
    return f"{prefix}-{stamp}-{tail}" if prefix else f"{stamp}-{tail}"


# ── 写盘 ──────────────────────────────────────────────────────────────


def write_manifest(
    *,
    runs_root: str | Path = "runs",
    repo: Path | None = None,
    dataset: dict | None = None,
    seed: int | None = None,
    config: dict | None = None,
    metrics: dict | None = None,
    weights: Path | str | None = None,
    parent_run: str | None = None,
    command: str | None = None,
    tag: str | None = None,
    extra: dict | None = None,
) -> Path:
    """写 `runs/<run_id>/manifest.json` 并追加一行到 `runs/index.jsonl`。

    返回 manifest 路径。**不要**把这函数放进业务逻辑的关键路径里——调用方
    应当 try/except 包住它：档案写失败不该让一次训练白跑。
    """
    repo = Path(repo).resolve() if repo else repo_root()
    root = Path(runs_root)
    if not root.is_absolute():
        root = repo / root
    run_id = new_run_id(tag)
    run_dir = root / run_id
    run_dir.mkdir(parents=True, exist_ok=True)

    manifest = {
        "schema": SCHEMA,
        "run_id": run_id,
        "created_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git": git_state(repo),
        "build": build_info(),
        "python": python_info(repo),
        "dataset": dataset if dataset is not None else dataset_info(None),
        "seed": seed,
        "config_hash": config_hash(config or {}),
        "command": command if command is not None else canonical_command(),
        "metrics": metrics or {},
        "weights": weights_info(Path(weights) if weights else None, repo),
        "parent_run": parent_run,
    }
    if config:
        # 配置原样留一份：config_hash 能证明"是同一次"，但证明不了"是哪次"。
        manifest["config"] = config
    if extra:
        manifest.update(extra)

    path = run_dir / "manifest.json"
    path.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")

    index = root / "index.jsonl"
    index.parent.mkdir(parents=True, exist_ok=True)
    with index.open("a", encoding="utf-8") as fh:
        fh.write(
            json.dumps(
                {
                    "run_id": run_id,
                    "created_at": manifest["created_at"],
                    "commit": manifest["git"]["commit"],
                    "dirty": manifest["git"]["dirty"],
                    "dataset": manifest["dataset"].get("name"),
                    "seed": seed,
                    "weights_sha256": manifest["weights"].get("sha256"),
                    "parent_run": parent_run,
                },
                ensure_ascii=False,
            )
            + "\n"
        )
    return path


def load_manifest(path: str | Path) -> dict:
    p = Path(path)
    if p.is_dir():
        p = p / "manifest.json"
    return json.loads(p.read_text(encoding="utf-8"))


# ── CLI ───────────────────────────────────────────────────────────────


def _main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__)
        return 2
    cmd, rest = argv[1], argv[2:]
    if cmd == "digest":
        digest, episodes = dataset_core_digest(Path(rest[0]))
        print(json.dumps({"core_digest": digest, "episodes": episodes}, ensure_ascii=False))
        return 0
    if cmd == "show":
        print(json.dumps(load_manifest(rest[0]), indent=2, ensure_ascii=False))
        return 0
    print(f"unknown command: {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(_main(sys.argv))
