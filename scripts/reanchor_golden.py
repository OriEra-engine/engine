#!/usr/bin/env python3
"""reanchor_golden.py — 固化「指纹金标重锚」流程（PLAN-embodied-v3 P2 #51，
本包 P1-C2 提前落地）。

金标锚（contracts/golden/embodied_fingerprints.v2.json）是「同平台逐位」
契约的锚点：任何物理行为变化（有意或无意）都会让 12 集逐集三口径漂移。
此前重锚靠人肉四步（跑 collect → 逐集 diff → 手改 JSON → 凭记忆写 PR），
本脚本把四步固化成一条命令：

  1. 跑默认桌面实验 12 集 collect（--fingerprints 写「新锚草稿」，
     与锚同 schema——草稿即未来锚，不二次手工编辑）；
  2. 读草稿三口径（纯状态 / v1 折叠 / v2 完整身份）+ pre-m0a 锚的
     v1 连续性轴，与现有金标逐集 diff；
  3. 生成 PR 描述模板（变更摘要 + 新锚 JSON 全文）打印并落盘
     out/reanchor/pr-description.md；
  4. `--write`：旧 v2 锚备份为 `.bak` → 写入新锚 → 打印
     `physics-behavior-change` 标签提醒（PR 必须挂该标签；schema 语义
     变化时 scheme 递增，见锚内 purpose 字段）。

用法：
    python scripts/reanchor_golden.py                # dry-run（默认；不碰 contracts/golden/，
                                                     #  产物只落 out/reanchor/）
    python scripts/reanchor_golden.py --write        # 确认重锚（备份 + 写入）
    python scripts/reanchor_golden.py --episodes 12 --seed0 1000

    # 给另一个任务族（判据版本）立独立锚——v1 的锚不受影响：
    python scripts/reanchor_golden.py --cam \
        --spec crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json \
        --anchor contracts/golden/embodied_fingerprints.pick_place_v2.json \
        --bootstrap --write

三个多出来的旋钮：
  --spec FILE    用 spec 文件跑（默认 `--task pick_place`，即 v1 金标那份）
  --anchor FILE  锚路径（默认 contracts/golden/embodied_fingerprints.v2.json）
  --bootstrap    锚文件不存在时**新建**：没有可比对象，因此不做 diff，
                 直接落新锚（已有文件时拒绝，避免误覆盖）
  --cam          与现有锚对齐的 features 字段（`rigid3d+cam`）；不改变指纹

退出码：0 = no drift（锚未漂移，无需重锚）；1 = 有 drift 且未 --write
（先走 physics-behavior-change 流程确认变化是有意的，再带 --write 重跑）；
2 = 命令/环境错误。`--write` 在 no drift 时拒绝写入（无事可重锚）。

输出目录：out/reanchor/（collect 产物 + 草稿 + PR 模板；均为产物，不入库）。
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
ANCHOR_V2 = REPO / "contracts" / "golden" / "embodied_fingerprints.v2.json"
ANCHOR_PRE = REPO / "contracts" / "golden" / "embodied_fingerprints.pre-m0a.json"
OUT = REPO / "out" / "reanchor"

# 金标采集必须走 det 变体（A2：libm 符号覆盖，不开 rigid3d-det——完整
# det 成功率 10/12 被 Hard90 拒且 protocol 脱钩）：旧采集器 glibc
# 超越函数按 CPU 分派，锚会绑生成主机的浮点环境，CI runner 逐位对不齐
# （2026-12-29 CI #658 金标=原生 0/12 实证）。与 CI golden-nightly 同入口。
COLLECT_BASE = [
    "cargo", "run", "-q", "-p", "oriera-agent", "--example", "embodied_sim_collect_det",
    "--features", "rigid3d,cam,spec,urdf,golden-det", "--",
]

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
sys.stderr.reconfigure(encoding="utf-8", errors="replace")


def log(msg: str) -> None:
    print(msg, flush=True)


def run_collect(episodes: int, seed0: int, spec: str | None,
                cam: bool, tag: str, release: bool = True) -> Path:
    """跑 collect 12 集，--fingerprints 写草稿，返回草稿路径。

    `tag` 让不同任务族的产物互不覆盖（v1 用 `v1`，别的族用锚文件名主干）。
    """
    OUT.mkdir(parents=True, exist_ok=True)
    draft = OUT / f"anchor-draft-{tag}.json"
    run_dir = OUT / f"run-{tag}"
    # profile 也是锚的一部分：同一份代码 debug / release 会走出不同的轨迹
    # （实测 12 集里 spawn/接触段数值分叉，successes 11 vs 12），所以默认
    # 用 release 采锚，并把 `--release` 写进锚内的复现命令。
    cmd = ["cargo", "run"]
    if release:
        cmd.append("--release")
    cmd += COLLECT_BASE[2:]  # -q -p oriera-agent --example …
    cmd += (["--spec", spec] if spec else ["--task", "pick_place"])
    if cam:
        cmd.append("--cam")
    cmd += [
        "--seed", str(seed0),
        "--episodes", str(episodes),
        "--fingerprints", str(draft),
        "--out", str(run_dir),
    ]
    # 种子语义：--seed 显式给定时 episodes 从 seed0 起抽；锚的种子带是
    # seed0=1000 + 退化重抽 displaced band（+65536/重抽次）——收集器自洽，
    # 与判据版本无关（退化判据看出生帧，不看步数）。
    log(f"[collect] {' '.join(cmd)}")
    for attempt in range(4):
        p = subprocess.run(cmd, cwd=str(REPO), capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=3600)
        if p.returncode == 0:
            break
        blob = (p.stderr or "") + (p.stdout or "")
        low = blob.lower()
        # 并行工作包占构建锁是常态（PLAN-embodied-v3 P1 报告纪律）：等 30s 重试
        if ("file lock" in low or "blocking waiting" in low
                or "another cargo" in low or "Compiling" in blob):
            log(f"[collect] build lock busy / retryable (attempt {attempt + 1}/4), wait 30s")
            time.sleep(30)
            continue
        sys.stderr.write(blob[-4000:])
        raise RuntimeError("embodied_sim_collect 失败（见上方 stderr）")
    else:
        raise RuntimeError("collect：构建锁重试耗尽（4 次）")
    tail = (p.stdout or "").strip().splitlines()[-6:]
    for line in tail:
        log(f"[collect] {line}")
    if not draft.exists():
        raise RuntimeError(f"collect 未写出草稿 {draft}")
    return draft


def load(path: Path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def view(golden: dict, key: str):
    fp = golden.get("fingerprints", {})
    return [str(x) for x in fp.get(key) or golden.get(key) or []]


def diff_axis(name: str, got: list[str], want: list[str],
              seeds: list[int], limit: int = 12) -> tuple[list[str], list[int]]:
    """逐集 diff 一个口径；返回（人话行，漂移集索引）。"""
    if len(got) != len(want):
        return ([f"  {name}: 集数不同 run={len(got)} anchor={len(want)}"],
                list(range(max(len(got), len(want)))))
    bad = [i for i, (a, b) in enumerate(zip(got, want)) if a != b]
    if not bad:
        return ([f"  {name}: 12/12 逐集相等（no drift）"], [])
    lines = [f"  {name}: {len(got) - len(bad)}/{len(got)} 相等，漂移 {len(bad)} 集"]
    for i in bad[:limit]:
        lines.append(f"    ep{i + 1} seed {seeds[i] if i < len(seeds) else '?'}: "
                     f"anchor {want[i]} → run {got[i]}")
    if len(bad) > limit:
        lines.append(f"    …另有 {len(bad) - limit} 集（见 {OUT / 'anchor-draft.json'}）")
    return (lines, bad)


def build_pr_template(anchor_new: dict, anchor_old: dict, pre: dict,
                      drift_lines: list[str], drifted: bool) -> str:
    """PR 描述模板：变更摘要 + 新锚 JSON 全文。"""
    now = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M UTC")
    old_commit = anchor_old.get("engine_commit", "?")
    new_commit = anchor_new.get("engine_commit", "?")
    succ_old = anchor_old.get("successes")
    succ_new = anchor_new.get("successes")
    head = f"""## physics-behavior-change：指纹金标重锚（contracts/golden/embodied_fingerprints.v2.json）

