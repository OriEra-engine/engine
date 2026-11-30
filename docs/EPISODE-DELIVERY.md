# 具身 Episode 数据集：交付纵切

> 这份文档只讲一件事：**一条命令产出一个包，第三方用一条命令证明这个包没被动过**。
> 采集细节在 [EMBODIED-PIPELINES.md](EMBODIED-PIPELINES.md)，评测协议在
> [BENCH-CONTRACT.md](BENCH-CONTRACT.md)；这里讲的是从「跑得出数据」到「交得出数据」
> 之间那一段。

## 为什么需要这一段

引擎早就能采数据了：`embodied_sim_collect` 出 LeRobot v2.1/v3.0、每集带位指纹、
默认双跑逐位对账。但这些都是**在采集者的机器上自证**。客户拿到一个 1.6 GB 的目录，
能做的只有「相信你」——这不算交付。

这一段补三样东西：

1. **包**：确定性打包，同样内容压出同样字节；
2. **摘要**：分层摘要，区分「世界本身」与「这一包」；
3. **校验器**：零依赖、无引擎、无 Rust，客户自己跑，退出码就是结论。

## 一条命令

```bash
# 1. 采集（引擎侧，需要 Rust 工具链）
cargo run -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- \
    --task pick_place --episodes 2 --cam --out out/run1

# 2. 打包（只需要 python3）
python scripts/episode_bundle.py --run out/run1 --out out/dist

# 3. 校验（第三方侧：python3，别的什么都不用装）
python scripts/verify_episode_bundle.py \
    --bundle out/dist/pick_place-v1-course-v1-c90869dcf6a04875.tar.gz \
    --manifest out/dist/pick_place-v1-course-v1-c90869dcf6a04875.bundle.json
```

第三行退出码 0 就是全部结论。客户验收可以把成功率做成硬闸：

```bash
python scripts/verify_episode_bundle.py ... --require-success-rate 0.9
```

## 包里有什么

```
<name>.tar.gz
├── VERIFY.md                       收件人先读这个
├── eval_report.json                协议、种子、逐集步数/成功/奖励
├── run_manifest.json               git sha+dirty、Cargo.lock 哈希、rustc、features、命令行
└── lerobot-v21/
    ├── MANIFEST.jsonl              引擎的提交点（splitmix64 逐文件折叠）
    ├── data/chunk-000/episode_*.jsonl
    ├── videos/chunk-000/observation.images.*/episode_*/frame_*.png
    └── meta/{info,stats,tasks,episodes,modality,oriera_receipt,oriera_spec}.json
```

`<name>.bundle.json` 是侧写摘要，不放进归档（否则自引用）：

| 字段 | 覆盖范围 | 用途 |
|---|---|---|
| `dataset.layout` | `raw` / `converted` | **摘要只在同布局下可比**，比对前先看这个 |
| `dataset.core_digest` | `lerobot-v21/**`，排除 `MANIFEST*` 与 `progress.json` | **可复现性声明**：同一 spec、同一种子、同布局，两次采集必须相同 |
| `dataset.digest` | 只覆盖 `lerobot-v21/**`（含提交点） | 整棵数据集的完整性；转换会写 `converted_at` 时间戳，跨次重转必然不同 |
| `bundle_digest` | 归档内全部文件 | 传输完整性：这一包从发出到现在没变过 |
| `archive.sha256` | `.tar.gz` 字节 | 断点续传 / CDN 回源核对 |
| `files[]` | 逐文件 path/bytes/sha256 | 允许客户只校验关心的子树 |
| `identity` | 任务、协议、spec_hash、种子、逐集指纹、引擎版本 | 与采购单/实验记录对账 |

两种合法形态，都必须能验：

- **`raw`** —— 引擎直出：`data/chunk-*/episode_*.jsonl` 在位，`MANIFEST.jsonl` 是提交点；
- **`converted`** —— 跑过 `scripts/jsonl_to_lerobot_v21.py`：parquet 进 `data/`，JSONL 归档进
  `raw_jsonl/`，`MANIFEST.converted.json` 才是提交点（DE-P1）。**交付的常态是这一种**，
  因为 `lerobot-train` 只读 parquet。

转换会搬动文件、增删目录，所以同一份世界在两种形态下的摘要 **必然不同**（`core_digest` 也一样）。
这不是 bug，是设计：拿 raw 的摘要去核对 converted 的包一定会误报。跨形态能比的是身份层——
`identity.spec_hash`、`identity.episode_fingerprints_v2` 与 `identity.transitions`，这三样与目录形态无关。

两个 summary 也别混用：`bundle_digest` 含 `run_manifest.json`，里面有命令行和绝对路径，
**跨机器天然不同**；拿它去比对两份不同来源的采集会误判。

## 校验器到底查了什么

视布局 **16 项（raw）/ 18 项（converted）**，全部在 `scripts/verify_episode_bundle.py` 里，
逐项失败即非零退出：

- **完整性**：归档 sha256、字节数、文件集合（不多不少）、逐文件 sha256；
- **摘要**：`dataset.digest` 与 `dataset.core_digest` 都从归档内容重算；`dataset.layout` 与包内实际形态对齐；
- **引擎提交点**：`raw` 复算 `MANIFEST.jsonl`、`converted` 复算 `MANIFEST.converted.json`
  （转换后原清单指向的行文件已进 `raw_jsonl/`，按基名对归档核验）——哈希函数与
  `crates/oriera-embodied/src/lerobot.rs::content_hash` 同一个 splitmix64 字节折叠，
  校验器独立实现，不复用引擎代码；
