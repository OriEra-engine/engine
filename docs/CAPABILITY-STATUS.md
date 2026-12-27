# 能力现状三态表（CAPABILITY-STATUS）

> 口径：**✅ 实装**（`crates/` 有代码且 CI 腿 / 证据可指）· **📋 规划**（文档 / 路线图有，代码未落地）· **🔒 预留**（只留接口、位或目录，不实现）。
> 对外说能力前先查这张表：**📋 / 🔒 不得当作"已有能力"讲**。
> 基线：`main` 64d11938 + P2-⑨ + P0-2 外部 PPO 基线 + P2-⑩ PD 参数辨识 + P2-⑪ 跨平台对照 + P2-⑫ 接触轴激励 + P2-⑬ 接触轴跨平台对照 + P2-⑭ 接触轴确定性采集 · v0.13.0 · 更新 2026-12-27 · 守卫 `scripts/check_numbers.py`（§6 / §8 / §9 / §10 / §11 / §12 / §13 / §14）。

## 1. 具身训练场（旗舰）

| 能力 | 状态 | 实装证据 | 对外口径 |
|---|---|---|---|
| 4-DOF 桌面抓放 `pick_place@v1`（TableTopEnv） | ✅ 实装 | `crates/oriera-embodied` · `examples/15-embodied-sim` · 金标 `contracts/golden/embodied_fingerprints.v2.json` | 12 集 release **11/12（91.7%）**——必须写全：`course@v1 · 12 集（1000, 66538..66548）· release · 脚本 DLS-IK 基线` |
| 同一份物理四入口（浏览器 wasm / CLI / Studio / Python） | ✅ 实装 | `crates/oriera-wasm` · `scripts/wasm_sync.py` · `docs/GOLDEN-RECONCILIATION.md` | 浏览器 wasm 与原生**只承诺统计一致**：10/12 vs 11/12，翻面 seed 66546 已在 `evidence/known-flips.json` 登记（1 ulp 级，上限 1 集），**不承诺逐位相同** |
| 确定性采集 + 逐位指纹回执 | ✅ 实装 | `embodied_sim_collect` · `docs/SUCCESS-OBSERVABILITY.md` | 同平台（同构建）逐位可复现（双跑一致已验）；跨平台只承诺统计一致 |
| LeRobotDataset v2.1 / v3.0 导出 | ✅ 实装 | `crates/oriera-embodied/src/lerobot` · `scripts/jsonl_to_lerobot_v21.py` | 导出链已跑通；**纯 Python 校验需 pyarrow**，干净环境见 `docs/EPISODE-DELIVERY.md` |
| Gymnasium 桥（SB3 / lerobot-train） | ✅ 实装 | `scripts/oriera_gym.py` · `crates/oriera-agent`（PyO3 `oriera_sim`） | 可用；`oriera-sim` **尚未发布 PyPI**，只能源码装 |
| 危化垂直切片：加氯间泄漏处置（场景 1–3） | ✅ 实装（垂直切片） | `examples/18-hazard-valve`（`data/scene2` `scene3`）· 场景 3 可交付包：`docs/CHLORINE-ROOM-PARAMS.md` / `CHLORINE-ROOM-TRAINING.md` / `results/chlorine-room/`（`scripts/chlorine_ledger.py`、`chlorine_deliverable.py`） | 一阶简化模型（四判据连续保持 2 s），**非 CFD**；场景 1–3 已上线，含结果时间轴回放；场景 3 含参数溯源表、培训考核指标、可复核账本 + 双证书、离线四结局回放单文件 |
| 溯元架构切片（因果账本 / WSG / PCC 三道门 / 反事实 / NCL 一级对照） | ✅ 实装（垂直切片） | `crates/oriera-embodied/src/causal_ledger.rs` · `examples/chlorine_causal_ledger.rs` · `scripts/chlorine_causal_ledger.py` · `results/causal-ledger/chlorine-room/` · `docs/CAUSAL-LEDGER.md` | 只落在加氯间 `chlorine-room@1` 一条纵线：`oriera.causal-ledger/1` 逐帧链 + 事件链、`oriera.wsg/1` 每帧派生快照、PCC 三道门全 PASS、反事实 `do(a_abort)`/`do(a_proceed)` 12+12/12 翻转；NCL 只做 N0/N2/N3（N1/N4 未做），四指标只操作化 PVR 与模拟步数 |
| 训练脚本（BC / 残差 / PPO / 探针） | ✅ 实装 | `scripts/train_tiny_models.py`（`--normalize-io` / `--cosine` / `--time-feat` / `--export-onnx`）· `train_residual_probe.py` · `train_ppo.py` | 离线训练可跑；P2-⑨ 已打通 `pick_place` 的训练→ONNX→12 seed 闭环闸门（见下一行） |
| 训练→ONNX→成功率闸门 回灌闭环（P2-⑨） | ✅ 实装（单任务首版） | `scripts/train_gate.py` · `scripts/eval_onnx_gym.py` · `crates/oriera-infer/src/onnx.rs` · `crates/oriera-agent/examples/embodied_sim_onnx_policy.rs` · `results/training-gate/pick_place_bc_v1/` | `pick_place@v1` · `course@v1` · 12 集（1000, 66538..66548）· 金标 spec `c90869dc` · release `oriera-infer::OnnxPolicy`（ONNX Runtime 1.24.1）· **BC-ONNX 22→5（obs21 + step/700）11/12（91.7%）**，与 dls-ik 11/12 持平；holdout MSE 0.002885；Rust 双跑逐位一致；Python Gym 桥 12 seed 一致；Linux x86_64 CI 复跑 12/12（3,551 transitions；与 macOS 落库 11/12 差 1 集，12 集轨迹字段有跨平台浮点差异，逐位一致限同平台）；仅该任务/spec，需评测侧维护步数计数器 |
| 预编译采集 CLI（三平台免 Rust 工具链分发） | 📋 规划 | `.github/workflows/release.yml` 的 `build-collect` 腿（macOS 本机已验收 collect→verify 16/16） | 三平台产物待 CI 首发（v* tag 或 workflow_dispatch 预演） |
| 外部策略榜（第三方基线） | ✅ 实装（首条：SB3 PPO 2.9.2） | `results/reference/c90869dc/ppo_course_v1.json` · `ppo_course_v1_model.zip` · `scripts/ppo_reference.py` · `baselines/pick_place/ppo-sb3.yaml` | `pick_place@v1` · `course@v1` · 12 集（1000, 66538..66548）· 金标 spec `c90869dc` · **SB3 PPO 0/12（0%，Wilson [0.0%, 24.2%]）**——外部负基线（vanilla PPO 抓取奖励鸿沟），双跑逐集一致；ACT 仍占位（`baselines/pick_place/act-lerobot.yaml`） |
| PD 参数辨识（第五道检查，report-only） | ✅ 实装（离线脚本 + 在线累计 + 采集口 + 跨平台对照 + 接触轴激励 + 接触轴跨平台对照 + 接触轴确定性采集） | `scripts/identify_pd.py` · `scripts/identify_contact_pd.py` · `scripts/identify_contact_pd_det.py` · `scripts/compare_pd_platforms.py` · `scripts/compare_contact_platforms.py` · `scripts/compare_contact_determinism.py` · `evidence/pd-identify.json`（schema v2，macOS arm64）· `evidence/pd-identify-linux.json`（Linux x86_64 CI）· `evidence/pd-platform-compare.json` · `evidence/contact-identify.json`（schema `oriera.contact_pd_identify/1`，Linux x86_64，main+holdout）· `evidence/contact-identify-mac.json`（Darwin arm64）· `evidence/contact-platform-compare.json` · `evidence/contact-identify-det-vm.json` / `evidence/contact-identify-det-ci.json`（schema `oriera.contact_pd_identify_det/1`，确定性采集 VM/CI）· `evidence/contact-det-host-compare.json`（`contact_pd_host_determinism@v1` 10/10）· `validity.rs` `PdStats` · `embodied_sim_collect --pd-identify` → `pd_report.json` · `embodied_contact_collect_det` | 开环正弦（period 12 / amp 0.15）j0 `a=kp/I` 在 mass±10% 比值 **1.064 / 0.943**、dt±5% **1.017 / 0.983**（R² ≥ 0.9999）；mass200 为 0.602；dens200/fricn030 自由空间与标称逐位相同；**跨平台对照：同源 + 同 spec，Linux/macOS 均 8/8 pass，j0 a 最大差 2.2e-05%、比值差 1.3e-05pp，dt±5% 分离度 ≈7.7×10⁴× 噪声底（`pd_platform_parity@v1` 6/6 pass）**；**接触轴专用开环接触激励（P2-⑫，独立采集器 `embodied_contact_collect`，period 12 / amp 0.12 / tick≥335 holding）：j0 比值 dens200 0.866/0.812、fricn030 1.077/1.061、fricp030 0.912/0.928（main/holdout，R² ≥0.928，排序两带均成立，12/12 pass），仍 report-only、不设硬闸、不进 success**；**接触轴跨平台对照（P2-⑬，Linux x86_64 vs macOS arm64）：两平台两带各自 12/12 pass、排序一致，8 档 j0 a 最大相对差 3.524%、j0 比值最大差 1.798pp（`contact_pd_platform_parity@v1` 9/9 pass），两平台两带判据均未被翻转；2.5pp 预算相对最紧边界余量 1.86pp 偏紧；**同 arch 复测（CI Linux 975b834 vs 落库 Linux e7fa99c6）：4.698% / 2.790pp（ratio 超 2.5pp 预算，预期 FAIL）→ 判据只对预注册 pair 成立，不可外推跨主机稳定，P2-14 先做确定性/扩集**；**接触轴确定性采集器（P2-⑭，独立 `embodied_contact_collect_det` + `rigid3d-det` → rapier3d/parry3d enhanced-determinism + 可执行文件同名 C 符号覆盖 glibc 数学函数，协议与 P2-⑫ 相同）：VM（`df7da19`）vs CI（`7168d24`）两主机两带各自 12/12 pass、排序一致，8 档原始 demo JSONL 字节级 manifest **8/8 相等**，j0 a 最大相对差 0.000000%、比值差 0.000000pp（`contact_pd_host_determinism@v1` **10/10 pass**）；新基线 main/holdout 比值 dens200 0.8786/0.8159、fricn030 1.0827/1.0871、fricp030 0.9273/0.9517（fricp030 距 0.96 余量 main 3.27pp / holdout 0.83pp）；确定性只承诺该 det collector/构建配置，旧 glibc 采集器仍不承诺跨主机逐位一致**；仍 report-only、不设硬闸、不进 success** |

