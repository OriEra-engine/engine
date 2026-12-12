# RFC 0010 — Episode 契约与 `oriera.episode/1`（缺口二）

- 状态 / Status: **提案 / Proposal**（2026-12-01，公开评论期一周）
- 影响契约 / Contract: 新增 `oriera.episode/1`（episode 身份）与 `oriera.episode.contract/1`（契约 schema）；**不动**具身三口径（v1 锚 / state / v2）与 BENCH-CONTRACT
- 性质 / Nature: **加法式**——原语 + 一处可选接线；复用 RFC 0006 的折叠家族与编码纪律
- 关联 / See also: [FOUNDATION](../FOUNDATION.md) §3.0–3.2（法则三）、#248（缺口二验收）、#252/#253（`oriera.sfp/1` 原语与接线）、EMBODIED-PIPELINES（三口径指纹集 / `finish_episode` 回执）、BENCH-CONTRACT（固定种子 / 容差双轨）
- 编号说明: 0007–0009 已按 RFC 0006 决议 3 预留给渲染线三篇（#209/#218/#216 落盘序），本 RFC 取空位 **0010**

## 动机 / Motivation

FOUNDATION 法则三：**每个测评 episode 都是可复现的实验单元**——场景版本、初始状态、随机种子、扰动级别、被测本体参数和指标接口，必须全部显式定义、唯一标识、完整记录，且同一标识下重复运行结果可对齐（五要素；#248 缺口二）。

现状盘点：

- **具身垂直已有三层身份**（`FingerprintSet`，eval.rs）：v1 种子锚（锚连续性）、纯世界态 hash、v2 = state ⊕ robot_identity ⊕ spec_hash——机器人形、自洽，保留不动。
- **指标接口已存在**：`EvalProtocol`（`course@v1` / `paper@v1` + `success_criteria` 版本槽 + protocol hash）。
- **场景指纹已落地**：`oriera.sfp/1`（#252/#253，含 spec/lighting/assets 三节接线）。
- **但跨垂直的 episode 身份不存在**：教学交互、导航、复刻场景没法套机器人形的三口径；五要素没有被折进一个唯一标识；「同一 episode_id 重跑可对齐」还不是可执行的承诺。

## 设计 / Design：五节折叠 + 契约必填

### `oriera.episode/1`：五节折叠

与 `oriera.sfp/1` 同一套编码纪律（长度前缀防拼接歧义、节次序固定、splitmix64 同族同种子、未知节 ⇒ bump `oriera.episode/2`）：

| 节 | 内容 | 来源 |
|---|---|---|
| `scene` | 场景指纹**整串** `oriera.sfp/1:<hex16>` | RFC 0006 |
| `contract` | [`oriera.episode.contract/1`](#orieraepisodecontract1) 的规范化 JSON | 新 schema |
| `seed` | 随机种子（u64 十进制） | 测评运行参数（BENCH-CONTRACT 固定种子纪律） |
| `subject` | 被测本体身份摘要 | 具身 = `robot_identity_hash` hex16（现有）；教学 / 导航 = 被测 agent 参数的规范化摘要（各垂直自行定义，v2 收编） |
| `metrics` | 指标接口标识（如 `course@v1` + `success_criteria=v2` + protocol hash） | 现有 `EvalProtocol` |

输出：`oriera.episode/1:<hex16>`；`runs/` 目录键惯例同 `spec_hash8`。
**全记录随结果落盘**（`episode_fp.json`：五节输入 + episode_id）——指纹不可反推，复现靠全记录对齐，判等靠指纹串。

### `oriera.episode.contract/1`：契约字段（必填，缺一即拒）

| 字段 | 说明 | 规范化 |
|---|---|---|
| `start` | 起点位姿 + 朝向 | 位置 = 整数微米（`scene_semantic::um` 先例）；朝向 = 归一化四元数 `f32::to_bits()` 小端 |
| `goal` | 目标物体 / 区域 | `oriera.scene/1` 稳定 id（#241）或区域框（μm） |
| `success` | 成功判定谓词的规范标识 | `"task@version"` 字符串 + 参数规范化 JSON（v1 不做谓词 DSL） |
| `max_steps` | 截断条件 | u64 |
| `perturbation` | 扰动级别 | 档位 id + 参数（具身 = spec `randomization` 档位引用；资产级随 RFC 0006 P1 种子注册表跟进） |

**与 `oriera.sfp/1` 的关键差异**：场景指纹「默认值出身份」（场景很多节可缺省），episode 契约是**实验声明**——字段**必填、缺一即拒**。初始状态没写清楚的 episode 不该拥有身份。

### 与具身三口径的关系

三口径保留（锚连续性 + 机器人形身份），`episode_id` 作为**第五视图**并入：`FingerprintSet` 增 `episode_id: Option<String>`（具身侧 `subject = robot_identity_hash`，`contract` 从 `SceneSpec`/task 派生——start/goal/max_steps/perturbation 在 spec 里都有，v1 采集路径自动可得）。跨垂直的评测（教学 / 导航）直接用同一契约，不再各自发明身份。

## 落地步骤 / Rollout（各自独立 PR）

1. **原语**：`oriera_asset::episode`（L4，复用 `scene_fp` 的 mix 与编码助手）。金样四条（FOUNDATION §3.2 验收直译）：①固定五节 ⇒ episode_id 逐位钉死；②五要素各改一位（场景换版本 / 契约改起点 / 换种子 / 换扰动档 / 换指标接口）⇒ 各自变；③契约缺字段 ⇒ Err；④同内容不同节次序 ⇒ 同 id。
2. **具身接线**：`FingerprintSet` / eval_report 增 `episode_id: Option<String>`（agent 评测例接线，模式同 `scene_fp`——embodied 不依赖 asset，接字符串）。
3. （后续）教学 / 导航垂直接入同一契约；JS 镜像金样（#164 先例）。

## 兼容性 / Compatibility

- 纯加法：三口径与回执既有字段逐位不动；`episode_id` 缺省缺席，宣称「测评」的运行按 FOUNDATION 应携带（法则约束非编译器强制）。
- `contract/1` 必填校验是本 RFC 唯一「拒绝性」语义——它只作用于声明自己为 episode 的输入，不影响任何既有数据。

## 开放问题 / Open Questions

1. `success` 谓词的规范标识格式：v1 用 `"task@version"` 字符串，是否需要谓词参数的 canonical hash？倾向 v1 字符串 + 参数 JSON，v2 收编。
2. `subject` 节 v1 只收具身（robot_identity_hash）——教学 agent 的参数摘要是「提示词 hash」还是「模型+温度+系统提示」，留给教学垂直 RFC。
3. `metrics` 节是否纳入指标**实现** hash（防 Goodhart：口径没变代码变了）？倾向 v1 只含接口标识，实现 hash 留 v2。
