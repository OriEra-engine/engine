# RFC 0006 — 场景指纹 `oriera.sfp/1`（SceneFingerprint）

- 状态 / Status: **提案 / Proposal**（2026-12-01，公开评论期见 issue，评论一周）
- 影响契约 / Contract: 新增 `oriera.sfp/1`（场景指纹）；**不动** `SceneSpec::spec_hash`（金标 `c90869dcf6a04875` 逐位保持）
- 性质 / Nature: **加法式**——新原语 + 三处 opt-in 接线，不改变任何现有评测的身份
- 关联 / See also: [FOUNDATION](../FOUNDATION.md) §3.1（法则三·硬约束一）、#248（缺口一验收）、#67 `state_hash`、#241 `oriera.scene/1`、#246 帧 RNG、#206 资产来源、#239 数据集交付、BENCH-CONTRACT（固定种子/容差双轨）

## 动机 / Motivation

FOUNDATION 法则三把「场景指纹」定为 P0：**布局、物体位姿、材质物理参数、光照、任务定义共同生成唯一版本号；版本一变，旧结果不得与新结果混用。** 现状盘点：

- 具身 `SceneSpec::spec_hash`（spec.rs）已经覆盖「布局 × 物理 × 任务 × 随机化档位」——规范化 JSON（去 `meta`、默认值规范化出身份、key 排序）过 splitmix64，金标 `c90869dcf6a04875` 钉死，已进 `eval_report.json` 与 LeRobot 回执（"same spec_hash + same seeds ⇒ same episodes"）。**这一半是对的，不要动它。**
- 但它不是法则三要的完整指纹：
  1. **光照不在身份里**——`SceneEnv`（clear / light_dir / intensity / sky）是渲染侧结构，改一盏灯，spec_hash 不变；
  2. **外部资产不在身份里**——换一颗 3DGS PLY、换一张贴图，spec_hash 不变（#206 资产来源缺座的评测侧后果）;
  3. **机制长在机器人形 spec 里**——教学交互、导航、真实场景复刻没法复用一套具身 spec。

「可复现不是声明，是测试」（FOUNDATION §3.5）：指纹必须落成金样，不是文档口号。

## 设计 / Design：分节复合，不造大一统 schema

两个候选：

- **B. 单一 mega-schema**：所有场景序列化进一个全仓统一结构体。——会强迫具身 spec 重走一遍新表达：要么破坏金标 `c90869…`，要么双簿记。**否。**
- **A. 分节复合（本 RFC）**：指纹 = 对「现身的节」按固定次序折叠；每节有自己的规范化形式；具身既有机制原样保留，作为一节的**指针**。

### 节定义

| 节 | 来源 | 规范化形式 | 现状 |
|---|---|---|---|
| `spec` | 具身 `SceneSpec` | `embodied:<spec_hash_hex16>`——指针，不重序列化（单一事实源） | 已有，金标钉死 |
| `lighting` | `oriera-render::SceneEnv` | `f32::to_bits()` 小端、数组带长度前缀、`sky` 枚举 tag；默认值规范化掉（见总则 1） | 新增 |
| `assets` | 采集 / 资产管线 | `[(asset_id, digest)]` 按 `asset_id` 排序；digest 取 MANIFEST / 交付 bundle（#239）；缺 digest ⇒ 仅 id + `digest-absent` 标记，报告中必须可见 | 新增 |
| `world` | 非具身场景定义（复刻 / 教学） | 规范化 JSON：key 排序、无重复键、禁 NaN/Inf；几何遵循 scene_semantic 的整数微米约定（`um()` 先例） | 新增接口，v1 先立契约，消费方按需接入 |

### 规范化总则（身份 = 写了非默认值才进身份）

1. **默认值出身份**（spec_hash 的 M2 canonicalize 先例全仓推广）：某节整体处于缺省状态时，该节不得现身——「没写光照」与「写了默认光照」是同一个场景。
2. **浮点一律 `to_bits()` 小端**（跨平台逐位一致，不用十进制字符串）；几何量进指纹前先按 `scene_semantic::um` 取整到微米（防 f32 十进制漂移，既有先例）。
3. **列表按稳定键排序**（assets 按 asset_id）；无序容器禁止进指纹。
4. **折叠函数沿用 splitmix64**（`fold_json` 同款：seed `0x0000_6f72_6965_7261`，与 `state_hash` 同族）——哈希故事全仓只有一句话：身份 = splitmix64 over 规范化字节。
5. 每节记录 = `len(name) || name || len(bytes) || bytes`，节名 ASCII、节次序固定（按上表）——长度前缀防拼接歧义。
6. 未知节 ⇒ 版本 bump 到 `oriera.sfp/2`，v1 拒收。