## 2. 渲染 / 物理 / 生成

| 能力 | 状态 | 实装证据 | 对外口径 |
|---|---|---|---|
| Rapier2D/3D 刚体物理（`rigid` / `rigid3d`） | ✅ 实装 | `crates/oriera-subsys` · `oriera-embodied` | 多体关节臂 + 接触，可用 |
| WebGPU 渲染（wgpu，render-wgpu） | ✅ 实装（骨架 + GPU 闭环） | `crates/oriera-render` | 可用，非全功能渲染器 |
| 3DGS 高斯泼溅（实验性） | ✅ 实装（实验性） | `crates/oriera-splat` · demo 16 · `scripts/3dgs_pipeline.py` | CPU 参考内核（EWA 泼溅）+ `splat-wgpu` GPU 路径（CI 有 check 腿）；3DGS 神经渲染 📋 |
| 生成式 AI：文生图 / 文生 3D 表达链路 | ✅ 实装（表达链路） | `crates/oriera-genai` · demo 13 · `oriera-genai hotswap` | 表达链路已通；文生视频 📋 |
| 软体 / 流体 / 四足 / 布娃娃 | 📋 规划 | 无对应 crate | 不可当作已有 |
| 3DGS 神经渲染 / NeRF | 📋 规划 | 无对应 crate | 不可当作已有 |

