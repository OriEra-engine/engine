# 可复现性基线

这份文档回答一个问题：**换一台机器、换一天，怎么知道跑出来的是同一个结果？**

判据不是"我记得是这样"，而是三样东西都能对上：

1. **工具链是常量**——`rust-toolchain.toml` 钉死版本，CI 与本地同版；
2. **依赖是锁**——`Cargo.lock`（git 里不带，但每次构建生成）+ `uv.lock`（带）；
3. **每次运行留档**——`runs/<run_id>/manifest.json` 记下当时的提交、工具链、
   数据集摘要、命令、指标与权重摘要，事后能重算比对（`scripts/verify_run.py`）。

第 3 条的细节见 `runs/README.md`；本文管前两条。

---

## 1. Rust 工具链：`1.100.1`

`rust-toolchain.toml` 的 `channel` 是具体版本号，不是 `stable`。

原因很实在：`stable` 每六周进一次版本，`cargo test` 里那些"同一份物理、同一个数"
的断言（`embodied_fingerprints.v2.json`）一旦漂了就没人说得清是代码改了还是编译器
换了。钉住版本，漂移才有唯一解释。

### 谁必须跟着改

| 位置 | 数量 | 说明 |
| --- | --- | --- |
| `rust-toolchain.toml` | 1 | 唯一真源 |
| `.github/workflows/ci.yml` | 14 | `dtolnay/rust-toolchain@1.100.1` |
| `.github/workflows/release.yml` | 2 | 同上 |
| `.github/workflows/pypi-release.yml` | 2 | 同上 |

**只钉仓库文件不钉 CI 等于没钉**：`dtolnay/rust-toolchain@stable` 会在 runner 上装
它自己解析到的版本，本地按文件又解析另一版，两边的差异最后会伪装成"代码问题"。
`scripts/preflight.sh` 的 `check_toolchain_pin` 就是拦这个——channel 写成滚动频道直接
红，workflows 里出现与文件不同版的 pin 也红。

### 本机装法

```bash
rustup toolchain install 1.100.1 --profile minimal --component clippy,rustfmt
rustup run 1.100.1 cargo clippy --version   # clippy 0.1.100 (20ddd01716 2026-11-25)
rustup run 1.100.1 cargo fmt --version      # rustfmt 1.11.0-stable (20ddd01716 2026-11-25)
```

仓库里存在 `rust-toolchain.toml`，所以在仓库目录里直接 `cargo` / `cargo clippy` 就会
用 1.100.1，不用写 `+1.100.1`。

### 升级流程

改 `rust-toolchain.toml` → 同步 18 处 workflow pin → 跑 `scripts/preflight.sh`
（会全量重建，因为 rust-cache 的 key 变了，**慢是预期的，不要为此回退版本**）→
CI 全绿后合并。同一次提交里把新版本号写进提交信息，方便日后 `git log` 回溯。

---

## 2. Python 依赖：`uv.lock`

`pyproject.toml` 声明依赖，`uv.lock` 是解析结果（103 个包的完整闭包）。提交锁，
是因为"pip install 一堆名字"装出来的东西每周都不一样，而训练脚本的数值依赖
numpy/torch 的具体版本。

### 两个 Python 版本，不是笔误

| 口径 | 版本 | 在哪 | 为什么 |
| --- | --- | --- | --- |
| **开发 / 训练** | **3.12** | `ci.yml` 的 python 腿、`uv sync --frozen`、本机 `.venv-train` | 训练脚本与数据管线的运行环境，锁就是按 3.12 解并验证过的 |
| **发布（wheel）** | 3.11 | `pypi-release.yml` 的打包矩阵 | 下游用户装 `oriera-sim` 时的最低可用版本，属于分发矩阵，另议 |

所以看到 `requires-python = ">=3.10"` 而 CI 跑 3.12、打包用 3.11，不是配置漂移：
`requires-python` 是**对下游的承诺**（wheel 能在 3.10+ 装上），3.12 是**我们自己的
运行口径**。`lerobot` 从 `3.12` 起才发布，所以它在 `[project.optional-dependencies].act`
里带了 `python_full_version >= '3.12'` 的 marker——这样锁在 3.10/3.11 的分支上不会
因为 lerobot 无解而整体失败。

### 依赖分组

| 组 | 内容 | 用途 |
| --- | --- | --- |
| 基础 `dependencies` | `numpy`、`torch` | 三个训练脚本的共同闭包，`uv sync --frozen` 装完即可跑 |
| `extra: data` | `pyarrow`、`imageio`、`imageio-ffmpeg` | `jsonl_to_lerobot_v21.py` 转换、相机 mp4 回放 |
| `extra: dev` | `pyyaml` | `check_manifests.py` 读 YAML 清单 |
| `extra: act` | `lerobot[dataset]` | ACT 对照实验，体积大、默认不装但在锁里 |

