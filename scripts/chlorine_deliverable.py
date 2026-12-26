#!/usr/bin/env python3
"""chlorine_deliverable.py — 组装「加氯间换瓶」对外可交付包。

把四类材料打成一个文件夹 + 一个 zip：
  1. 离线回放        加氯间换瓶_四结局回放.html   —— 单文件，四结局 trace 全部内嵌，双击即开（file:// 可用、无需网络/构建）
  2. 参数逐条溯源表  docs/CHLORINE-ROOM-PARAMS.md
  3. 培训考核指标    docs/CHLORINE-ROOM-TRAINING.md
  4. 可复核账本 + 双证书  results/chlorine-room/{ledger.json, CERTIFICATES.md}
  + README-交付说明.md + SHA256SUMS.txt

用法：
  python3 scripts/chlorine_deliverable.py                 # 产出 out/chlorine-deliverable/ 与同名 zip
  python3 scripts/chlorine_deliverable.py --out DIR       # 指定输出目录（同目录同名 .zip 在旁边）
  python3 scripts/chlorine_deliverable.py --no-zip
  python3 scripts/chlorine_deliverable.py --no-replay     # 只装文档与账本（不重建 HTML）

依赖前置：results/chlorine-room/ledger.json 与 CERTIFICATES.md 由 scripts/chlorine_ledger.py 生成。
离线回放源数据：examples/18-hazard-valve/data/scene3/trace-{sealed,abort,proceed,timeout}.json（已入库，seed 7）。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
EX18 = REPO / "examples" / "18-hazard-valve"
PRESETS = ["sealed", "abort", "proceed", "timeout"]
OUT_DEFAULT = REPO / "out" / "chlorine-deliverable"


def log(msg: str) -> None:
    print(msg, flush=True)


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def embed_safe(obj) -> str:
    """JSON → 可安全放进 <script> 的 JS 字面量（转义 </ 与 -->）。"""
    s = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    return s.replace("</", "<\\/").replace("<!--", "<\\!--")


def build_replay_html() -> str:
    html = (EX18 / "index.html").read_text(encoding="utf-8")
    css = (EX18 / "engine" / "style.css").read_text(encoding="utf-8")
    app = (EX18 / "engine" / "app.js").read_text(encoding="utf-8")

    embedded: dict[str, object] = {}
    for p in PRESETS:
        f = EX18 / "data" / "scene3" / f"trace-{p}.json"
        if not f.exists():
            sys.exit(f"缺少回放数据 {f}（应由 examples/18-hazard-valve 入库的 seed 7 四结局 trace）")
        embedded[f"data/scene3/trace-{p}.json"] = json.loads(f.read_text(encoding="utf-8"))

    link_tag = '<link rel="stylesheet" href="engine/style.css">'
    if link_tag not in html:
        sys.exit("index.html 结构变了：找不到 style.css 的 <link> 标签")
    html = html.replace(link_tag, "<style>\n" + css + "\n</style>")

    # 打开即场景 3（默认 ?scene=3&preset=sealed），并把只属于多场景页的切换入口藏掉
    force_scene = (
        "<script>\n"
        "(function () {\n"
        "  if (!/[?&]scene=/.test(location.search)) {\n"
        "    location.replace(location.href + (location.href.indexOf('?') < 0 ? '?' : '&') + 'scene=3&preset=sealed');\n"
        "  }\n"
        "})();\n"
        "</script>\n"
        "<style>\n"
        "  /* 离线交付包只内嵌场景 3 四结局：隐藏场景 1/2 与脚本/残差切换，避免点到未内嵌的数据 */\n"
        "  #sceneSwitch, #policySwitch { display: none !important; }\n"
        "</style>\n"
    )
    html = html.replace("<title>", force_scene + "<title>", 1)

    boot = (
        "<script>\n"
        "window.__CR_EMBEDDED__ = " + embed_safe(embedded) + ";\n"
        "(function () {\n"
        "  var origFetch = window.fetch ? window.fetch.bind(window) : null;\n"
        "  window.fetch = function (u) {\n"
        "    try {\n"
        "      var key = String(u).replace(/^\\.\\//, '');\n"
        "      if (Object.prototype.hasOwnProperty.call(window.__CR_EMBEDDED__, key)) {\n"
        "        var payload = window.__CR_EMBEDDED__[key];\n"
        "        return Promise.resolve({\n"
        "          ok: true, status: 200,\n"
        "          json: function () { return Promise.resolve(JSON.parse(JSON.stringify(payload))); }\n"
        "        });\n"
        "      }\n"
        "    } catch (e) {}\n"
        "    if (origFetch) return origFetch(u);\n"
        "    return Promise.reject(new Error('offline bundle: 未内嵌的资源 ' + u));\n"
        "  };\n"
        "})();\n"
        "</script>\n"
    )
    app_tag = '<script src="engine/app.js"></script>'
    if app_tag not in html:
        sys.exit("index.html 结构变了：找不到 app.js 的 <script> 标签")
    html = html.replace(app_tag, boot + "<script>\n" + app.replace("</script>", "<\\/script>") + "\n</script>")
    return html


README_TMPL = """# OriEra 世界引擎 · 加氯间换瓶（chlorine-room@1）可交付包

