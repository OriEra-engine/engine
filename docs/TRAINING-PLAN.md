# 本机训练清单（TRAINING-PLAN）— M1 16GB / 无 CUDA

> 目标：让 Rust 引擎跑"虚拟真实场景"，首要指标是 **连续性 / 物理一致性 / 可解释性 / 可回溯性**。
> 本文回答一个问题：**在这台机器上，到底该训哪些小模型、能训到什么程度。**
> 全部数字为本机实测（torch 2.15.0 / CPU 或 MPS，数据来自 `embodied_sim_collect` 的 12 集 · 4196 transitions），
> 复跑命令见文末。先说结论，再逐项展开。

> **P2-⑨ 已落地（2026-12-27）**：M0-a 首版闭环闸门实装并落库
> `results/training-gate/pick_place_bc_v1/`（`CERTIFICATES.md` + `gate_report.json` + `bc.onnx` +
> Rust/Python 两份 12 seed 报告）。实测口径：**`course@v1` · 12 集（1000, 66538..66548）·
> 金标 spec `c90869dcf6a04875` · release `oriera-infer::OnnxPolicy`（ONNX Runtime 1.24.1）·
> BC-ONNX 22→5 = 11/12（91.7%）**，与金标 dls-ik 基线 11/12 持平；holdout MSE 0.002885；
> Rust 双跑逐位一致；torch↔ORT max_abs 5.96e-7；Python Gym 桥逐 seed 一致。
> 现行训练契约：**obs21 + 第 22 维 `step / 700`（步数相位特征）→ act5**；`--time-feat` 不传时
> 仍是 21→5。一键复跑 `python scripts/train_gate.py --run out/bc500`，CI 常驻 `--verify`。
> 跨平台复核：GitHub Actions Linux x86_64 复跑为 12/12（3,551 transitions；与 macOS arm64 落库 11/12、
> 3,978 transitions 成功率差 1 集，12 集 steps / reward / 指纹均有跨平台浮点差异）；同平台双跑逐位一致，
> 跨平台只承诺统计口径（成功率差 ≤ 1 集，仍须过 ≥ 8/12 闸门）。

---

## 0. 结论先行

| 判断 | 依据（实测） |
|---|---|
| **能训、且该先训**：一万到百万参数级的 MLP / 1D-CNN，CPU 就够 | BC 72.7k 参数 200 epoch = **2.9s（CPU）**、5.2s（MPS）；残差模型 78.1k = 1.6s（CPU） |
| **MPS 在 60 万参数以下是负收益** | 72.7k：CPU 14.7 ms/epoch vs MPS 26.2；539k：43.2 vs 44.5（打平）；2.13M：137.0 vs 104.8（MPS 快 24%） |
| **ACT（lerobot 默认策略）技术上能跑、工程上不划算** | 实测 **51.61M 参数**，batch 4 / 240×320 图像：CPU 426 ms/步，MPS 179 ms/步（22.3 samples/s）。12 集 × 100 epoch ≈ **5.3 小时**；5 万帧 × 100 epoch ≈ **63 小时** |
| **不该在本机碰**：Diffusion Policy / VLA / 3DGS 重建 / LLM 微调 | 参数 1B 量级或需要 CUDA；与"连续性/可解释"四指标也不是同一层要解决的问题 |
| **数据不是瓶颈，算力才是** | 采集吞吐实测 **10,755 steps/s**（12 集 0.4s）；扩到 1000 集是分钟级的事 |

一句话：**这台机器适合训"能解释世界的模型"（残差、相位、策略），不适合训"能画世界的模型"。**

**D1–D3 已完成一轮实测（§7）**，结论有两条是负面的，必须写在最前面：

- **D1 成立**：残差探针 22,677 参数、CPU 59.1 s 训完、接进 `validity.rs` 且 report-only，产物带六元组、一条命令复现。
- **D3 不成立**：**一阶残差探针在原理上测不出参数扰动**（三轴 × 13 档，真实信号 0.006–0.044 ≤ 模型噪声 0.033–0.056，SNR ≤ 1）。它**不进 CI 当门禁**，只保留为"域漂移指示器"。
- **替代仪器已实装**（§7.4，P2-⑩）：把观测量从"单步残差"换成 **PD 参数辨识**，零训练成本；j0 的 `a=kp/I` 在 mass ×0.90/×1.10/×2.00 上比值 1.064 / 0.943 / 0.602，dt ×0.95/×1.05 上 1.017 / 0.983（R² ≥ 0.9999），离线脚本 + `validity.rs` 第五道 report-only 检查均已落地；接触轴旧闭环探索仅作负结果，P2-⑫ 用独立采集器 `embodied_contact_collect` 的专用开环接触激励协议跑通 j0 三档分离（main+holdout 12/12 pass，report-only，见 §7.5）；P2-⑬ 在 macOS arm64 与 Linux x86_64 两平台完成接触轴对照（9/9 pass，见 §7.6）。；P2-⑭ 用固定 libm 的确定性接触采集器在 Linux x86_64 两主机间做到 8/8 原始 JSONL 字节级一致（10/10 pass，见 §7.8）。

---

## 1. 引擎侧的形状与接口（训练的第一性约束）

| 项 | 值 | 出处 |
|---|---|---|
| 观测 `observation.state` | **21 维**：q(4) qd(4) gripper ee_xyz(3) obj_rel(3) goal_rel(3) holding obj_height dist_ee_obj | `crates/oriera-embodied/src/embodied_env.rs:93-115` |
| 动作 `action` | **5 维**：`tgt_j0..tgt_j3` + gripper（目标角，位置控制） | `crates/oriera-embodied/src/embodied_env.rs:118-124` |
| 控制频率 | dt = 0.0167 s（60 Hz），单集 ≤ 700 步 | `spec` / `eval_report.dt` |
| 任务谓词 | `d_obj_goal < goal_xz_tol(0.09)` 且 `0.5 < obj_height < 0.62` | `crates/oriera-embodied/src/embodied_env/tasks.rs:435-439` |
| 失败相位（规则版） | `failure_phase@v1`，规则分类一集属于哪个失败相位 | `crates/oriera-embodied/src/eval.rs:430-436, 579, 628` |
| 几何有效性门 | 互穿/支撑/可达三道门 | `crates/oriera-embodied/src/embodied_env/validity.rs` |
| 推理后端 | `oriera-infer` 的 `onnx` feature = **ONNX Runtime 真执行器** `OnnxPolicy`（ort 2.0.0-rc.15 `load-dynamic`，ORT 1.24.1 验证；默认关闭，wasm 零变化） | `crates/oriera-infer/src/onnx.rs` · `crates/oriera-agent/examples/embodied_sim_onnx_policy.rs` |

> 注意：**obs 里已经含 `goal_rel_*`**，所以"目标条件策略"不需要新网络——同一个 MLP 换更宽的随机化采集就成立。这是省掉一整个模型的便宜事。

---

## 2. 训练清单（按"先跑通最小闭环 → 补齐 → 可选"）

### M0-a · 行为克隆策略（BC-MLP）｜最小闭环，必做

