# 成功判据与确定性标准（SSD-1）

> 状态：Draft v1（2026-12-10）｜适用范围：`oriera-embodied` 全部任务判据、跨目标（native / wasm）一致性、
> 以及一切对外声称「成功率」的产物（BP、金标、benchmark 报告）。
> 关键词：**MUST / MUST NOT / SHOULD / SHOULD NOT / MAY** 按 RFC 2119 解释。
> 每条条款都带 `验收`：一句话说明「用什么可执行的东西证明它成立」。做不到可测的条款不收。

本文分三块：**调研（§1–§2，业界实际实现 + 可点回原文的链接）**、**规范（§3–§5）**、**取舍与现状（§6–§7）**。
写这份文档的直接动因是 `docs/DETERMINISM.md`：seed 66546 上 native 成功、wasm 失败，逐步归因到 f32 累加顺序
在接触事件上放大。那次调查暴露出两件事——我们的判据是瞬时的、我们的确定性只有「同目标逐位」——
所以先立标准，再动代码。

---

## 1. 调研：业界怎么判成功

七项，全部读了源码（不是文档、不是二手博客）。表格里每个数字都能在对应链接里逐字看到。

| # | 对象 | 判据在哪 | 关键阈值（原码字面量） | 静止条件 | 滞回 |
| --- | --- | --- | --- | --- | --- |
| B1 | Gymnasium | `gymnasium/core.py` `Env.step` 的 terminated/truncated | CartPole `x_threshold = 2.4`、`theta_threshold_radians = 12 * 2 * pi / 360` | 无 | 无 |
| B2 | Meta-World | 各任务 `evaluate_state` 产出的 `info["success"]` | peg-insertion-side `TARGET_RADIUS: float = 0.07`（`success = float(obj_to_target <= 0.07)`）；pick-place `_TARGET_RADIUS 0.05`；assembly `aligned = radius < 0.02` 且 `hooked = pos_error[2] > 0.0` | 无 | 无 |
| B3 | robosuite | 各环境 `_check_success()` | lift `return cube_height > table_height + 0.04`；stack 同样 `+ 0.04` | 无 | 无 |
| B4 | ManiSkill | `pick_cube.py` `evaluate()` | `goal_thresh = 0.025`；`is_robot_static = self.agent.is_static(0.2)`；`"success": is_obj_placed & is_robot_static`；抓取 `min_force 0.5 N`、`max_angle 85°` | **有**（qvel ≤ 0.2） | 无 |
| B5 | RLBench | `rlbench/backend/task.py` `success()` | 条件合取，检测走 `ProximitySensor`；阈值在 PyRep 侧，本仓库内无数字 | 无 | 无 |
| B6 | Isaac Lab | `TerminationManager.compute()` | `time_out` 类归 `truncated_buf`，其余归 `terminated_buf`；仓库内无 settle/静止终止项 | 无 | 无 |
| B7 | LeRobot | `src/lerobot/rl/eval_policy.py` | `logging.info(f"success rate {sum(sum_reward_episode) / len(sum_reward_episode)}")` | 无 | 无 |

来源（全部为带 commit sha 的 permalink，2026-12-10 抓取）：