## 3. Agent / 推理 / 数据

| 能力 | 状态 | 实装证据 | 对外口径 |
|---|---|---|---|
| Agent 层 v1（规则解析 + 工具调用） | ✅ 实装 | `crates/oriera-agent` | v1 规则解析可用 |
| LLM 接入 / MCP 实现 / LangGraph | 📋 规划 | `crates/oriera-infer` providers 注册、健康检查 | **MCP / LangGraph 只有接口与 provider 注册，无实现** |
| 推理运行时（provider 注册 / 健康检查 / 计量） | ✅ 实装 | `crates/oriera-infer` | 路由骨架可用 |
| ONNX Runtime 真执行器（`onnx` feature） | ✅ 实装（单输入单输出 f32 策略首版） | `crates/oriera-infer/src/onnx.rs` · `crates/oriera-infer/tests/fixtures/tiny_linear_2_1.onnx` · `results/training-gate/pick_place_bc_v1/` | `ort` 2.0.0-rc.15 `load-dynamic` + api-24；默认 feature 不引入依赖；需 `ORT_DYLIB_PATH`（CI/实测钉 ONNX Runtime 1.24.1）；已在 `pick_place` BC 22→5 真执行闭环（11/12，`course@v1` 12 集） |
| 数据管线（npz / 图表 / 聚合 / verify_run） | ✅ 实装 | `scripts/jsonl_to_lerobot_v21.py` · `oriera_results.py` · `plot_results.py` · `verify_run.py` | 可用 |
| MuJoCo 对照（`--mjcf` 实验） | ✅ 实装（仅 `top_ring` 四连杆） | `scripts/mjcf_crosscheck.py` · `docs/POSITIONING.md` | 仅 4 连杆单关节对照；**其余关节未覆盖**，带 `--mjcf` 的面板不承诺比 Rapier 准 |