| 项 | 内容 |
|---|---|
| **干什么** | 用采集数据学 `21 → 5` 的映射，替换 `dls-ik` 脚本基线，把"采集→训练→回灌评测"这条链在自己机器上走通 |
| **补哪个缺口** | 学习型策略位：P2-⑨ BC-ONNX 已落 `results/training-gate/pick_place_bc_v1/`（同尺 11/12，见 §4）；P0-2 外部策略首条 SB3 PPO 已入 `results/reference/c90869dc/ppo_course_v1.json`（同尺 0/12，外部负基线）；`act-lerobot.yaml` 仍占位（待 GPU / 钉 lerobot 版本后补） |
| **规模** | 72,709 参数（2×256 SiLU → 5）；可扩到 539k（3×512） |
| **张量** | 入 `(B, 21)`，出 `(B, 5)`；P2-⑨ 首版实装加一维步数相位 `(B, 22)`（21 维 obs + `step/700`），出 `(B, 5)`；若要时序上下文改 `(B, 21×K)`（K=2~4 帧） |
| **数据从哪来** | `cargo run -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- --task pick_place --episodes 200 --out out/bc` —— **现有脚本直接产**，无需转换（`scripts/train_tiny_models.py` 直接读 jsonl） |
| **M1 能不能真跑** | 能，实测：200 epoch（12 集 3776 训练样本）**CPU 2.9s / MPS 5.2s**；holdout MSE **0.00415**；扩到 200 集（约 7 万样本）约 **50s CPU / 90s MPS** |
| **验收** | ① 留出集 action MSE < 0.01（当前 0.0041；**P2-⑨ 实测 0.002885**）；② 闭环成功率：用 `scripts/oriera_gym.py` 的 Gymnasium 桥按固定 12 seed 注入策略动作，成功率 ≥ dls-ik 的 11/12 的 70%（首版目标 ≥ 8/12；**P2-⑨ 实测 11/12（91.7%）**）；③ 与 `scripts/verify_episode_success.py` 的独立判定一致（P2-⑨ 另加 Rust↔Python 逐 seed 一致） |
| **可回溯对齐** | 权重 `sha256:16`（脚本已输出）+ `engine_commit` + `spec_hash` + 训练集 `core_digest`（`scripts/episode_bundle.py`）+ `seed` + torch 版本 + device —— 六元组写进 `weights.manifest.json`，缺一项不算交付 |

### M0-b · 前向动力学残差模型（Residual-MLP）｜最小闭环第二件，必做

| 项 | 内容 |
|---|---|
| **干什么** | 学 `(obs_t, action_t) → Δobs`，把"预测残差"变成**连续性/物理一致性的在线度量**；残差按 obs 维度分解后，就是"世界从哪一维开始不物理"的可解释证据 |
| **补哪个缺口** | 引擎只有**几何**有效性门（`embodied_env/validity.rs` 的互穿/支撑/可达），没有**动力学**一致性探针；`run_ledger` 能回放、但不判"这一步像不像真的" |
| **规模** | 78,101 参数（26→2×256→21） |
| **张量** | 入 `(B, 26)` = obs21 ⊕ action5；出 `(B, 21)` = Δobs |
| **数据从哪来** | 同一批采集，逐帧 `(s, a, s')` 天然存在，零额外成本 |
| **M1 能不能真跑** | 能，实测：100 epoch **CPU 1.6s / MPS 2.1s**，holdout MSE **0.0024**（≈ 每维残差 RMS 0.049，与动作量级一致） |
| **验收** | ① holdout 残差 RMS < 0.06；② **跨后端探针**：用原生 CLI 数据训、在浏览器 wasm 数据上测，残差分布不显著右移（这是"同一份物理"的统计证据）；③ 把残差序列与 `run_ledger` 的逐帧 `state_hash` 对齐落盘，超阈值即点名 tick |
| **可回溯对齐** | 残差曲线作为 run 的附属产物（每集一份 `residual.jsonl`，首行写权重哈希与数据集摘要），进 `episode_bundle` 一起打包 |

### M1-a · 失败相位分类器（Phase-1DCNN）｜补齐"可解释性"，第二位

| 项 | 内容 |
|---|---|
| **干什么** | 输入一集 21×T 序列，输出失败相位（approach / grasp / lift / transport / place / ok），把规则版 `failure_phase@v1` 变成**可学习、可对比、可回归测试**的判据 |
| **补哪个缺口** | 现有规则分类在 `eval.rs:430-436`（`FAILURE_PHASE_SCHEME_V1`），规则一改 scheme 就得升版；学习版可给出"哪一相位最不确定"的置信度，这是规则给不出的 |
| **规模** | ~0.1M（1D-CNN 3 层，或 GRU-64） |
| **张量** | 入 `(B, T=700, 21)`（padding+mask），出 `(B, 6)` |
| **数据从哪来** | 标签可直接用现有规则器产：`embodied_sim_baseline --failure-phases` / 采集侧 `--failure-phases`（`eval.rs:579`），**不需要人工标注** |
| **M1 能不能真跑** | 能。同量级模型实测 20~45 ms/epoch；700 步序列的 1D-CNN 约为 MLP 的 3~5 倍，即 **~0.1s/epoch**，100 epoch ≈ 10s |
| **验收** | 与规则版 `failure_phase@v1` 的一致率 ≥ 90%，分歧样本逐条人工复核；不确定性（熵）与"残差模型的分步误差"正相关 |
| **可回溯对齐** | 相位预测与规则相位**双写**进回执（不覆盖规则），版本号 `phase_model@v1` + 权重哈希 |

### M2-a · 视觉编码器（小 CNN）｜可选，只在需要图像输入时做

| 项 | 内容 |
|---|---|
| **干什么** | 把 `--cam` 采的 RGB 帧压成 32~64 维 latent，接在 M0-a 前面做"看图操作"；也是将来 sim2real 的前置 |
| **补哪个缺口** | L5 渲染有相机 spec（`--cameras-from-spec`），但没有任何视觉表征学习；`oriera-infer` 也无图像输入路径 |
| **规模** | 0.3~2M（4 层 conv + 全局池化） |
| **张量** | 入 `(B, 3, 240, 320)` 或 `(B, 3, 64, 64)`，出 `(B, 64)` |
| **数据从哪来** | `embodied_sim_collect --cam`（已有，产 PNG 帧 + depth） |
| **M1 能不能真跑** | 能但慢：ACT 的图像主干实测 MPS 179 ms/步（batch 4，含 51.6M 全模型）；纯小 CNN 预计 **20~60 ms/步**。240×320 建议降到 64×64 再训 |
| **验收** | latent 上线性探针的 `obj_height` 回归 R² > 0.9；与状态策略拼起来后闭环成功率不下降 |
| **可回溯对齐** | 同 M0-a 六元组 + 相机 spec 的 `scene_fp` |

---

## 3. 明确不做（本机）

| 不做 | 原因（实测/事实） |
|---|---|
| ACT / Diffusion Policy 全量训练 | 51.61M 参数，MPS 22.3 samples/s；12 集 × 100 epoch 就 5.3 h，扩到 5 万帧是 63 h。**留作"有云卡时的对照实验"**，本机只保留一次前向验证（已做） |
| VLA / 任何 1B 级模型 | 16GB 统一内存装不下训练态（权重+优化器+激活 ≥ 8~12GB），且与四指标不同层 |
| 3DGS / NeRF 重建训练 | `docs/3DGS-PIPELINE.md:44` 明确仅 Windows+CUDA 实测；本机无 CUDA |
| spec 生成类 LLM 微调（LoRA） | 数据只有 12 条 spec；且 `oriera-agent` 的规则解析已经够用，收益不抵成本 |
| 端到端 RL（PPO）当主线 | `baselines/pick_place/ppo-sb3.yaml` 记录 vanilla PPO 在 pick_place 上 **0%**；本机只能跑 reach 的玩具验证 |

---

## 4. 训练产物怎么回到引擎（不写进报告就是空谈）

