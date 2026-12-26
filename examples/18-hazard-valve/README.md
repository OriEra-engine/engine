# 18-hazard-valve — 危化泄漏处置（垂直切片）

一次阀门关闭处置，从泄漏到判定完成，全程可拖时间轴回放。

4-DOF 臂（基座偏航 / 肩 / 肘 / 腕滚转）面前一块带手轮的阀板；阀后管路向房间泄漏。
手轮角就是开度，开度→流量一阶；泄漏用**集中参数模型**（三个采样点各一条
`dC/dt = q·c₀·wᵢ/V − λ·C`）；判据是确定性谓词：**开度 ≤ 5° ∧ 流量 ≤ 额定 5% ∧
三点浓度 ≤ 阈值 ∧ 臂在安全位，连续保持 2.0 s**。

## 难度档：`--preset nominal|stiff|novent|compound`

档位只改**世界参数**，不改判据代码（尺子不动）。默认 `nominal` 与加档前逐字节等价。

| 档 | 改什么 | 结果（20 seed 实测） |
| --- | --- | --- |
| `nominal` | 无（恒等变换） | 20/20，29.5–30.7 s |
| `stiff` | 阀杆卡涩：`stiction_budget_deg=7.5°`，一次转不到位，憋死后进 `松手重抓` 相位 | 20/20，每集 11 次松手重抓，38.4–44.4 s |
| `novent` | 通风失效：`λ × 0.25` | 0/20，浓度卡在 4.2–4.7 mg/m³，差 3 倍以上 |
| `compound` | 卡涩 + 通风失效 + 泄漏源偏移 | 0/20，浓度卡在 6.1–6.8 mg/m³ |
| `marginal` | 通风打折到 `λ = 0.0444`（扫出来的 40–70% 那条线） | 13/20，成功 88.4–90.0 s；失败全是「保持窗差 1–44 tick」 |

```bash
./run.sh 402 90 stiff      # seed 402 的卡涩集：82/75/68/60/52/45/38/30/22/15/8° 各卡一次，共 11 次
./run.sh 317 90 marginal   # 刚好赶上：88.4 s 判成，离 90 s 预算只剩 1.6 s
./run.sh 998 90 marginal   # 差 1 tick：四条全绿、房间 0.916 mg/m³，保持窗只跑到 1.98/2.0 s
```

`--lambda L` 可以临时压过档位给的衰减系数（只用来扫边界，不改档位定义）。

> 流体与扩散是一阶简化模型（集中参数、三个采样点、无网格），**不是 CFD**。

## 跑

```bash
./run.sh 7                        # 一条命令跑完一集，写 out/ 并把记录打进 data/trace.json
python3 -m http.server 8031       # 起本地静态服务
# 打开 http://127.0.0.1:8031/
```

`data/trace.json` 已随仓库提交（seed 7），所以**不起 cargo 也能直接看页面**；
`./run.sh <seed>` 换一集重新生成。

`?policy=trained` 切到同一 seed 的残差策略记录（`data/trace-trained.json`，由
`hazard_valve --preset marginal --policy data/policy.json` 产出）；页头「脚本 / 残差」两个胶囊就是切换。

## 分层：模型 / 判据在 Rust，页面只回放

| 层 | 位置 | 干什么 |
| --- | --- | --- |
| 模型 + 判据 | `crates/oriera-embodied/src/hazard.rs` | 4-DOF 臂、阀、泄漏、四条判据 + 2 s 保持；纯 f64、无外部依赖 |
| 一次采集 | `crates/oriera-agent/examples/hazard_valve.rs` | 跑一集，写 `trace.jsonl` / `trace.meta.json` / `summary.json` |
| 打包 | `scripts/pack.py` | 三份合成页面吃的一份 `data/trace.json` |
| 回放页 | `index.html` / `app.js` / `style.css` | HUD 四数、逐 tick 理由、时间轴拖动、结算卡、画布场景 |

页面**不算模型、不算判据**：它显示的数字与那句人话理由，逐字来自 `rows[k]`。
只有一份实现，所以拖到哪一 tick 都对得上——这是「可追责」的地基。

## 这条切片钉住的四件事

1. **一条命令起服务就跑**：页面零依赖、零构建。
2. **判定理由写在脸上**：没判成时显示「此刻差哪一条」的人话（开度还差几度 /
   流量还超多少 / 浓度还高多少 / 还没撤到安全位），四条都满足但没满 2 s 时显示
   `保持 1.3/2.0 s`。
3. **可回溯**：时间轴拖到任意 tick，四数 + 当时那条理由 + 画面一起回到那一刻；
   「跳到判定前一刻」直接落在"差一点"那一帧上。
4. **同 seed 逐字节可复现**：`./run.sh 7` 跑两次，`cmp out/trace.jsonl` 一致
   （`cargo test -p oriera-embodied --lib hazard` 里 `same_seed_same_bytes` 钉住）。

## 实测（seed 7）

| 项 | 值 |
| --- | --- |
| 判定完成 | 29.7 s（tick 1784），保持窗 120 tick |
| 峰值浓度 | 13.39 mg/m³ |
| 累计暴露（三点之和） | 417.2 mg·s/m³ |
| 中途反弹 | 无 |
| 90 s 内未完成时 | 结算卡直接写最后那一帧卡在哪一条 |

## 场景 3（加氯间换瓶 · `chlorine-room@1`）可交付包

按《重庆江东水务有限公司“2022·6·9”氯气泄漏事故调查报告》参数化重建：同一套物理、四种决策
（`sealed` 断源通过 / `abort` 主阀滑丝后撤退止损判通过 / `proceed` 逞强拆阀吸入超限 / `timeout` 耗时失败）。
页面上 `?scene=3&preset=sealed|abort|proceed|timeout` 四个结局已入库（`data/scene3/`，seed 7）。

| 交付物 | 位置 | 说明 |
| --- | --- | --- |
| 参数逐条溯源表 | `docs/CHLORINE-ROOM-PARAMS.md` | 每个常量 → 类别（标准条款/事故报告/物性推导/标定占位/场景设定）→ 出处 |
| 培训考核指标 | `docs/CHLORINE-ROOM-TRAINING.md` | 100 分制（结果 60 + 报警响应 20 + 暴露控制 20，失败一票否决） |
| 可复核账本 + 双证书 | `results/chlorine-room/{ledger.json,CERTIFICATES.md}` | 4 档位 × 12 seed = 48 集逐集读数 + `trace.jsonl` sha256；成功率证书 + 复现性证书 |
| 离线四结局回放 | `out/chlorine-deliverable/加氯间换瓶_四结局回放.html`（生成物，不随仓库） | 单文件内嵌四结局 trace，`file://` 双击即开、无需网络/构建 |

```bash
python3 scripts/chlorine_ledger.py            # 生成/刷新账本 + 双证书（results/chlorine-room/）
python3 scripts/chlorine_ledger.py --verify   # 重跑 48 集逐字段比对（判定 PASS/FAIL）
python3 scripts/chlorine_deliverable.py       # 组装 out/chlorine-deliverable/ + zip（含离线回放单文件）
```

口径：以上均为**公开事故报告的参数化重建，用于培训演练，不是事故调查结论**；扩散是三层分区集中参数（非 CFD），源强为标定等效值。

## 不做什么

不动 `pick_place` 的 spec / 锚 / 判据；不建台账；不写新规范章节；不接 CI 门禁。
它是一条竖切，不是新判据族，也不是新物理后端。
