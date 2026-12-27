<div align="center">

<img src="assets/logo.png" width="200" alt="OriEra logo" />

# OriEra 世界引擎

**AI 原生、虚实融合、可自演化的开放数字世界运行时**

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![crates.io](https://img.shields.io/crates/v/oriera-agent.svg)](https://crates.io/crates/oriera-agent)
[![CI](https://github.com/OriEra-engine/engine/actions/workflows/ci.yml/badge.svg)](https://github.com/OriEra-engine/engine/actions/workflows/ci.yml)
[![Live Demo](https://img.shields.io/badge/demo-live-ff7a3d.svg)](https://oriera-engine.github.io/engine/)
[![Discussions](https://img.shields.io/badge/discussions-join-5b8def.svg)](https://github.com/OriEra-engine/engine/discussions)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)
[![GitHub Pages](https://img.shields.io/github/deployments/OriEra-engine/engine/github-pages?label=pages)](https://oriera-engine.github.io/engine/)
[![AtomGit](https://atomgit.com/OriEra-engine/engine/star/badge.svg)](https://atomgit.com/OriEra-engine/engine)

中文 · [English](README.en.md)

</div>

<p align="center">
  <img src="assets/hero.gif" alt="OriEra 具身仿真台：rapier3d 机械臂桌面抓放（浏览器与 Rust 同物理，脚本策略解析 IK 实跑成功一集）" width="640" />
</p>
<p align="center">
  <em>上：隅角咖啡馆——3D AI NPC 对话 + 长期记忆 + AI 导演 ｜ 下：自然语言生成粒子世界</em><br/>
  <a href="https://github.com/OriEra-engine/engine/releases/download/media-v1/oriera-official-demo.mp4">📹 完整 54 秒官方演示</a> · <a href="https://github.com/OriEra-engine/engine/releases/download/media-v1/oriera-official-demo-en.mp4">EN subtitled</a>
</p>

---

## 这是什么

> **能力现状先查这张表**：[docs/CAPABILITY-STATUS.md](docs/CAPABILITY-STATUS.md) —— 11 层、五端、八赛道的每一项能力都逐行标了 **✅ 实装 / 📋 规划 / 🔒 预留** 与证据路径；README 里出现的每个能力名词都能在表里找到对应行，📋 / 🔒 不当已实现讲。


**不重造物理引擎，不重造数据集格式**——把自己做成便宜、可复位、可回放的训练场（world as benchmark）。物理与数据出口对接开源标准：[Rapier](https://rapier.rs) 3D 接触物理 × [LeRobotDataset v2.1](https://huggingface.co/docs/lerobot) 训练数据导出 × [Gymnasium](https://gymnasium.farama.org) Python 桥。

**这是同一个内核的两个档位**：世界引擎档（demo 01–14 + 16 号高斯展馆：AI NPC、生成式世界、影游、3DGS）与训练场档（15 号具身仿真台，world as benchmark）跑在同一个 11 层内核上——八条产业赛道共用一套内核的叙事见 [docs/VERTICALS.md](docs/VERTICALS.md)。

**15 号具身仿真台（旗舰）**：一套物理，四个入口，导出轨按入口如实分流——

1. **浏览器**：键鼠遥操作 / 脚本演示，六预设卡片墙点卡片换装（独立打开时「导出」按钮置灰——浏览器看臂动，不产数据）；
2. **Studio**：具身仿真台工作台，不敲命令录制、一键导出 LeRobot 训练数据（需要含 /sim 页的版本，见 [Studio 发布页](https://github.com/OriEra-engine/studio/releases/latest)）；
3. **CLI**：`embodied_sim_collect` 确定性采集（默认 12 集，每集带逐位指纹回执），直出 LeRobotDataset v2.1 / v3.0 + npz，见 [docs/EMBODIED-PIPELINES.md](docs/EMBODIED-PIPELINES.md)；
4. **Python**：Gymnasium 桥接 stable-baselines3 / lerobot-train。

**训练闭环（P2-⑨）**：`oriera-infer` 的 `onnx` feature 提供 ONNX Runtime 真执行器（默认关闭）；BC 小模型（`obs21 + step/700` 22→5）训练→导出 ONNX→`course@v1` 固定 12 seed 评测→回归闸门一条命令复跑：`python scripts/train_gate.py --run out/bc500`。已落库实测：`pick_place@v1 · course@v1 · 12 集（1000, 66538..66548）· 金标 spec c90869dc · release · BC-ONNX 22→5 = 11/12（91.7%）`，与脚本 dls-ik 基线 11/12 持平（同平台双跑逐位一致；跨平台只承诺统计口径：Linux x86_64 CI 复跑 12/12 / 3,551 transitions，与 macOS arm64 落库 11/12 / 3,978 transitions 成功率差 1 集，12 集轨迹字段有跨平台浮点差异，仍过闸门）；证书见 [results/training-gate/pick_place_bc_v1/CERTIFICATES.md](results/training-gate/pick_place_bc_v1/CERTIFICATES.md)（产物随 P2-⑨ 提交落库），训练口径见 [docs/TRAINING-PLAN.md](docs/TRAINING-PLAN.md)。

**外部策略基线（P0-2）**：SB3 PPO（2.9.2 / MlpPolicy / seed=7 / 名义 100k 步）同尺 `pick_place@v1 · course@v1 · 12 集（1000, 66538..66548）· 金标 spec c90869dc` 实测 **0/12（0%，外部负基线）**，归档 [results/reference/c90869dc/ppo_course_v1.json](results/reference/c90869dc/ppo_course_v1.json) + 模型 `ppo_course_v1_model.zip`；复跑校验 `python scripts/ppo_reference.py --verify`。

**PD 参数辨识（P2-⑩，第五道检查 report-only）**：不训练模型，直接对伺服驱动律做 OLS：`qdd = a·(cmd−q) + b·qd + c`（`a=kp/I_eff`、`b=−kd/I_eff`）。开环正弦 `--excite --excite-period 12 --excite-amp 0.15` 下 j0 的 `a` 在 mass ×0.90/×1.10 比值 **1.064 / 0.943**、dt ×0.95/×1.05 **1.017 / 0.983**（R² ≥ 0.9999），离线 `python scripts/identify_pd.py --verify evidence/pd-identify.json`、在线 `embodied_sim_collect --pd-identify`（`<out>/pd_report.json`）与证据 [evidence/pd-identify.json](evidence/pd-identify.json) 三处对账；接触轴 friction/density 在自由空间逐位不可见、holding 段仅探索不作判据；不设硬闸、不进 success。**跨平台对照（P2-⑪）**：CI job `pd-identify-linux`（Linux x86_64，run 52085915499）与 macOS arm64 落库证据同源（`source_tree_sha256=f2ca31e2…`、同 spec）对拍，两平台判据均 8/8 pass，j0 `a` 最大差 **2.2e-05%**、比值差 **1.3e-05pp**——dt±5% 的 1.65–1.70% 分离度约为跨平台噪声底的 **7.7×10⁴ 倍**，不会被跨平台浮点差吞掉；对照判据 `pd_platform_parity@v1` 6/6 pass，证据 [evidence/pd-identify-linux.json](evidence/pd-identify-linux.json) + [evidence/pd-platform-compare.json](evidence/pd-platform-compare.json)，复跑 `python scripts/compare_pd_platforms.py evidence/pd-identify.json evidence/pd-identify-linux.json --baseline-label "macOS arm64" --other-label "Linux x86_64"`。**接触轴专用开环激励（P2-⑫，report-only）**：独立采集器 `embodied_contact_collect`（不改 `embodied_sim_collect` 与 P2-⑩/⑪ 源码锚点）在 pick_place 前 5 相位（335 tick）夹取并搬到目标上方后保持夹爪闭合、叠加开环正弦关节抖动（period 12 / amp 0.12）；从 tick 335 起取 `holding==true` 转移做 OLS，j0 `a=kp/I` 相对标称比值在两带（main seed0 1000 / holdout seed0 2000）分别 **dens200 0.866 / 0.812**、**fricn030 1.077 / 1.061**、**fricp030 0.912 / 0.928**（排序 fricn030 > normal > fricp030 > dens200 两带均成立，j0 R² ≥0.928，`j0_pd_contact_separation@v1` 12/12 pass），证据 [evidence/contact-identify.json](evidence/contact-identify.json)（Linux x86_64）、脚本 `python scripts/identify_contact_pd.py --verify evidence/contact-identify.json --work /tmp/contact-pd`；仍 report-only、不设硬闸、不进 success。**接触轴跨平台对照（P2-⑬，report-only）**：macOS arm64 用同一采集器复采 `evidence/contact-identify-mac.json`（同 source/script 锚点、同 spec、同协议），与 Linux x86_64 基线对拍：两平台两带各自 **12/12 pass**、排序一致，8 档 j0 `a` 最大相对差 **3.524%**、j0 比值最大差 **1.798pp**（`contact_pd_platform_parity@v1` **9/9 pass**），两平台两带判据均未被翻转；**边界**：2.5pp 预算相对最紧判据余量（holdout/fricn030 macOS 1.856pp）偏紧，若升格硬闸需收紧阈值或扩集；对照证据 [evidence/contact-platform-compare.json](evidence/contact-platform-compare.json)，脚本 `python scripts/compare_contact_platforms.py evidence/contact-identify.json evidence/contact-identify-mac.json --baseline-label "Linux x86_64（落库）" --other-label "macOS arm64（本机）" --out evidence/contact-platform-compare.json`；仍 report-only、不设硬闸、不进 success。**CI 复测发现（P2-13 附带）**：CI Linux（run 52116416540，commit 975b834）重采 [evidence/contact-identify-ci.json](evidence/contact-identify-ci.json)（12/12 pass）与 macOS 落库对拍 9/9 pass（max 1.928% / 1.738pp），但与落库 Linux 同 arch 对拍 **FAIL**（max 4.698% / **2.790pp**，ratio 超 2.5pp 预算，[evidence/contact-host-variance-compare.json](evidence/contact-host-variance-compare.json)）——判据只对预注册 pair 成立、**不可外推跨主机稳定**；P2-14 先做同源主机确定性/扩集。
**接触轴确定性采集器（P2-⑭，report-only）**：新增独立采集器 `embodied_contact_collect_det`（协议与 P2-⑫ 完全相同：period 12 / amp 0.12 / tick≥335 holding / 12 集双带），将采集热路径与 rapier3d 求解器路径的 f32 超越函数全部固定为 libm 0.2.16 纯 Rust 实现——构建开启 `rigid3d-det`（透传 `rapier3d/parry3d enhanced-determinism`，simba/libm_force + glamx/libm + scalar-math），并在采集器二进制内以同名 C 符号覆盖 glibc 的 `sinf/cosf/sincosf/acosf/asinf/atan2f/powf/expf/log2f`（覆盖后二进制不再导入任何 glibc 数学符号）；云主机（commit `df7da19`）与 CI（commit `7168d24`，run 52123192907）同协议复采：两主机两带各自 **12/12 pass**、排序一致，main+holdout 8 个配置档原始 demo JSONL **逐字节 manifest 8/8 相等**，j0 `a` 最大相对差 **0.000000%**、j0 比值最大差 **0.000000pp**（`contact_pd_host_determinism@v1` **10/10 pass**）；新基线 j0 比值 dens200 **0.8786/0.8159**、fricn030 **1.0827/1.0871**、fricp030 **0.9273/0.9517**（main/holdout，fricp030 距 0.96 紧边界余量 main 3.27pp / holdout 0.83pp）；证据 [evidence/contact-identify-det-vm.json](evidence/contact-identify-det-vm.json) + [evidence/contact-identify-det-ci.json](evidence/contact-identify-det-ci.json) + [evidence/contact-det-host-compare.json](evidence/contact-det-host-compare.json)，复跑 `python scripts/identify_contact_pd_det.py --verify evidence/contact-identify-det-vm.json --work /tmp/contact-det` 与 `python scripts/compare_contact_determinism.py evidence/contact-identify-det-vm.json evidence/contact-identify-det-ci.json --baseline-label "Linux x86_64 云主机" --other-label "Linux x86_64 CI" --out evidence/contact-det-host-compare.json`；原 P2-⑫/⑬ 冻结证据不改，仍 **report-only**：不设硬闸、不进 success；确定性范围仅限该 det 采集器/构建配置（Linux x86_64 已验证，默认 glibc 采集器仍不承诺跨主机逐位一致）。

本地 10 秒看臂动（任意终端，仓库根目录）：`python -m http.server 8124 -d examples` → 浏览器打开 http://localhost:8124/15-embodied-sim/ ；从跑基线到交报告的全程走查见 [docs/LAB-GUIDE.md](docs/LAB-GUIDE.md)。


OriEra 不是又一个游戏引擎。我们要做的是：在 PC、手机、网页、AR 眼镜（以及未来的脑机接口）上，跑一个**能被 AI 驱动、能持续自我演化、用户可以用自然语言创造内容**的实时 3D 世界。

架构上是 **11 层分层结构**，五端一等公民接入，脑机接口在 v1 只留位不接硬件。

## 在线体验

**🌐 https://oriera-engine.github.io/engine/**

18 个可玩 demo，浏览器直接打开：

| Demo | 展示 | 打开 |
|---|---|---|
| 01 Hello Triangle | L1 PAL + WebGPU 清屏三角形 | [▶](https://oriera-engine.github.io/engine/examples/01-hello-triangle/index.html) |
| 02 ECS Spawn | 20 万粒子 SoA ECS | [▶](https://oriera-engine.github.io/engine/examples/02-ecs-spawn/index.html) |
| 03 Physics Sandbox | 重力 + 碰撞 + 鼠标拖拽 | [▶](https://oriera-engine.github.io/engine/examples/03-physics/index.html) |
| 04 Agent Chat | 自然语言控制粒子 | [▶](https://oriera-engine.github.io/engine/examples/04-agent-chat/index.html) |
| 05 glTF Model | Three.js 加载 Duck 模型 | [▶](https://oriera-engine.github.io/engine/examples/05-gltf-model/index.html) |
| 06 Agent × Physics | 聊天指挥物理世界 | [▶](https://oriera-engine.github.io/engine/examples/06-agent-physics/index.html) |
| 07 WebGPU 1M Particles | 100 万粒子 GPU compute | [▶](https://oriera-engine.github.io/engine/examples/07-webgpu-particles/index.html) |
| 08 ECS Visualizer | 交互式 ECS 检视器 | [▶](https://oriera-engine.github.io/engine/examples/08-ecs-visualizer/index.html) |
| 09 Full Architecture | L0–L7 全链路架构可视化闭环 | [▶](https://oriera-engine.github.io/engine/examples/09-full-arch/index.html) |
| 10 Word Spirit 言灵世界 | AI 原生小游戏：自然语言改写物理法则 | [▶](https://oriera-engine.github.io/engine/examples/10-word-spirit/index.html) |
| 11 Corner Café 隅角咖啡馆 | 3D AI NPC：大模型对话 + 长期记忆 + AI 导演 | [▶](https://oriera-engine.github.io/engine/examples/11-ai-cafe/index.html) |
| 12 Memory Atlas 记忆星图 | 离线 NPC 记忆写入、检索与时间衰减可视化 | [▶](https://oriera-engine.github.io/engine/examples/12-memory-atlas/index.html) |
| 13 Generative Gallery 生成式画廊 | 一句话主题 → L8 文生图/文生 3D → L4 热替换装帧小 3D 世界 | [▶](https://oriera-engine.github.io/engine/examples/13-genai-gallery/index.html) |
| 14 Frame Hunter 帧猎 | 跑酷答题游戏：三车道跑酷 + 谬误之门 + Boss 战，BKT 知识追踪，全离线 2.3MB | [▶](https://oriera-engine.github.io/engine/frame-hunter/index.html) |
| 15 Embodied Sim 具身仿真台 | **rapier3d 接触物理机械臂桌面抓放**：键鼠遥操作/脚本演示 + 六预设卡片墙换装；数据导出走 Studio 工作台或 CLI（独立打开时「导出」置灰） | [▶](https://oriera-engine.github.io/engine/examples/15-embodied-sim/index.html) |
| 16 高斯展馆 Gaussian Hall | **实验性 3DGS 查看器**：标准 PLY 进、EWA 泼溅出，CC0 真扫描 + 程序化花瓣环，拖入 .ply 即换展品；JS 镜像与 Rust 共读金样对拍 | [▶](https://oriera-engine.github.io/engine/examples/16-gaussian-hall/index.html) |
| 17 秘林咖啡馆 Myth Café | **经营小游戏**：Hyper3D 资产怪兽常客点单，裸 WebGL2 Cook-Torrance PBR + 蒙皮管线同源渲染，离线可玩（资产不入库，缺文件自动降级占位兽） | [▶](https://oriera-engine.github.io/engine/examples/17-myth-cafe/index.html) |
| 18 危化泄漏处置 Hazard Valve | **垂直切片**：4-DOF 臂关阀 → 浓度降到阈值 → 撤到安全位，四条连续保持 2 s 判成；HUD 四数 +「差哪一条」人话理由 + 时间轴可拖动回放（一阶简化模型，非 CFD） | [▶](https://oriera-engine.github.io/engine/examples/18-hazard-valve/index.html) |

## 架构

```mermaid
graph TB
    subgraph L11["L11 应用层"]
        UGC[UGC 创作生态 / 同源编辑器]
    end
    subgraph L10["L10 交互层"]
        XR[多模态感知: 手/眼/语音/体/BCI预留]
    end
    subgraph L9["L9 Agent"]
        AGT[认知闭环 / MCP 工具 / AI 导演]
    end
    subgraph L8["L8 生成式 AI"]
        GEN[文生3D / 空间约束 / 校验修复]
    end
    subgraph L7["L7 推理运行时"]
        INFER[端云协同 / 模型生命周期 / Trace]
    end
    subgraph L6["L6 子系统"]
        SUB[物理 / 动画 / 空间音频 / 网络同步]
    end
    subgraph L5["L5 渲染内核"]
        REND[Render Graph / 混合几何: 网格+3DGS+NeRF]
    end
    subgraph L4["L4 资产管线"]
        ASSET[ResourceHandle / 六段式 AI 生成]
    end
    subgraph L3["L3 对象模型"]
        ECS[ECS / WorldObject / Scene / Signal 总线]
    end
    subgraph L2["L2 核心系统"]
        CORE[调度器 / 分层内存 / 确定性回放]
    end
    subgraph L1["L1 平台抽象"]
        PAL[OriGFX / 输入 / 存储 / 网络 / OpenXR]
    end

    UGC --> XR --> AGT --> GEN --> INFER --> SUB --> REND --> ASSET --> ECS --> CORE --> PAL
    XCT[横切: 观测 · 安全 · 计量 · 调试] -.-> L11 & L10 & L9 & L8 & L7 & L6 & L5 & L4 & L3 & L2 & L1
```

层 ↔ crate 对照、依赖规则与一帧数据流见 **[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)**；
每层的机器可读清单（provides/requires/budgets/degrade）在 `manifests/`。

## 五端接入

| 端 | 目录 | 状态 |
|---|---|---|
| PC (Win/macOS/Linux) | `platforms/pc/` | ✅ 骨架 |
| Mobile (iOS/Android) | `platforms/mobile/` | 📋 规划 |
| Web (Wasm + WebGPU) | `platforms/web/` | ✅ demo 已跑 |
| AR 眼镜 (visionOS / 骁龙 / WebXR) | `platforms/ar_glasses/` | 📋 重点适配 |
| 脑机接口（预留） | `platforms/bci_reserved/` | 🔒 仅预留 bit 位与 proto，v1 不实现 |

上层代码只读 `Capabilities` 位图，不写 `#[cfg(target_os)]`——加新端只改一个文件。

## 技术栈

| 层 | 首选技术 |
|---|---|
| 引擎主语言 | Rust（L1–L7、L9 实时层） |
| Web 分发 | Wasm + WebGPU（wgpu 统一后端） |
| 对象模型 | ECS（SoA 布局，TypedArray 参考实现已跑） |
| 渲染 | wgpu / WebGPU；高斯泼溅 CPU 参考内核 `oriera-splat`（实验性：标准 3DGS PLY → EWA 泼溅，逐字节可复现），GPU 路径与 3DGS 神经渲染在路线图 |
| 物理 | rapier2d / rapier3d（纯 Rust，`rigid`/`rigid3d` feature；Jolt 评估后不做），Web 参考实现已跑 |
| Agent | LangGraph + MCP 协议（v1 规则解析，未来接 LLM） |
| 契约 | Protobuf + JSON Schema 2020-12 |
| 构建 | Cargo workspace（JS 侧编辑器/SDK 落地时再引入 pnpm） |

## 快速开始

### 在线 demo（零安装）

直接打开 **https://oriera-engine.github.io/engine/**

### 免 Rust 工具链：预编译采集 CLI（oriera-collect）

下载 [Releases](https://github.com/OriEra-engine/engine/releases/latest) 里对应平台的 `oriera-collect-<版本>-<平台>.tar.gz`（macOS arm64 / Linux x86_64 / Windows x86_64，由 `.github/workflows/release.yml` 的 `build-collect` 腿构建；最新 tag 是否已带该包以 Releases 页为准）。解包后只需本机 python3（标准库，无 pip 依赖）：

```bash
./oriera-collect --task pick_place --episodes 2 --out out/run1      # 1) 确定性采集（每集带逐位指纹）
python3 episode_bundle.py --run out/run1 --out out/dist              # 2) 打包分发包（零依赖）
python3 verify_episode_bundle.py --bundle out/dist/*.tar.gz --manifest out/dist/*.bundle.json   # 3) 第三方独立校验
```

### 本地跑 Web demo

```bash
git clone https://github.com/OriEra-engine/engine.git
cd engine
npx serve .
# 浏览器打开 http://localhost:3000
```

### Rust 引擎（使用当前 Rust stable，与 CI 保持一致）

```bash
cargo run -p oriera-pc        # PC 端无窗口运行闭环（终端报告）
cargo test --workspace         # 跑全部单元测试
cargo clippy --workspace -- -D warnings
```

### 库用户（crates.io 接入，5 分钟）

```bash
cargo add oriera-agent          # L9 认知：NPC 记忆/对话/导演（自动带入 L1-L8）
cargo run -p oriera-infer --example provider_smoke   # 验活：13 家供应商预设离线自检
ORIERA_SMOKE_PROVIDER=zhipu cargo run -p oriera-infer --example provider_smoke  # 真 API 行（免费 glm-4-flash）
```

最小对话三行：见 [docs/EXAMPLES.md](docs/EXAMPLES.md)「代码片段」节。全部开源底座与许可证对照见 [docs/OPEN-MODEL-MATRIX.md](docs/OPEN-MODEL-MATRIX.md)。

## 贡献与社区

我们欢迎任何形式的贡献——修 bug、写文档、加 demo、提 RFC。

### 🖥️ 不想装工具链？用官方辅助工具 OriEra Studio

[OriEra Studio](https://github.com/OriEra-engine/studio)（Windows 桌面端）把引擎打包成双击即用的形态：内置全部示例离线运行、按硬件推荐并植入模型、五步生成自己的 AI 原生游戏原型——无需科学上网、无需 GitHub、无需命令行。遇到问题可以直接从 Studio 桌面端把反馈（自动附环境信息）提交到本仓库 issues。[下载最新版](https://github.com/OriEra-engine/studio/releases/latest)（注意：含「具身仿真台 /sim 工作台」的版本以发布页说明为准；旧版没有侧栏这一项）。

### 🎃 Hacktoberfest 2026 已收官

活动期（10 月 31 日截止）已结束，感谢本季所有贡献者。任务池照常开放——每个 `good first issue` 都写了涉及文件与验收标准，15 分钟指南带你走完全流程：

👉 [挑选你的下一个 issue](https://github.com/OriEra-engine/engine/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) · [15 分钟提交你的第一个 PR](docs/FIRST_PR.md)

**第一次来？** [15 分钟提交你的第一个 PR](docs/FIRST_PR.md) →
挑一个 [good first issue](https://github.com/OriEra-engine/engine/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22)
（每个任务都写了涉及文件和验收标准）。

| 想做什么 | 入口 |
|---|---|
| 理解架构 | [ARCHITECTURE.md](docs/ARCHITECTURE.md)（含 §6 具身智能仿真层） |
| 理解八赛道垂直版 | [VERTICALS.md](docs/VERTICALS.md) |
| 参与开源全景（不写代码也行） | [OPEN_SOURCE_GUIDE.md](docs/OPEN_SOURCE_GUIDE.md) |
| 书 ↔ 仓库对照 | [BOOK_MAP.md](docs/BOOK_MAP.md) |
| 提问 / 聊天 | [Discussions](https://github.com/OriEra-engine/engine/discussions)（中英文都行） |
| 改架构 / 动契约 | 先在 [Ideas 区](https://github.com/OriEra-engine/engine/discussions/categories/ideas) 开 RFC，7 天评论期 |
| 加一个 demo | 复制 [examples/_template/](examples/_template/)，10 分钟出活 |
| 具身台贡献（新预设 = 纯 JSON / 新任务 / 文档走查） | [CONTRIBUTING.md「具身仿真台贡献入口」](CONTRIBUTING.md) |
| 交付一份数据集（打包 / 第三方校验 / 验收阈值） | [EPISODE-DELIVERY.md](docs/EPISODE-DELIVERY.md) |
| 让智能体读懂场景（语义节点 / 关系 / 可供性 / 快照摘要） | [SEMANTIC-SCENE.md](docs/SEMANTIC-SCENE.md) |
| 看一帧到底多少毫秒（帧预算探针 / 实测数字 / 90fps 口径） | [PERF.md](docs/PERF.md) |
| 审计一次 AI 世界（回放包 / 独立验证器 / 证明边界） | [AUDITABILITY.md](docs/AUDITABILITY.md) |
| 查一条场景的因果账本（帧→状态→机制→seed / WSG / PCC 三道门 / 反事实翻转） | [CAUSAL-LEDGER.md](docs/CAUSAL-LEDGER.md) |
| 报安全问题 | [SECURITY.md](SECURITY.md)（不要开公开 issue） |

- [贡献指南](CONTRIBUTING.md) · [治理模式](GOVERNANCE.md) · [路线图](ROADMAP.md) · [行为准则](CODE_OF_CONDUCT.md)

### 鸣谢

- [AtomGit](https://atomgit.com/OriEra-engine/engine)：在国内托管 OriEra 世界引擎，帮助中国大陆用户更快访问项目与下载 Release。

## 许可与数据归属

- **引擎**：[Apache License 2.0](LICENSE)（全文见仓库根 `LICENSE`）——含专利授权条款，云厂商友好。
- **你的数据 100% 归你**：你导入的 URDF、采集的数据集、训练出的模型与评测产物都归你所有，引擎及其作者不主张任何权利（你导入的第三方 URDF 仍按其原许可证使用）。
- **第三方资产仅 CC0**：具身仿真台内置的第三方美术资产（HDRI 环境光、PBR 贴图）全部是 CC0 公有领域素材，来源逐项登记在 [ASSETS-NOTICE.md](examples/15-embodied-sim/vendor/assets/ASSETS-NOTICE.md)；随附的第三方代码库（three.js 为 MIT、rapier 为 Apache-2.0）见 [THIRD-PARTY-NOTICES.md](examples/15-embodied-sim/vendor/THIRD-PARTY-NOTICES.md)。

---

<p align="center">
  <sub>如果 OriEra 让你看到 AGI 时代基础设施的另一种可能，<br/>
  请给这个仓库一个 ⭐ Star —— 你的关注决定这条开源路线能走多远。</sub><br/><br/>
  <a href="https://github.com/OriEra-engine/engine/stargazers"><img src="https://img.shields.io/badge/给个 Star-⭐-ffc861?style=for-the-badge" alt="Star OriEra" /></a>
</p>


平台支持与验证边界 / Platform support: [docs/PLATFORM-SUPPORT.md](docs/PLATFORM-SUPPORT.md).