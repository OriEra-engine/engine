#!/usr/bin/env python3
"""文档数字守卫（DX 评审 P1，W8）：README/GUIDE 里写死的数量声明与
仓库实物对拍——漂移数小时内复发过两次（11 个 demo 实为 14、测试数
53 实为 59），一次脚本根治这类事故。

机器可数项才进本脚本；测试总数以 CI 实测为准（不在静态对拍范围）。
"""
import hashlib
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FAIL = []


def demo_dirs() -> list:
    return sorted(
        d.name
        for d in (ROOT / "examples").iterdir()
        if d.is_dir() and re.match(r"^\d\d-", d.name)
    )


def count_in(path: str, pattern: str) -> list:
    text = (ROOT / path).read_text(encoding="utf-8")
    return re.findall(pattern, text)


def main() -> int:
    demos = demo_dirs()
    n_demos = len(demos)

    # 1) README「可玩 demo」数声明与实物一致（中英任一处声明即查）
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    for m in re.finditer(r"(\d+)\s*[个款]?\s*(?:可玩\s*)?demo", readme, re.I):
        claimed = int(m.group(1))
        if claimed != n_demos:
            FAIL.append(
                f"README 声明 {claimed} 个 demo，实物 {n_demos} 个"
                f"（{', '.join(demos)}）"
            )

    # 2) OPEN_SOURCE_GUIDE 同款声明
    guide = ROOT / "docs" / "OPEN_SOURCE_GUIDE.md"
    if guide.exists():
        gtext = guide.read_text(encoding="utf-8")
        for m in re.finditer(r"(\d+)\s*个[个款]?\s*(?:浏览器\s*)?(?:可玩\s*)?demo", gtext):
            claimed = int(m.group(1))
            if claimed != n_demos:
                FAIL.append(
                    f"OPEN_SOURCE_GUIDE.md 声明 {claimed} 个 demo，实物 {n_demos}"
                )

    # 3) 每个示例目录都有编号前缀（命名规范守卫）
    for d in demos:
        if not (ROOT / "examples" / d / "index.html").exists() and not (
            ROOT / "examples" / d / "engine"
        ).exists():
            FAIL.append(f"examples/{d} 缺 index.html 与 engine/（非完整 demo 目录）")

    # 3.5) release-notes 份数 vs ARCHITECTURE 声明（#107 DX 包）
    notes = sorted((ROOT / "docs" / "release-notes").glob("*.md"))
    arch = (ROOT / "docs" / "ARCHITECTURE.md").read_text(encoding="utf-8")
    arch_note = re.search(r"release-notes.*?至 v[0-9.]+\S* 共 (\d+) 份", arch)
    if arch_note:
        claimed_n = int(arch_note.group(1))
        if len(notes) != claimed_n:
            FAIL.append(
                f"ARCHITECTURE 声明 release-notes 共 {claimed_n} 份，实物 {len(notes)} 份"
            )

    # 4) ARCHITECTURE.md 层数声明：十一层清单行数
    layer_rows = re.findall(r"^\| L(\d+) \|", arch, re.M)
    n_layers = len(set(layer_rows))
    if n_layers < 11:
        FAIL.append(f"ARCHITECTURE.md 层行只覆盖 {n_layers}/11 层")

    # 5) 能力三态表守卫（CAPABILITY-STATUS，P1-4）：能力名词必须带三态，
    #    且 README 首屏必须链接到它——否则「文档提到但 crates/ 没落地」
    #    的能力会再次被当成已实现讲。
    cap = ROOT / "docs" / "CAPABILITY-STATUS.md"
    if not cap.exists():
        FAIL.append("docs/CAPABILITY-STATUS.md 不存在（能力三态表缺失）")
    else:
        ctext = cap.read_text(encoding="utf-8")
        cap_rows = [
            ln for ln in ctext.splitlines()
            if ln.startswith("|") and not re.match(r"^\|\s*-+", ln) and "---" not in ln
        ]
        # 每个「能力行」= 有 ≥4 列的数据行（跳过表头行：含「能力 | 状态」）
        bad_rows = []
        n_cap = 0
        for ln in cap_rows:
            cells = [c.strip() for c in ln.strip().strip("|").split("|")]
            if len(cells) < 4 or cells[0] in ("能力", "赛道"):
                continue
            n_cap += 1
            if not any(m in cells[1] for m in ("✅", "📋", "🔒")):
                bad_rows.append(cells[0])
        if n_cap == 0:
            FAIL.append("CAPABILITY-STATUS.md 里没有可校验的能力行")
        if bad_rows:
            FAIL.append(
                "CAPABILITY-STATUS.md 以下能力行缺三态标记（✅/📋/🔒）：" + "、".join(bad_rows)
            )
        if "docs/CAPABILITY-STATUS.md" not in readme:
            FAIL.append("README.md 没有链接 docs/CAPABILITY-STATUS.md（能力三态表入口）")

    # 8) P0-2 外部策略参考归档（SB3 PPO）：JSON 自洽 + 模型 sha256 对拍 + baseline 指向
    ref_path = ROOT / "results" / "reference" / "c90869dc" / "ppo_course_v1.json"
    model_path = ROOT / "results" / "reference" / "c90869dc" / "ppo_course_v1_model.zip"
    ppo_yaml = ROOT / "baselines" / "pick_place" / "ppo-sb3.yaml"
    if not ref_path.exists() or not model_path.exists():
        FAIL.append("P0-2 外部策略归档缺失：results/reference/c90869dc/ppo_course_v1(.json|_model.zip)")
    else:
        try:
            ref = json.loads(ref_path.read_text(encoding="utf-8"))
            runs = ref.get("runs", [])
            proto = ref.get("protocol", {})
            train = ref.get("train", {})
            seeds = [1000] + list(range(66538, 66549))
            sha = hashlib.sha256(model_path.read_bytes()).hexdigest()
            successes = sum(1 for r in runs if r.get("success"))
            if ref.get("method") != "ppo-sb3" or ref.get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("PPO 参考归档 method/spec_hash 漂移")
            if proto.get("id") != "course@v1" or proto.get("parameter_hash") != "aa75f55bdad047c1":
                FAIL.append("PPO 参考归档 protocol 不是 course@v1 / aa75f55bdad047c1")
            if proto.get("episodes") != 12 or proto.get("seed0") != 1000:
                FAIL.append("PPO 参考归档集数/seed0 漂移")
            if [r.get("seed") for r in runs] != seeds:
                FAIL.append("PPO 参考归档 12 集 seed 列表不是 course@v1 固定带")
            if ref.get("successes") != successes or ref.get("success_rate") != successes / 12:
                FAIL.append("PPO 参考归档 successes/success_rate 与逐集 runs 不一致")
            if train.get("model_sha256") != sha or train.get("model_bytes") != model_path.stat().st_size:
                FAIL.append("PPO 参考归档模型 sha256/字节数与模型文件不一致")
            if "results/reference/c90869dc/ppo_course_v1.json" not in ppo_yaml.read_text(encoding="utf-8"):
                FAIL.append("baselines/pick_place/ppo-sb3.yaml 未指向 PPO 参考归档")
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"PPO 外部参考归档解析失败：{exc}")

    # 9) P2-⑩ PD 参数辨识证据（第五道检查，report-only）：schema/判据/分离度/脚本
    pd_path = ROOT / "evidence" / "pd-identify.json"
    pd_script = ROOT / "scripts" / "identify_pd.py"
    if not pd_path.exists() or not pd_script.exists():
        FAIL.append("P2-⑩ PD 辨识证据或脚本缺失：evidence/pd-identify.json / scripts/identify_pd.py")
    else:
        try:
            pd = json.loads(pd_path.read_text(encoding="utf-8"))
            crit = pd.get("criterion", {})
            obs = crit.get("observed", {})
            ratio = obs.get("ratio_a", {})
            if pd.get("schema") != "oriera.pd_identify/2":
                FAIL.append("PD 证据 schema 不是 oriera.pd_identify/2")
            if crit.get("report_only") is not True or crit.get("verdict") != "pass":
                FAIL.append("PD 证据判据不是 report-only pass")
            if not (ratio.get("mass090", 0) >= 1.03 and ratio.get("mass110", 9) <= 0.97):
                FAIL.append("PD 证据 mass±10% 的 j0 分离度不足")
            if not (ratio.get("dt095", 0) >= 1.01 and ratio.get("dt105", 9) <= 0.99):
                FAIL.append("PD 证据 dt±5% 的 j0 分离度不足")
            if obs.get("j0_normal_r2", 0) < 0.99:
                FAIL.append("PD 证据 j0 标称 R² < 0.99")
            if pd.get("protocol", {}).get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("PD 证据 spec_hash 不是金标 c90869dcf6a04875")
            for name in ("normal", "mass090", "mass110", "mass200", "dt095", "dt105", "dt130", "dens200", "fricn030"):
                if name not in pd.get("configs", {}):
                    FAIL.append(f"PD 证据缺配置：{name}")
            if pd.get("contact_axis_exploratory", {}).get("usable_as_criterion") is not False:
                FAIL.append("PD 证据接触轴应标 exploratory_only / usable_as_criterion=false")
            if "scripts/identify_pd.py" not in pd.get("reproduce", {}).get("verify", ""):
                FAIL.append("PD 证据 reproduce 未指向 scripts/identify_pd.py")
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"PD 证据解析失败：{exc}")

    if FAIL:
        print("数字守卫（W8）未通过：")
        for f in FAIL:
            print(f"  - {f}")
        return 1

    print(f"数字守卫（W8）通过：{n_demos} 个 demo 目录，11 层清单覆盖，能力三态表 {n_cap} 行全带标记，PD 证据 §9 通过。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
