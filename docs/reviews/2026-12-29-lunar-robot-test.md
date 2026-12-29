# 月面采样预设机器人测试报告（2026-12-29）

> 场景预设：`crates/oriera-embodied/specs/lab/lunar-sampling.json`（g=1.62、单程延迟 1.3s/78 tick，commit ca7803e）。
> 全部数字来自实跑 `embodied_sim_collect`（release，`--gate report --failure-phases --no-cam`，
> course@v1 口径 12 集、seed 1000–1011、max_steps=700、dt=1/60，脚本 IK 开环基线）。

## 实验设计

| 组 | spec | 重力 | 单程延迟 | spec_hash |
|---|---|---|---|---|
| A 月面+延迟 | lunar-sampling | 1.62 | 1.3s（78 tick） | ca02186be0fc0055 |
| B 月面无延迟 | lunar-sampling `--set control.latency_s=0` | 1.62 | 0 | 38644598c8e46128 |
| C 地球原版 | official/bin-pick-4dof | 9.8（缺省） | 0 | 1a7cfc4073632920 |

另做延迟扫描（月面，τ=2.6/3.5/4/4.5/5/13s）与 13s+max_steps=2000 解耦复测。
观测未延迟、只延迟指令通道（预设首版声明的简化）。

## 三组对照数据

| 组 | 成功率 | 平均步数 | 步数范围 | 失败相位 |
|---|---|---|---|---|
| A 月面+延迟 | 12/12（100%，Wilson95 [75.8%,100%]） | 501.1 | 494–509 | 无 |
| B 月面无延迟 | 12/12（100%） | 426.2 | 423–429 | 无 |
| C 地球原版 | 12/12（100%） | 422.7 | 419–426 | 无 |

结论：
- **低重力几乎不影响脚本基线**：B−C 仅 +3.5 步（约 0.8%），成功率不变。
- **延迟只平移时间、不降成功率（开环）**：A−B = +74.9 步 ≈ 78 tick 队列填充量，
  与「开环相位序列被指令管道整体平移 τ」自洽。

## 延迟扫描（月面，max_steps=700）

| τ | 成功率 | 平均步数 | 失败相位 |
|---|---|---|---|
| 2.6s | 12/12 | 579.9 | 无 |
| 3.5s | 12/12 | 635.8 | 无 |
| 4s | 12/12 | 665.3 | 无 |
| 4.5s | 9/12 | 694.6 | place×3（seed 1005/1007/1009） |
| 5s | 0/12 | 700（截断） | place×12 |
| 13s | 0/12 | 700（截断） | reach×12 |
| 13s + max_steps=2000 | 12/12 | —（14464 transitions） | 无 |

**关键定性：τ≥4.5s 的失败是步数预算截断伪影，不是控制能力边界。**
steps(τ) ≈ 426.2 + τ/dt 线性平移，τ=4.5s 预测 696 步贴着 700 上限；
13s 放宽预算到 2000 步即恢复 12/12。报告不得把 5s/13s 的 0/12 写成延迟鲁棒性极限。

## 确定性复核

- 每组 `--verify-determinism=full`（默认）双跑逐位一致（数据集、奖励、episode 指纹）。
- 延迟单测 4/4 通过：`latency_quantizes_to_whole_ticks`（1.3s→78 tick）、
  `latency_queue_holds_home_then_executes_in_order`、
  `deep_space_fields_default_to_legacy_identity`、`lunar_sampling_preset_loads_and_runs_low_gravity`。

## 顺带修复的 bug

采集 CLI 对 bin_pick 等新任务家族直接 panic：`TaskKind::parse` 只覆盖冻结三件套
（reach/pick_place/push），CLI 却用它解析 spec.task.id。已改走注册表
`task_entry(&spec.task.id).phrase`（`embodied_sim_collect.rs`），bin_pick/stack/drawer
等家族可正常采集。此前月面预设从未被采集 CLI 真跑过，这是首跑暴露的。

## report-only 判据建议（GLM 辅助，人工审校）

1. **建议建 lunar@v1 协议（配置档，非代码分叉）**：钉死 g=1.62、τ 单程且仅指令通道、
   FIFO 队列语义、dt=1/60、seed 集、max_steps=f(τ)。理由是可比性——双跑逐位一致意味着
   未钉住的配置差异会可复现地产生不同数字。凡 τ>0 或 g≠9.8 的结果必须带协议标签。
2. **max_steps 随延迟缩放**：`max_steps = ceil(T₀ + τ/dt) + margin`，
   T₀=426（本基线实测），margin ≥60 tick 或 ≥10%·T₀。闭环策略不得复用此 T₀，须自测。
   拟合仅在 τ≤4.5s 验证，不外推。
3. **先 report-only，不设硬闸**：开环基线对延迟天然免疫，本数据只能证明管道语义正确，
   不能证明闭环策略的延迟鲁棒性。硬闸等闭环策略数据出来再定。
4. 截断 episode 单列计数；成功步数均值只对成功 episode 统计。

## 下一步建议

1. **闭环策略测试**（真正的延迟考验）：BC/PPO 策略在 A/B 两组对照，指标 = 同 τ 下
   相对开环的成功率差；补「指令+观测双延迟」矩阵（开环免疫、闭环不免疫，须分开报告）。
2. 边界 τ（4.5s 附近）扩到 ≥30 集或逐 seed 全列（n=12 时 9/12 的 Wilson CI 约 [47%,91%]）。
3. 队列语义消融：FIFO vs latest-wins（闭环消费陈旧指令可能振荡）。
4. lunar@v1 协议落地后，把 A 组 12 集指纹登记为回归基线。

## 用量

GLM 1 次调用（判据建议初稿），消耗 7,934 Token。数据与结论经实跑核对，GLM 未参与数据生成。
