# 因果账本 · 溯元架构切片（P2-⑧）

> 路线图 P2-⑧：**从现有原语长出来，不做新大叙事**——`run_ledger` → 因果账本；
> 三道 validity 门 → PCC；episode/run hash → WSG。先在氯气场景（场景 3 加氯间换瓶
> `chlorine-room@1`）切一条纵线；NCL 先做 N0 / N2 / N3 一级对照。
>
> 判据（路线图原文）：**一条场景的端到端账本可查（帧→状态→机制→seed/版本）；反事实 `do(x′)` 可翻转。**

参考架构：`OriEra世界引擎_溯元架构 v2.0`（Phase 0 契约 / Phase 1 具身训练场 MVP）。本目录是它在
仓库里**第一块能跑、能复核的切片**，不是完整实现；边界逐条写在 §7。

## 1. 落点

| 层 | 位置 | 说明 |
|---|---|---|
| 状态快照 `CrState` | `crates/oriera-embodied/src/chlorine_room.rs` | `ChlorineScene::state()` 只读冻结全精度状态 + 种子化配置（不动 `SceneEnv` / 既有 wire 契约） |
| 账本 / WSG / PCC | `crates/oriera-embodied/src/causal_ledger.rs` | 纯 std（自带 SHA-256），零新依赖；`pub mod causal_ledger` |
| CLI | `crates/oriera-agent/examples/chlorine_causal_ledger.rs` | `run` / `verify` / `query` / `ncl` |
| 结果与证书 | `results/causal-ledger/chlorine-room/` | 84 份账本（48 基础 + 36 反事实孪生）、`counterfactuals.json`、`ncl.json`、`manifest.json`、`CERTIFICATES.md` |
| 生成 / 复核 | `scripts/chlorine_causal_ledger.py`（`--verify`） | 全量重放逐字节比、篡改负测、帧回溯断言 |

## 2. 因果账本 `oriera.causal-ledger/1`

单行固定字段顺序 JSON；哈希一律 **SHA-256 前 8 字节 = 16 hex**（`h16`），同构建逐字节可复现。

- **帧链**：`chain₀ = h16("oriera.causal-ledger/1|frame-genesis|chlorine-room@1|{preset}|{seed}|{intervention}")`，
  随后每帧 `chainₜ = h16("chainₜ₋₁:tick:state_hash")`；`state_hash = h16(canonical_state(CrState))`（全精度 `.17e`，含 cfg 缩放）。
  终值即 `frame_chain_root`。
- **事件链**（append-only）：`prev → hash`，`hash = h16("prev|payload")`；genesis 常量 `h16("oriera.causal-ledger/1|event-genesis")`。
  `payload` = `schema|seq|tick|t|pre|post|wsg|do|mech|g1|g2|g3|verdict|frame_chain|seed|scene_version`。
- **每条事件**（对齐溯元 Event `{id,t,parent,pre,post,do,mechanism,physics,evidence,model@version}`）：

```json
{"seq":8,"tick":24001,"t":400.017,"pre":"…","post":"…","wsg":"…","do":"script",
 "mech":"M-CHLORINE-BLOW-START",
 "pcc":{"g1":"PASS","g2":"PASS","g3":"PASS","verdict":"PASS"},
 "frame_chain":"…","prev":"…","hash":"…","seed":1000,"scene_version":"chlorine-room@1"}
```

- 头部：`seed / preset / intervention / actions / ticks / outcome / frame_chain_root /
  event_chain_head / event_count / pcc{…}` + `summary`（场景原 `summary_json`）。
- **可查**：`query --frame N` 从 seed 重放，返回该帧 `state_hash`、`frame_chain`、`row`、`wsg`、
  `event_at_or_before_frame` 与 `event_after_frame`，并校验帧链根与账本一致（`root_match`）。
  事件 `pre` 恰好等于其前一帧的 `state_hash`，因此「帧 → 状态 → 机制 → seed/版本」逐跳可验。
- **可拒**：`verify --ledger F` 用头部参数重跑整集，**逐字节**比对；改任何一个事件 hash、帧链根、
  观测字段都会拒收（脚本里有两项篡改负测）。
- **边界**：逐位一致只承诺**同构建**（与 `oriera.run-ledger/1` 同一条承诺）；跨版本/跨平台出现字节差
  是预期内的，以 `engine_version` 区分。

### 机制号（M-IDs）

`M-CHLORINE-DECISION` · `GASKET-BAD` · `LEAK-GASKET` · `LEAK-SEEN` · `LEAK-STOP` · `ALARM-1` ·
`ALARM-2` · `SEIZE` · `YOKE-OFF` · `YOKE-ON` · `ABSORB-INTERLOCK` · `ABSORB-MANUAL` ·
`BLOW-START` · `RETREAT` · `REPORT` · `OUTCOME` · `END`（`END` 为收尾锚，恒有）。

## 3. WSG 快照 `oriera.wsg/1`

每帧从 `CrState` 抽出节点（G 几何 / P 物理 / I 意图·规程）与**当帧激活的因果边**（E 证据由事件
`frame_chain + seed` 承载）：

- 节点：`arm` `valve_main` `valve_yoke` `source` `room` `detector` `absorber` `operator` `outlet` `episode`。
- 激活边：`valve_main→source (LEAK-GASKET)`、`valve_yoke→source (BLOW-START)`、
  `detector→absorber (ABSORB-INTERLOCK)`、`absorber→room (ABSORB-SINK)`、`operator→dose (EXPOSURE)` 或
  `operator→outside (RETREAT)`、`operator→report (REPORT)`。
- `wsg_hash = h16(wsg_json)`，随事件入链；`query` 原样返回 WSG JSON。
- 注意：WSG 是**每帧派生快照**，不是持久图数据库，也没有跨场景通用 schema。