> 基于公开事故调查报告的参数化重建，用于培训演练，不是事故调查结论，不是 CFD。
> 蓝本：《重庆江东水务有限公司“2022·6·9”氯气泄漏事故调查报告》（北碚区应急管理局 2022-09-28）。

## 包里有什么

| 文件 | 是什么 | 怎么用 |
|---|---|---|
| `{replay_name}` | 离线四结局回放（单文件 HTML，四结局 trace 已内嵌，约 {replay_mb:.1f} MB） | **双击**用浏览器打开；无需网络、无需构建；左上/右上被隐藏的仅是多场景切换入口，本包只含场景 3 |
| `01_参数逐条溯源表.md` | 每个参数的取值、类别（标准条款 / 事故报告 / 物性推导 / 标定占位 / 场景设定）与出处 | 读；与 `trace.meta.json` 的 `spec.sources`（9 条）逐条对应并展开到每个参数 |
| `02_培训考核指标.md` | 100 分制考核表（处置结果 60 + 报警响应 20 + 暴露控制 20，失败一票否决）与四结局基准 | 培训复盘 / 学员实操打分（全部指标可从 `trace.jsonl` + `summary.json` 复算） |
| `03_可复核账本.json` | 4 档位 × 12 seed = 48 集的逐集读数账本（结局 / tick / 峰值 / 剂量 / 泄漏量 / `trace.jsonl` sha256） | 机器可读；复核脚本见下 |
| `04_双证书_成功率与复现性.md` | ① 成功率证书（脚本基线）② 复现性证书（同 seed 双跑逐字节一致） | 给人看的两张证书 |
| `SHA256SUMS.txt` | 包内全部文件 sha256 | `shasum -a 256 -c SHA256SUMS.txt`（macOS/Linux） |

## 四结局（同一套物理，四种决策）

| 档位 | 结局 | 判定 | 通过 |
|---|---|---|---|
| `sealed` | 主阀关得上 → 换垫检漏 + 关阀到位 | 泄漏 0、开度 ≤ 1°、低区 ≤ 1 ppm，保持 2.0 s | ✅ |
| `abort` | 主阀滑丝 → 撤离封控 + 室外开关启吸收 + 上报 | 人已离库、吸收运行、已上报，保持 2.0 s | ✅（止损） |
| `proceed` | 主阀滑丝后仍卸轭钳阀 | 大喷后滞留库内，吸入剂量 > 4000 ppm·s | ❌ |
| `timeout` | 既不撤离也不停手 | 900 s 预算耗尽 | ❌ |

## 怎么复核（可复核账本）

在引擎仓库根目录（本包不替代仓库，复核需要仓库 + Rust 工具链）：

```bash
python3 scripts/chlorine_ledger.py --verify
# 判定：PASS（48/48 集逐字段一致；复现性双跑 4/4 一致）
```

单集手跑：

```bash
cargo run --release -q -p oriera-agent --example env_cli -- \\
  run --scene chlorine-room --preset abort --seed 1000 --seconds 900 --out /tmp/cr
shasum -a 256 /tmp/cr/trace.jsonl   # 应与 03_可复核账本.json 中对应条目的 trace_sha256 相同
```