## 4. 平台 / 端

| 能力 | 状态 | 实装证据 | 对外口径 |
|---|---|---|---|
| Web（Wasm + WebGPU） | ✅ 实装 | `platforms/web` · 18 个在线 demo | demo 已跑 |
| PC 桌面壳（Win/macOS/Linux） | ✅ 实装（骨架） | `platforms/pc` · Studio 独立仓（仅 Windows 安装包） | 骨架；Studio 工作台见 `OriEra-engine/studio` |
| Mobile（iOS/Android） | 📋 规划 | 无目录（README 五端表列为规划） | 不可当作已有 |
| AR 眼镜（visionOS / 骁龙 / WebXR） | 📋 规划 | 无目录（README 五端表列为规划） | 不可当作已有 |
| 脑机接口 | 🔒 预留 | `platforms/bci_reserved`（仅 bit 位与 proto） | v1 不实现 |

## 5. 八条赛道（详见 `docs/VERTICALS.md`）

| 赛道 | 状态 | 载体 / 证据 |
|---|---|---|
| Sim for Embodied | ✅ 实装 | demo 15（具身仿真台）+ demo 18（危化切片）+ CLI 采集 |
| Studio for Games | ✅ 实装（demo 级） | demo 10 / 11 / 12 |
| Forge for AIGC | ✅ 实装（demo 级） | demo 13 + `oriera-genai hotswap` |
| Twin for Industry / Tutor for Edu / Companion for Social / Previz for Film / Lab for Science | 📋 规划 | 仅有赛道定义与内核映射，无载体 |

## 6. 守卫与更新规则

- `scripts/check_numbers.py` §6 校验本文件存在、每条能力行都带三态标记（✅ / 📋 / 🔒），且 README 首屏链接到本表；§8 校验 PPO 参考归档，§9 校验 PD 证据（macOS），§10 校验 PD 跨平台对照（Linux vs macOS 同源、6/6 pass、预注册阈值、dt±5% 分离度 ≥1000× 跨平台噪声），§11 校验接触轴专用协议证据（12/12、阈值、main+holdout、与 P2-⑩ 同源），§12 校验接触轴跨平台对照（macOS 证据 12/12、`contact_pd_platform_parity@v1` 9/9 pass、阈值 5% / 2.5pp、同源与协议一致），§13 校验同架构跨主机复测（CI Linux 975b834 vs 落库 Linux e7fa99c6：4.698% / 2.790pp，ratio 超 2.5pp 预算，预期 FAIL，记录不可外推跨主机稳定），§14 校验 P2-⑭ 接触轴确定性采集证据（VM `df7da19` / CI `7168d24` 双 12/12 pass、同源与协议一致、8/8 episode manifest 逐字节相等、对照 `contact_pd_host_determinism@v1` 10/10 pass、j0 差 0.000% / 0.000pp、fricp030 紧边界守卫生效）。
- 新增能力：先在 `crates/` 落地（或明确标注 📋 / 🔒）→ 再改表；**README / 路演 / BP 中出现、而本表为 📋 / 🔒 的能力名词不得当已实现讲**。
- 报成功率 MUST 带口径：`协议@版本 · 集（seed 列表）· profile · 策略`；例：`course@v1 · 12 集 · release · 脚本 DLS-IK 基线 = 11/12（91.7%）`。浏览器 wasm 口径为 10/12（83.3%），不得与 91.7% 混用。