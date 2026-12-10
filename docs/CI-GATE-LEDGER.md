# CI 门禁台账（CI-GATE-LEDGER）

> 一轮 CI 红 → 定位 → 修复 → 复跑，逐条记在这。目的不是记流水账，是让"下一次同类红灯"
> 能在两分钟内找到上次的根因与验证方式。
> 口径：只记**我们自己的**回归与误报；既有 flaky / 已 skip 的腿不进表，但会在文末列出。

---

## 第 1 轮 · PR #262 首跑（2026-12-10）

- 分支：`chore/ci-gates-and-residual-probe`，基线 `main = 73939b3`
- 首跑 run：`48454686607`（failure，2m18s）
- 修复后复跑：run **`48456486300` → success**
- 终态：**26 pass / 0 fail / 3 skipping**（`embodied-slow`、`embodied-fingerprints-matrix`、
  `lerobot-loader`；三者均为矩阵条件跳过，非失败）

### 1.1 clippy `-D warnings` 红（3 处，其中 1 处是真 bug）

| 项 | 内容 |
|---|---|
| 现象 | `could not compile oriera-embodied (lib test) due to 5 previous errors`；Windows 腿 lib 侧 2 errors |
| 根因 A | `validity.rs` 的 `let mut read_f32` 不需要 `mut`（`unused_mut`） |
| 根因 B | 同一段 blob 解析用 `chunks_exact(4)`，clippy 建议 `as_chunks::<4>()`，而该 API 需要比 workspace MSRV 更新的 std（`clippy::chunks_exact_to_as_chunks`） |
| 根因 C | `env.rs` 的 `residual_probe_is_report_only` 循环尾部 `o1 = r1.obs` / `o2 = r2.obs` 赋值后从不读（`unused_assignments`） |
| 根因 D（真 bug） | `range_sweep_into_wall_is_rejected` 的 `#[test]` 被粘到上一行注释末尾（`…→ Intersect。    #[test]`），函数既无属性又被判 `dead_code` ⇒ **该测试从未执行过**；粘接由提交 `48984f3` 引入（插入新段落时吃掉了换行） |
| 修复 | 去 `mut`；改成显式步进的小端解码（不抬 MSRV、不留 `allow`）；删死赋值；恢复 `#[test]` 并让 doc 与断言一致 |
| 复现命令 | `cargo clippy -p oriera-embodied --all-targets --features rigid3d,cam -- -D warnings`（还要加 `spec,urdf,rigid3d,cam,json` 与 `--workspace --all-targets`） |
| 本机结果 | 上述全部 0 error |
| CI 结果 | `rust (embodied-rigid3d-cam)` / `rust (embodied-spec)` / `rust (core)` / `windows-check` 全 pass |
| 教训 | 本地只跑 `cargo test` 不会红——这些 lint 在 test 下只是 warning。已把 clippy 并入 `scripts/preflight.sh` |

### 1.2 wasm-sync 的 schema-pin 在 runner 上误报

| 项 | 内容 |
|---|---|
| 现象 | `[A] wasm-bindgen: lock=None driver=0.2.130` → `FAIL: 读不到 Cargo.lock 的 wasm-bindgen 版本或 wbg-driver 的 pin`；但同一条腿的重建与符号对拍是成功的 |
| 根因 | 本仓库 `.gitignore:3` 忽略了 `Cargo.lock`，CI checkout 里没有该文件；且 `wasm-bindgen` 只在 wasm32 目标下引入，宿主解析的 lock 里也常无该条目。实现把"文件不存在"与"文件在但无该包"都塌成 `None`，然后和 pin 一起判死 |
| 修复 | ① 版本解析加 `cargo metadata --filter-platform wasm32-unknown-unknown` 兜底（浏览器侧真正编译的那一版，比读 lock 更权威）；② 两条路都取不到时把**原因原文**写进报告并跳过 A 段，不判红——错配不会漏，B 段重建 glue 时 `wbg-driver` 会以 bindgen-format schema 错拒收 |
| 本机三条路径 | 有 lock → `resolved=0.2.130 from=Cargo.lock`；无 lock + 联网 → `from=cargo metadata (wasm32)`；无 lock + 离线 → 明确跳过、不 FAIL |
| CI 证据（run 48456486300） | `[A] wasm-bindgen: resolved=0.2.130 driver=0.2.130 from=cargo metadata (wasm32)（fallback：没有 Cargo.lock（.gitignore 忽略了它，CI checkout 不带））` / `[B] OK → …/oriera_wasm.wasm` / `[D] symbols vendor=35 rebuilt=35 | wasm 1727908 → 1850077 B | glue 27818 → 28145 B` / `wasm-sync OK：schema 对齐、可重建、导出面与 vendor 一致` |

### 1.3 data-pipeline 的 oracle 路径错（本地复现不出来）

