#!/usr/bin/env python3
"""check_layers.py — 分层门禁（纯 stdlib，不调 cargo）。

ARCHITECTURE.md §2 规则 1「只准向下依赖」此前只有人工 review 在守：
Cargo resolver 只防环，`check_manifests.py` 只校验契约 ID 是否落盘，
两者都不看 `[dependencies]` 里的层向。本脚本把这条规则变成可红的门。

判据（按 crates/ 与 Cargo.toml 注释里的层号，L0 最低）：

1. `[dependencies]` / `[build-dependencies]` 里的内部依赖边只能「同层」或
   「向下」（依赖层的层号 <= 自身层号）。向上 = 违规（exit 1）——这是运行时
   分层被打破。
2. `[dev-dependencies]` 的向上边只 warn 不拦：repo 既有先例（
   crates/oriera-render 的 dev-dep oriera-genai，仅供 glb_headless 示例造
   占位资产，manifest 里有注释说明）。测试/示例的向上依赖不改变运行时分层，
   但必须被看见，所以每条都打印。
3. `oriera-pal`（L1 平台抽象层）只能被平台壳（platforms/*）引用，
   引擎 crate 任何节依赖它都算违规（exit 1）。
4. 同层依赖（如 L5 oriera-splat -> L5 oriera-render）允许，但按 info 打印，
   便于 review 时知道这条边存在。

用法：
    python3 scripts/check_layers.py            # 仓库根跑，违规 exit 1
    python3 scripts/check_layers.py --repo DIR
"""

from __future__ import annotations

import argparse
import sys
import tomllib
from pathlib import Path

# 层号 -> crate 目录名。新增层/crate 时改这一张表（与 Cargo.toml 的
# `# L<n>` 注释、docs/ARCHITECTURE.md §3 的层↔crate 对照保持同源）。
LAYERS: dict[str, int] = {
    "oriera-common": 0,   # L0 基础类型/数学词汇
    "oriera-pal": 1,      # L1 平台抽象（只被平台壳引用）
    "oriera-core": 2,     # L2 调度/预算/确定性随机源
    "oriera-ecs": 3,      # L3 ECS
    "oriera-asset": 4,    # L4 资产/场景
    "oriera-render": 5,   # L5 渲染
    "oriera-splat": 5,    # L5 3DGS CPU 参考内核
    "oriera-subsys": 6,   # L6 子系统（物理/导航/动画/音频）
    "oriera-infer": 7,    # L7 推理运行时
    "oriera-genai": 8,    # L8 生成
    "oriera-agent": 9,    # L9 认知面
    "oriera-embodied": 9, # L9 具身仿真
    "oriera-wasm": 9,     # L9 浏览器壳
}

PAL = "oriera-pal"
DEP_SECTIONS = ("dependencies", "dev-dependencies", "build-dependencies")


def internal_deps(manifest: Path) -> list[tuple[str, str]]:
    """返回 [(依赖名, 节名)]，只保留本 workspace 的内部 crate。"""
    with manifest.open("rb") as fh:
        data = tomllib.load(fh)
    found: list[tuple[str, str]] = []
    for section in DEP_SECTIONS:
        table = data.get(section) or {}
        for name in table:
            if name in LAYERS:
                found.append((name, section))
    return found


def is_platform_shell(manifest: Path, repo: Path) -> bool:
    try:
        return manifest.parent.relative_to(repo).parts[0] == "platforms"
    except ValueError:
        return False


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", default=str(Path(__file__).resolve().parent.parent))
    args = ap.parse_args()
    repo = Path(args.repo).resolve()

    manifests = sorted(repo.glob("crates/*/Cargo.toml")) + sorted(repo.glob("platforms/*/Cargo.toml"))
    if not manifests:
        print(f"FAIL: 在 {repo} 下没找到 crates/*/Cargo.toml 或 platforms/*/Cargo.toml")
        return 1

    violations: list[str] = []
    infos: list[str] = []
    checked = 0

    for manifest in manifests:
        with manifest.open("rb") as fh:
            pkg = tomllib.load(fh).get("package", {})
        name = pkg.get("name", "")
        rel = manifest.parent.relative_to(repo)

        if is_platform_shell(manifest, repo):
            # 平台壳：不是引擎层，只报它引了哪些内部 crate 当信息。
            deps = [d for d, _ in internal_deps(manifest)]
            if deps:
                infos.append(f"{rel}: 平台壳依赖 {', '.join(deps)}（壳层，不参与层向判定）")
            continue

        if name not in LAYERS:
            violations.append(f"{rel}: crate `{name}` 不在 LAYERS 表里 —— 新增层必须同时登记层号")
            continue

        checked += 1
        own_layer = LAYERS[name]
        for dep, section in internal_deps(manifest):
            if dep == PAL:
                violations.append(
                    f"{rel}/Cargo.toml [{section}]: `{name}`(L{own_layer}) 依赖了 `{PAL}`(L1) "
                    f"—— PAL 只准被平台壳（platforms/*）引用"
                )
                continue
            dep_layer = LAYERS[dep]
            if dep_layer > own_layer:
                if section == "dev-dependencies":
                    infos.append(
                        f"WARN {rel}/Cargo.toml [dev-dependencies]: `{name}`(L{own_layer}) -> "
                        f"`{dep}`(L{dep_layer}) 向上，但只作用于测试/示例，不改变运行时分层"
                    )
                else:
                    violations.append(
                        f"{rel}/Cargo.toml [{section}]: `{name}`(L{own_layer}) -> `{dep}`(L{dep_layer}) "
                        f"是向上的层倒置依赖"
                    )
            elif dep_layer == own_layer:
                infos.append(
                    f"{rel}: `{name}`(L{own_layer}) -> `{dep}`(L{dep_layer}) 同层边（允许，需 review 说明理由）"
                )

    for line in infos:
        print(f"info: {line}")
    for line in violations:
        print(f"FAIL: {line}")

    if violations:
        print(f"\nlayer gate FAIL: {len(violations)} 处违规，{checked} 个引擎 crate 已检查")
        return 1

    print(f"layer gate OK: {checked} crates, no upward edges, pal not referenced by engine crates")
    return 0


if __name__ == "__main__":
    sys.exit(main())