`[tool.uv] package = false`：本仓库真正的产物是 Rust 编出来的 `oriera_sim` 扩展模块，
让 uv 去 build 工程本身会触发 maturin 编 `oriera-agent`——python 腿不该背这个依赖。

### 干净机器上验证

```bash
UV_PROJECT_ENVIRONMENT=/tmp/uvlock-verify uv sync --frozen --python 3.12
/tmp/uvlock-verify/bin/python -c "import numpy, torch; print(numpy.__version__, torch.__version__)"
# 实测：3.12.16 / numpy 2.2.6 / torch 2.15.0（与本机 .venv-train 一致）
```

### 改了 pyproject 忘了重锁

`uv lock --check` 会红：它拿 `pyproject.toml` 重新解一次，与现有 `uv.lock` 比对。
这条检查在两个地方跑——`ci.yml` 的 `python-lock` 腿，以及 `scripts/preflight.sh`。
重锁命令：`uv lock`（有代理的机器 `HTTPS_PROXY=... uv lock`）。

---

## 3. 运行档案：`runs/<run_id>/manifest.json`

前两条保证"环境是同一个"，第三条保证"**这一次运行**能被复核"。

`scripts/run_manifest.py` 在每次训练结束时写一份 schema v1 档案（提交 / 工具链 /
python 锁 / 数据集摘要 / seed / 超参哈希 / 命令 / 指标 / 权重摘要 / 父运行），
`scripts/verify_run.py` 不信档案里的摘要、全部重算，对不上 exit 1。字段口径、算法
与三个训练脚本的接法见 **`runs/README.md`**（那是契约，随仓库提交；`runs/` 下的
内容是产出，被忽略）。

### 验收记录（2026-12-10，本机）

同一份数据（`/tmp/probe-band3/lerobot-v21`，300 集、`core_digest 3013b5b2…`）
同参数连跑两次残差探针（300 epoch / seed 0 / cpu）：

| 字段 | 运行 A | 运行 B | 判读 |
| --- | --- | --- | --- |
| `run_id` | `v1-…033139Z-41ed` | `v1-…033239Z-192d` | 必然不同 |
| `created_at` | `03:31:39Z` | `03:32:39Z` | 必然不同 |
| `git.commit` / `dirty` | `41cbc5c` / `true` | 同 A | 一致（`dirty=true` 是真的：跑这两次时 C3 的改动还没提交） |
| `build.rustc` / `cargo` | `1.100.1` | `1.100.1` | 一致（工具链已钉） |
| `build.os` / `arch` | `darwin` / `arm64` | 同 A | 一致（`os` 取 `platform.system()` 小写，不是 `macos`） |
| `python.version` / `lock_sha256` | `3.13.18` / `e0f6161d…` | 同 A | 一致 |
| `dataset.core_digest` / `episodes` | `3013b5b2…` / 300 | 同 A | 一致 |
| `seed` / `config_hash` | `0` / `sha256:013301f7…` | 同 A | 一致 |
| `weights.sha256` / `bytes` | `0adf865f…` / 91116 | 同 A | **一致：同一 seed 出同一份权重** |
| `metrics.wall_s` | 57.23 | 57.56 | 唯一"可解释差异"：墙钟 |
| `command` / `weights.path` | `…/A/…` | `…/B/…` | 仅输出目录不同（为不覆盖 A） |

差异只有四类，每一类都有原因：id、时间、输出路径、墙钟。权重摘要逐位相同，
说明这条链路是真的可复现，而不是"看起来差不多"。

`dirty=true` 不是瑕疵而是这条字段该有的样子：两次运行都发生在 C3 还没提交的树上，
档案如实记了"这份权重对应的代码状态里还有未提交改动"——照 `git.commit` 去 checkout
重跑必然对不上，事后看到这一位就不会白找原因。提交完再跑，这一位会变成 `false`。

`verify_run.py` 对两份档案均通过（`2/2 通过`，exit 0）；把 B 的权重文件第
5000 字节翻转 1 位后：

```
FAIL  runs/v1-20261210T033239Z-192d/manifest.json
      - weights.sha256 不符：档案 0adf865fd390… / 实算 66261783abcb…
1/2 通过            (exit 1)
```

还原该字节后重新校验恢复 `2/2 通过`。这条也正是 `preflight.sh` 里
"run ledger round-trip" 步骤每次提交前自动跑的往返（`verify_run.py --selftest`，
几毫秒，不跑真训练）。