```
采集(CLI) ─► jsonl ─► 按 success 过滤专家集 ─► train_tiny_models.py ─► weights.pt + bc.onnx(opset17)
                                                                              │
                                     ┌──────────────── Rust oriera-infer::OnnxPolicy（ORT 1.24.1）──┐
                                     ▼                                                             ▼
                    course@v1 12 seed（双跑逐位一致）◄── 对账 ──► Python Gym 桥 + onnxruntime 12 seed
                                     └──────────── scripts/train_gate.py 闸门 + 证书落库 ────────────┘
```

- **现状（P2-⑨ 已补上）**：`crates/oriera-infer` 新增 feature `onnx`（`ort` 2.0.0-rc.15，`load-dynamic` + api-24 + std）+ `OnnxPolicy`（`[1,in]→[1,out]` f32，单线程、确定性；运行时由 `ORT_DYLIB_PATH` 指向 `libonnxruntime` 1.24.1）。默认 feature 不引入依赖，wasm 预算零变化。
- **闭环闸门**：`scripts/train_gate.py` 一条命令串起 采集→过成功集→训练→导出 ONNX→Rust 12 seed→Python 桥交叉复核→闸门→落库；`--verify` 供 CI 重跑 Rust 双跑并校验固定 12 seed 达标（不训练；同平台逐集一致，跨平台边界差异如实列出、仍须过 ≥ 8/12 闸门）。
- **已知口径**：本机 1.24.1（pip `onnxruntime==1.24.1`）与 torch 对账逐位可信；换 ORT 版本需重跑 `--verify`（CI 钉 1.24.1）。首版 BC 需要评测侧维护步数计数器（第 22 维 = episode 内步数/700，与数据 `frame_index` 同口径）；只对金标桌面 `pick_place@v1` 承诺该结果。

---

## 5. 复现命令（本机，全部实测过）

```bash
# 0) 环境（uv 0.13.13 可用；venv 约 947MB，含 lerobot 0.7.0）
cd ~/Developer/oriera && uv venv .venv-train --python 3.13
uv pip install --python .venv-train/bin/python torch numpy pyyaml
uv pip install --python .venv-train/bin/python "lerobot==0.7.0"   # 只为对照 ACT，主线不需要

# 1) 采一批数据（12 集 0.4s，吞吐 10,755 steps/s）
cd ~/Developer/oriera/engine
cargo run -q --release -p oriera-agent --example embodied_sim_collect \
  --features rigid3d,cam,spec,urdf -- --task pick_place --episodes 200 --seed0 1000 --out out/bc

# 2) M0-a 策略 / M0-b 残差（默认 MPS；小模型请用 --device cpu，更快）
~/Developer/oriera/.venv-train/bin/python scripts/train_tiny_models.py \
  --run out/bc --model bc       --epochs 200 --device cpu --json out/bc.json
~/Developer/oriera/.venv-train/bin/python scripts/train_tiny_models.py \
  --run out/bc --model residual --epochs 100 --device cpu --json out/residual.json

# 3) 独立判定（标签复核，与引擎无关）
python3 scripts/verify_episode_success.py --run out/bc --json out/oracle.json

# 4) P2-⑨ 闭环回灌（train→ONNX→12 seed→闸门）；ORT 运行时钉 1.24.1
uv pip install --python .venv-train/bin/python "onnxruntime==1.24.1"
export ORT_DYLIB_PATH=~/Developer/oriera/.venv-train/lib/python3.13/site-packages/onnxruntime/capi/libonnxruntime.1.24.1.dylib
cargo build --release -p oriera-agent --features rigid3d,spec,urdf,onnx --example embodied_sim_onnx_policy
# 采集（500 集 seed0=10000）后一键闸门：
target/release/examples/embodied_sim_collect --task pick_place --episodes 500 --seed0 10000 --out out/bc500
~/Developer/oriera/.venv-train/bin/python scripts/train_gate.py --run out/bc500
# CI 校验（已提交产物，不训练）：
~/Developer/oriera/.venv-train/bin/python scripts/train_gate.py --verify
```

---

## 6. 与"可回溯"的对齐口径（每个产物必须带六元组）

| 字段 | 从哪来 | 为什么必须有 |
|---|---|---|
| `engine_commit` | `git rev-parse HEAD` | 权重只对某个引擎版本有意义（观测定义会变） |
| `spec_hash` | `spec_json()` / `oriera_spec.json` | 场景变了，策略就不成立 |
| `dataset_core_digest` | `scripts/episode_bundle.py` 产出的 bundle.json | 训练集可被第三方逐字节复核 |
| `seed` | 训练脚本 `--seed` | 让"同一个模型"可重训 |
| `weights_sha256` | 脚本已输出前 16 位 | 权重可对账，不被悄悄替换 |
| `toolchain`（torch/device） | 脚本自动记录 | 浮点结果与设备相关，换机重训要能解释差异 |

缺任一项的产物，按 `docs/FOUNDATION.md` 的口径就不算"可回溯交付"。

---

## 7. D1–D3 实测记录（2026-12-10 · Apple M1 / 16GB / 无 CUDA）

> 本节只写**跑出来的数**，不写计划。原始读数：`evidence/residual-train.json`、
> `evidence/probe-sweep.json`、`evidence/pd-identify.json`（P2-⑩ 已更新为 schema v2；
> v1 的旧引擎系数在当前引擎不可复现，已被取代），
> 程序侧口径见 `crates/oriera-embodied/assets/residual_probe_v1.meta.json`（以它为准）。

### 7.0 数据纪律：训练集与金标必须种子隔离

第一版直接用金标 12 集（seed 1000 / 66538–66548）训残差模型——**这是数据泄漏**：
12 集里 10 集进了训练集，留出集只剩 2 集，任何"检测能力"都是自证。

最终定死的分工：

| 用途 | 种子带 | 规模 | 说明 |
|---|---|---|---|
| 训练 | `--seed0 20000 --episodes 300 --protocol paper@v1` | 699 集 / 107,311 transitions（训练 101,235 + 留出 5,776） | 成功率 95%，8 集"物体离台滚地板"的失败流形 |
| 评测 | `--seed0 1000 --episodes 12`（金标） | 12 集 / 4,196 transitions | 11/12 成功；**只在标定冻结之后碰一次** |

域掩码（`domain_mask()`，训练与打分共用同一份定义）：`holding` 翻转、
`|Δobj_height| > 0.02 m/step`、`obj_height < 0.45 m` 三类转移**不计分**，只计
`mode_switch` / `ballistic`。理由是这 21 维观测里没有接触力、没有物体速度与姿态——
这是**物理可观测性边界**，不是事后挑告警。

### 7.1 D1 · M0·b 残差探针：已落地（report-only）

| 项 | 实测值 |
|---|---|
| 结构 | `(obs21 ⊕ action5) = 26 → 128 → 128 → 21`，SiLU，输出 **Δobs** |
| 参数 | **22,677** |
| 训练 | CPU，300 epoch，**59.1 s**（197 ms/epoch，513,856 samples/s），batch 256，lr 1e-3 |
| 留出集 | 归一化 MSE **0.3173**（带 `--balance-floor 8` 加权，补失败流形） |
| 阈值 | `alert_rms = 2.19`、`alert_median = 0.11`；标定式 `max(1.5×p995, mean+4σ)` / `2×max(逐集中位数)`，**在碰金标之前冻结** |
| 资产 | `assets/residual_probe_v1.bin`，91,116 B，blob v3（阈值随权重进头部，Rust 不硬编码） |
| 跨语言 | numpy 前向 vs Rust 前向最大偏差 **5.72e-06**（归一化空间），夹具用训练集真实转移 |
| 接线 | `validity.rs` 第四道检查；`env.rs` 在 `step` 末尾按域过滤后打分 |

