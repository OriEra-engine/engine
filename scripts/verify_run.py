#!/usr/bin/env python3
"""verify_run.py — 把一份 manifest 当作**待证的断言**来复核。

manifest 是训练运行时自己写的。自己写的档案不能自己证明自己：权重文件可能
被覆盖、数据集可能被重新生成过一版、有人手工改了几个字节想让曲线好看一点。
这个脚本只做一件事——**不信档案里的摘要，全部重算**：

  1. weights.sha256 / weights.bytes   ← 重读权重文件算
  2. dataset.core_digest / episodes    ← 重读 `data/chunk-*/*.jsonl` 算
  3. schema 与必需键齐全、command 非空、git 字段有值

任何一项对不上就 exit 1，并在屏幕上指出是哪一项、期望值多少、实际多少。
它不判断"这个模型好不好"——那是 evidence 的事；它只判断"这份档案说的
是不是真的"。

用法：
    python scripts/verify_run.py runs/<run_id>              # 单份
    python scripts/verify_run.py runs/<a> runs/<b>          # 多份
    python scripts/verify_run.py --all runs                 # 整个 runs/ 下所有
    python scripts/verify_run.py --selftest                 # 自检往返（preflight 用）
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import run_manifest as rm  # noqa: E402


def _fmt(v) -> str:
    return "None" if v is None else str(v)


def check(manifest_path: Path, repo: Path | None = None) -> list[str]:
    """返回问题列表（空 = 通过）。"""
    problems: list[str] = []
    try:
        m = rm.load_manifest(manifest_path)
    except FileNotFoundError:
        return [f"{manifest_path}: 文件不存在"]
    except json.JSONDecodeError as exc:
        return [f"{manifest_path}: 不是合法 JSON（{exc}）"]

    for key in rm.REQUIRED_KEYS:
        if key not in m:
            problems.append(f"缺字段 `{key}`（schema v1 必需）")
    if problems:
        return problems  # 结构都不全，后面重算没有意义

    if m.get("schema") != rm.SCHEMA:
        problems.append(f"schema 是 {m.get('schema')}，本脚本只认 {rm.SCHEMA}")
    if not m.get("command"):
        problems.append("command 为空——没有命令就无法复跑")
    if not (m.get("git") or {}).get("commit"):
        problems.append("git.commit 为空——权重不知道属于哪一版代码")

    # ── 权重：重算摘要 ────────────────────────────────────────────────
    w = m.get("weights") or {}
    wpath = rm.resolve_weights_path(m, repo)
    if not w.get("sha256"):
        problems.append("weights.sha256 为空——这次运行没有可校验的权重")
    elif wpath is None or not wpath.is_file():
        problems.append(f"权重文件不存在：{_fmt(w.get('path'))}")
    else:
        got_sha = rm.sha256_file(wpath)
        got_bytes = wpath.stat().st_size
        if got_sha != w["sha256"]:
            problems.append(
                f"weights.sha256 不符：档案 {w['sha256'][:12]}… / 实算 {got_sha[:12]}…"
                f"（{wpath}）"
            )
        if w.get("bytes") is not None and got_bytes != w["bytes"]:
            problems.append(f"weights.bytes 不符：档案 {w['bytes']} / 实算 {got_bytes}")

    # ── 数据集：重算 core_digest 与集数 ──────────────────────────────
    d = m.get("dataset") or {}
    dpath = d.get("path")
    if d.get("core_digest"):
        if not dpath or not Path(dpath).is_dir():
            problems.append(f"数据集目录不存在：{_fmt(dpath)}")
        else:
            got_digest, got_eps = rm.dataset_core_digest(Path(dpath))
            if got_digest != d["core_digest"]:
                problems.append(
                    f"dataset.core_digest 不符：档案 {d['core_digest'][:12]}… / "
                    f"实算 {_fmt(got_digest and got_digest[:12] + '…')}（{dpath}）"
                )
            if d.get("episodes") is not None and got_eps != d["episodes"]:
                problems.append(f"dataset.episodes 不符：档案 {d['episodes']} / 实算 {got_eps}")

    return problems


def _iter_targets(args) -> list[Path]:
    if args.all:
        root = Path(args.all)
        return sorted(p for p in root.glob("*/manifest.json"))
    return [Path(p) for p in args.manifests]


def selftest() -> int:
    """往返自检：造 2 份 manifest → 都过 → 改 1 字节 → 必须红。

    preflight 跑这个而不是跑真训练：几毫秒就能证明"写档案"和"验档案"
    这条链路没断，且篡改确实会被抓到。
    """
    tmp = Path(tempfile.mkdtemp(prefix="oriera-run-selftest-"))
    try:
        # 造一个最小但真实形状的数据集（data/chunk-000/episode_000000.jsonl）
        data = tmp / "dataset"
        chunk = data / "data" / "chunk-000"
        chunk.mkdir(parents=True)
        for i in range(2):
            (chunk / f"episode_{i:06d}.jsonl").write_text(
                json.dumps({"observation.state": [i], "action": [i]}) + "\n", encoding="utf-8"
            )
        weights = tmp / "probe.bin"
        weights.write_bytes(bytes(range(64)))

        ds = rm.dataset_info(data, name="selftest@v1")
        # git/python 字段用真实仓库采集（临时目录不是 git 仓库，采不到 commit
        # 会被自己的检查判红——那正是这条检查该有的行为）。产物仍落在临时目录。
        real_repo = rm.repo_root()
        paths = []
        for _ in range(2):
            paths.append(
                rm.write_manifest(
                    runs_root=tmp / "runs",
                    repo=real_repo,
                    dataset=ds,
                    seed=0,
                    config={"epochs": 3, "lr": 1e-3},
                    metrics={"loss": 0.5},
                    weights=weights,
                    command="python3 scripts/train_selftest.py --seed 0",
                )
            )

        for p in paths:
            probs = check(p, repo=real_repo)
            if probs:
                print(f"自检失败：干净 manifest 被判红 {p}")
                for x in probs:
                    print("  -", x)
                return 1

        # 两份 manifest 除 run_id/created_at 外应完全一致
        a, b = (json.loads(p.read_text(encoding="utf-8")) for p in paths)
        for k in ("run_id", "created_at"):
            a.pop(k), b.pop(k)
        if a != b:
            print("自检失败：同一份输入两次写出的 manifest 不一致（除 run_id/时间外）")
            return 1

        # 篡改 1 字节 → 必须红
        blob = bytearray(weights.read_bytes())
        blob[10] ^= 0x01
        weights.write_bytes(bytes(blob))
        probs = check(paths[0], repo=real_repo)
        if not probs:
            print("自检失败：改了权重字节，verify 仍然通过——校验是假的")
            return 1
        if not any("weights.sha256" in x for x in probs):
            print(f"自检失败：篡改后报的不是 weights.sha256：{probs}")
            return 1

        print("自检通过：两份 manifest 均通过，篡改 1 字节后被 weights.sha256 抓到")
        return 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def main() -> int:
    ap = argparse.ArgumentParser(description="重算并比对 run manifest（不信任档案里的摘要）")
    ap.add_argument("manifests", nargs="*", help="manifest.json 或 runs/<run_id> 目录")
    ap.add_argument("--all", metavar="RUNS_ROOT", help="校验该目录下所有 */manifest.json")
    ap.add_argument("--repo", default=None, help="解析相对 weights.path 的仓库根")
    ap.add_argument("--json", action="store_true", help="机器可读输出")
    ap.add_argument("--selftest", action="store_true", help="跑一遍往返自检")
    args = ap.parse_args()

    if args.selftest:
        return selftest()

    targets = _iter_targets(args)
    if not targets:
        ap.error("至少要给一个 manifest 路径，或用 --all <runs 目录>")

    repo = Path(args.repo).resolve() if args.repo else rm.repo_root()
    results = []
    bad = 0
    for t in targets:
        probs = check(t, repo=repo)
        results.append({"manifest": str(t), "ok": not probs, "problems": probs})
        if probs:
            bad += 1
            print(f"FAIL  {t}")
            for x in probs:
                print(f"      - {x}")
        else:
            print(f"OK    {t}")

    if args.json:
        print(json.dumps(results, indent=2, ensure_ascii=False))
    print(f"\n{len(targets) - bad}/{len(targets)} 通过")
    return 1 if bad else 0


if __name__ == "__main__":
    raise SystemExit(main())