> 由 `scripts/reanchor_golden.py` 生成（{now}）。**PR 必须挂 `physics-behavior-change`
> 标签**；若三口径 schema 语义变化还需 scheme 递增（锚内 `scheme` 字段）。

### 变更摘要

- engine_commit：`{old_commit}` → `{new_commit}`
- 成功率：{succ_old}/12 → {succ_new}/12
- spec_hash：`{anchor_old.get('spec_hash')}` → `{anchor_new.get('spec_hash')}`
- protocol：`{anchor_old.get('protocol_id')}` → `{anchor_new.get('protocol_id')}`
  （parameter `{anchor_old.get('protocol_parameter_hash')}` → `{anchor_new.get('protocol_parameter_hash')}`）
- identity_hash：`{anchor_old.get('identity_hash')}` → `{anchor_new.get('identity_hash')}`

### 逐集 diff（旧锚 vs 本次 collect）

```
{chr(10).join(drift_lines) if drift_lines else '  （空）'}
```
"""
    if drifted:
        head += """
### 重锚理由（提交前必填）

<!-- 有意的物理行为变化来源：PR #___ / 调参项 ___；统计口径影响：
     跨平台成功率差 ___ 集（CI 矩阵 banded report）；金标三口径全量漂移/
     部分漂移。若变化是无意的，停止重锚并回退。 -->