**report-only 的机器证明**：单测 `residual_probe_is_report_only` 开/关探针各跑 60 步，
obs / reward / success / terminated / truncated / 状态指纹**逐位相同**——探针不改任何执行路径，
也不碰 success 谓词（`dls-ik` 的成功判定仍由 `eval.rs` 原逻辑给出）。

三个在迭代中修掉的真 bug（都会让结论失真，记下来免得重犯）：

1. 打分曾把"反归一化后的预测"与"归一化后的真值"相减 → 阈值算成 6.25/7.94 全错；改为**统一在归一化空间**。
2. 阈值原本硬编码在 Rust 常量里（两处必然漂）→ 改为随权重进 blob，Rust 侧 `ProbeThresholds::default()` 直接读。
3. 对拍夹具原用合成输入，归一化把 ee/obj 维 σ 压到 1e-4 量级导致 1e5 级外推（rms 106582）→ 改用训练集真实转移，并写进 meta。

复现（一条命令）：

```bash
~/Developer/oriera/.venv-train/bin/python scripts/train_residual_probe.py \
  --run /tmp/probe-band3 --holdout 15 --epochs 300 --balance-floor 8 --device cpu \
  --out evidence/residual-train.json
```

六元组（写进 `meta.json` + 训练 evidence，缺一项不算交付）：
`engine_commit 73939b3` · `spec_hash c90869dcf6a04875` ·
`dataset_core_digest 3013b5b2…2961` · `seed 0` ·
`weights_sha256 a2bde738…994f` · `toolchain python3.13.18/torch2.15.0/cpu/numpy2.2.6`。

### 7.2 D2 · 误报：集级 0/12，但**不能当通过证据**

金标 12 集、当前 blob、`--gate report`：

| 口径 | 结果 |
|---|---|
| 集级（`median_rms > 0.11`） | **0 / 12 不一致** |
| 逐转移（`rms > 2.19`） | **11 / 3,645 = 0.30%**，`alert_rate 0.0030` |
| 告警分布 | 11 条**全部**落在 seed 66541（唯一失败集，域内 241 条），其余 11 集 0 条 |
| 逐集 `median_rms` | 0.0326 – 0.0559（失败集 0.0557） |
| 域过滤计数 | `mode_switch` 22、`ballistic` 529 |

**限定必须写清**：这个"0 误报"是在"检测器对扰动几乎不报警"的前提下拿到的（见 §7.3）。
一个从不报警的检测器当然 0 误报——所以 D2 的通过**不构成 D3 的证据**，两者要分开读。
真正有意义的读法是：逐转移告警是**集内锁定**的（只在失败集出现），这支持它当"这段回放不正常"的指示器，
不支持它当"参数漂了"的检测器。

### 7.3 D3 · 扰动注入：**不通过（已停，不进 CI）**

三轴 × 13 档，全部在金标 12 集上跑（每档 12 集，`--gate report`）：

| 配置 | 域内转移 | 逐转移告警 | 不一致集 | 逐集 median 区间 | 逐集均值 of mean |
|---|---|---|---|---|---|
| **normal** | 3,645 | **11** | **0** | 0.0326–0.0559 | 0.0875 |
| mass ×1.02 / ×1.05 / ×1.10 | 4,094 / 3,747 / 3,753 | 2 / 0 / 0 | 0 / 0 / 0 | 0.0319–0.0644 … 0.0349–0.0518 | 0.0709 / 0.0618 / 0.0624 |
| mass ×2.00 | 3,606 | 14 | 0 | 0.0432–0.0755 | 0.1282 |
| density ×1.05 / ×1.10 / ×1.25 / ×2.00 | 3,744 / 3,739 / 4,096 / 3,987 | 0 / 0 / 2 / 14 | 0 / 0 / 1 / 1 | … 0.0303–0.1383 | 0.0671 / 0.0694 / 0.0712 / 0.1293 |
| friction −0.15 / −0.30 / **+0.30** / −0.60 | 3,737 / 4,799 / 4,110 / 3,985 | 0 / 3 / 2 / 0 | 0 / 0 / 0 / 0 | 0.0284–0.1047 | 0.0637 / 0.0770 / 0.0687 / 0.0851 |
| dt ×1.005 / ×1.02 / ×1.05 / ×1.30 | 3,593 / 3,609 / 4,102 / 3,737 | 0 / 7 / 0 / 0 | 0 / 0 / 0 / 1 | … 0.0297–0.1195 | 0.0718 / 0.0776 / 0.0758 / 0.1082 |

三条判据全部失败：

1. **逐转移告警数不可分**：标称集本身 11 条，mass200 14 条、dens200 14 条、dt102 7 条、fric−0.30 3 条——
   扰动幅度提高一个量级，告警数与"正常"仍在同一区间里。
2. **集级不一致是擦阈值**：dt×1.30 命中 66540、dens×1.25 命中 66546、dens×2.0 命中 66541——
   **每次只 1 集、且命中集互不相同**，标称集 0 集。这不是检测，是随机抖动。
3. **真实信号 ≤ 模型噪声（决定性）**：在同一 seed 下直接比"正常 vs 扰动"的 Δobs 差异
   （除以各维 σ，逐集中位数再平均）：

| 扰动 | 闭环信号 | 开环信号（`--excite`） |
|---|---|---|
| mass ×1.10 / ×2.00 | 0.0213 / 0.0438 | 0.0013 / 0.0117 |
| friction −0.30 / −0.60 | 0.0065 / 0.0104 | 0.0000 |
| dt ×1.05 / ×1.30 | 0.0269 / 0.0297 | 0.0009 / 0.0038 |
| density ×1.25 / ×2.00 | 0.0036 / 0.0082 | 0.0000 |

模型自身在标称数据上的残差中位数是 **0.033–0.056**。也就是说扰动带来的真实差异
**比模型的误差还小**，SNR ≤ 1 —— 这不是"模型不够大"，是**观测量选错了**，
加到 100 万参数也分不开。

**为什么单步残差看不见**：开环激励下 mass ×2.0 的**累积偏差达 0.303 rad**（同一 seed、逐集最大 |Δq|），
而它的**逐转移** Δ 差异只有 0.0117σ。信号不在"一步之内"，在"漂移的累积"里。
一阶残差模型结构上只能看到前者。

**开环对照查清了上次的"信号全 0"**：那次是比对脚本把 `/tmp/probe-x-*` 当 `/tmp/probe-*` 配对
产生的空结果（目录前缀 bug），不是引擎问题；修正后开环信号如上表，仍 ≤ 噪声。

**顺带暴露一条设计事实**（见 §7.4 的辨识数据）：`--excite` 段上 `density` 与 `friction`
的三档扰动与标称**逐位相同**。原因不是 bug——无接触时摩擦不作用于机械臂链，
密度只改被操作物体，而开环正弦轨迹从不接触方块。所以：

> **一种激励协议覆盖不了三个轴**：`mass`/`dt` 是自由空间可观测的，`friction`/`density` 必须在
> `holding == true` 的接触段上测。任何"全轴一次扫"的验收设计本身就不成立。

**处置（按约定执行）**：D3 判不通过 → **不接 CI 门禁、不写进 success 谓词、不用它出任何"通过"结论**。
探针代码保留（report-only，已有单测锁定不干扰执行路径），定位下调为**域漂移指示器**——
它的可靠能力是：离台失败集逐集 median 0.80 vs 正常 0.03–0.06（20×），这个量级是能用的。

### 7.4 P2-⑩ 已落地：PD 参数辨识（第五道检查，report-only）

引擎的驱动律是已知的（`rigid3d` 的 kp/kd 伺服），所以不必用神经网络去逼近它，直接回归：

