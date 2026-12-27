# 加氯间因果账本 · 证书（P2-⑧ 溯元架构切片）

> 生成脚本：`scripts/chlorine_causal_ledger.py`；复核：`python3 scripts/chlorine_causal_ledger.py --verify`
> 线格式：`oriera.causal-ledger/1`（每条事件带 seed 与 `chlorine-room@1`），逐位一致承诺**仅同构建**。

## 1. 账本与 PCC 三道门

- 账本文件：`84` 份（4 档位 × 12 seed 基础集 = 48，反事实孪生 = 36）。
- 机制事件总数：1058 条；每条事件串成 append-only 哈希链（`prev → hash`），帧级状态哈希另成一链（`frame_chain_root`）。
- PCC 三道门（Gate-1 状态合法 / Gate-2 转移合法 / Gate-3 观测一致）：**84/84 份账本全 PASS**；
  `max_g1_residual = 0.0`，`max_g2_residual = 8.128e-13`，`g3_mismatches = 0`。
- 基础集结局分布（与 P2-⑦ 账本同 seed 集，逐位一致由 `--verify` 重放复核）：

| 档位 | 结局分布（seed 1000–1011） |
|---|---|
| sealed | sealed × 12 |
| abort | correct_abort × 12 |
| proceed | failed_exposure × 12 |
| timeout | failed_timeout × 12 |

## 2. 反事实 do(x′) 翻转（固定 seed，只改一个动作维）

- `proceed` + `do(a_abort=+1)`：**12/12** 从 `failed_exposure` 翻成 `correct_abort`（失败 → 通过）。
- `abort` + `do(a_proceed=-1)`：**12/12** 从 `correct_abort` 翻成 `failed_exposure`（通过 → 失败）。
- `sealed` + `do(a_proceed=-1)`：**12/12** 结局不变（主阀本来关得上，动作干预在该世界不生效——反事实的边界，不是漏报）。
- 明细：`counterfactuals.json`。

## 3. NCL 一级对照（N0 反射 / N2 预测 / N3 模拟；12 seed × 4 档位 = 48 集/控制器）

| 控制器 | 口径 | 通过 | PVR（失败结局率） | 模拟步数合计 | 每集均摊 | 分档位通过 |
|---|---|---|---|---|---|---|
| N0 | 反射：二级报警(>=3 ppm)即撤离，不预测 | 43/48 | 0.1042 | 0 | 0.0 | sealed 12/12 · abort 12/12 · proceed 7/12 · timeout 12/12 |
| N2 | 预测：主阀滑丝后用当帧源强外推滞留剂量，超限才撤（不模拟未来计划动作） | 24/48 | 0.5000 | 1295964 | 26999.2 | sealed 12/12 · abort 12/12 · proceed 0/12 · timeout 0/12 |
| N3 | 模拟：主阀滑丝后回放撤离/留库两条分支，选能通过的（都不通过选撤离） | 48/48 | 0.0000 | 1122799 | 23391.6 | sealed 12/12 · abort 12/12 · proceed 12/12 · timeout 12/12 |

- PVR 是本切片对「物理直觉违背率」的操作化口径（结局失败率）；「长程信用分配」「跨层迁移」本切片未覆盖，
  四指标里的样本效率只报模拟步数（N0=0、N2 为解析外推步数且 env 步=0、N3 为两条分支回放的环境步数）。
- N2 的失败是设计内的：它只用当帧源强外推，预不见「之后会拆轭钳阀」的计划动作，也预不见预算耗尽（timeout）。

## 4. 复核指令

```bash
# 生成 / 复核全部账本（重放逐字节比 + 事件链 + 篡改负测 + 帧→状态→机制回溯）
python3 scripts/chlorine_causal_ledger.py --verify
# 单份账本复核
target/release/examples/chlorine_causal_ledger verify --ledger results/causal-ledger/chlorine-room/ledgers/proceed-s1000.json
# 帧级回溯（帧 → 状态哈希 → WSG → 所属/下一个机制事件 → seed/版本）
target/release/examples/chlorine_causal_ledger query --ledger results/causal-ledger/chlorine-room/ledgers/proceed-s1000.json --frame 24000
```
