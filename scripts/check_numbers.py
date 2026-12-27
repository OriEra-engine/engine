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

    # 10) P2-⑪ PD 参数辨识跨平台对照（Linux x86_64 CI vs macOS arm64 落库）：
    #     Linux 证据 schema/判据 + 对照 JSON 自洽 + 读数一致（report-only，不做硬闸）
    pd_linux_path = ROOT / "evidence" / "pd-identify-linux.json"
    pd_cmp_path = ROOT / "evidence" / "pd-platform-compare.json"
    pd_cmp_script = ROOT / "scripts" / "compare_pd_platforms.py"
    if not pd_linux_path.exists() or not pd_cmp_path.exists() or not pd_cmp_script.exists():
        FAIL.append(
            "P2-⑪ PD 跨平台对照材料缺失：evidence/pd-identify-linux.json / "
            "evidence/pd-platform-compare.json / scripts/compare_pd_platforms.py"
        )
    else:
        try:
            pdl = json.loads(pd_linux_path.read_text(encoding="utf-8"))
            cmp_ = json.loads(pd_cmp_path.read_text(encoding="utf-8"))
            pdc = json.loads((ROOT / "evidence" / "pd-identify.json").read_text(encoding="utf-8"))
            lcrit = pdl.get("criterion", {})
            ccrit = cmp_.get("criterion", {})
            cchecks = {c.get("id"): c for c in ccrit.get("checks", [])}
            lcfg = pdl.get("configs", {})
            ccfg = cmp_.get("configs", {})
            expect_cfgs = (
                "normal", "mass090", "mass110", "mass200",
                "dt095", "dt105", "dt130", "dens200", "fricn030",
            )
            if pdl.get("schema") != "oriera.pd_identify/2":
                FAIL.append("PD Linux 证据 schema 不是 oriera.pd_identify/2")
            if lcrit.get("report_only") is not True or lcrit.get("verdict") != "pass":
                FAIL.append("PD Linux 证据判据不是 report-only pass")
            if pdl.get("protocol", {}).get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("PD Linux 证据 spec_hash 不是金标 c90869dcf6a04875")
            lsha = pdl.get("engine", {}).get("source_tree_sha256", "")
            if lsha != pdc.get("engine", {}).get("source_tree_sha256", ""):
                FAIL.append("PD Linux 与 macOS 证据的 source_tree_sha256 不一致（非同源对拍）")
            if lsha == "" or pdl.get("engine", {}).get("dirty") is not False:
                FAIL.append("PD Linux 证据应为干净 CI checkout（dirty=false）")
            if set(lcfg.keys()) != set(expect_cfgs):
                FAIL.append("PD Linux 证据配置集不是 9 档开环全集")
            if cmp_.get("schema") != "oriera.pd_platform_compare/1":
                FAIL.append("PD 跨平台对照 schema 不是 oriera.pd_platform_compare/1")
            if ccrit.get("id") != "pd_platform_parity@v1" or ccrit.get("report_only") is not True:
                FAIL.append("PD 跨平台对照判据不是 pd_platform_parity@v1 / report-only")
            if ccrit.get("verdict") != "pass":
                FAIL.append("PD 跨平台对照判据未通过")
            need_checks = (
                "source_tree_sha256_equal", "spec_hash_equal",
                "baseline_criterion_verdict", "other_criterion_verdict",
                "j0_a_rel_diff_max_pct", "j0_ratio_delta_max_pp",
            )
            if any(not cchecks.get(k, {}).get("pass") for k in need_checks):
                FAIL.append("PD 跨平台对照 6 项检查未全 PASS")
            obs = ccrit.get("observed", {})
            if obs.get("max_j0_a_rel_diff_pct", 99) > 2.0:
                FAIL.append("PD 跨平台 j0 a 相对差超过 2.0% 预注册阈值")
            if obs.get("max_j0_ratio_delta_pp", 99) > 0.5:
                FAIL.append("PD 跨平台 j0 比值差超过 0.5pp 预注册阈值")
            if set(ccfg.keys()) != set(expect_cfgs):
                FAIL.append("PD 跨平台对照配置集不是 9 档开环全集")
            # 对照 JSON 里的读数必须与两份证据逐档一致（防手工改数/旧版残留）
            for name in expect_cfgs:
                j0l = lcfg.get(name, {}).get("joints", [{}])[0]
                j0c = pdc.get("configs", {}).get(name, {}).get("joints", [{}])[0]
                row = ccfg.get(name, {})
                if abs(j0l.get("a", 0.0) - row.get("j0_a_other", -1.0)) > 1e-9:
                    FAIL.append(f"PD 跨平台对照 {name} 的 Linux j0 a 与 Linux 证据不一致")
                if abs(j0c.get("a", 0.0) - row.get("j0_a_base", -1.0)) > 1e-9:
                    FAIL.append(f"PD 跨平台对照 {name} 的 macOS j0 a 与落库证据不一致")
                if abs(row.get("j0_a_rel_diff_pct", 99)) > 2.0:
                    FAIL.append(f"PD 跨平台对照 {name} 的 j0 a 相对差超过 2.0%")
                if abs(row.get("ratio_delta_pp", 99)) > 0.5:
                    FAIL.append(f"PD 跨平台对照 {name} 的 j0 比值差超过 0.5pp")
            # 分离度 vs 跨平台噪声：dt±5% 分离度 ~1.7% 必须远大于噪声（≥ 1000×）
            dt_sep = min(
                abs(pdc["criterion"]["observed"]["ratio_a"]["dt095"] - 1.0),
                abs(pdc["criterion"]["observed"]["ratio_a"]["dt105"] - 1.0),
            )
            noise_pct = obs.get("max_j0_a_rel_diff_pct", 99)
            if noise_pct <= 0 or dt_sep * 100 / noise_pct < 1000:
                FAIL.append("PD 跨平台噪声未显著低于 dt±5% 分离度（须 ≥ 1000×）")
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"PD 跨平台对照材料解析失败：{exc}")

    # 11) P2-⑫ 接触轴专用开环接触激励协议（report-only）：证据结构/判据/
    #     main+holdout 双 seed 带 + 与 P2-⑩ 同源（同一 source_tree_sha256）
    ct_path = ROOT / "evidence" / "contact-identify.json"
    ct_script = ROOT / "scripts" / "identify_contact_pd.py"
    if not ct_path.exists() or not ct_script.exists():
        FAIL.append("P2-⑫ 接触轴证据缺失：evidence/contact-identify.json / scripts/identify_contact_pd.py")
    else:
        try:
            ct = json.loads(ct_path.read_text(encoding="utf-8"))
            ccrit = ct.get("criterion", {})
            if ct.get("schema") != "oriera.contact_pd_identify/1":
                FAIL.append("接触轴证据 schema 不是 oriera.contact_pd_identify/1")
            if ccrit.get("id") != "j0_pd_contact_separation@v1" or ccrit.get("report_only") is not True:
                FAIL.append("接触轴判据不是 j0_pd_contact_separation@v1 / report-only")
            if ccrit.get("verdict") != "pass":
                FAIL.append("接触轴判据未通过")
            cchecks = ccrit.get("checks", [])
            if len(cchecks) != 12 or any(c.get("pass") is not True for c in cchecks):
                FAIL.append("接触轴判据 12 项检查未全 PASS")
            if ct.get("protocol", {}).get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("接触轴证据 spec_hash 不是金标 c90869dcf6a04875")
            exc = ct.get("protocol", {}).get("excitation", {})
            if not (
                exc.get("contact_excite") is True
                and exc.get("collector") == "crates/oriera-agent/examples/embodied_contact_collect.rs"
                and exc.get("period_ticks") == 12
                and exc.get("amp_rad") == 0.12
                and exc.get("hold_start_skip_ticks") == 335
            ):
                FAIL.append("接触轴激励协议不是独立采集器 embodied_contact_collect / period 12 / amp 0.12 / skip 335")
            if ct.get("engine", {}).get("source_tree_sha256") != pd.get("engine", {}).get("source_tree_sha256"):
                FAIL.append("接触轴证据与 P2-⑩ 证据的 source_tree_sha256 不一致（非同一份引擎源码锚点）")
            th = ccrit.get("thresholds", {})
            if (
                th.get("dens200_ratio_max") != 0.90
                or th.get("fricn030_ratio_min") != 1.03
                or th.get("fricp030_ratio_max") != 0.96
                or th.get("min_j0_r2") != 0.88
                or th.get("min_holding_transitions") != 2000
            ):
                FAIL.append("接触轴判据阈值被改动（应 0.90/1.03/0.96/0.88/2000）")
            for split, seed0 in (("main", 1000), ("holdout", 2000)):
                sp = ct.get("splits", {}).get(split)
                if not sp:
                    FAIL.append(f"接触轴证据缺 split：{split}")
                    continue
                if sp.get("seed0") != seed0:
                    FAIL.append(f"接触轴 {split}.seed0={sp.get('seed0')}（期望 {seed0}）")
                cfgs = sp.get("configs", {})
                if set(cfgs.keys()) != {"normal", "dens200", "fricn030", "fricp030"}:
                    FAIL.append(f"接触轴 {split} 配置集不完整")
                    continue
                try:
                    n_a = cfgs["normal"]["joints"][0]["a"]
                    ratios = {
                        k: cfgs[k]["joints"][0]["a"] / n_a
                        for k in ("dens200", "fricn030", "fricp030")
                    }
                    min_r2 = min(cfgs[k]["joints"][0]["r2"] for k in cfgs)
                    min_hy = min(cfgs[k]["holding_transitions"] for k in cfgs)
                    if not (ratios["dens200"] <= 0.90 and ratios["fricn030"] >= 1.03 and ratios["fricp030"] <= 0.96):
                        FAIL.append(f"接触轴 {split} j0 比值未达阈值：{ratios}")
                    if not (ratios["fricn030"] > 1.0 > ratios["fricp030"] > ratios["dens200"]):
                        FAIL.append(f"接触轴 {split} j0 排序不成立：{ratios}")
                    if min_r2 < 0.88:
                        FAIL.append(f"接触轴 {split} j0 R² 低于 0.88（min={min_r2:.4f}）")
                    if min_hy < 2000:
                        FAIL.append(f"接触轴 {split} holding 转移低于 2000（min={min_hy}）")
                except (KeyError, IndexError, ZeroDivisionError, TypeError) as e:
                    FAIL.append(f"接触轴 {split} 证据字段缺失：{e}")
            if "scripts/identify_contact_pd.py" not in ct.get("reproduce", {}).get("verify", ""):
                FAIL.append("接触轴证据 reproduce 未指向 scripts/identify_contact_pd.py")
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"接触轴证据解析失败：{exc}")

    # 12) P2-⑬ 接触轴 PD 辨识跨平台对照（report-only）：macOS arm64 证据 +
    #     `contact_pd_platform_parity@v1` 对照（9/9 pass，阈值 5% / 2.5pp）
    cm_path = ROOT / "evidence" / "contact-identify-mac.json"
    cpc_path = ROOT / "evidence" / "contact-platform-compare.json"
    cpc_script = ROOT / "scripts" / "compare_contact_platforms.py"
    if not cm_path.exists() or not cpc_path.exists() or not cpc_script.exists():
        FAIL.append(
            "P2-⑬ 接触轴跨平台材料缺失：evidence/contact-identify-mac.json / "
            "evidence/contact-platform-compare.json / scripts/compare_contact_platforms.py"
        )
    else:
        try:
            cm = json.loads(cm_path.read_text(encoding="utf-8"))
            cmcrit = cm.get("criterion", {})
            if cm.get("schema") != "oriera.contact_pd_identify/1":
                FAIL.append("接触轴 macOS 证据 schema 不是 oriera.contact_pd_identify/1")
            if cmcrit.get("id") != "j0_pd_contact_separation@v1" or cmcrit.get("report_only") is not True:
                FAIL.append("接触轴 macOS 判据不是 j0_pd_contact_separation@v1 / report-only")
            if cmcrit.get("verdict") != "pass" or len(cmcrit.get("checks", [])) != 12 or any(
                c.get("pass") is not True for c in cmcrit.get("checks", [])
            ):
                FAIL.append("接触轴 macOS 判据未 12/12 pass")
            if cm.get("protocol", {}).get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("接触轴 macOS 证据 spec_hash 不是金标 c90869dcf6a04875")
            cmexc = cm.get("protocol", {}).get("excitation", {})
            if not (
                cmexc.get("collector") == "crates/oriera-agent/examples/embodied_contact_collect.rs"
                and cmexc.get("period_ticks") == 12
                and cmexc.get("amp_rad") == 0.12
                and cmexc.get("hold_start_skip_ticks") == 335
            ):
                FAIL.append("接触轴 macOS 激励协议不是独立采集器 / period 12 / amp 0.12 / skip 335")
            if ct_path.exists():
                ct0 = json.loads(ct_path.read_text(encoding="utf-8"))
                if cm.get("engine", {}).get("source_tree_sha256") != ct0.get("engine", {}).get("source_tree_sha256"):
                    FAIL.append("接触轴 macOS 证据与 Linux 证据 source_tree_sha256 不一致")
                if cm.get("engine", {}).get("script_tree_sha256") != ct0.get("engine", {}).get("script_tree_sha256"):
                    FAIL.append("接触轴 macOS 证据与 Linux 证据 script_tree_sha256 不一致")
            if not str(cm.get("engine", {}).get("platform", "")).startswith("Darwin"):
                FAIL.append(f"接触轴 macOS 证据 platform={cm.get('engine', {}).get('platform')}（期望 Darwin …）")
            for split, seed0 in (("main", 1000), ("holdout", 2000)):
                sp = cm.get("splits", {}).get(split, {})
                if sp.get("seed0") != seed0:
                    FAIL.append(f"接触轴 macOS {split}.seed0={sp.get('seed0')}（期望 {seed0}）")
                cfgs = sp.get("configs", {})
                if set(cfgs.keys()) != {"normal", "dens200", "fricn030", "fricp030"}:
                    FAIL.append(f"接触轴 macOS {split} 配置集不完整")
                    continue
                try:
                    n_a = cfgs["normal"]["joints"][0]["a"]
                    ratios = {k: cfgs[k]["joints"][0]["a"] / n_a for k in ("dens200", "fricn030", "fricp030")}
                    min_r2 = min(cfgs[k]["joints"][0]["r2"] for k in cfgs)
                    min_hy = min(cfgs[k]["holding_transitions"] for k in cfgs)
                    if not (ratios["dens200"] <= 0.90 and ratios["fricn030"] >= 1.03 and ratios["fricp030"] <= 0.96):
                        FAIL.append(f"接触轴 macOS {split} j0 比值未达阈值：{ratios}")
                    if not (ratios["fricn030"] > 1.0 > ratios["fricp030"] > ratios["dens200"]):
                        FAIL.append(f"接触轴 macOS {split} j0 排序不成立：{ratios}")
                    if min_r2 < 0.88:
                        FAIL.append(f"接触轴 macOS {split} j0 R² 低于 0.88（min={min_r2:.4f}）")
                    if min_hy < 2000:
                        FAIL.append(f"接触轴 macOS {split} holding 转移低于 2000（min={min_hy}）")
                except (KeyError, IndexError, ZeroDivisionError, TypeError) as e:
                    FAIL.append(f"接触轴 macOS {split} 证据字段缺失：{e}")

            cpc = json.loads(cpc_path.read_text(encoding="utf-8"))
            pcrit = cpc.get("criterion", {})
            if cpc.get("schema") != "oriera.contact_platform_compare/1":
                FAIL.append("接触轴跨平台对照 schema 不是 oriera.contact_platform_compare/1")
            if pcrit.get("id") != "contact_pd_platform_parity@v1" or pcrit.get("report_only") is not True:
                FAIL.append("接触轴跨平台对照判据不是 contact_pd_platform_parity@v1 / report-only")
            if pcrit.get("verdict") != "pass":
                FAIL.append("接触轴跨平台对照未通过")
            pchecks = pcrit.get("checks", [])
            if len(pchecks) != 9 or any(c.get("pass") is not True for c in pchecks):
                FAIL.append("接触轴跨平台对照 9 项检查未全 PASS")
            pth = pcrit.get("thresholds", {})
            if (
                pth.get("max_j0_a_rel_diff_pct") != 5.0
                or pth.get("max_j0_ratio_delta_pp") != 2.5
                or pth.get("spec_hash") != "c90869dcf6a04875"
            ):
                FAIL.append("接触轴跨平台对照阈值被改动（应 5.0% / 2.5pp / 金标 spec）")
            pobs = pcrit.get("observed", {})
            if not (pobs.get("max_j0_a_rel_diff_pct", 99) <= 5.0 and pobs.get("max_j0_ratio_delta_pp", 99) <= 2.5):
                FAIL.append(f"接触轴跨平台观测差超阈值：{pobs}")
            if not (
                cpc.get("source_tree_sha256_equal") is True
                and cpc.get("script_tree_sha256_equal") is True
                and cpc.get("spec_hash_equal") is True
                and cpc.get("protocol_params_equal") is True
                and not cpc.get("errors")
            ):
                FAIL.append("接触轴跨平台对照同源/协议/错误标记不一致")
            if set(cpc.get("splits", {}).keys()) != {"main", "holdout"}:
                FAIL.append("接触轴跨平台对照缺 main/holdout 双带")
            else:
                for split in ("main", "holdout"):
                    if set(cpc["splits"][split].keys()) != {"normal", "dens200", "fricn030", "fricp030"}:
                        FAIL.append(f"接触轴跨平台对照 {split} 配置不完整")
                max_a = max(
                    r.get("j0_a_rel_diff_pct", 99)
                    for sp in cpc["splits"].values()
                    for r in sp.values()
                )
                max_r = max(
                    abs(r.get("ratio_delta_pp", 99))
                    for sp in cpc["splits"].values()
                    for r in sp.values()
                )
                if abs(max_a - pobs.get("max_j0_a_rel_diff_pct", -1)) > 1e-4 or abs(max_r - pobs.get("max_j0_ratio_delta_pp", -1)) > 1e-4:
                    FAIL.append("接触轴跨平台对照 observed 与逐项行重算不一致")
            if "scripts/compare_contact_platforms.py" not in cpc.get("note", ""):
                pass  # note 不强制写脚本名；脚本存在性已检查
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"P2-⑬ 接触轴跨平台材料解析失败：{exc}")

    # 13) P2-⑬ 附带：同架构跨主机复测（CI Linux 975b834 vs 落库 Linux e7fa99c6）。
    #     预期 verdict = fail：ratio 2.790pp 超 2.5pp 预算；守卫该记录，防止把
    #     预注册 pair 的 pass 外推为跨主机稳定。
    ci_path = ROOT / "evidence" / "contact-identify-ci.json"
    hvc_path = ROOT / "evidence" / "contact-host-variance-compare.json"
    if not ci_path.exists() or not hvc_path.exists():
        FAIL.append(
            "P2-⑬ 同架构跨主机复测材料缺失：evidence/contact-identify-ci.json / "
            "evidence/contact-host-variance-compare.json"
        )
    else:
        try:
            ci = json.loads(ci_path.read_text(encoding="utf-8"))
            cicrit = ci.get("criterion", {})
            if ci.get("schema") != "oriera.contact_pd_identify/1":
                FAIL.append("CI 接触轴证据 schema 不是 oriera.contact_pd_identify/1")
            if cicrit.get("id") != "j0_pd_contact_separation@v1" or cicrit.get("report_only") is not True:
                FAIL.append("CI 接触轴判据不是 j0_pd_contact_separation@v1 / report-only")
            if cicrit.get("verdict") != "pass" or len(cicrit.get("checks", [])) != 12 or any(
                c.get("pass") is not True for c in cicrit.get("checks", [])
            ):
                FAIL.append("CI 接触轴证据未 12/12 pass")
            if not str(ci.get("engine", {}).get("platform", "")).startswith("Linux"):
                FAIL.append(f"CI 接触轴证据 platform={ci.get('engine', {}).get('platform')}（期望 Linux …）")
            if not str(ci.get("engine", {}).get("commit", "")).startswith("975b834"):
                FAIL.append(f"CI 接触轴证据 commit={ci.get('engine', {}).get('commit')}（期望 975b834…）")
            if ci.get("protocol", {}).get("spec_hash") != "c90869dcf6a04875":
                FAIL.append("CI 接触轴证据 spec_hash 不是金标 c90869dcf6a04875")
            lin_ev = json.loads((ROOT / "evidence" / "contact-identify.json").read_text(encoding="utf-8"))
            for key in ("source_tree_sha256", "script_tree_sha256"):
                if ci.get("engine", {}).get(key) != lin_ev.get("engine", {}).get(key):
                    FAIL.append(f"CI 接触轴证据 {key} 与落库 Linux 不一致")

            hvc = json.loads(hvc_path.read_text(encoding="utf-8"))
            hcrit = hvc.get("criterion", {})
            if hvc.get("schema") != "oriera.contact_platform_compare/1":
                FAIL.append("同架构跨主机对照 schema 不是 oriera.contact_platform_compare/1")
            if hcrit.get("id") != "contact_pd_platform_parity@v1" or hcrit.get("report_only") is not True:
                FAIL.append("同架构跨主机对照判据不是 contact_pd_platform_parity@v1 / report-only")
            if hcrit.get("verdict") != "fail":
                FAIL.append("同架构跨主机复测预期 FAIL（ratio 超 2.5pp 预算）；若已改善需重评估阈值与文档")
            hchecks = hcrit.get("checks", [])
            if len(hchecks) != 9:
                FAIL.append("同架构跨主机对照应有 9 项检查")
            else:
                failed_ids = [c.get("id") for c in hchecks if c.get("pass") is not True]
                if failed_ids != ["j0_ratio_delta_max_pp"]:
                    FAIL.append(f"同架构跨主机对照失败项应仅 j0_ratio_delta_max_pp，实际 {failed_ids}")
            hth = hcrit.get("thresholds", {})
            if (
                hth.get("max_j0_a_rel_diff_pct") != 5.0
                or hth.get("max_j0_ratio_delta_pp") != 2.5
                or hth.get("spec_hash") != "c90869dcf6a04875"
            ):
                FAIL.append("同架构跨主机对照阈值被改动（应 5.0% / 2.5pp / 金标 spec）")
            hobs = hcrit.get("observed", {})
            if not (4.6 <= hobs.get("max_j0_a_rel_diff_pct", 0) <= 4.8 and 2.7 <= hobs.get("max_j0_ratio_delta_pp", 0) <= 2.9):
                FAIL.append(f"同架构跨主机观测差偏离记录值：{hobs}")
            if not (
                hvc.get("source_tree_sha256_equal") is True
                and hvc.get("script_tree_sha256_equal") is True
                and hvc.get("spec_hash_equal") is True
                and hvc.get("protocol_params_equal") is True
                and not hvc.get("errors")
            ):
                FAIL.append("同架构跨主机对照同源/协议/错误标记不一致")
            if set(hvc.get("splits", {}).keys()) != {"main", "holdout"}:
                FAIL.append("同架构跨主机对照缺 main/holdout 双带")
            else:
                max_a = max(r.get("j0_a_rel_diff_pct", 99) for sp in hvc["splits"].values() for r in sp.values())
                max_r = max(abs(r.get("ratio_delta_pp", 99)) for sp in hvc["splits"].values() for r in sp.values())
                if abs(max_a - hobs.get("max_j0_a_rel_diff_pct", -1)) > 1e-4 or abs(max_r - hobs.get("max_j0_ratio_delta_pp", -1)) > 1e-4:
                    FAIL.append("同架构跨主机对照 observed 与逐项行重算不一致")
                if hvc["splits"].get("main", {}).get("dens200", {}).get("ratio_other", 1) > 0.90:
                    FAIL.append("CI 接触轴 main/dens200 比值越过判据边界 0.90")
        except Exception as exc:  # noqa: BLE001
            FAIL.append(f"P2-⑬ 同架构跨主机复测材料解析失败：{exc}")

    if FAIL:
        print("数字守卫（W8）未通过：")
        for f in FAIL:
            print(f"  - {f}")
        return 1

    print(f"数字守卫（W8）通过：{n_demos} 个 demo 目录，11 层清单覆盖，能力三态表 {n_cap} 行全带标记，PD 证据 §9、跨平台对照 §10、接触轴 §11、接触轴跨平台对照 §12 与同架构跨主机复测 §13（预期 FAIL）通过。")
    return 0


if __name__ == "__main__":
    sys.exit(main())