```
每步观测: q, qd, cmd(=action)      qdd ≈ (qd[t+1] − qd[t]) / dt
最小二乘: qdd = a·(cmd − q) + b·qd + c     →  a = kp/I_eff,  b = −kd/I_eff   （每关节一路）
```

12 集、每集 700 步、4 关节——一次 3×3 正规方程，毫秒级，**不训练任何模型，不需要 torch/numpy**。
当前引擎实测（`evidence/pd-identify.json`，schema `oriera.pd_identify/2`；开环激励
`--excite --excite-period 12 --excite-amp 0.15`，前 140 tick settle 后取转移，12 集池化；
`qdd` 的 `dt` 用**缩放后的真实步长**，dt 档从 `eval_report.randomization` 的 `dt_x…` 取）：

| 配置 | 参数 | j0 a | j0 比值（相对标称） | Δ% | j0 R² | 判据（report-only） |
|---|---|---|---|---|---|---|
| normal | 标称 | 248.52 | 1.0000 | — | 0.99994 | 基线 |
| mass090 | `--mass-scale 0.90` | 264.44 | **1.0640** | +6.40% | 0.99994 | ≥ 1.03 ✓ |
| mass110 | `--mass-scale 1.10` | 234.48 | **0.9435** | −5.65% | 0.99993 | ≤ 0.97 ✓ |
| mass200 | `--mass-scale 2.00` | 149.55 | **0.6017** | −39.83% | 0.97581（压力档，不入 R² 门槛） | ≤ 0.80 ✓ |
| dt095 | `--dt-scale 0.95` | 252.74 | **1.0170** | +1.70% | 0.99995 | ≥ 1.01 ✓ |
| dt105 | `--dt-scale 1.05` | 244.42 | **0.9835** | −1.65% | 0.99993 | ≤ 0.99 ✓ |
| dt130 | `--dt-scale 1.30` | 225.46 | 0.9070 | −9.30% | 0.99984 | 超阈值方向参考 |
| dens200 | `--density-scale 2.00` | 248.52 | 1.0000 | 0% | 0.99994 | 与标称逐位相同（自由空间不可见） |
| fricn030 | `--friction-delta -0.30` | 248.52 | 1.0000 | 0% | 0.99994 | 与标称逐位相同（自由空间不可见） |

四关节 `a` 比值（j0 / j1 / j2 / j3，相对标称）：mass090 `1.064 / 1.040 / 0.997 / 0.994`；
mass110 `0.943 / 0.966 / 1.015 / 1.006`；mass200 `0.602 / 0.776 / 1.381 / 1.031`；
dt095 `1.017 / 1.036 / 1.066 / 1.047`；dt105 `0.983 / 0.968 / 0.942 / 0.956`；
dt130 `0.907 / 0.839 / 0.747 / 0.775`。**只有 j0 在 mass ±10% 上单调、R² 最稳**；j1–j3 有耦合/重力，
j2 在 mass200 反升 1.381，不能单关节下结论——所以判据 `j0_pd_identify_separation@v1` 只锁 j0。

**三件套落地**（离线 + 在线 + 采集口）：

- 离线脚本 `scripts/identify_pd.py`（纯标准库）：`--collect` 采 9 档开环 + 4 档接触闭环探索，
  `--out` 写 `evidence/pd-identify.json`，`--verify` 做静态判据 + 采集目录逐项重算；
- 在线第五道检查：`validity.rs` 的 `PdStats` / `PdJointReport` / `PdReport`（f64 3×3 正规方程，
  `merge` 池化 12 集）；`env.rs` 的 `TableTopEnv.pd_identify` 默认 `None`，reset 重建、step 末尾累计；
  单测 `pd_identify_recovers_synthetic_second_order_plant` 与 `pd_identify_is_report_only`
  （开/关两次 rollout 每步 obs / reward / success / 指纹逐位相同）锁定；
- 采集口：`embodied_sim_collect --pd-identify` 写 `<out>/pd_report.json`（schema
  `oriera.pd_identify_report/1`；normal j0 a=248.31 / b=−14.09 / R²=0.99982，与离线差 0.08%，
  因在线从第 0 步累计含 settle 过渡，8400 vs 6708 样本）。

**跨平台对照（P2-⑪，2026-12-27）**：把同一份 PD 辨识协议搬上 GitHub Actions
`pd-identify-linux` job（Ubuntu / Linux x86_64，release 构建，run `52085915499`），
与 macOS arm64 落库证据（`evidence/pd-identify.json`）对拍——这是硬闸前必须回答的问题：
**dt±5% 只有约 ±1.7% 的分离度，会不会被跨平台 f32 浮点差吞掉？** 实测答案：不会。

| 平台 | 来源 | engine.commit | source_tree_sha256 | j0 normal a | dt095 比值 | dt105 比值 |
|---|---|---|---|---|---|---|
| macOS arm64 | 本机落库 `evidence/pd-identify.json` | `3716bb79`（dirty，含 clippy 等价修复） | `f2ca31e2…` | 248.52347 | 1.016984 | 0.983475 |
| Linux x86_64 | CI artifact → `evidence/pd-identify-linux.json` | `e1f4b61a`（clean） | `f2ca31e2…` | 248.52347 | 1.016984 | 0.983475 |

- 两份证据的 `source_tree_sha256`（`f2ca31e2…`）与 `spec_hash`（`c90869dcf6a04875`）完全一致，
  两平台各自的 `j0_pd_identify_separation@v1` 均 **8/8 pass**；
- 跨平台读数差：j0 `a` 最大相对差 **2.2e-05%**（出现在 mass200；dt 两档 < 1e-5%），
  j0 比值最大差 **1.3e-05pp**；dt±5% 分离度（1.65–1.70%）约为跨平台噪声底的 **7.7×10⁴ 倍**；
- 判据 `pd_platform_parity@v1`（`scripts/compare_pd_platforms.py`，report-only）预注册阈值
  j0 `a` 相对差 ≤2.0%、j0 比值差 ≤0.5pp，实测 **6/6 checks pass**，对照 JSON 落库
  `evidence/pd-platform-compare.json`；
- 结论：跨平台浮点差**远不足以**吞掉 dt±5% 的 1.7% 信号；但 PD 整体仍是 report-only
  （不设硬闸、不进 success），跨平台对照的作用是证明"未来若把 dt 档升级为硬闸，信号在
  Linux/macOS 两侧仍可分辨"，而不是现在就把 PD 升成硬闸。

**边界与负结果（必须一起读）**：

- **report-only**：不设硬闸、不进 success 谓词、不 reject 动作；仅作「参数漂了」的可解释读数。
- **dt±5% 的分离度只有约 ±1.7%**（阈值 1%），远小于 mass±10% 的 ±5.6–6.4%；P2-⑪ 的
  Linux x86_64 CI 对照已证明该分离度约为跨平台噪声底的 7.7×10⁴ 倍（最大 j0 a 差
  2.2e-05%、比值差 1.3e-05pp），**不会被跨平台浮点差吞掉**；但跨平台对照本身仍是 report-only，
  PD 不设硬闸、不进 success。j0 以外关节同样未达判据级。
- **接触轴（③）只作探索、不作判据**：开环自由空间下 dens200 / fricn030 的 a/b 与 normal
  **逐位相同**（relative diff 0.0），验证「一种激励协议覆盖不了三个轴」；闭环脚本
  `holding == true` 段（约 1900–2230 个转移）回归 R² 低（j1 0.22–0.49）、方向非单调
  （dens200 j1 比值 0.58，friction ±0.30 的 j0 比值 1.007 / 0.897），
  `contact_axis_exploratory.usable_as_criterion = false`。接触轴需要专门的开环接触激励协议；
  P2-⑫ 的 `embodied_contact_collect` 已验证可行（见 §7.5）：j0 上 dens200 0.866/0.812、fricn030
  1.077/1.061、fricp030 0.912/0.928（main/holdout），排序与三档方向两带均成立，仍 report-only。
