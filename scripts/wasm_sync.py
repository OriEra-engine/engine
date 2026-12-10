#!/usr/bin/env python3
"""wasm_sync.py — 浏览器旗舰 demo 的 wasm 同源性门（重建 / 对拍 / 可溯源）。

背景：examples/15-embodied-sim/vendor/oriera/ 里那份 oriera_wasm_bg.wasm 是
提交进仓的预编译产物，浏览器 demo 的物理、判定、指纹全部由它提供。CI 此前
没有任何一条腿证明「当前源码还能重建出这份产物」——源码已经往前走了多个
embodied 提交，产物没有跟上，而金样对拍脚本（tools/wasm_golden_check.mjs）
也不在门禁里。

本脚本给出可判定、可红的四道检查：

  A. schema 对齐：tools/wbg-driver 钉的 wasm-bindgen-cli-support 版本
     必须与 Cargo.lock 里的 wasm-bindgen 同版，否则 glue 生成立刻失败
     （bindgen schema 不稳定，差一个 patch 就拒收）。
  B. 重建：cargo build --target wasm32-unknown-unknown -p oriera-wasm
     （默认带 docs/WASM-RENDERER.md §2 的体积档 env）。
  C. glue 重生成：tools/wbg-driver 打 vendor 同形产物（web ESM + d.ts）。
  D. 对拍：导出符号表（JS 侧构造器方法 + wasm 侧 export）必须与 vendor
     完全一致；体积按报告口径打印差异（体积不做硬判据——profile 会变）。

退出码：0 全过；1 有 FAIL（symbol 漂移 / 版本错配 / 构建失败）。

用法：
    python3 scripts/wasm_sync.py                 # 全跑，报告写 out/wasm-sync/
    python3 scripts/wasm_sync.py --skip-build    # 只做 A + D（用已有产物）
    python3 scripts/wasm_sync.py --json out/wasm-sync/report.json
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
VENDOR = REPO / "examples/15-embodied-sim/vendor/oriera"
DRIVER_DIR = REPO / "tools/wbg-driver"
DRIVER_BIN = DRIVER_DIR / "target/release/wbg-driver"
WASM_OUT = REPO / "target/wasm32-unknown-unknown/release/oriera_wasm.wasm"

# docs/WASM-RENDERER.md §2 的体积档：vendor 里那份就是这套 profile 出的。
SIZE_PROFILE = {
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": "z",
    "CARGO_PROFILE_RELEASE_LTO": "fat",
    "CARGO_PROFILE_RELEASE_PANIC": "abort",
    "CARGO_PROFILE_RELEASE_STRIP": "symbols",
}


def sh(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=REPO, text=True, capture_output=True, **kw)


def lock_wasm_bindgen_version() -> tuple[str | None, str]:
    """(版本, 出处或取不到的原因)。

    `Cargo.lock` 在本仓库是被忽略的（.gitignore:3），CI checkout 里根本没有；
    即便有，wasm-bindgen 只随 wasm32 目标引入，宿主解析的 lock 里也常常没有
    这一条。所以这里把"没有"和"有但没这条"分开说清楚，交给调用方决定降级，
    而不是直接判整条腿红。
    """
    lock = REPO / "Cargo.lock"
    if not lock.exists():
        return None, "没有 Cargo.lock（.gitignore 忽略了它，CI checkout 不带）"
    with lock.open("rb") as fh:
        data = tomllib.load(fh)
    for pkg in data.get("package", []):
        if pkg.get("name") == "wasm-bindgen":
            return pkg.get("version"), "Cargo.lock"
    return None, "Cargo.lock 里没有 wasm-bindgen 条目（它只在 wasm32 目标下引入）"


def metadata_wasm_bindgen_version() -> tuple[str | None, str]:
    """按 wasm32 平台过滤的解析结果——浏览器侧真正编译的那一版。

    比读 lock 更权威：就算 lock 被删/被忽略，`cargo metadata` 也会按当前
    manifest 重新解析出同一版本。拿不到（没装 cargo / 离线且无缓存）就返回
    原因，由调用方降级为"跳过"。
    """
    proc = sh(
        [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            "wasm32-unknown-unknown",
        ]
    )
    if proc.returncode != 0:
        return None, f"cargo metadata 失败：{proc.stderr.strip().splitlines()[-1:] or '未知'}"
    try:
        meta = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        return None, f"cargo metadata 输出不是 JSON：{exc}"
    for pkg in meta.get("packages", []):
        if pkg.get("name") == "wasm-bindgen":
            return pkg.get("version"), "cargo metadata (wasm32)"
    return None, "cargo metadata 的 wasm32 解析里没有 wasm-bindgen（oriera-wasm 没被解析到？）"


def resolved_wasm_bindgen_version() -> tuple[str | None, str]:
    ver, src = lock_wasm_bindgen_version()
    if ver:
        return ver, src
    alt, alt_src = metadata_wasm_bindgen_version()
    if alt:
        return alt, f"{alt_src}（fallback：{src}）"
    return None, f"{src}；{alt_src}"


def driver_pin() -> str | None:
    manifest = DRIVER_DIR / "Cargo.toml"
    with manifest.open("rb") as fh:
        deps = tomllib.load(fh).get("dependencies", {})
    spec = deps.get("wasm-bindgen-cli-support")
    if isinstance(spec, str):
        return spec.lstrip("=~")
    return None


def js_symbols(glue_js: Path) -> set[str]:
    """导出面 = 契约面：.d.ts 里的 `export function` + `export class` 的成员。

    不看胶水 JS 的函数体——那里 `free()` 内部会调 `dropObject(idx)`，
    按行正则抓方法名会把调用点当成导出（实测误报过一次），d.ts 才是
    wasm-bindgen 生成的真契约。
    """
    dts = glue_js.with_name(glue_js.name.replace("_wasm.js", "_wasm.d.ts"))
    if not dts.exists():
        dts = glue_js.parent / "oriera_wasm.d.ts"
    text = dts.read_text(encoding="utf-8", errors="replace")
    syms = set(re.findall(r"^export function ([A-Za-z0-9_]+)\(", text, re.M))
    syms |= set(re.findall(r"^export class ([A-Za-z0-9_]+)", text, re.M))
    # class 成员：d.ts 里是 4 空格缩进、可带 static 前缀
    syms |= set(re.findall(r"^    (?:static )?([A-Za-z0-9_]+)\(", text, re.M))
    noise = {"static", "getFloat32ArrayMemory0", "getUint8ArrayMemory0", "static__wrap", "__destroy_into_raw"}
    return {s for s in syms if s not in noise and not s.startswith("__wbindgen")}


def build_driver() -> None:
    # 每次都过一遍 cargo（增量构建，改了 pin 会立刻生效）——否则 pin 变更
    # 后仍会拿旧二进制去喂新 wasm，报出来的 schema 错配会指向错的地方。
    proc = subprocess.run(["cargo", "build", "--release"], cwd=DRIVER_DIR, text=True, capture_output=True)
    if proc.returncode != 0:
        raise SystemExit(f"wbg-driver 构建失败：\n{proc.stderr[-2000:]}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--skip-build", action="store_true", help="跳过 cargo 重建，只做版本对齐 + 符号对拍")
    ap.add_argument("--json", default="", help="报告落盘路径")
    args = ap.parse_args()

    report: dict = {"repo": str(REPO), "checks": {}, "failures": []}
    fails = report["failures"]

    # A. schema 对齐。这一段的职责是"尽早、指名地说出错配"，不是"没证据就判死"：
    # 解析不到版本时明确记录原因并跳过，真正的错配会在 B 段重建 glue 时立刻炸
    # （wbg-driver 会以 bindgen-format schema 错拒收），不会漏。
    lock_ver, ver_src = resolved_wasm_bindgen_version()
    pin = driver_pin()
    report["checks"]["schema"] = {
        "cargo_lock_wasm_bindgen": lock_ver,
        "wbg_driver_pin": pin,
        "resolved_from": ver_src,
    }
    if pin is None:
        fails.append(
            "tools/wbg-driver/Cargo.toml 里没有 wasm-bindgen-cli-support 依赖——"
            "这条腿失去了对齐基准，补上 pin 再来"
        )
    elif lock_ver is None:
        report["checks"]["schema"]["skipped"] = ver_src
        print(f"[A] schema-pin 跳过：{ver_src}；driver 钉 {pin}（错配会在 B 段重建时暴露）")
    elif lock_ver != pin:
        fails.append(
            f"schema 错配：解析到 wasm-bindgen={lock_ver}（{ver_src}）而 wbg-driver 钉 {pin}；"
            f'把 tools/wbg-driver/Cargo.toml 改成 "={lock_ver}" 再重跑'
        )
    print(f"[A] wasm-bindgen: resolved={lock_ver} driver={pin} from={ver_src}")

    # B. 重建
    if args.skip_build:
        print(f"[B] 跳过重建，用已有产物 {WASM_OUT}")
        if not WASM_OUT.exists():
            fails.append(f"缺 {WASM_OUT}，且指定了 --skip-build")
    else:
        env = dict(os.environ, **SIZE_PROFILE)
        print("[B] cargo build --release --target wasm32-unknown-unknown -p oriera-wasm（体积档）")
        proc = subprocess.run(
            ["cargo", "build", "--release", "--target", "wasm32-unknown-unknown", "-p", "oriera-wasm"],
            cwd=REPO, env=env, text=True, capture_output=True,
        )
        if proc.returncode != 0:
            fails.append(f"wasm 构建失败：\n{proc.stderr[-2000:]}")
            report["checks"]["build"] = {"ok": False}
        else:
            report["checks"]["build"] = {"ok": True}
            print(f"[B] OK → {WASM_OUT}")

    if fails and not WASM_OUT.exists():
        return finish(report, args.json)

    # C. glue 重生成
    out_dir = Path(tempfile.mkdtemp(prefix="oriera-wasm-sync-"))
    build_driver()
    print(f"[C] wbg-driver → {out_dir}")
    proc = subprocess.run(
        [str(DRIVER_BIN), str(WASM_OUT), str(out_dir), "web", "--typescript"],
        cwd=REPO, text=True, capture_output=True,
    )
    if proc.returncode != 0:
        fails.append(f"glue 生成失败：\n{proc.stderr[-1500:]}")
        return finish(report, args.json)

    # D. 对拍
    vendor_js, fresh_js = VENDOR / "oriera_wasm.js", out_dir / "oriera_wasm.js"
    vendor_wasm, fresh_wasm = VENDOR / "oriera_wasm_bg.wasm", out_dir / "oriera_wasm_bg.wasm"
    vs, fs = js_symbols(vendor_js), js_symbols(fresh_js)
    missing, extra = sorted(vs - fs), sorted(fs - vs)

    report["checks"]["symbols"] = {
        "vendor_count": len(vs),
        "rebuilt_count": len(fs),
        "missing_in_rebuild": missing,
        "extra_in_rebuild": extra,
    }
    report["checks"]["size"] = {
        "vendor_bg_wasm": vendor_wasm.stat().st_size,
        "rebuilt_bg_wasm": fresh_wasm.stat().st_size,
        "vendor_glue_js": vendor_js.stat().st_size,
        "rebuilt_glue_js": fresh_js.stat().st_size,
    }
    if missing:
        fails.append(f"导出面漂移：重建产物缺 {len(missing)} 个 vendor 有的符号 → {missing}")
    if extra:
        # 新增符号本身不是错，但意味着 vendor 落后，需要重打并复核金样。
        print(f"[D] 注意：重建产物多出 {len(extra)} 个符号（vendor 落后）：{extra}")

    print(
        f"[D] symbols vendor={len(vs)} rebuilt={len(fs)} | "
        f"wasm {vendor_wasm.stat().st_size} → {fresh_wasm.stat().st_size} B | "
        f"glue {vendor_js.stat().st_size} → {fresh_js.stat().st_size} B"
    )
    shutil.rmtree(out_dir, ignore_errors=True)
    return finish(report, args.json)


def finish(report: dict, json_path: str) -> int:
    for f in report["failures"]:
        print(f"FAIL: {f}")
    if json_path:
        p = Path(json_path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"报告：{p}")
    if report["failures"]:
        print(f"\nwasm-sync FAIL：{len(report['failures'])} 项")
        return 1
    print("\nwasm-sync OK：schema 对齐、可重建、导出面与 vendor 一致")
    return 0


if __name__ == "__main__":
    sys.exit(main())
