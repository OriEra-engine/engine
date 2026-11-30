# RFC 0003 — Run Ledger v1：把一局世界的输入流变成可回放文件

- 状态 / Status: **已实现（参考实现 v1，2026-11-30）**；`kernel.js` 侧未实现 driver，格式按可移植 JSON 设计
- 影响契约 / Contract: 新文件格式 `oriera.run-ledger/1`；`InferSystem::with_journal()` / `journal()` / `journal_dropped()`；`oriera_agent::run_ledger`
- 性质 / Nature: 加法式——新 crate 内模块 + 新示例 + 新 CI job，不改任何既有 wire 契约
- 关联 / See also: #166、#156（`oriera.replay-bundle/1`，见 [AUDITABILITY.md](../AUDITABILITY.md)）、#84

## 动机 / Motivation

#156 的 `oriera.replay-bundle/1` 回答的是「这次运行里 AI 说了什么、第三方
能不能离线验」——调用级审计。它不回答另一个问题：**世界为什么走到这一步**。

复现一个物理穿透、一次传送错位、一段命令被预算延迟吞掉，现在的做法是
「拿应用脚本 + 同一构建 + 祈祷时序一样」。缺的东西很具体：把**实际执行**
的输入流记下来，让任意一局可以离线重放，并在第一帧不一致处点名。

纯仿真路径本身是确定的（`PhysicsSystem` 无 RNG，只读 Gravity / TimeScale /
`ctx.dt`）。所以 v1 只需要记输入：种子、固定步长、逐条命令、逐帧状态哈希。

## 格式 / Format

`oriera.run-ledger/1`，JSON，字段顺序固定；浮点一律存 IEEE-754 位模式
（`f32` → 8 hex，`f64` 若出现 → 16 hex），避免 JSON 数字丢 `-0.0`、denormal
与 NaN payload。

```json
{
  "format": "oriera.run-ledger/1",
  "engine": { "version": "0.13.0", "target": "x86_64-windows" },
  "run": {
    "scenario": "cafe-particles",
    "frames": 120,
    "dt_bits": "3c088889",
    "seed": 7,
    "infer_seed": "9e3779b97f4a7c15",
    "level": "strict",
    "journal_dropped": 0
  },
  "commands": [
    { "seq": 0, "tick": 0, "op": { "op": "spawn", "n": 6 } },
    { "seq": 1, "tick": 20, "op": { "op": "nudge", "index": 2, "generation": 0,
                                    "fx_bits": 1050253722, "fy_bits": 3192704205 } }
  ],
  "states": [ { "tick": 0, "hash": "c80f7e58601c0275" } ]
}
```

- `commands` 按 `seq` 连续、`tick` 非降；`states` 每帧一条、`tick == index`。
- `op` 是内部标签枚举（`spawn` / `clear` / `set_gravity` / `teleport` /
  `count` / `set_speed` / `nudge` / `unknown`）。新增 op 时旧 reader 必须能
  按 `unknown` 跳过——这是 v1 的向前兼容承诺。
- `engine.target` 是信息性的：**逐位一致只对同构建 + 同 target 承诺**，
  跨平台浮点差异不在这份文件的 claim 里。
- `journal_dropped > 0`（日志触顶 `JOURNAL_CAP = 1<<20` 被截断）时 loader
  直接拒收——截断的输入流无法从第 0 帧重放，不能假装能。

## 语义 / Semantics

1. **命令在执行时入日志**，不是应用提交时。`InferSystem` 的预算延迟、合并、
   拒绝都发生在 drain 之前；日志记录的是 drain 后真正执行的命令，`tick`
   就是执行帧。回放按记录 tick 重新提交，因此复现的是运行时的真实顺序。
2. **种子是输入的一部分**。`infer_seed` 是 `InferSystem` 的起始种子；引擎
   其它随机源必须自带种子（如 `scene_planner` 的 `Lcg::new(seed)`），禁止
   直调系统随机——这条同时是 #84 的验收口径。
3. **台账不扰动指纹**。`World::state_hash()` 只覆盖 `live_count` +
   Position/Velocity 列，不含 resources/events，所以 `InferSystem` 加日志、
   额外持有 `SpawnedThisFrame` 都不会改变回放断言对象。
4. **两类失败分开**：结构/顺序/十六进制坏 → 「invalid ledger」，loader 拒收；
   全部合法但某帧哈希不符 → 「first divergence at tick N」。后者是真正的
   分歧报告，不掩盖成加载失败。

## v1 边界 / Boundary

- **不覆盖 L9 转录**：prompt/response 级证据归 `oriera.replay-bundle/1`
  （#156）。两份文件互补，不重复。
- **异步收割序不记**：schema 预留 `harvest` 槽位；同步世界可精确回放，
  异步世界可录制但不承诺逐帧一致（RFC 里写清，不靠读者猜）。
- **不承诺跨版本逐位一致**：包记 `engine.version`，跨构建重放出现分歧是
  预期内的；跨版本的调用级校验走 replay-bundle 的版本警告路径。
- **`kernel.js` 未实现 driver**：格式无 Rust 私有编码，双端可产可读；
  但「回放逐位一致」需要 JS 侧有与 `PhysicsSystem` 对位的确定性实现，
  等第二个 driver 出现再谈承诺。这一条明确写出来，避免「格式有了 =
  跨端可复现」的误读。

## 验收 / Acceptance（CI `run-ledger` job）

1. 同构建双跑 120 帧，两份 ledger **逐字节相等**（本地实测 8,854 B，
   SHA-256 `1C988A2C…D220C933`）；
2. `--replay` 输出 `replay PASS: 120/120`；
3. 改 `states[60].hash` → 必须报 `first divergence at tick 60`；
4. 改 `commands[0].op.n`（6→7）→ 必须报 `first divergence at tick 0`；
5. `journal_dropped = 1` → loader 必须报 `journal truncated` 并拒收；
6. 单测：全部命令变体 wire round-trip、`-0.0` / NaN payload 保真、seq/tick
   乱序与坏 hex 拒收、`journal` 开启与否世界哈希相同。

## 备选方案与否决 / Alternatives

- **记应用提交序**：错。预算延迟与合并让提交序 ≠ 执行序，回放会错帧。
  这也是本 RFC 最核心的一条取舍。
- **每帧全量世界快照**：包体巨大，且要为整个 `World` 做稳定序列化；
  v1 只存 64 位哈希，重放重建，8.8 KB / 120 帧的体量才可归档。
- **JSON 数字存浮点**：丢 `-0.0` 与 NaN payload，静默改写输入；用 bits。
- **先做 kernel.js**：JS 数字全是 f64，且没有物理对位实现，先做只能得到
  「格式能读」而不是「世界能回放」。先 Rust 参考实现，格式跨端，driver
  后补。

## 兼容规则 / Compatibility

`oriera.run-ledger/1` 是线格式契约：字段增删、排序规则、`op` 语义、hex
宽度任一变化都要升号，并同步改 `crates/oriera-agent/src/run_ledger.rs` 与
`crates/oriera-agent/examples/run_ledger.rs`。只允许加法：新字段旧 reader
忽略，新 op 旧 reader 按 `unknown` 跳过；不删字段、不改既有字段含义。
