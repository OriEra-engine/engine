# RFC 0004 — L2 种子化随机源：一帧一条有序流

- 状态 / Status: **已实现（v1，2026-11-30）**
- 影响契约 / Contract: `oriera_core::FrameCtx` 新增 `rng` 字段；`Scheduler::with_rng` / `Scheduler::rng`；新 `oriera_core::SeedRng`
- 性质 / Nature: 加法式能力，但 `FrameCtx` 是公开结构体——外部手写字面量构造点必须补字段（引擎内 34 处已补）
- 关联 / See also: #84、#66（固定 dt）、#156 / #166（回放包与 run ledger）、RFC 0003

## 动机 / Motivation

#66 把 `dt` 钉死之后，「同一串命令 → 同一个世界」只差最后一块：**随机**。

先把现状说准（2026-11-30 全仓复核）：

- 引擎里**没有** `rand` / `thread_rng` / `getrandom` / 系统时间直调随机；
- 两个真实随机消费者都自带种子：`InferSystem::with_seed`、`scene_planner` 的
  `Lcg::new(seed)`；
- 但**没有引擎级契约**：新系统想加一点随机（NPC 选择、抖动、程序化摆放）
  没有任何统一入口，最省事的写法就是 `rand::random()`——一旦发生，回放
  静默失效，而 CI 看不出来。

#84 要的不是「再加一个 RNG 库」，是**把随机变成一条可记录的帧输入**，并让
「同 seed 两次离线运行逐位一致」成为可执行的验收。

## 提议 / Proposed Change

### 1. `oriera_core::SeedRng`

SplitMix64，一个 `u64` 状态，无分配、无平台依赖、wasm 可用：

- `from_seed(seed)`：确定性流，跨平台同序；
- `from_entropy()`：进程内不重复的默认种子（时间 ⊕ 栈地址 ⊕ 计数器），
  只服务「没要求复现」的应用；
- `next_u64` / `next_f32`（`[0,1)`，取高 24 位，不会舍入到 1.0）/
  `below(n)`（Lemire multiply-high）；
- `fork(stream)`：派生独立子流（每个 NPC 一条），不推进父流；
- `seed()` / `draws()`：进台账、进断言。

不是密码学 RNG，也不假装是；它只需要可复现。

### 2. 调度器与帧上下文

- `Scheduler::with_rng(seed)` 钉住种子；不调用则 `from_entropy()`——**加法式
  默认**，既有应用行为不变。
- `Scheduler::tick` 每帧把 `Some(&self.rng)` 放进 `FrameCtx::rng`；手写上下文
  （测试、直接 `System::run`）填 `None`。
- 契约：**抽序 = 系统注册顺序**。同一帧里 A 先抽、B 后抽，回放必须保持同序；
  中途增删系统会改变后续随机数，跟固定 dt 下改系统顺序会改世界是同一条规则。
- `None` 的语义是「本帧没有可用随机源」，系统不得退回系统随机（CI 静态检查
  兜底 `rand`/`thread_rng`/`Math.random`）。

## 验收 / Acceptance

单测（`oriera-core`）：

1. 同 seed 前 64 个 `u64` 完全一致，`draws` 计数一致；
2. 异 seed 立即分叉；seed 0 不退化为常数；
3. `next_f32` 一万次全在 `[0,1)`；`below(6)` 覆盖六个桶；
4. `fork` 同 stream 同序、异 stream 异序、不推进父流；
5. 两次 `from_entropy` 进程内不撞种子。

集成测试（`oriera-agent/tests/reproducibility.rs`，真栈：
`Scheduler` + `InferSystem` + `PhysicsSystem`，120 帧）：

6. 同 seed 两次离线运行：**逐帧 `state_hash` 相同、逐次 draw 相同**；
7. 异 seed：draw 序列不同，但**不消费随机**的系统世界哈希完全相同（加法式）；
8. 消费随机（tick 30 用 `ctx.rng.below(1000)` 生成 nudge）：同 seed 轨迹
   一致、异 seed 分叉，且与不消费随机的运行不同。

## 边界 / Boundary

- **不覆盖线程内随机**：后台线程（如异步推理）有自己的时序，v1 不把
  `ctx.rng` 跨线程共享；需要复现的线程必须 `fork` 出独立流并把抽取值记进
  台账（`run-ledger` 预留 `harvest` 槽位）。
- **不覆盖 kernel.js**：JS 侧没有本仓的 driver；格式与算法（SplitMix64、
  注册顺序、取位规则）写死在这份 RFC 里，等第二个实现出现再谈跨端逐位一致。
- **不改变现有随机消费者**：`InferSystem` 继续用自己的 `with_seed` LCG，
  `scene_planner` 继续用自己的 LCG——它们是系统内部状态，不属于帧流；
  本 RFC 只提供「帧级共享流」这一条通道，不强行迁移（迁移会改既有世界，
  破坏 golden）。
- **`FrameCtx` 是公开结构体**：新增字段对外部手写构造点是源级破坏。引擎内
  34 处已补 `rng: None`；下游壳按 0.x 版本说明升级。

## 备选方案与否决 / Alternatives

- **把 RNG 放进 `Grants`**：语义错误——配额是算力切分，不是随机源。
- **系统各自 `with_seed`，不要帧流**：现状就是这样，问题是新系统没有统一
  入口，且「谁先抽」没有契约；帧流把顺序也钉住。
- **`Arc<Mutex<Rng>>`**：跨线程共享会引入调度依赖，回放不再确定；用
  `Cell` + 单线程帧循环，线程用 `fork`。
- **`rand` crate**：算法/版本变化会跨构建改序列，且 wasm/依赖成本不划算；
  40 行 SplitMix64 足够。

## 兼容规则 / Compatibility

`SeedRng` 的算法、取位、`fork` 派生规则是**可复现契约**：任何变化都要升
`oriera.run-ledger` 的版本并在 RFC 里写迁移。`FrameCtx` 后续只允许加法字段，
且新字段必须有 `None` 语义，保证旧构造点可机械补齐。