| 项 | 内容 |
|---|---|
| 现象 | `FAIL: out/smoke/lerobot-v21 下没有 data/chunk-*/*.jsonl` |
| 为什么本地绿 | 本机没装 `pyarrow`，转换步直接崩，目录停在"引擎直出"形态（`data/chunk-000/*.jsonl` 还在）——而 CI 的转换步是成功的 |
| 根因 | `jsonl_to_lerobot_v21.py` 会把 jsonl **归档**进 `raw_jsonl/`，`data/chunk-000/` 换成 parquet；CI 步骤顺序是"采集 → 转换 → selfcheck → … → oracle"，oracle 拿到的是转换后布局，脚本却只 glob `data/chunk-*/*.jsonl` |
| 修复 | 按布局顺序探测 `data/chunk-*/*.jsonl` → `raw_jsonl/*.jsonl`，打印实际用的布局并写进 `--json` 报告；两种都没有而只有 parquet 时，明确说明"这是转换后布局、需保留 raw_jsonl"。**不引入 pyarrow**——那是转换器的依赖，不该传染给判定器 |
| 本机三态 | 未转换 ✓；转换后 ✓（oracle 2/2 == engine 2/2）；只剩 parquet → 明确报因由；篡改标签仍 `exit≠0` |
| CI 证据（run 48456486300） | `episodes 布局: raw_jsonl（转换后源码存档）` / `逐集标签一致 ✓（独立重算 == 引擎回执）` / `oracle 独立重算 2/2 == 引擎回执`；`Tampered label must be caught by the oracle` 步通过 |

### 1.4 结构性修复：把 CI 口径搬回本地

| 项 | 内容 |
|---|---|
| 问题 | 前两条红都属于"本地从没按 CI 口径跑过"，不是运气 |
| 修复 | 新增 `scripts/preflight.sh`：fmt → 各 feature 腿 clippy → 各 feature 腿 test → `check_layers` / `check_manifests` / `check_numbers` / `wasm_sync --skip-build`；`--smoke` 追加"采集 → 转换 → oracle"（正是这次红的路径），`--full` 追加 workspace 全量。解释器自选（找带 pyyaml 的 venv），环境缺库不会被伪装成门禁失败 |
| CI 侧补洞 | 新增矩阵腿 `agent-embodied-example`（`cargo clippy/test -p oriera-agent --features rigid3d,cam,spec,urdf`）：`embodied_sim_collect` 只在 agent 的这组 feature 下编译，此前**没有任何腿 clippy 它** |
| 文档 | `CONTRIBUTING.md` 把 preflight 写成提交前必跑项，并说明为什么 `cargo test` 不能替代 |
| 本机自检 | `scripts/preflight.sh --smoke` 全 15 步绿；CI 上 `rust (agent-embodied-example)` pass |

---

## 附：既有跳过腿（非本轮引入，不作为通过依据）

| 腿 | 跳过条件 | 说明 |
|---|---|---|
| `embodied-slow` | PR 触发时按 matrix 条件跳过 | main 上它是唯一既有的失败腿，PR 上不跑 |
| `embodied-fingerprints-matrix` | 同上 | 跨机浮点/长跑，留夜间或手动 |
| `lerobot-loader` | 同上 | 依赖可选运行时 |

---

## 门禁登记 · SSD-1 §6 的 G-02/G-03/G-05/G-08（report-only，2026-12-10）

| 项 | 内容 |
|---|---|
| 来源 | `docs/STANDARD-SUCCESS-AND-DETERMINISM.md` §6 表；本轮以 report-only 上线（标准允许的最小上线形态：先观察基线，连续 3 次越过警戒线才升级为必备门） |
| 实现 | `scripts/ssd_gates.py`，阈值写死在脚本顶部常量（`SPEC_HASH_BASELINE`、`FLOAT_TOL`、`known-flips` 条目上限 `floor(N/12)`）——**改阈值等于改标准，要单独一条提交** |
| CI | `.github/workflows/ci.yml` 的 `ssd-gates` 作业，`continue-on-error: true`；同作业顺带跑非终止 12 集 trace + 离线重算判据 + `flip_rate`，读数作为 artifact `ssd-gates` 上传 |
| 不红保证 | 作业级 `continue-on-error`，即使四道门全 FAIL 也只染黄该作业，不改变 workflow 结论；`--strict` 只在本机手动用 |
| 断言（按标准原话） | G-02 容差入 contract（0.09 → 0.0901 后 `spec_hash` 必须变）；G-03 `--trace` 旁路无副作用（`lerobot-v21/` 逐字节 + 指纹相同）；G-05 边界样本台账（字段/路径/条目上限）；G-08 成功率口径（`success_rate` == 逐集布尔均值，1e-12） |
| 本机首跑 | 4/4 PASS，合计 1.06 s：G-02 `c90869dcf6a04875` → `6d80558ed86c01ef`；G-03 11 个数据集文件逐字节相同且指纹相同；G-05 1 条（上限 1）；G-08 `0.916667 == 均值 0.916667`。原始读数 `evidence/ssd-gates-baseline.json` |
| 已知误报面 | G-02 用 1 集采集读 banner 里的 `spec_hash`（`--validate` 不认 `--set`，见下）；G-03 只比 `lerobot-v21/` 与 `fingerprints`，不比 `run_manifest`（含耗时）；G-05 只校验台账自身，不与 G-04 实测的翻转集交叉核对（那是 DT-2 硬门的事） |
| 待办 | ① `--validate FILE --set a.b=v` 目前静默忽略 `--set`（G-02 因此改走一次真实采集），修好后 G-02 可降到毫秒级；② G-04 的跨目标对拍仍在本机手动跑，等 `flip_rate` 在 CI 上稳定几次后再决定是否把 wasm 腿接进来 |
