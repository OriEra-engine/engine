# `runs/` —— 每次训练运行的档案

这个目录是**产出**，被 `.gitignore` 忽略（`runs/*`，只放行本文件）。里面每个
子目录是一次训练运行的留档：

```
runs/
├── README.md                 # 本文（进仓库）
├── index.jsonl               # 每跑一次追加一行摘要（不进仓库）
├── _weights/                 # 脚本本身不产权重文件时的暂存区
└── <run_id>/
    └── manifest.json         # 一份完整档案（schema v1）
```

`run_id` 形如 `v1-20261210T113000Z-4f9c`：`<tag>-<UTC 时间>-<4 位随机>`。
可排序（`ls runs | sort` 就是时间序），且同一秒内两次运行不会撞名。

## 为什么要有

训练脚本会打印 loss，会写 `evidence/*.json`。但两天后要回答的是另一个问题：
**这份权重是哪个提交、哪版 rustc、哪份数据、什么命令产出的？**

答不上来，就没法说"同一条命令再跑一次应该得到同一份权重"，也就无从判断某次
数值变化是真的改进了，还是换了 torch 版本。manifest 就是把这个问题的答案钉在
磁盘上。

## schema v1

```jsonc
{
  "schema": 1,
  "run_id": "v1-20261210T113000Z-4f9c",
  "created_at": "2026-12-10T11:30:00Z",   // UTC，ISO-8601

  "git":    { "commit": "9afd6f6…", "branch": "chore/repro-baseline", "dirty": false },
  "build":  { "rustc": "1.100.1", "cargo": "1.100.1", "os": "macos", "arch": "aarch64" },
  "python": { "version": "3.12.16", "lock_sha256": "…" },   // lock 指 uv.lock

  "dataset": {
    "name": "sim-jsonl:probe-band3",
    "core_digest": "3013b5b2…",   // 见下：可重算的数据指纹
    "episodes": 300,
    "path": "/tmp/probe-band3/lerobot-v21"   // 绝对或仓库相对，verify 用它重算
  },

  "seed": 0,
  "config_hash": "sha256:…",      // 超参规范哈希（键排序、紧凑分隔）
  "config": { … },                // 原始超参，可选
  "command": "python3 scripts/train_residual_probe.py --seed 0 …",
  "metrics": { … },               // 报告用，不参与校验
  "weights": { "sha256": "…", "bytes": 91116, "path": "…/residual_probe_v1.bin" },
  "parent_run": null              // 续训/微调时指向上一次 run_id
}
```

### 字段口径

| 字段 | 怎么来的 | 用途 |
| --- | --- | --- |
| `git.dirty` | `git status --porcelain` 非空 | 权重产自一个还有未提交改动的树——事后按 `commit` checkout 重跑必然对不上，所以必须记 |
| `build.rustc/cargo` | `rustc --version` 的第二段 | 编译器换版是"指纹漂移"的第一嫌疑人（见 `docs/REPRODUCIBILITY.md`） |
| `python.lock_sha256` | `sha256(uv.lock)` | 依赖锁的那一版；锁没变，两次数值差异就不是依赖引起的 |
| `dataset.core_digest` | 见下 | 数据换了没有 |
| `config_hash` | `sha256(json.dumps(cfg, sort_keys=True, separators=(",",":")))` | 超参换了没有 |
| `weights.sha256` | 文件内容 sha256 | 权重换了没有——**唯一能证明"同一份权重"的东西** |

### `core_digest` 的算法（必须能重算）

对 `<dataset.path>/data/chunk-*/*.jsonl` 按文件名排序，逐个：

```
h.update(文件名.encode())
h.update(b"\0")
h.update(sha256(文件内容).digest())
```

刻意与 `scripts/train_residual_probe.py` 里原有的 `dataset_core_digest()` 同一
算法——这样历史 `evidence/*.json` 里的 `six_tuple.dataset_core_digest` 与
manifest 里的能直接对比，不用换算。

### 为什么 `metrics` 不参与校验

指标是**结论**，不是**证据**。校验只回答"这份权重和这份数据是不是档案里说的
那两份"，不回答"这个模型好不好"。把指标也钉进校验，等于让"改个 metric 字段
就红"，反而鼓励大家去关掉校验。

## 验档案：`scripts/verify_run.py`

```bash
python scripts/verify_run.py runs/<run_id>          # 单份
python scripts/verify_run.py --all runs             # 整个目录
python scripts/verify_run.py --selftest             # 往返自检（preflight 跑这个）
```

它**不信档案里的摘要**，全部重算：权重文件的 sha256 与字节数、数据集的
`core_digest` 与集数、`schema`/必需键/`command`/`git.commit` 是否齐全。任何一项
对不上就 exit 1，并指出是哪一项、期望值与实算值各是多少。

自检（`--selftest`）做三件事，几毫秒跑完，不需要真训练：

1. 造两份 manifest → 两份都必须通过；
2. 两份除 `run_id`/`created_at` 外必须逐字段相等；
3. 改权重文件的 1 个字节 → 必须被 `weights.sha256` 抓到。

## 怎么进来

三个训练脚本都接了，默认就写，**不改变训练行为**（写档案失败只打印一行
`[manifest] 跳过`，不让一次跑完的训练白丢结果）：

| 脚本 | 权重文件 | `dataset` |
| --- | --- | --- |
| `scripts/train_residual_probe.py` | `--blob`（默认 `crates/oriera-embodied/assets/residual_probe_<tag>.bin`） | `--run` 指向的 jsonl 目录 |
| `scripts/train_tiny_models.py` | `runs/_weights/<model>-<时间>.pt`（`torch.save(state_dict)`） | `--run` 指向的 jsonl 目录 |
| `scripts/train_ppo.py` | `--out/ppo_model.zip` | `sim-env:<task>`（on-policy，`episodes: 0` 是事实不是缺失） |

公共开关：`--runs-root <dir>`（或环境变量 `ORIERA_RUNS_ROOT`）、`--parent-run <run_id>`、
`--no-manifest`。

## 不进版本库

`runs/` 下除本文件外全部忽略。权重动辄几十 KB 到几百 MB，而且**可以由
manifest + 代码 + 数据重算出来**——真正该进仓库的是"怎么重算"，不是重算的
结果。对外发布权重走 Releases / Drive，不走 git。