- 旧 `oriera.pd_identify/1` 的系数（77.44 / −342.24 / … 与 dt105 0.801）由早期引擎生成，
  在当前引擎不可复现，已由本证据取代；旧默认 240 tick 激励闭环跟踪误差太小、回归病态，
  周期 12 tick 才是干净激励。

复现（约 10 秒采集；纯标准库）：

```bash
python3 scripts/identify_pd.py --collect --work /tmp/pd-identify
python3 scripts/identify_pd.py --work /tmp/pd-identify --out evidence/pd-identify.json
python3 scripts/identify_pd.py --verify evidence/pd-identify.json --work /tmp/pd-identify

# 跨平台对照（macOS 落库 vs Linux CI artifact；本地亦可自比对）
python3 scripts/compare_pd_platforms.py evidence/pd-identify.json evidence/pd-identify-linux.json \
  --baseline-label "macOS arm64" --other-label "Linux x86_64" --out /tmp/pd-platform-compare.json
python3 scripts/check_numbers.py   # §9 PD 证据 + §10 跨平台对照
```

**为什么这条路对齐四指标**：`a`/`b` 是物理量（等效增益、等效阻尼），不是黑箱分数，超限能直接说
「j0 的 kp/I 掉了 5.7%」；与 `state_hash_from_v1(fp, kp, kd, mass_scale)` 里记录的 kp/kd/mass
直接可比；零训练成本，只需 `engine_commit` + `spec_hash` + `source_tree_sha256`。

### 7.5 P2-⑫ 已落地：接触轴专用开环接触激励（report-only）

**问题**：P2-⑩ 的 `--excite` 是自由空间正弦，机械臂从不接触方块，`density`/`friction`
逐位不可见（dens200/fricn030 的 a/b 与 normal 完全相同）；旧接触探索直接拿闭环脚本
`holding == true` 段做回归，轨迹随参数漂移、拟合 R² 低（j0 0.79–0.89、j1 0.22–0.49）、
密度甚至反向（dens200 j0 比值 1.030），不能当判据。

**协议**（独立采集器 `crates/oriera-agent/examples/embodied_contact_collect.rs`，不改
`embodied_sim_collect` 与 P2-⑩/⑪ 源码锚点 `f2ca31e2…`）：
pick_place 前 5 个脚本相位（接近/下降/夹取/抬升/搬到目标上方 = 70+60+40+70+95 = **335 tick**）
完成后，夹爪保持闭合（gripper=1），在目标上方 0.20 m 保持姿态上叠加绕各关节相位的
**开环正弦抖动**（周期 12 tick，幅值 0.12 rad），从 tick 335 起只取 `holding == true` 的转移
做同一 OLS（`qdd = a·(cmd−q) + b·qd + c`，放大后的真实 dt）。12 集 seed0 1000 为 **main**，
12 集 seed0 2000 为 **holdout**（只做一次同阈值验证，不参与调参）；幅值由 seed0 1000 上
0.03/0.06/0.09/0.12 pilot 选定 0.12（0.06 时 j0 R²≈0.91，0.12 时 R²≥0.913 且三档分离最大）。

| 配置 | 参数 | j0 a (main) | 比值 main | R² main | 比值 holdout | R² holdout | holding 转移 main/holdout |
|---|---|---|---|---|---|---|---|
| normal | 标称 | 321.19 | 1.0000 | 0.9520 | 1.0000 | 0.9729 | 2957 / 3989 |
| dens200 | `--density-scale 2.00` | 278.16 | **0.8660** | 0.9284 | **0.8122** | 0.9337 | 2848 / 3210 |
| fricn030 | `--friction-delta -0.30` | 345.80 | **1.0766** | 0.9752 | **1.0610** | 0.9750 | 2959 / 2683 |
| fricp030 | `--friction-delta +0.30` | 292.78 | **0.9116** | 0.9470 | **0.9278** | 0.9446 | 3161 / 3244 |

（证据 `engine.platform=Linux x86_64`，clean checkout 采集；同源锚点与 P2-⑩ 一致。）

- 判据 `j0_pd_contact_separation@v1`（`scripts/identify_contact_pd.py`，**report-only**）
  预注册阈值：dens200 ≤0.90、fricn030 ≥1.03、fricp030 ≤0.96、排序
  `fricn030 > normal(1) > fricp030 > dens200`、四档 j0 R² ≥0.88、holding 转移 ≥2000；
  main + holdout 各 6 项，共 **12/12 checks pass**（verdict=pass）；
- 物理解释：夹持中密度 ×2 增加被操作物等效惯量 → j0 `a=kp/I_eff` 下降；摩擦 −0.30
  使接触负载变轻 → a 上升；摩擦 +0.30 使接触负载/阻尼变重 → a 下降；排序在独立 seed
  带 holdout 上原样成立；
- 证据：`evidence/contact-identify.json`（schema `oriera.contact_pd_identify/1`，
  Linux x86_64；main/holdout 两带完整四关节读数 + 逐集 std + 逐集 holding 转移）；
  macOS arm64 复采与跨平台对照见 §7.6（`evidence/contact-identify-mac.json` +
  `evidence/contact-platform-compare.json`）；
  `scripts/check_numbers.py §11` 守卫（结构/12 项/阈值/双带/与 P2-⑩ 同源锚点）；
- 仍 **report-only**：不设硬闸、不进 success、不 reject 动作；接触协议本身不追逐
  success（采集器不跑 success 闸门，success_rate 仅占位随包记录）；判据只锁 j0，j1–j3 不参与。

复现（约 8 秒采集；纯标准库）：

```bash
python3 scripts/identify_contact_pd.py --collect --work /tmp/contact-pd
python3 scripts/identify_contact_pd.py --work /tmp/contact-pd --out evidence/contact-identify.json
python3 scripts/identify_contact_pd.py --verify evidence/contact-identify.json --work /tmp/contact-pd
python3 scripts/check_numbers.py   # §9 PD + §10 跨平台 + §11 接触轴
```

### 7.6 P2-⑬ 已落地：接触轴 PD 辨识跨平台对照（report-only）

**问题**：P2-⑫ 的接触轴证据先落在 Linux x86_64（云主机 clean 构建）；接触轨道含接触
求解，跨平台 f32 浮点与积分顺序差异可能大于自由空间开环（P2-⑪ 为 2.2e-05%），需确认
判据不会被平台噪声吞掉，且 j0 三档方向在两平台一致。

**协议**：macOS arm64 本机用同一 release 采集器 `embodied_contact_collect`
（`cargo build --release -p oriera-agent --example embodied_contact_collect --features
rigid3d,cam,spec,urdf`）与 `scripts/identify_contact_pd.py --collect` 重采
main+holdout 24 集，写 `evidence/contact-identify-mac.json`；与 Linux 基线
`evidence/contact-identify.json` 同源（`source_tree_sha256=f2ca31e2…`、
`script_tree_sha256=52a4f76d…`、同 spec `c90869dcf6a04875`、同协议
period 12 / amp 0.12 / skip 335 / 独立采集器）。