- B1 [gymnasium/core.py#L81-L108](https://github.com/Farama-Foundation/Gymnasium/blob/87e6a07ddda432501f58c50c830cd0c6bb68f19b/gymnasium/core.py#L81-L108)；[cartpole.py#L136-L138](https://github.com/Farama-Foundation/Gymnasium/blob/87e6a07ddda432501f58c50c830cd0c6bb68f19b/gymnasium/envs/classic_control/cartpole.py#L136-L138)
- B2 [sawyer_xyz_env.py#L630-L642](https://github.com/Farama-Foundation/Metaworld/blob/f64d245e75fdb4387a70bcf4ae520e8ec2afca93/metaworld/sawyer_xyz_env.py#L630-L642)（`# step will never return a terminate==True if there is a success`）；[sawyer_peg_insertion_side_v3.py#L17](https://github.com/Farama-Foundation/Metaworld/blob/f64d245e75fdb4387a70bcf4ae520e8ec2afca93/metaworld/envs/sawyer_peg_insertion_side_v3.py#L17)；[sawyer_assembly_peg_v3.py#L155-L181](https://github.com/Farama-Foundation/Metaworld/blob/f64d245e75fdb4387a70bcf4ae520e8ec2afca93/metaworld/envs/sawyer_assembly_peg_v3.py#L155-L181)
- B3 [lift.py#L433-L444](https://github.com/StanfordVL/robosuite/blob/5ce6643f3092639d08f7b0f90ed1c6a84f50552c/robosuite/environments/manipulation/lift.py#L433-L444)（`0.04` 硬编码在函数体里，不是 kwarg 默认值）
- B4 [pick_cube.py#L147-L159](https://github.com/haosulab/ManiSkill/blob/62ff3a5896b4d5b4cf0ac4c8d79afe600c9404a3/mani_skill/envs/tasks/tabletop/pick_cube.py#L147-L159)
- B5 [task.py#L287-L300](https://github.com/stepjam/RLBench/blob/02720bba4c73fe02eb75df946b8791b806028a9d/rlbench/backend/task.py#L287-L300)
- B6 [termination_manager.py#L152-L179](https://github.com/isaac-sim/IsaacLab/blob/ebbb847ebb994c16281332e8ed08c1a09ef43ed2/source/isaaclab/isaaclab/managers/termination_manager.py#L152-L179)
- B7 [eval_policy.py#L39-L53](https://github.com/huggingface/lerobot/blob/7317d6a0d3891c3d338e7287a504b279045e3846/src/lerobot/rl/eval_policy.py#L39-L53)

三条读出来的判断：

1. **`terminated` 与 `truncated` 的语义在 Gymnasium 里就分开了**（MDP 终端 vs 外部截断），但**下游基准普遍不用这个区分表达成功**：Meta-World 干脆永不因成功终止（成功只进 `info`），Isaac Lab 只把 `time_out` 归到 truncated。
   → 成功在多数框架里是**观测指标**，不是**终止事件**。这个设计有代价：判据错了不会影响训练，只会污染报表。
2. **只有 ManiSkill 在成功判据里带静止条件**（`is_obj_placed & is_robot_static`）。其余六项的 place/lift 类判据都是「瞬时位置/高度布尔量」。
3. **七项调查里没有一项有滞回**（RLBench 的 `FollowCondition` 有 `delta_limit` 带宽，但取证的两个任务没用它）。成功率因此对「贴边样本」天然敏感——这正是我们 seed 66546 踩的坑，业界只是没报出来。

## 2. 调研：确定性承诺到哪一级

| # | 对象 | 口径 | 原文要点 | 开关/条件 |
| --- | --- | --- | --- | --- |
| D1 | Rapier 默认 | 同机同版本 | `locally deterministic`…`doing this on two different computers may result in completely different results` | 无 |
| D2 | Rapier 跨平台 | 跨平台逐位 | 需**同时**满足：开 `enhanced-determinism`、目标严格 IEEE 754-2008、超越函数走 nalgebra `ComplexField/RealField`；`simd8` 与 `enhanced-determinism` 互斥（`compile_error!`） | `enhanced-determinism = ["simba/libm_force", "parry3d/enhanced-determinism"]` |
| D3 | Rapier wasm 绑定 | 跨平台逐位 | `The WASM/Typescript/JavaScript version of Rapier is fully cross-platform deterministic` | js/wasm 绑定层 |
| D4 | Box2D | 未声明前提 | README 只有裸标签 `Cross platform determinism`；源码只谈「接触/岛顺序与线程数无关、逐次可复现」 | 无 |
| D5 | PhysX | 同平台 | `results ... will be identical between runs if simulating the exact same scene ... on the same platform`；`Results can vary between platforms due to differences in hardware maths precision and … how the compiler reoders instructions` | `eENABLE_ENHANCED_DETERMINISM` 只保证 island 间不干扰 |
| D6 | MuJoCo | 单版本·同架构 | `Exact reproducibility is only guaranteed within a single version, on the same architecture` | 无 |
| D7 | WebAssembly | 规范层面 | 浮点用 IEEE 754 binary 格式、round-to-nearest-even；有显式 `fma`（单次舍入），常规运算**未**规定 mul+add 收缩，`frelaxed_madd` 可融可不融，deterministic profile 要求**不融**；**NaN 位模式不固定**（payload 传播「允许但不要求」，非规范输出 payload 非确定性选取） | — |
| D8 | Rust `f32::mul_add` | 逐位 | `guaranteed to be the rounded infinite-precision result … fusedMultiplyAdd and guaranteed not to change` | 显式调用才融合 |
| D9 | LLVM fast-math | 逐位 | `contract` 允许 FMA 收缩但**不**允许重结合；`reassoc` 允许代数重结合且 `may dramatically change results` | 默认两个都关 |
| D10 | rustc | — | `-C target-feature=+/-<feature>` 控制 target feature（含 FMA 类），文档明确 `Using this flag is unsafe`；**未在已发布文档里找到 `-Z fast-math`** | — |

来源：

- D1/D2/D3 [determinism.mdx#L12-L77](https://github.com/dimforge/rapier/blob/475caa3ff4646fd9a796b67d14116256f4962bc7/website/docs/user_guides/templates/determinism.mdx#L12-L77)
- D2 [crates/rapier3d/Cargo.toml#L76](https://github.com/dimforge/rapier/blob/475caa3ff4646fd9a796b67d14116256f4962bc7/crates/rapier3d/Cargo.toml#L76)；[src/lib.rs#L19-L22](https://github.com/dimforge/rapier/blob/475caa3ff4646fd9a796b67d14116256f4962bc7/src/lib.rs#L19-L22)；`libm_force` 的机制见 [simba/wide_simd_impl.rs#L1002-L1028](https://github.com/dimforge/simba/blob/16a77ffd653f5842028c53681460e20386428966/src/simd/wide_simd_impl.rs#L1002-L1028)
- D4 [box2d README#L50](https://github.com/erincatto/box2d/blob/1b7aa84014e40caeb90cd80523d08f1473a2ebbc/README.md#L50)；[src/contact.c#L19-L22](https://github.com/erincatto/box2d/blob/1b7aa84014e40caeb90cd80523d08f1473a2ebbc/src/contact.c#L19-L22)
- D5 [RigidBodyDynamics.html#L625-L628](https://github.com/NVIDIAGameWorks/PhysX/blob/a2c0428acab643e60618c681b501e86f7fd558cc/physx/documentation/PhysXGuide/Manual/RigidBodyDynamics.html#L625-L628)；[BestPractices.html#L557](https://github.com/NVIDIAGameWorks/PhysX/blob/a2c0428acab643e60618c681b501e86f7fd558cc/physx/documentation/PhysXGuide/Manual/BestPractices.html#L557)
- D6 [doc/computation/index.rst#L2476-L2490](https://github.com/google-deepmind/mujoco/blob/0fd1b03cd49a43a7fa7e03daad771981ce75cca8/doc/computation/index.rst#L2476-L2490)
- D7 [exec/numerics.html#aux-ieee](https://webassembly.github.io/spec/core/exec/numerics.html#aux-ieee)、[#op-fma](https://webassembly.github.io/spec/core/exec/numerics.html#op-fma)、[#aux-nans](https://webassembly.github.io/spec/core/exec/numerics.html#aux-nans)（WebAssembly 3.0，2026-12-08）
- D8 [std/primitive.f32.html#method.mul_add](https://doc.rust-lang.org/std/primitive.f32.html#method.mul_add)
- D9 [LLVM LangRef #fastmath](https://llvm.org/docs/LangRef.html#fastmath)
- D10 [rustc codegen-options #target-feature](https://doc.rust-lang.org/rustc/codegen-options/index.html#target-feature)

**对我们最重要的一条**：Rapier 声称 wasm 版「fully cross-platform deterministic」，但这是**有前提的**（D2 三条 + 不开 simd8）。
我们在 `docs/DETERMINISM.md` §4 做的对照实验证明：**只开 `enhanced-determinism` 不足以让我们两端逐位一致**
（跨目标 reset 差仍是 1.118e-07、18/21 分量相同），而且它会把 native 自己的结局也改掉。
所以要么我们的条件没配齐（例如引擎侧仍直接调用 `std` 的超越函数、或 `nalgebra` 的 f32 累加顺序不在该开关管辖内），
要么 Rapier 的声明覆盖不到这条路径。这是 T3 的待办，不是现在能一句话结案的。

## 3. 调研：可复现性制度侧承诺

| # | 对象 | 口径 | 原文要点 |
| --- | --- | --- | --- |
| R1 | MLPerf Inference rules | 容差带 | `The only forms of acceptable non-determinism are: Floating point operation order / Random traversal of the inputs / Rounding`；随机数必须**固定种子 + mt19937**；准入门是精度带（如 `97% of validated Q4_K_M reference, 3% one-sided band`） |
| R2 | MLPerf 提交规则 | 可得性 | `The source code must be sufficient to reproduce the results of the submission`；每个构件须用 commit hash / tag / PR / 版本唯一标识 |
| R3 | MLPerf Training rules | 容差带 | 初始权重来源须可复现；规则承认评测方差（`very high evaluation variance`） |
| R4 | NeurIPS Paper Checklist | 披露 | `(a) Did you include the code, data, and instructions needed to reproduce the main experimental results`；`(c) Did you report error bars (e.g., with respect to the random seed after running experiments multiple times)?` |
| R5 | PyTorch | 不保证 | `Completely reproducible results are not guaranteed across PyTorch releases, individual commits, or different platforms.` |
| R6 | JAX | 不保证 | `The exact values of numerical operations are not guaranteed to be stable across JAX releases. In fact, exact numerics are not necessarily stable at a given JAX version, across accelerator platforms, within or without jax.jit` |

来源：R1 [inference_rules.adoc @ d3eba2f](https://github.com/mlcommons/inference_policies/blob/d3eba2f21026d868ad65cdcad2bb81e4a17ce3d3/inference_rules.adoc)（注：任务书里预期的 `mlcommons/inference/rules.adoc` 在 master/main 与 v3.1–v5.1 标签下均 404，规则正文实际在 `inference_policies` / `policies` / `training_policies` 三个仓库）；R2 [submission_rules.adoc @ 45b8b62](https://github.com/mlcommons/policies/blob/45b8b625425295cdde53c4b969149ea6c4c4d084/submission_rules.adoc)；R3 [training_rules.adoc @ 14bc89f](https://github.com/mlcommons/training_policies/blob/14bc89fe00691a5181f401bd67dc242dc928b205/training_rules.adoc)；R4 [NeurIPS 2024 论文补充材料（Paper Checklist）](https://proceedings.neurips.cc/paper_files/paper/2024/file/a291dad965af9bc2e39ffeb2ca1c6dc0-Supplemental-Datasets_and_Benchmarks_Track.pdf)；R5 [pytorch.org/docs/2.15/notes/randomness.html](https://pytorch.org/docs/2.15/notes/randomness.html)；R6 [jax docs/api_compatibility.md @ 53a5d77](https://github.com/jax-ml/jax/blob/53a5d777edf99e0c369f119aeb80bb7889943f73/docs/api_compatibility.md)。

**没找到的**（如实记录，不编）：JAX 现行 FAQ 里没有「Is JAX deterministic?」这一条目（试过 faq.html 正文零命中、faq.rst 源码）；
rustc 已发布文档里没有 `-Z fast-math` 选项说明（`unstable-options.html` 在 stable/beta/nightly 均 404）；
Isaac Lab 仓库里没有「settle / 静止判定」的终止项实现（只有脚本 phase 名与注释）；RLBench 的距离阈值数字不在 RLBench 仓库（在 PyRep 传感器侧）。

## 4. 规范 · 成功判据（SS）

### SS-1 任务类别 MUST 显式声明

每个任务 MUST 在 `task.id` 的版本文档里声明它属于下列三类之一，且判据形态由类别决定：

| 类别 | 语义 | 判据形态 |
| --- | --- | --- |
| `place` | 把物体**放**到目标，且放稳 | 位置容差 **AND** 静止条件（SS-2）**AND**（若声明）姿态容差 |
| `reach` | 末端执行器到达目标附近 | 瞬时距离即可（允许无静止条件） |
| `pass-through` | 途经/掠过某个区域，不要求停留 | 只作为**过程指标**输出，MUST NOT 计入成功率 |

- `place` 与 `reach` MUST 各自有独立的 success 通道（不许共用一个谓词再靠阈值区分）。
- `pass-through` MUST 在 report 里单独成列（如 `pass_through_rate`），MUST NOT 与 `success_rate` 相加或混算。
- 验收：任务注册表里每个 `task.id` 有一行 `class: place|reach|pass-through`；`eval_report.json` 分列输出。

### SS-2 `place` 类 MUST 含静止条件

`place` 的 success MUST 由「位置容差」与「静止窗口」两部分合取，禁止只用瞬时距离：

```
place_success(t) =  d_obj_goal(t) < tol_place                       # 位置
                 AND ‖v_obj(t)‖ ≤ v_rest                            # 速度
                 AND ∀ τ ∈ [t−N+1, t]: 上面两条同时成立              # 连续 N 个 tick
```

- `v_rest` MUST 写进 spec（`task.params.rest_speed`），`N` MUST 写进 spec（`task.params.rest_steps`），
  还 MUST 有「已松爪」这一半（`task.params.release_below`）——静止但还夹着不算放置完成。
- 静止计数器 MUST 在任一动 tick 归零（"扔下去还在滚" 永不计数）。
- 默认值 MUST 满足 `v_rest ≤ 0.02 m/s`、`N ≥ 3`（`dt ≈ 1/60 s` 下即 ≥ 50 ms 驻留）。
- **这套形态在本仓库已经落地**（`@v2` 任务族）：`rest_speed` 默认 `0.01`、`rest_steps` 默认 `10`、
  `release_below` 默认 `0.5`，计数器 `still_steps` 逐 tick 复位，并有「松爪 + 静止才 fired」的用例
  （`pick_place@v2` 传送方块到目标后断言 success 只在 `≥ rest_steps−2` 步之后触发）。
  本文不是发明，是把既有实现**升格为唯一合法形态**。
- `terminate_on_success = false` 时，报告 MUST 双列 `success_once_rate` / `success_at_end_rate`
  （两者已在 `eval.rs` 实现并在 baseline 里输出；语义：一次达成 vs 终点仍在成功态）。
- `@v1` 任务族 MUST 冻结：MUST NOT 再扩字段、MUST NOT 用于新的对外成功率声明；它们只作为历史金标存在。
- 验收：G-06 的「穿越后继续跑」探针（`terminate_on_success=false` 路径既能反证 SS-2，也能给出 dwell 分布）。

> **为什么这一条是硬的（本仓库的实测证据）**：seed 66546（`pick_place@v1`）的 native 成功发生在 `step 341`，
> 那一刻方块正以 **11.05 mm/tick ≈ 0.66 m/s** 下落，`d_obj_goal = 0.084458`（阈值 0.09），
> 且整个 episode 里 `d_obj_goal < 0.09` **只出现这 1 个 tick**——首次穿越即终止，
> 「它到底有没有放稳」在 v1 语义下**不可判定**。一个不可反证的 success 不是判据，是巧合。
> 这正是 `@v2` 后来把「松爪 + 连续 10 tick 准静止」写进判据的原因；本文把它固化成标准。

### SS-3 判定 MUST 有滞回与最小驻留

- 进入阈值 `tol_in` 与退出阈值 `tol_out` MUST 分开：`tol_out = tol_in + h`，`h > 0`。
- `h` MUST ≥ 2 × 同条件重复运行的稳态抖动（标准差的 3 倍），并在 spec 里记录 `h` 的取值依据。
- 一旦判定成功，成功状态 MUST 通过最小驻留窗口 `N` 之后才可撤销（防抖），撤销 MUST 只影响后续 tick，不回溯改写历史 success。
- 验收：同一 seed 在 `k=8` 次独立进程运行下，success 判定序列 MUST 逐位相同（T1），
  且「距 `tol_in` 小于 `h` 的边界样本」在 8 次里判定 MUST 一致（否则 `h` 偏小，需重标）。

### SS-4 容差 MUST 来自 contract，且随 `spec_hash` 变化

- 容差 MUST 只出现在 spec 的 `task.params`（现有 `goal_xz_tol / goal_y_min / goal_y_max / reach_radius` 即是），
  MUST NOT 以字面量形式出现在 `embodied_env/tasks.rs` 的判据函数里（robosuite 的 `+ 0.04` 就是反例）。
- 任何容差变化 MUST 改变 `spec_hash`（现有 `SceneSpec::spec_hash` 已把 `task.params` 纳入折叠）。
- 验收：`--set task.params.goal_xz_tol=<0.09+ε>` 后 `spec_hash` MUST 与 `c90869dcf6a04875` 不同（G-02）。

### SS-5 容差的量级 MUST 落在标定带内

- `place` 的 `tol_place` SHOULD 满足 `1.0 × r_obj ≤ tol ≤ 2.0 × r_obj`（`r_obj` 为物体特征半径，立方体取半边长）。
  理由：对标量级见 §2 —— Meta-World 0.05/0.07、ManiSkill 0.025、robosuite 0.04（高度）都在「物体自身尺度」附近；
  我们当前的 `goal_xz_tol = 0.09` 对应 `r_obj = 0.025`（5 cm 立方体），即 **3.6 × r_obj**，是这一组里最宽的。
- 超越该带的容差 MUST 在 spec `meta.notes` 里写明理由（例如任务本身要求粗放置），否则评审 MUST 拒绝。
- 收紧容差 MUST 以**新任务版本**（`pick_place@v2`）落地，MUST NOT 原地改 `@v1` 的数值。
- 验收：`scripts` 里对全部 spec 的审计（G-07），输出 `tol / r_obj` 比值表。

### SS-6 `place` 的高度带 MUST 与「静止高度」一致

- `goal_y_min` MUST NOT 低于物体在支撑面上的静止高度；`goal_y_max` MUST NOT 高于「抓取后必然离开的高度带」。
- 验收：对每个 `place` spec，用静止探针测出 `y_rest`，断言 `goal_y_min ≥ y_rest − 1 mm`。
  当前 `pick_place@v1` 的 `goal_y_min = 0.5` 与桌面高度一致，符合；但 `goal_y_min` 与 `goal_y_max` 之间 0.12 的带宽**没有**被任何判据用到（判据是 3D 距离），属于冗余参数 → SHOULD 在 `@v2` 里重新定义或删除。

### SS-7 判据 MUST 可反证

- 每个 success 通道 MUST 有一个「负样本」测试：构造一个**必然不满足**的状态，断言 `success == false`。
- 每个 success 通道 SHOULD 有一个「贴边样本」测试：状态置于 `tol ± h` 两侧，断言滞回行为符合 SS-3。
- 验收：`cargo test` 里每个 task 至少 1 个负样本用例（现有 task 测试已覆盖可达性，但未覆盖「贴边/滞回」）。

### SS-8 成功率 MUST 以集为单位计数，MUST NOT 用奖励均值冒名

- `success_rate` MUST = 成功集数 / 总集数；MUST NOT 用「每集累计奖励的均值」代替（LeRobot 的 `success rate` 就是后者，见 B7）。
- 报告 MUST 同时给出**样本量**与**误差棒**（Wilson 区间或 bootstrap），单集结果 MUST 标注为 `n=1，不构成成功率`。
- 当 `terminate_on_success = false` 时 MUST 同时报 `success_once_rate` 与 `success_at_end_rate`，且两者 MUST NOT 互相替代。
- 验收：`eval_report.json` 里 `success_rate` 字段与「逐集 success 布尔之和 / 集数」严格相等（G-08 断言）。

## 5. 规范 · 确定性分级（DT）

三级，逐级更强。**我们当前在 T1（同目标逐位）+ T2 的部分条件**，不是 T2，更不是 T3。

| 级别 | 名称 | 定义 | 验收方法 |
| --- | --- | --- | --- |
| **T1** | 同目标逐位 | 同二进制、同机器、同工具链、同 spec：两次独立进程运行的 episode 指纹 v2 相等，且逐 step obs 轨迹的 sha256 相等 | 双跑断言（已有）+ trace sha256（G-01） |
| **T2** | 跨目标统计一致 | 同 spec、同 seed 序列，在 native 与 wasm 上：① 自由飞行段逐分量差 ≤ 1e-4；② 接触段后 `d_obj_goal` 每 tick 差 ≤ 20 mm；③ 结局一致率 ≥ 11/12，且不一致的集**全部**登记在 `evidence/known-flips.json` | 对拍脚本（`compare_traces.py`）+ 台账校验（G-04/G-05） |
| **T3** | 跨目标逐位 | 两目标的 episode 指纹 v2 逐位相等，trace sha256 相等 | 与 T1 同一套断言，跨目标跑 |

### DT-1 T1 MUST 常绿

- 每个目标（native / wasm）MUST 各自通过「双跑逐位」；同一 spec_hash、同一工具链。
- 工具链变更（rustc / rapier / simba / nalgebra 版本）MUST 视为**重锚事件**：指纹变化须走 `physics-behavior-change` 流程并保留旧值。
- 验收：G-01。

### DT-2 T2 的四条可测量条件

1. **自由飞行段上界**：从 reset 到首个 `d_ee_obj < 0.08` 的 tick 之前，21 个 obs 分量的 `|Δ|` MUST ≤ `1e-4`。
   实测（66546，HEAD）：窗口 step −1…71，最大 `|Δ| = 2.15e-05`（step 16，`elbow.vel`）→ 余量 4.6×。
2. **接触段上界**：`d_ee_obj ≤ 0.08` 之后不设逐分量上界（接触本身对 1 ulp 不连续），改设物理可观测量上界：
   每 tick `|Δ d_obj_goal| ≤ 0.02 m`，且轨迹末态 `|Δ d_obj_goal| ≤ 0.02 m`。
   实测（66546）：接触段最大 `|Δ d_obj_goal| = 0.163 m`（step 257）→ **该集不满足**，故它必须是登记例外。
3. **结局一致率**：注册 course（12 集）上 `flip_rate ≤ 1/12 = 8.3%`；`flip_rate = |{seed: 结局不同}| / N`。
   实测：11/12 vs 10/12，`flip_rate = 1/12`（seed 66546）。
4. **例外必须登记**：每个 flip 集 MUST 在 `evidence/known-flips.json` 有一条记录，含 seed、spec_hash、证据文件路径、复核日期、复核人。
- 验收：G-04 + G-05。

### DT-3 T3 的前置条件（今天不满足，代价已估）

要达到 T3，以下四项 MUST 同时成立，缺一不可：

1. 开 `rapier3d/enhanced-determinism`（D2）——**单独开不够**，我们的实测已证（`DETERMINISM.md` §4）；
2. 引擎侧 MUST NOT 直接调用 `std` 的超越函数参与状态演算（D2 的第三条前提要求走 nalgebra `ComplexField/RealField`）；
3. MUST NOT 与 `simd8` 同时启用（Rapier 有 `compile_error!` 硬拦）；
4. 必须定位并钉住 `nalgebra/matrixmultiply` 的 f32 累加顺序（x86_64 SIMD 分块 vs wasm 标量），或把刚体链改 f64。

代价（量级，不承诺工期）：触碰物理核心 → 全量指纹重锚（course 12 集 + v1/v2 指纹 + 浏览器 bundle 重测 + 性能复测），
按本仓库既有 `physics-behavior-change` 流程走，属独立里程碑；且第 4 项是开放问题，不保证有解。

### DT-4 对外表述 MUST 与级别一致

- 声称「同目标逐位」MUST 带前缀：`T1`（并说明目标名）。
- 声称「跨目标一致」MUST 写 `T2`，且 MUST 附 `flip_rate` 与例外数量；**禁止**用「跨平台一致」这种没有级数的说法。
- MUST NOT 在任何对外材料里暗示 T3，直到 G-03（跨目标 sha256）真的常绿。
- 验收：BP/README 里的确定性表述 MUST 出现 `T1`/`T2` 字样（评审项，非脚本）。

### DT-5 切换对外口径的退出条件（并行运行，MUST 可机检）

v2 判据**不切对外口径，先并行跑**：同一批 seed、两套 spec、每跑一次记一行账
（`evidence/parallel-runs/index.jsonl`）。下面五条同时成立，才**允许讨论**切换；讨论之后仍要评审，对外表述仍受 DT-4 约束。

设在窗口里的台账行 MUST 满足：

1. **题面冻结**：窗口内每行的 `seeds` 逐项相同，`spec_hash_v1` / `spec_hash_v2` 各自不变；12 集规模时 `seeds` MUST 等于冻结课程集 `1000, 66538..66548`。MUST NOT 用某一族自己抽出来的集去比另一族。
2. **无新增翻转集**：每行 `summary.flips` 为空，且窗口内并集为空（`flips` = 同一 seed 上 v1 与 v2 结局不同）。
3. **无逐集损失**：每行 `summary.losses` 为空（v1 成、v2 败）。
4. **`success_at_end` 与 `success_once` 的差值稳定且可解释**：等长非终止轨迹上，"首成功过、但末 tick 已出区"的 seed 集在 v1 与 v2 之间 MUST 相同（同一份物理），集数 MUST ≤ `max(1, round(0.1 × episodes))`，且窗口内各行 MUST 相同。
5. **连续两个迭代**：窗口至少 2 行，且 `git.commit` 或日期不同——同一天同 commit 连跑两次不算两个迭代。

- 机检：`python3 scripts/parallel_exit_check.py`（逐条打印 PASS/FAIL 与 `ALLOW_DISCUSSION` / `BLOCKED`）；CI 的 `parallel-run-smoke` 腿以 `--allow-empty` report-only 跑它，防脚本腐烂。
- 违反任一条时 MUST NOT 在对外材料里出现「v2 更好/更稳」；v2 数字只出现在技术文档与台账里，并标注「并行运行中」。
- 本轮（2026-12-11）台账只有首行，MUST 视为「未达条件」。

## 6. 规范 · CI 门禁

必备门（PR 上 MUST 绿）与报告门（MUST 产出指标，不因数值失败；连续 3 次越过警戒线则升级为必备）。

| ID | 门 | 断言（具体数字） | 类别 |
| --- | --- | --- | --- |
| G-01 | 同目标双跑逐位 | native 与 wasm 各自 12 集双跑：`episode_fingerprints_v2` 全等；trace `sha256` 全等 | 必备（已存在） |
| G-02 | 容差入 contract | 改 `goal_xz_tol` 0.09 → 0.0901 后 `spec_hash != c90869dcf6a04875`；还原后相等 | report-only（已上线，`scripts/ssd_gates.py`） |
| G-03 | trace 旁路无副作用 | 同 seed 带/不带 `--trace`：`lerobot-v21/` 逐字节相同 + `eval_report.fingerprints` 相同 | report-only（已脚本化） |
| G-04 | 跨目标对拍 | 输出 `flip_rate`、自由段 `max|Δ|`、接触段 `max|Δd_obj_goal|`、结局一致率；`flip_rate` 劣于 1/12 时**红** | 报告 → 硬门（超限即红） |
| G-05 | 边界样本台账 | `evidence/known-flips.json` 每条：seed/spec_hash/证据路径/review 日期；条目数 ≤ `floor(N/12)`；路径存在 | report-only（台账已建，1 条） |
| G-06 | 静止探针 | 对 1 个成功集 + 1 个失败集跑「穿越后继续 120 tick」探针，输出 `‖v_obj‖` 与 `d_obj_goal` | 报告（SS-2 落地后升必备） |
| G-07 | 容差量级审计 | 全部 `place` spec：`tol / r_obj ∈ [1,2]`，越界必须在 `meta.notes` 有理由 | 必备（待加，当前 `pick_place@v1` = 3.6 会**失败** → 因此先以「审计报告 + 白名单」形态上线，见 §7） |
| G-09 | `parallel-run-smoke`：2 集双口径可跑通、台账 schema 合法、DT-5 判读脚本可执行（**不看数值**） | report-only（`continue-on-error`）；12 集全量用 `workflow_dispatch`（`parallel_full`） | report-only |
| G-08 | 成功率口径 | `eval_report.success_rate` == 逐集布尔均值（容差 1e-12）；`n=1` 时 MUST 标注不构成成功率 | report-only（已脚本化；`n=1` 标注字段 `success_rate_note` 已加） |

本轮把 G-02 / G-03 / G-05 / G-08 脚本化成 `scripts/ssd_gates.py`（阈值写死在脚本顶部常量，改阈值 = 改标准），
以 `continue-on-error: true` 的 `ssd-gates` 作业进 CI：**只出指标，不让 main 变红**。升级路径不变——
连续 3 次越过警戒线才转必备门。用法与首跑读数见 `docs/SUCCESS-OBSERVABILITY.md`。

措辞注意：G-07 现在如果写成硬门会立刻红（因为 `pick_place@v1` 是 3.6 × r_obj），所以它 MUST 以
「审计 + 白名单（`pick_place@v1` 在内）」的形式上线，`@v2` 落地后白名单清空、转硬门。这不是放宽标准，是给存量留迁移路径。

## 7. 取舍：为什么业界不追跨目标逐位，我们的瞬时判据是不是共同缺陷

### 7.1 为什么主流不追跨目标逐位

四条，都能从 §2/§3 的证据里读出来：

1. **他们的部署面是单平台**。MuJoCo 明说「单版本·同架构」（D6），PhysX 明说「同平台」且跨平台会因编译器指令重排而变（D5），
   PyTorch 明说「跨版本/跨平台不保证」（R5）。**没有跨平台交付需求，就没有跨平台逐位的动机。**
2. **逐位对学习目标没有收益**。训练要的是期望回报，浮点噪声在统计上被平均掉；MLPerf 干脆把「浮点运算顺序、输入遍历顺序、舍入」
   列为**可接受的非确定性**（R1），只要种子固定 + RNG 确定 + 指标落在容差带。
3. **逐位会把实现细节焊死**。LLVM 的 `reassoc` 明说会「dramatically change results」（D9）；要逐位就得放弃 SIMD 分块、
   放弃编译器优化（Rapier 甚至用 `compile_error!` 禁止 `simd8` 与 en-d 同开，D2）。这是性能与优化的硬代价。
4. **制度侧也只要求「可复现」= 可得性 + 容差**。NeurIPS checklist 问的是「代码/数据/超参/误差棒/算力有没有给」（R4），
   MLPerf 要求构件可唯一标识（R2），都不是逐位。

**我们为什么必须比他们严**：OriEra 的产品形态是「同一份引擎，native 与浏览器双端跑同一集」——
跨目标一致性不是研究洁癖，是**交付契约**（BP 里演示的 episode 必须能在浏览器里重放成同一个东西）。
Rapier 的 wasm 绑定声明（D3）说明这条路在物理引擎层面是**被承诺可以走通的**，所以我们不能拿「业界都不做」当借口；
但我们的实测（`DETERMINISM.md` §4）也说明**这条承诺有前提，前提没配齐就不成立**。这就是 T2/T3 分级的由来：
先把「统计一致」变成可测的合同（T2），再把「逐位」当攻坚目标（T3），而不是含糊地说「跨平台一致」。

### 7.2 瞬时距离判据是不是共同缺陷

**是缺陷，但要分清对谁有害。**

- 对**训练**基本无害：Meta-World 甚至规定 step 永不因成功终止（B2），成功只进 `info`；奖励里另有塑形项，
  判据的错误只会让 reward 曲线略微失真，不影响策略学到「把东西放过去」。
- 对**报表与对外承诺**有害：瞬时判据允许「高速掠过」算成功。我们的 seed 66546（`pick_place@v1`）就是活例——
  方块以 0.66 m/s 下落穿过判据球，被记成 success（`d_obj_goal < 0.09` 全程只出现 1 个 tick）。
  这个数字进了 `docs/GOLDEN-RECONCILIATION.md` 的 91.7%，也进了对外口径。
- 业界唯一的正面反例是 ManiSkill（B4）：`success = is_obj_placed & is_robot_static`，把「静止」写进判据。
  **我们自己也有正面反例**：`@v2` 任务族已经把「松爪 + 连续 10 tick 准静止」写进判据
  （`rest_speed 0.01` / `rest_steps 10` / `release_below 0.5`，见 SS-2）。
  也就是说：这个坑我们先踩了、也已经修了，只是 v1 判据仍冻结在金标里当历史基线。

所以结论不是「业界都这么干所以我们也可以」，而是：**瞬时判据在训练里可接受、在对外声称成功率时不可接受**，
而我们恰好同时持有这两种判据（v1 瞬时 / v2 静止）。SS-2 的作用是**禁止新增 v1 式判据**，并把对外数字的来源锁死在 v2 形态上；
`@v1` 的价值只剩「历史金标的锚」，MUST NOT 再被当作成功率口径。

### 7.3 我们比他们严在哪、松在哪

| 维度 | 业界 | 我们（现状） | 判定 |
| --- | --- | --- | --- |
| 容差绑定 contract | robosuite 字面量 `+0.04`、Meta-World 类常量 | `task.params` → `spec_hash` | **严**（可审计、可复现） |
| 同目标双跑逐位 | 少见成文 | 12 集双跑断言常绿 | **严** |
| 跨目标对拍 | 基本没有（除 Rapier 自家声明） | 有逐步对拍脚本 + 证据 JSON | **严** |
| 判据进 CI | 无 | 有负样本测试 | **严** |
| 容差量级 | 0.025–0.07（≈1×r_obj） | **0.09 = 3.6×r_obj** | **松** |
| 静止条件 | ManiSkill 有，其余无 | `@v2` 有（松爪 + 连续 10 tick 准静止）；`@v1` 无 | **v2 与 ManiSkill 同严；v1 松** |
| 滞回 | 全无 | **无** | **松**（与业界齐平，但这是我们自己要补的） |
| 误差棒 | NeurIPS 要求报 error bars | 单点成功率，`n=12` 时给了 Wilson，`n=1` 时没标 | **松** |
| 成功率口径 | LeRobot 用奖励均值冒名 | 逐集布尔 + `success_once/at_end` 双报 | **严** |

一句话：**我们在「可审计性」上领先业界，在「判据本身的物理严格性」上落后于 ManiSkill、与其余持平。**
这也是为什么这份标准的主体是 SS-2/SS-3/SS-5 —— 补的是后半段，而不是继续加固前半段。

## 8. 符合性现状（gap 表）

| 条款 | 现状 | 证据 | 下一步 |
| --- | --- | --- | --- |
| SS-1 类别声明 | **满足（标注已加，判据未改）** | `TaskClass{Place, Reach, PassThrough}` + `Task::class()`，10 个注册 id 钉在 `task_classes_match_the_declared_table`；`counts_as_success()` 让 `pass-through` 不进成功率。标注只进 `eval_report.task_class` 与 trace 边车 meta，不进 `spec_hash`、不进指纹 | `pass_through_rate` 单列（当前无 pass-through 任务） |
| SS-2 静止条件 | **满足（@v2）／冻结（@v1）** | `@v2`：`released_and_resting` = `gripper < release_below && still_steps >= rest_steps`，默认 0.5 / 10 tick，计数器逐 tick 复位，且有「fired 必在 rest_steps−2 之后」的用例；`@v1`：10 个 `success()` 全是瞬时谓词，66546 在 0.66 m/s 下落中被判成功 | 把「禁止新增 v1 式判据」写进评审；G-06 探针补 dwell 分布 |
| SS-4 容差入 contract | **满足** | `SceneSpec::spec_hash` 折叠 `task.params`；`tabletop-4dof-pick.json` 的 `goal_xz_tol` 等全在 params | 补 G-02 断言 |
| SS-5 容差量级 | **未满足** | `0.09 / 0.025 = 3.6` | `@v2` 收到 ≤ 0.05 |
| SS-6 高度带一致 | 部分 | `goal_y_min = 0.5` = 桌面；但 0.12 带宽未被判据使用 | `@v2` 重定义 |
| SS-7 可反证 | 部分 | 有任务单测，缺「贴边/滞回」用例 | 随 SS-3 |
| SS-8 成功率口径 | **满足** | 按集计 success；`eval_report` 有 Wilson 与 `success_once_rate` / `success_at_end_rate` 双列；G-08 已在 CI 上断言「`success_rate` == 逐集布尔均值」，`n=1` 带 `success_rate_note` | 把「报成功率必须带口径」写进评审清单 |
| SS-8b 课程集口径 | **满足** | 退化滤器从 `step < 5` 改判物理判据 `spawn_in_zone`（只读 reset 后未 step 的那一帧，与判据版本、episode 长度无关）：v1 课程集仍是 `1000, 66538..66548`，逐集步数与 `evidence/flip-rate-pick-place.json` 逐位相同；v2 课程集与之对齐同一批 12 个 seed（11/12，失败同为 `66541`）。证据 `evidence/course-set-degenerate-filter.json` | 报成功率 MUST 附 seed 列表；两族集不同 MUST 显式列出差异（`docs/SUCCESS-OBSERVABILITY.md` §10.1） |
| DT-1 T1 | **满足** | native `双跑逐位一致`；wasm 12 集 PASS；G-03 证明 `--trace` 旁路不碰数据集与指纹 | 常绿 |
| DT-1b 指纹金标账 | **v2 已分账；v1 锚较旧（未动）** | v2：`contracts/golden/embodied_fingerprints.pick_place_v2.json`，`spec_hash 6370fe7e8d94ba64`、12 集 11 成、`transitions 5323`、`features rigid3d+cam`、release profile，自检 `pick_place_v2_anchor_is_bound_to_its_own_spec_hash`；v1 锚 `embodied_fingerprints.v2.json` 逐字节未动（`engine_commit 35e3dad`、`transitions 4198`，今日 release 现跑 `4196`） | 刷新 v1 锚（`docs/GOLDEN-RECONCILIATION.md`）；两锚 `engine_commit` 不同，MUST NOT 互证「同一条轨迹」 |
| DT-2 T2 | **部分** | 自由段 2.15e-5 ✓；`flip_rate` 1/12 ✓（在限内，`scripts/measure_flip_rate.py` 复测：identity→ulp−1 与 identity→wasm 都只有 66546 翻）；**`@v2` 与 `@v1` 并排实测**：同 seed 集（1000,66538..66548）上 identity / ±1 ulp / 跨目标 wasm / 换构建四组，两族成功集与翻转集逐格相同（`flip_rate` 0.000 / 0.000 / 0.0833 / 0.0833），跨目标 `66546` 在 v2 下同为同一条轨迹、同样失败——见 `evidence/pick-place-v2-decision.json` 与 `docs/SUCCESS-OBSERVABILITY.md` §9；接触段 0.163 m ✗ → 已登记 `evidence/known-flips.json`（G-05 校验通过）；12 集 trace 已可一键生成 | 接触段阈值仍需 §5 的判据收紧（`@v2`）；退化滤器已改物理判据、v2 已独立立锚（§8.1），下一步是并行台账，不在本标准内定切口径 |
| DT-3 T3 | **未满足** | en-d 实验反而让 native 翻面 | 独立里程碑 |

### 8.1 v2 锚与课程集口径（2026-12-11）

两族的分账方式，细则见 `docs/SUCCESS-OBSERVABILITY.md` §10：

1. **锚按族分文件，MUST NOT 共用**。`spec_hash` 参与 v2 指纹折叠，同一 seed 在两族下的 episode id 与 v2 轴必然不同（实测 `1000` 在 v2 下是 `oriera.episode/1:281cd71faf747952`）。v1 用 `embodied_fingerprints.v2.json`，v2 用 `embodied_fingerprints.pick_place_v2.json`；拿一族锚证明另一族「也一致」属于误用。
2. **锚 MUST 标 profile**。debug 与 release 的物理读数不同（v1 12 集 debug 12/12、`transitions 3847`；release 11/12、`4196`），锚内 `command` 必须写明 `--release` 或用 `--debug` 显式声明。
3. **课程集 MUST 由物理判据决定**。退化/生成即入区的判据是「reset 后未 step 的那一帧是否已在区里」（`spawn_in_zone`），不是「episode 在几 tick 内结束」。按步数判会把判据版本偷带进课程集：v2 触发晚，spawn-in-goal 的集不被剔除，位移带抽不到，课程集静默换成 `1000..1011`。
4. **两族课程集 MUST 逐 seed 对齐后才可比较**。当前同为 `1000, 66538..66548`。任何一次比较 MUST 记录 seed 列表；集合变化 MUST 显式列出，MUST NOT 只报成功率。

## 9. 附录

### 9.1 本标准的测量可复现

所有引用的差值都能用一条命令重放（详见 `docs/DETERMINISM.md` §1）。
> 依赖提示：`docs/DETERMINISM.md` 与其中的 `--trace` / `dump_episode_trace.mjs` / `compare_traces.py`
> 由 PR #265（`investigate/seed-66546`）引入；本文按「#265 先合」写作，若顺序反过来，相关链接与命令先失效。

```bash
cargo run --release -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- \
  --task pick_place --episodes 1 --seed0 66546 --out out/det/nat --trace out/det/nat/trace.jsonl
node examples/15-embodied-sim/tools/dump_episode_trace.mjs --glue out/det/glue --seed 66546 --out out/det/wasm.jsonl
python3 examples/15-embodied-sim/tools/compare_traces.py --native out/det/nat/trace.jsonl --wasm out/det/wasm.jsonl
```

### 9.2 术语

- **自由飞行段**：从 reset 到首个 `d_ee_obj < 0.08` 的 tick 之前的窗口。取 0.08 是因为实测接触放大在 `d_ee_obj ≈ 0.072`（step 73）就已经发生，0.08 留了 8 mm 前置余量。
- **接触段**：自由飞行段之后的全部 tick。
- **flip_rate**：同一 spec、同一 seed 集合下，两个目标（或两个构建配置）结局不同的集数占比。
- **贴边样本**：`|d_obj_goal − tol| < h` 的集；本标准要求它们必须被登记并可复现地挡住抖动。


### 9.3 条款速查表

| 条款 | 一句话 | 现状 | 绑定门禁 |
| --- | --- | --- | --- |
| SS-1 | 任务 MUST 声明 place / reach / pass-through，三类判据形态不同，pass-through 不计成功率 | 满足（标注） | — |
| SS-2 | place MUST 含静止条件（`rest_speed` / `rest_steps` / `release_below`），`@v1` 冻结 | 满足（@v2） | G-06 |
| SS-3 | 进入/退出阈值 MUST 分开（滞回 `h`），成功撤销 MUST 有最小驻留 | 未满足 | — |
| SS-4 | 容差 MUST 只在 `task.params`，MUST 改变 `spec_hash` | 满足 | G-02 |
| SS-5 | `tol / r_obj ∈ [1,2]`，越界须在 `meta.notes` 说明；收紧走新版本 | 未满足（3.6×） | G-07 |
| SS-6 | `goal_y_min` MUST 不低于静止高度；未使用的带宽 SHOULD 删 | 部分 | — |
| SS-7 | 每个 success 通道 MUST 有负样本测试，SHOULD 有贴边测试 | 部分 | — |
| SS-8 | 成功率 MUST 按集计、MUST 报样本量与误差棒、`success_once/at_end` 双列 | 满足 | G-08（report-only 上线） |
| DT-1 | T1（同目标逐位）MUST 常绿 | 满足 | G-01、G-03 |
| DT-2 | T2（跨目标统计一致）四条可测量条件 | 部分 | G-04、G-05（台账已建） |
| DT-3 | T3（跨目标逐位）四个前置条件，代价已估 | 未满足 | — |
| DT-4 | 对外表述 MUST 带级数（T1/T2），禁止无级数的「跨平台一致」 | — | 评审项 |
| DT-5 | 切对外口径的退出条件：题面冻结 / 无新增翻转 / 无逐集损失 / at_end−once 差稳定可解释 / 连续两个迭代 | 未达（台账首行） | `scripts/parallel_exit_check.py`、CI `parallel-run-smoke` |

调研原始数据（38 条，含 permalink 与逐字引用）在 `evidence/ssd-1-survey.json`。

### 9.4 与其它文档的关系

- `docs/DETERMINISM.md`：seed 66546 的逐步归因与 en-d 对照实验，是本文 DT-2/DT-3 的数据来源。
- `docs/GOLDEN-RECONCILIATION.md`：12 集金标账；本文 SS-8 约束它的 `success_rate` 口径。
- `docs/BENCH-CONTRACT.md`：评测纪律（计时、容差双轨、无重试）；本文的 G-01/G-04 是它的物理侧特化。
- `docs/CI-GATE-LEDGER.md`：门禁红灯台账；新增门（G-02/G-03/G-05/G-08）上线后在此登记。
- `docs/SUCCESS-OBSERVABILITY.md`：G-02/G-03/G-05/G-08 的脚本用法、`success_once`/`success_at_end` 双口径、以及**用 trace 离线重算判据**（含把 `@v2` 判据套到现有 12 集上的对照）的操作手册。