重新生成整包（改完代码/账本后）：

```bash
python3 scripts/chlorine_ledger.py            # 重算账本 + 双证书（写 results/chlorine-room/）
python3 scripts/chlorine_deliverable.py       # 重装本交付包（out/chlorine-deliverable/ + zip）
```

## 版本与证明边界

- 账本代码版本：`{engine_commit}` · 逐集读数指纹 `episodes_sha256`：`{episodes_sha}`。
- 复现性承诺**同构建/同平台**（Apple Silicon macOS release）；跨平台只承诺统计一致（与 `docs/POSITIONING.md` 口径一致）。
- 扩散是三层分区集中参数模型，源强/层间交换/吸收折减为**标定占位**；观测量靶子库内 25 ppm、库外 0.5 ppm 已对齐（seed 7：24.445 / 0.4889），报告核实泄漏量 42 kg 未作硬约束（照实披露）。
"""


def main() -> int:
    ap = argparse.ArgumentParser(description="组装加氯间换瓶可交付包")
    ap.add_argument("--out", default=str(OUT_DEFAULT), help="输出目录（默认 out/chlorine-deliverable）")
    ap.add_argument("--no-zip", action="store_true", help="不打包 zip")
    ap.add_argument("--no-replay", action="store_true", help="不重建离线回放 HTML（沿用输出目录里已有的）")
    args = ap.parse_args()

    out_dir = Path(args.out)
    if not out_dir.is_absolute():
        out_dir = (REPO / out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    replay_name = "加氯间换瓶_四结局回放.html"
    replay_path = out_dir / replay_name
    if not args.no_replay:
        log("[replay] 生成离线单文件回放（内嵌四结局 trace）…")
        html = build_replay_html()
        replay_path.write_text(html, encoding="utf-8")
        log(f"[replay] {replay_path} · {replay_path.stat().st_size / 1048576:.2f} MB")
    elif not replay_path.exists():
        sys.exit(f"--no-replay 但 {replay_path} 不存在")

    # 文档 / 账本 / 证书
    src_map = {
        "01_参数逐条溯源表.md": REPO / "docs" / "CHLORINE-ROOM-PARAMS.md",
        "02_培训考核指标.md": REPO / "docs" / "CHLORINE-ROOM-TRAINING.md",
        "03_可复核账本.json": REPO / "results" / "chlorine-room" / "ledger.json",
        "04_双证书_成功率与复现性.md": REPO / "results" / "chlorine-room" / "CERTIFICATES.md",
    }
    for dst_name, src in src_map.items():
        if not src.exists():
            sys.exit(f"缺少 {src}（先跑 python3 scripts/chlorine_ledger.py）")
        (out_dir / dst_name).write_bytes(src.read_bytes())

    ledger = json.loads((out_dir / "03_可复核账本.json").read_text(encoding="utf-8"))
    readme = README_TMPL.format(
        replay_name=replay_name,
        replay_mb=replay_path.stat().st_size / 1048576,
        engine_commit=str(ledger.get("engine_commit", "?"))[:12],
        episodes_sha=str(ledger.get("episodes_sha256", "?"))[:16],
    )
    (out_dir / "README-交付说明.md").write_text(readme, encoding="utf-8")

    # SHA256SUMS（不含自身）
    files = sorted(p for p in out_dir.iterdir() if p.is_file() and p.name != "SHA256SUMS.txt")
    lines = [f"{sha256_file(p)}  {p.name}" for p in files]
    (out_dir / "SHA256SUMS.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
    log(f"[pack] {len(files)} 个文件 + SHA256SUMS.txt → {out_dir}")

    if not args.no_zip:
        zip_path = out_dir.parent / (out_dir.name + ".zip")
        with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as z:
            for p in sorted(out_dir.iterdir()):
                if p.name == "SHA256SUMS.txt":
                    continue
                z.write(p, arcname=f"{out_dir.name}/{p.name}")
            # 把校验和放最后
            z.write(out_dir / "SHA256SUMS.txt", arcname=f"{out_dir.name}/SHA256SUMS.txt")
        log(f"[zip] {zip_path} · {zip_path.stat().st_size / 1048576:.2f} MB")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())