**判据** `contact_pd_platform_parity@v1`（`scripts/compare_contact_platforms.py`，
**report-only**）9 项检查：`source_tree_sha256` / `script_tree_sha256` / `spec_hash` /
协议参数一致；两平台各自 `j0_pd_contact_separation@v1` 均 pass；两平台两带排序
`fricn030 > normal(1) > fricp030 > dens200` 均成立；main+holdout 共 8 档 j0 `a`
相对差 ≤ **5%**、j0 比值差 ≤ **2.5pp**。阈值按接触轨跨平台噪声预算预先给定，只锁 j0；
实测 3.524% / 1.798pp 均在阈值内。**边界提示**：允许的 2.5pp 比值预算大于最紧判据边界
余量（holdout/fricn030 macOS 为 1.856pp）；当前 report-only 实测在该档 delta 1.248pp、
macOS 1.0486 仍高于 1.03，未翻转判据；若未来升格硬闸需收紧阈值或扩集。

**实测**：`contact_pd_platform_parity@v1` **9/9 pass**；max j0 `a` 相对差
**3.524%**（main/dens200：Linux 278.16 vs macOS 268.35）；max ratio 差
**1.798pp**（main/dens200：0.8660 vs 0.8480）；两平台两带各自 12/12 pass、排序一致。

**CI 复测发现（重要，P2-13 附带证据）**：D12 的 CI（run 52116416540，Linux x86_64，
commit `975b834`）重采接触轴证据 `evidence/contact-identify-ci.json`（12/12 pass），
与 macOS 落库对拍仍 **9/9 pass**（max a 1.928% / ratio 1.738pp，holdout/fricp030）；
但同一份 CI 证据与落库 Linux 证据 `evidence/contact-identify.json`（commit `e7fa99c6`，
`source_tree_sha256` 与 `script_tree_sha256` 完全相同）对拍得到 **FAIL**：max a 4.698%、
max ratio **2.790pp**（main/dens200：CI 0.8381 vs 落库 0.8660），**ratio 超出 2.5pp
预算**，也大于 holdout/fricn030 的 1.856pp 最紧边界余量。`evidence/contact-host-variance-compare.json`
记录该 FAIL（`check_numbers.py §13` 守卫「预期 FAIL」）。结论收窄：
`contact_pd_platform_parity@v1` **只证明预注册 pair（落库 Linux vs macOS arm64）通过，
不可外推为跨主机/微架构稳定**；下一步（P2-14）优先做同源主机确定性（固定规约/编译目标）
或扩集后重估阈值，再谈升格硬闸。

| split/config | Linux j0 a | macOS j0 a | a 相对差 | Linux ratio | macOS ratio | ratio 差 |
|---|---|---|---|---|---|---|
| main/normal | 321.19 | 316.44 | 1.478% | 1.0000 | 1.0000 | +0.000pp |
| main/dens200 | 278.16 | 268.35 | 3.524% | 0.8660 | 0.8480 | -1.798pp |
| main/fricn030 | 345.80 | 335.76 | 2.906% | 1.0766 | 1.0610 | -1.560pp |
| main/fricp030 | 292.78 | 291.75 | 0.350% | 0.9116 | 0.9220 | +1.044pp |
| holdout/normal | 327.25 | 333.13 | 1.797% | 1.0000 | 1.0000 | +0.000pp |
| holdout/dens200 | 265.78 | 274.75 | 3.375% | 0.8122 | 0.8248 | +1.259pp |
| holdout/fricn030 | 347.22 | 349.31 | 0.600% | 1.0610 | 1.0486 | -1.248pp |
| holdout/fricp030 | 303.63 | 310.59 | 2.291% | 0.9278 | 0.9323 | +0.450pp |

- 证据：`evidence/contact-identify-mac.json`（schema `oriera.contact_pd_identify/1`，
  Darwin arm64，main+holdout 全量读数）+ `evidence/contact-platform-compare.json`
  （schema `oriera.contact_platform_compare/1`）+ CI 复采 `evidence/contact-identify-ci.json`
  + 同 arch 跨主机 `evidence/contact-host-variance-compare.json`（FAIL，不可外推跨主机）；
- 守卫：`scripts/check_numbers.py §12`（mac 证据结构/12 项/双带/阈值 + 对照 9 项/阈值/
  同源/逐项重算）；
- CI：`pd-identify-linux` job 的 P2-⑫ 采集步骤后追加跨平台对照（Linux CI 新采 vs
  macOS 落库 `evidence/contact-identify-mac.json`），上传 `contact-platform-compare`
  artifact；仍 **report-only**：不设硬闸、不进 success、只锁 j0，j1–j3 不参与。

复现（两平台各约 8 秒采集；纯标准库）：

```bash
# macOS arm64 重新采集（Linux 基线为 evidence/contact-identify.json）
cargo build --release -p oriera-agent --example embodied_contact_collect \
  --features rigid3d,cam,spec,urdf
python3 scripts/identify_contact_pd.py --collect --work /tmp/contact-mac
python3 scripts/identify_contact_pd.py --work /tmp/contact-mac \
  --out evidence/contact-identify-mac.json --engine-commit <main-commit>
python3 scripts/compare_contact_platforms.py \
  evidence/contact-identify.json evidence/contact-identify-mac.json \
  --baseline-label "Linux x86_64（落库）" --other-label "macOS arm64（本机）" \
  --out evidence/contact-platform-compare.json
python3 scripts/check_numbers.py   # §9 PD + §10 跨平台 + §11 接触轴 + §12 接触轴跨平台
```

### 7.7 本轮复跑命令（全部实测过）

```bash
cd ~/Developer/oriera/engine

# 采集（金标 12 集；注意 --gate report 必须空格写法）
CARGO_NET_OFFLINE=true cargo run -q --release -p oriera-agent --example embodied_sim_collect \
  --features rigid3d,cam,spec,urdf -- --task pick_place --episodes 12 --seed0 1000 \
  --out /tmp/gold-normal --probe --gate report

# 扰动档（示例：质量 ×2 / 步长 ×1.3 / 摩擦 −0.6 / 密度 ×2）
... --out /tmp/gold-mass200  --probe --gate report --mass-scale 2.0
... --out /tmp/gold-dt130    --probe --gate report --dt-scale 1.30
... --out /tmp/gold-fricn060 --probe --gate report --friction-delta -0.60
... --out /tmp/gold-dens200  --probe --gate report --density-scale 2.0

# 开环激励段（查"单步残差看不见、累积能看见"）
... --out /tmp/probe-x-normal --probe --excite --gate report

# 测试（本次全绿）
CARGO_NET_OFFLINE=true cargo test -q -p oriera-embodied --features rigid3d,cam,spec,urdf
CARGO_NET_OFFLINE=true cargo test -q -p oriera-agent   --features rigid3d,cam,spec,urdf
cargo fmt --check
```

**测试结果**：`oriera-embodied` 158 + 11 + 4 + 6 + 12 + 2 = **193 passed / 0 failed**（2 ignored 为既有）；
`oriera-agent` **106 + 1 + 4 + 4 passed / 0 failed**；`cargo fmt --check` 干净。
断线前那次失败已定位并修掉：`probe_stats_accumulate_and_cap_alerts` 仍在用 v2 的
`ProbeThresholds { alert_rms }` 构造，缺 `alert_median` 字段（v3 迁移遗留），补字段后通过。


### 7.8 P2-⑭ 已落地：接触轴确定性采集器（libm + rapier enhanced-determinism，report-only）

**问题**：P2-⑬ 同 arch 复测显示 CI Linux 与落库 Linux 的接触轴证据 FAIL（max j0 a 4.698% / ratio 2.790pp，j0 比值超 2.5pp 预算），根因未定位；需要回答「同 arch 两主机能否逐位复现」。

**定位过程（三次迭代）**：