- **相机轨取代**：转换把 `videos/<chunk>/<cam>/episode_N/frame_*.png` 合成
  `.../episode_N.mp4`，原清单里的逐帧 PNG 条目因此没有对应文件。校验器按这条转换规则
  **显式计数并跳过**（且要求对应 mp4 确实在包里），在输出里报出跳过的条数——
  不静默放过，也不误报成缺失；
- **元数据对账**：`info.total_episodes` / `total_frames` 与磁盘上真实文件数、行数一致；
- **行级合法性**：`observation.state` / `action` 维度与 `info.features` 一致、数值有限、
  `frame_index` 从 0 连续、`episode_index` 与文件名一致；
- **parquet（仅 converted）**：每个 `data/*.parquet` 的 `PAR1` 头尾完整；页脚
  `FileMetaData.num_rows` 与 `raw_jsonl` 行数逐集相等（页脚解析用零依赖的 thrift compact
  读取，解析不了就如实标注跳过，不当成已验）；
- **来源对账**：`oriera_receipt.json`、`run_manifest.json`、`eval_report.json` 三处的
  `spec_hash` 必须相同，引擎标识与逐集指纹与摘要一致，git sha / Cargo.lock 哈希 / 命令行齐备。

校验器**不**重跑仿真。它证明的是「这包数据是你说的那次运行产生的、且完整」，
不是「你的仿真器可信」。后者要靠指纹复算（同一工具链重跑得同指纹），
那是 `--verify-determinism=full` 与 `contracts/golden/embodied_fingerprints.v2.json` 的职责。

## 质量门

摘要里已经带了可判定的质量事实，验收时按需组合：

| 指标 | 字段 | 建议阈值 |
|---|---|---|
| 成功率 | `identity.success_rate` + `wilson95` | 教学 0.9；论文引用只记录不设闸（`paper@v1`） |
| 集数 | `identity.episodes` | `paper@v1` 要求 ≥100 |
| 每集步数 | `identity.steps_per_episode` | 拒绝零步集与超 `max_steps` 集 |
| 确定性 | `identity.verify_determinism` | 对外交付必须 `full` |
| 逐集指纹 | `identity.episode_fingerprints_v2` | 客户重跑后逐集比对 |
| 来源 | `identity.git_sha` / `cargo_lock_hash` / `rustc` | `git_dirty=1` 的包不可作为基准 |

`git_dirty=1` 要在交付前处理掉：脏树采出来的数据没法在别的机器上复现到同一位。

## 与 LeRobot / RLDS 的关系

- 目录本身是 **LeRobot v2.1**（`--lerobot-v3` 额外产出 v3.0 树，lerobot ≥0.4 只读 v3）。
  `data/*.jsonl` 是引擎直出的行式原始层，`scripts/jsonl_to_lerobot_v21.py` 转成 parquet
  后 `lerobot-train` 直读。
- `meta/oriera_spec.json` 是这次实验的完整 spec（**实验即文件**）。没有它，数据只是一堆数字。
- 面向 RLDS 的字段映射不做适配层，只做语义对齐：`observation.state` → `observation`，
  `action` → `action`，`task` → `language_instruction`，episode 边界 = 文件边界。
  需要 RLDS 的下游自己转，引擎不引 tfrecord 依赖。

## 已知边界

- **相机轨是 PNG 序列**，不是 mp4；`info.json` 里 `video_path` 字段按 LeRobot 约定存在，
  但引擎直出的是逐帧 PNG（转换脚本会合 mp4）。校验器只校验 PNG 数量与 `total_frames` 一致，
  不校验像素内容与画面质量；转换后按「相机轨取代」规则跳过被合成掉的 PNG 条目，
  **mp4 自身的帧数与画质同样不验**。
- **`git_dirty` 来自构建时的树状态**，不是运行时的：要出基准级（`git_dirty=0`）的包，
  必须从干净检出重建二进制再采集，光换工作目录不管用。
- **`--sanitize` 的包不落 `oriera_spec.json`**，此时不可声称逐位可复现，摘要也如实反映
  （`spec_hash` 只来自 receipt 对账）。
- **跨工具链不保证逐位**：msvc 与 gnu 的 libm 末位可能不同，跨平台逐位对账是三平台矩阵的事
  （见 `docs/PLATFORM-SUPPORT.md`）。同工具链同提交才谈得上 `dataset.digest` 相同。
- **`dataset.core_digest` 才用于跨次比对**：`dataset.digest` 含 `MANIFEST.converted.json`
  里的 `converted_at` 与 `progress.json`，同一份数据重转一次就变；`core_digest` 把这两个易变
  文件排除在外，同布局重跑必须相同（实测 raw 两次 = `44dd4efa…`，converted 两次 = `b0b4df1d…`）。
  raw 与 converted 之间仍不可比——`core_digest` 也只在同布局内成立，跨形态比 `identity`。
- 打包器把整棵 `--run` 目录打进包（含 `lerobot-v30/`、npz 等旁路产物），
  `dataset.digest` 只算 `lerobot-v21/**`。要缩小包体就采集时别开那些旁路。

## CI 里怎么守

`.github/workflows/ci.yml` 的 `data-pipeline` 腿在原有采集/转换/自检之后追加三步：

1. 打包 + 独立校验**已转换树**（`out/smoke`，训练侧真读的形态，17 项）；
2. 两次同布局（raw↔raw）采集，`core_digest` 必须相等，并断言 `layout` 一致；
3. 篡改一个 action 分量，校验必须**失败**——防止校验器空转。

第 2 步是这段纵切真正的价值：它把「可复现」从口头承诺变成每次 PR 都跑的断言。
第 3 步是这套门禁唯一的自证方式——没有负例，无法证明校验器不是在空转。