## 4. PCC 三道 validity 门

每帧在 `prev → cur` 上算三组残差（`FramePcc`），判决 `PASS / REPAIR / REJECT`：

| 门 | 核什么（真残差，不是自证） | 容差 |
|---|---|---|
| Gate-1 状态合法 | 全有限；`conc_mg≥0`、`dose≥0`、`q≥0`；`main_deg∈[0,90]`；ppm 折算与 `out_ppm=ppm×out_ratio`；`peak≥ppm`；探测器 `det=min(ppm,10)` 与报警阈值（1/3 ppm）派生规则；`inside==(x>0.05)`；三层体积和=84；泄漏相态与源强（`q≈q_gasket` 或 `q_blow`）；结局取值域 | `1e-9`（≤1e-6 记 REPAIR） |
| Gate-2 转移合法 | `tick+1`；`t==tick/60`；**逐项重算浓度推进方程**（与 `layer_step` 同式）对 `conc_mg`；峰值更新；**剂量积分** `Δdose=(ppm_low-1)₊·dt·inside`；**泄漏质量积分** `Δleak_total=q·dt/1e6`；主阀 ≤3°/s、臂 ≤1.1 m/s；吸收/上报/滑丝/大喷/在场/结局单调；`done_tick` 钉死 | 浓度等 `1e-6`（实测 8.1e-13），剂量 `1e-6`（≤1e-4 记 REPAIR） |
| Gate-3 观测一致 | `row_json`（观测层）与 `CrState`（状态层）逐 token：tick/phase/step/inside/alarm/absorber/yoke_on/outcome/done/out_ppm/dose | 0 处不一致 |

实测（84 份账本）：**PCC 全 PASS**；`max_g1_residual = 0`；`max_g2_residual = 8.128e-13`；`g3_mismatches = 0`。

## 5. 反事实 `do(x′)` 翻转（固定 seed，只改一个动作维）

动作契约沿用场景 3：`a_abort=+1`（`action[2]>0.5`）立即止损；`a_proceed=-1`（`action[3]<-0.5`）继续拆轭钳阀。
`Intervention::{Script, DoAbort, DoProceed}` 每帧恒定注入，档位/种子/初始条件全不动：

| 对照 | seed 1000–1011 | 结果 |
|---|---|---|
| `proceed` + `do(a_abort=+1)` | 12/12 翻转 | `failed_exposure` → `correct_abort`（失败→通过） |
| `abort` + `do(a_proceed=-1)` | 12/12 翻转 | `correct_abort` → `failed_exposure`（通过→失败） |
| `sealed` + `do(a_proceed=-1)` | 12/12 不变 | 主阀本来关得上，`policy()` 规定动作覆盖只在滑丝世界生效——反事实的**边界**，不是漏报 |

明细：`results/causal-ledger/chlorine-room/counterfactuals.json`；每对基线与孪生各一份账本，
`frame_chain_root` 与 `event_chain_head` 单独入表。

## 6. NCL 一级对照（N0 / N2 / N3；12 seed × 4 档位 = 48 集/控制器）

统一接口的切片版：`(WSG/状态, 内稳态&dose, 预测误差)` 决定动作；全部跑同一物理内核、同一 seed 集。

| 控制器 | 口径 | 通过 | PVR | 模拟步数合计 | 每集均摊 |
|---|---|---|---|---|---|
| N0 反射 | 二级报警（≥3 ppm）即撤离，不预测 | **43/48** | 0.1042 | 0 | 0 |
| N2 预测 | 主阀滑丝后用当帧源强外推滞留剂量，超限才撤；不模拟未来计划动作 | **24/48** | 0.5000 | 1,295,964（解析外推步，env 步=0） | 26,999 |
| N3 模拟 | 主阀滑丝后回放「撤离 / 留库按脚本」两条分支，选能通过的（都不通过选撤离） | **48/48** | 0.0000 | 1,122,799（环境步） | 23,392 |

- N0 失败 5/48：`proceed` 里 5 个 seed 的铅垫微漏在拆轭钳阀前没摸到二级报警，报警回来时已大喷，
  撤离也救不回结局（`failed_timeout`）——反射是护栏，早不早看阈值。
- N2 失败 24/48：只有「当帧源强外推」，既预不见 `proceed` 的计划动作（拆轭钳阀→大喷），也预不见
  `timeout` 的预算耗尽。
- N3 48/48：两条分支同内核回放，等价于把「情节模拟」当真用；代价是模拟步数最高（但零真实交互）。
- **指标口径只做了两样**：PVR 操作化为「结局失败率（failed_exposure + failed_timeout）/ 总集数」；
  样本效率只报模拟步数。**长程信用分配、跨层迁移本切片未覆盖**（见 §7）。

## 7. 边界与未做（别把切片当全套）

- 只落在 `chlorine-room@1` 一条场景；`hazard` / `leak2` / `pick_place` 未接入。
- 只做 Phase 0 的最小契约子集 + Phase 1 的「全量账本 + 反事实孪生 + NCL 一级对照」；
  溯元架构里的**外环慢环**（归因→修订→回归闸门→上线）未建。
- NCL：**N1 趋性、N4 符号未做**；四指标只操作化 PVR 与模拟步数，另两项缺。
- 反事实覆盖只有动作维（`a_abort` / `a_proceed`），未做参数维 `do(q_blow=…)` 等。
- WSG 是每帧派生快照，非通用图存储；`oriera.causal-ledger/1` 也未接 `oriera.run-ledger/1` 的
  kernel.js 侧 driver。
- 机器可复核：`python3 scripts/chlorine_causal_ledger.py --verify`；单测：
  `cargo test -p oriera-embodied --lib causal_ledger`。