### 输出与记录

- 指纹串：`oriera.sfp/1:<hex16>`；目录键取前 8 hex（与 `runs/<spec_hash8>/` 惯例一致）。
- **指纹不可反推**：必须伴随 `scene_fp.json` 全记录——`{"version":"oriera.sfp/1","sections":{...每节的输入与摘要...},"sfp":"...","tool_version":"..."}`。复现实验靠全记录对齐，判等靠指纹。

### wire 位置

- `eval_report.json` 与 LeRobot 回执新增 `scene_fp` 字段（`spec_hash` 原样保留，两者并存）；
- 3dgs 管线 `scene_meta.json` 增 `scene_fp`（管线已产机器可读报告，法则二的现成挂点）。

## 落地步骤 / Rollout（各自独立 PR）

1. **原语**：`oriera_asset::scene_fp` 新模块（依赖仅 serde / serde_json / oriera-common——L4→L0 合法先例）。提供节编码 API、折叠、`scene_fp.json` schema、金样测试。金样钉四条（FOUNDATION §3.1 验收的直译）：
   ① 固定节输入 ⇒ sfp 逐位一致；② 同场景改一盏灯（`light_dir` 一位）⇒ sfp 变；③ assets 换 digest ⇒ sfp 变；④ 节缺省 = 显式默认 ⇒ sfp 相同。
2. **lighting 节接线**：`SceneEnv → 节字节` 适配器（含 `SceneEnv::default()` 钉死测试）；具身 `finish_episode(success, world_hash)` 回执旁挂 `scene_fp`。
3. **assets 节接线**：3dgs 管线把 `scene.ply` digest 写进 `scene_meta.json`；worlds MANIFEST digest 复用。
4. （后续，非本 RFC）JS 镜像金样（#164 跨语言契约钉先例）；缺口二 `episode_id` 组合另开 RFC（依赖本原语）。

## 兼容性 / Compatibility

- 纯加法：现有 `spec_hash`、`eval_report` 既有字段、金标 `c90869dcf6a04875`、pre-M0a 指纹全部逐位不动（各接线 PR 自带回归钉）。
- opt-in：不上报 `scene_fp` 的运行照常工作；按 FOUNDATION，自称「测评」的运行应带 `scene_fp`（法则约束，非编译器强制）。
- 缺 digest 的 assets 节弱化指纹强度但不变更协议（显式 `digest-absent` 标记）。

## 决议 / Resolutions（2026-12-01，BDFL 拍板，原四条开放问题就此裁决）

1. **`world` 节的 Schema 门放原语侧**：`oriera_asset::scene_fp` 提供 `canonical_world(&serde_json::Value) -> Result<Vec<u8>, String>` 单一入口——一次实现处处受门（embodied 在 spec.rs 里为 subsys 侧无法携带 `deny_unknown_fields` 的结构做过一轮 unknown-key audit 的教训：分散校验必漂移）。递归拒绝非有限浮点；workspace serde_json 未开 `preserve_order` ⇒ `Map` 即 BTreeMap，key 排序默认成立。已知限制：重复 key 在 Value 层已被 last-wins 吞掉，v1 不做文本级重复键检测，写进模块文档。
2. **3DGS 资产 digest = 文件 SHA-256**：本机实测 0.38 GiB/s（214 MiB → 553 ms），1 GB PLY ≈ 2.7 s，对比分钟~小时级的训练可忽略。与 worlds MANIFEST / 交付 bundle（#239）同一口径，离线可验。「管线规范字节」方案否决——它把管线版本绑进资产身份，管线升级会无谓翻转全部场景指纹。
3. **编号归一**：RFC 编号以 `docs/rfcs/` 落盘为准；issue 标题中的编号是草稿号，落盘冲突时按当时空位重编并在 issue 回链。渲染线三篇（#216 路由包装层 / #209 渲染持久路径 / #218 窗口与交换链）落盘时改用 **0007 / 0008 / 0009**（按落盘顺序）；`docs/rfcs/` 现有 0001–0006 不动。
4. **lighting 缺省锚 = `SceneEnv::DEFAULT` 既有常量**（gpu.rs：clear `[0.05, 0.08, 0.13, 1.0]`、light_dir `[-0.45, 0.55, -0.70]`、intensity `1.0`、sky `None`；注释即「与既有 CLEAR + SCENE_LIGHT_DIR 逐值一致」）。不发明新值——lighting 节的缺省状态就是该常量，金样测试直接钉住它。

决议后状态：设计无未决项，实现按「落地步骤」三连 PR 推进；评论期（#250）对其余维度的补充意见仍欢迎至 2026-12-08。