### 新锚 JSON（contracts/golden/embodied_fingerprints.v2.json 全文）

```json
"""
    else:
        head += """
### 新锚 JSON（与现锚一致，no drift 复核记录）

```json
"""
    head += json.dumps(anchor_new, ensure_ascii=False, indent=2) + "\n```\n"
    return head


def main() -> int:
    ap = argparse.ArgumentParser(description="指纹金标重锚（dry-run 默认）")
    ap.add_argument("--write", action="store_true",
                    help="旧锚备份 .bak 后写入新锚（默认 dry-run 零写入）")
    ap.add_argument("--episodes", type=int, default=12)
    ap.add_argument("--seed0", type=int, default=1000)
    ap.add_argument("--spec", help="用 spec 文件跑（默认 --task pick_place，即 v1 金标那族）")
    ap.add_argument("--anchor", help=f"锚路径（默认 {ANCHOR_V2.relative_to(REPO)}）")
    ap.add_argument("--bootstrap", action="store_true",
                    help="锚文件不存在时新建（不做 diff；已存在则拒绝）")
    ap.add_argument("--cam", action="store_true",
                    help="与现有锚对齐的 features 字段（rigid3d+cam）；不改变指纹")
    ap.add_argument("--debug", action="store_true",
                    help="用 debug 构建采锚（默认 release；debug 与 release 轨迹不保证相同）")
    args = ap.parse_args()

    anchor_path = Path(args.anchor) if args.anchor else ANCHOR_V2
    if not anchor_path.is_absolute():
        anchor_path = (REPO / anchor_path).resolve()
    tag = "v1" if anchor_path == ANCHOR_V2 else anchor_path.stem
    spec_label = args.spec or "task pick_place（v1 默认）"

    if not ANCHOR_PRE.exists():
        log(f"错误：pre-m0a 锚缺失（{ANCHOR_PRE}）")
        return 2
    bootstrapping = not anchor_path.exists()
    if bootstrapping and not args.bootstrap:
        log(f"错误：锚不存在（{anchor_path}）；要新建一个任务族的锚请加 --bootstrap")
        return 2
    if bootstrapping and args.bootstrap and not args.write:
        log(f"错误：--bootstrap 是写入动作（会新建 {anchor_path.name}），必须与 --write 同用")
        return 2
    log("== 指纹金标重锚 ==")
    log(f"模式：{'WRITE（备份 + 写入）' if args.write else 'DRY-RUN（零写入）'}"
        f"{'（bootstrap：新建锚）' if bootstrapping else ''}")
    log(f"目标锚：{anchor_path.relative_to(REPO) if anchor_path.is_relative_to(REPO) else anchor_path}")
    log(f"采集对象：{spec_label}")

    draft_path = run_collect(args.episodes, args.seed0, args.spec, args.cam, tag,
                             release=not args.debug)
    draft = load(draft_path)
    pre = load(ANCHOR_PRE)

    if bootstrapping:
        # 没有可比对象：不做 diff，先把「这一族的 12 集长什么样」打印出来，
        # 再落锚。仍然要求 spec_hash 与 spec 文件一致（防止拿错 spec）。
        log("")
        log("## bootstrap：无现锚可比，记录本次三口径的头部读数")
        log(f"  spec_hash: {draft.get('spec_hash')}")
        log(f"  seeds: {draft.get('seeds')}")
        log(f"  成功率: {draft.get('successes')}/{len(draft.get('seeds') or [])}"
            f"（transitions {draft.get('transitions')}）")
        log(f"  identity_hash: {draft.get('identity_hash')}")
        anchor_path.parent.mkdir(parents=True, exist_ok=True)
        anchor_path.write_text(
            json.dumps(draft, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        log("")
        log(f"[write] 新锚已写入 → {anchor_path}")
        log("[note] bootstrap 不挂 physics-behavior-change：这是新增一族的锚，")
        log("       不是旧锚漂移。旧锚（v1）逐字节未动。")
        return 0

    anchor = load(anchor_path)
    seeds = draft.get("seeds", [])
    lines: list[str] = []
    drifted = False

    log("")
    log("## 逐集 diff（现有金标 vs 本次 collect 三口径 + pre-m0a 连续性）")
    for name, key_new, key_old in [
        ("纯状态 state", "episode_state_hashes", "episode_state_hashes"),
        ("v1 折叠", "episode_fingerprints_v1", "episode_fingerprints_v1"),
        ("v2 完整身份", "episode_fingerprints_v2", "episode_fingerprints_v2"),
    ]:
        d_lines, bad = diff_axis(name, view(draft, key_new),
                                 view(anchor, key_old), seeds)
        lines += d_lines
        for l in d_lines:
            log(l)
        if bad:
            drifted = True
    # pre-m0a 连续性：只对 v1 那一族有意义（pre-m0a 锚描述的就是 v1 的状态
    # 哈希轴）。另一族（如 pick_place@v2）与它没有可比对象，直接跳过并在日志
    # 里说明，而不是拿一个错轴的 diff 假装连续。
    # 连续性轴只属于「默认那份」（`--task pick_place`，即 pre-m0a 描述的那一族）；
    # pre-m0a 锚里没有 spec_hash 字段，不能拿它做判据。
    is_v1_family = args.spec is None
    pre_drifted = False
    if is_v1_family:
        pre_lines, pre_bad = diff_axis(
            "v1 ↔ pre-m0a 锚", view(draft, "episode_fingerprints_v1"),
            [str(x) for x in pre.get("episode_state_hashes", [])], seeds)
        for l in pre_lines:
            log(l)
        lines += pre_lines
        pre_drifted = bool(pre_bad)
    else:
        msg = ("  v1 ↔ pre-m0a 锚：跳过（本族 spec_hash "
               f"{draft.get('spec_hash')} ≠ pre-m0a {pre.get('spec_hash')}，无连续轴可比）")
        log(msg)
        lines.append(msg)
    succ_run = draft.get("successes")
    succ_anchor = anchor.get("successes")
    log(f"  成功率: anchor {succ_anchor}/{len(seeds)} → run {succ_run}/{len(seeds)}"
        f"（pre-m0a v1 连续性: {'漂移' if pre_drifted else '一致'}）")
    if succ_run != succ_anchor:
        drifted = True

    pr = build_pr_template(draft, anchor, pre, lines, drifted)
    pr_path = OUT / "pr-description.md"
    pr_path.write_text(pr, encoding="utf-8")
    log("")
    log(f"[pr] 描述模板已写出 {pr_path}")

    if not drifted:
        log("")
        log("no drift —— 三口径 + pre-m0a 连续性 + 成功率全部逐集相等，锚未漂移。")
        if args.write:
            log("--write 拒绝执行：没有可重锚的漂移（无事可写）。")
        return 0

    log("")
    log("!! 指纹漂移 —— 这是物理行为变化（有意或无意）。")
    log("!! 走 physics-behavior-change 流程：确认变化有意 → 本 PR 挂")
    log("!! `physics-behavior-change` 标签 → schema 语义变化时 scheme 递增 →")
    log("!! 重跑本脚本带 --write 落锚。")

    if not args.write:
        return 1

    backup = anchor_path.with_suffix(anchor_path.suffix + ".bak")
    shutil.copy2(anchor_path, backup)
    log("")
    log(f"[write] 旧锚已备份 → {backup}")
    anchor_path.write_text(
        json.dumps(draft, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    log(f"[write] 新锚已写入 → {anchor_path}")
    if pre_drifted:
        log("[note] v1 折叠轴相对 pre-m0a 锚也漂移——pre-m0a 锚是否随动重锚，")
        log("       需在 PR 里单独说明（本脚本按任务定义只写 v2 锚）。")
    log("")
    log("提醒：本 PR 必须挂 `physics-behavior-change` 标签（重锚不是静默操作），")
    log("并在 PR 描述里写明变化来源与统计口径影响（模板见 out/reanchor/pr-description.md）。")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except RuntimeError as e:
        log(f"错误：{e}")
        sys.exit(2)