1. 仅替换采集器热路径 trig（sinf/cosf/atan2f/acosf/sqrtf → libm 0.2.16），新增与冻结采集器隔离的 `embodied_contact_collect_det.rs` + `identify_contact_pd_det.py`（证据 schema `oriera.contact_pd_identify_det/1`，每配置附 8 档 `episode_manifest_sha256`）。CI 首跑仍 **0/8** 原始 demo manifest 相等，max j0 a **2.044%**、max ratio **3.632pp**（main/fricp030）——libm 值本身可复现，但接触轨迹仍因主机而异。
2. 发现 `oriera-subsys::rigid3d::angle_about`（关节零位角，建链路径）仍用 `f32::atan2`（glibc libm，按 CPU 分派），改为 `libm::atan2f`。CI 复跑仍 **0/8**（2.044% / 3.632pp），主因不在零位角。
3. 反汇编 `embodied_contact_collect_det` 发现二进制仍导入 glibc `sincosf/sinf/cosf/expf/powf/log2f/acosf/asinf/atan2f`：rapier3d 0.36 求解器内部直接调用 `f32::sin_cos()/pow/exp`（joint_constraint_builder 等），`simba` 默认走 std/libm 的 CPU 分派。修复：
   - `oriera-subsys` 新增 `rigid3d-det = ["rigid3d", "rapier3d/enhanced-determinism"]`，经 `oriera-embodied/rigid3d-det` 透传到 `oriera-agent/rigid3d-det`；`enhanced-determinism` 开启 `simba/libm_force`、`glamx/libm`、`glamx/scalar-math`、`parry3d/enhanced-determinism`；
   - 在 det 采集器 example 内定义 `#[no_mangle] extern "C"` 同名符号 `sinf/cosf/sincosf/acosf/asinf/atan2f/powf/expf/log2f`，转发到 `libm`，链接时覆盖 glibc 导入（`objdump -T` 确认重建后二进制不再含未定义 glibc 数学符号）；旧采集器/旧示例不启用 `rigid3d-det`，保持冻结；
   - `rigid3d.rs` 的 `angle_about` 改用 `libm::atan2f` 一并保留。

**协议**：与 P2-⑫ 完全一致：pick_place 前 5 相位 335 tick 后夹爪闭合，目标上方 0.20 m 保持姿态叠加开环正弦抖动（period 12 / amp 0.12 rad），tick≥335 取 `holding==true` 转移对 j0 做 OLS；main 12 集 seed0=1000、holdout 12 集 seed0=2000（退化重抽 +65536 带）。

**判据** `contact_pd_host_determinism@v1`（`scripts/compare_contact_determinism.py`，**report-only**，10 项）：同源 `source_tree_sha256`（`f2ca31e2…`）/ `script_tree_sha256`（`28c62244…`）/ `spec_hash`（`c90869dcf6a04875`）/ 协议参数（含 `deterministic_trig = libm-0.2.16+rapier3d/enhanced-determinism`）一致；两主机各自 `j0_pd_contact_separation@v1` 12/12 pass、排序一致；main+holdout 8 档原始 demo JSONL 字节级 `episode_manifest_sha256` 全等（8/8）；j0 `a` 相对差 ≤0.01%、j0 比值差 ≤0.01pp（字节全等时理论 0）。

**实测**：`contact_pd_host_determinism@v1` **10/10 pass**；VM（commit `df7da19`，云主机 Linux x86_64）vs CI（commit `7168d24`，GitHub Actions Linux x86_64，run 52123192907）：两主机两带各自 **12/12 pass**、排序一致；**8/8 manifest 逐字节相等**，max j0 `a` 相对差 **0.000000%**、max ratio 差 **0.000000pp**；两主机读数完全一致（j0 `a` main normal 309.49 R² 0.9581 / holdout normal 317.55 R² 0.9702；比值 dens200 0.8786/0.8159、fricn030 1.0827/1.0871、fricp030 0.9273/0.9517，main/holdout）。

| split/config | VM j0 a | CI j0 a | a 相对差 | VM ratio | CI ratio | ratio 差 | manifest 相等 |
|---|---|---|---|---|---|---|---|
| main/normal | 309.4866 | 309.4866 | 0.000% | 1.0000 | 1.0000 | +0.000pp | ✅ |
| main/dens200 | 271.9213 | 271.9213 | 0.000% | 0.8786 | 0.8786 | +0.000pp | ✅ |
| main/fricn030 | 335.0778 | 335.0778 | 0.000% | 1.0827 | 1.0827 | +0.000pp | ✅ |
| main/fricp030 | 286.9877 | 286.9877 | 0.000% | 0.9273 | 0.9273 | +0.000pp | ✅ |
| holdout/normal | 317.5461 | 317.5461 | 0.000% | 1.0000 | 1.0000 | +0.000pp | ✅ |
| holdout/dens200 | 259.1005 | 259.1005 | 0.000% | 0.8159 | 0.8159 | +0.000pp | ✅ |
| holdout/fricn030 | 345.2051 | 345.2051 | 0.000% | 1.0871 | 1.0871 | +0.000pp | ✅ |
| holdout/fricp030 | 302.2032 | 302.2032 | 0.000% | 0.9517 | 0.9517 | +0.000pp | ✅ |

- 证据：`evidence/contact-identify-det-vm.json`（VM 基线，schema `oriera.contact_pd_identify_det/1`，commit `df7da19`）+ `evidence/contact-identify-det-ci.json`（CI 复采，commit `7168d24`）+ `evidence/contact-det-host-compare.json`（schema `oriera.contact_determinism_compare/1`，10/10 pass）；旧 P2-⑫/⑬ 冻结证据不改；
- 守卫：`scripts/check_numbers.py §14`（两证据结构/12 项/schema/锚点/8 档 manifest + 对照 10 项/阈值/逐项重算 + fricp030 紧边界区间）；
- CI：`pd-identify-linux` job 先照旧构建旧采集器，再单独以 `--features rigid3d,cam,spec,urdf,rigid3d-det` 构建 `embodied_contact_collect_det`，采集/verify 后用 `set -o pipefail` 跑对照并上传 `contact-det-host-compare` artifact；
- 边界：① 确定性只对 det 采集器 + `rigid3d-det` 构建配置成立（Linux x86_64 两主机已验证），默认 glibc 采集器（P2-⑫/⑬）不承诺跨主机逐位一致；② `enhanced-determinism` 与 `#[no_mangle]` C 符号覆盖只进 det example 二进制，未改旧示例/金标；③ 紧边界：fricp030 距 0.96 阈值 main 余量 3.27pp、holdout 余量 0.83pp（P2-⑫ glibc 版 holdout 0.9571 余量更小），升格硬闸前仍建议扩集或收紧协议；④ macOS arm64 的 det 复采尚未做（当前逐字节一致仅 Linux x86_64 两主机）；仍 **report-only**：不设硬闸、不进 success。

复现（VM 上已验证；纯标准库）：

```bash
cargo build --release -p oriera-agent --example embodied_contact_collect_det \
  --features rigid3d,cam,spec,urdf,rigid3d-det
python3 scripts/identify_contact_pd_det.py --collect --work /tmp/contact-det
python3 scripts/identify_contact_pd_det.py --work /tmp/contact-det \
  --out evidence/contact-identify-det-vm.json --engine-commit <commit>
python3 scripts/identify_contact_pd_det.py --verify evidence/contact-identify-det-vm.json --work /tmp/contact-det
python3 scripts/compare_contact_determinism.py \
  evidence/contact-identify-det-vm.json evidence/contact-identify-det-ci.json \
  --baseline-label "Linux x86_64 云主机" --other-label "Linux x86_64 CI" \
  --out evidence/contact-det-host-compare.json
python3 scripts/check_numbers.py   # §9–§13 + §14 确定性对拍
```
