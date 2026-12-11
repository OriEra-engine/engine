# 成功判据观测手册（尺子用法）

> 状态：Draft v1（2026-12-10）｜适用范围：`oriera-embodied` 全部任务的离线重算、成功率口径、
> `flip_rate` 测量与 SSD-1 四道门。读者是本仓引擎/评测工程师。
> 关键词：**MUST / MUST NOT / SHOULD / SHOULD NOT / MAY** 按 RFC 2119 解释。
> 判据契约（谓词、阈值、类别语义）只写在 `docs/STANDARD-SUCCESS-AND-DETERMINISM.md`（下称 SSD-1）里；
> 本文只讲测量工具怎么用，MUST NOT 在本文里改判据或定阈值。

## 1. 定位：这份文档与 SSD-1 的关系

SSD-1 回答「判据应该长什么样」（SS-1 ~ SS-8、DT-1 ~ DT-4）；本文回答「判据已经在 trace 里，怎么在不重跑仿真、不改谓词的前提下把它量出来」。

本轮工程动作的原则是**先造尺子、后改契约**：

- MUST NOT 改任何 success 谓词与阈值；
- 只加测量工具（离线重算、`flip_rate` 测量）与门禁（G-02 / G-03 / G-05 / G-08，report-only）；
- 工具读到的证据落盘在 `evidence/`，作为下一步「是否切到 v2 判据」的输入，本文不替那一步做决策。

读完本文应当能在 3 分钟内完成三件事：

1. 拿一份已有 trace 离线重算成功判据（不重跑仿真），并同时看到 v1 / v2 两套口径的逐集结果；
2. 报成功率时把 `success_once` 与 `success_at_end` 分开，并判断两者何时按定义相等、何时不该相等；
3. 量 `flip_rate`（N 集 × k 种扰动），并正确解读它：它衡量「判据离边界多近」，不衡量「谁的物理对」。

## 2. 为什么必须先有尺子

成功判据是一个纯函数 `(state) -> bool`：输入是该 tick 的物体位置、夹爪状态、静止计数，输出是布尔量。这些状态在 `--trace` 落盘的 JSONL 里已经逐 tick 记录，因此：

- **重算比改代码重跑便宜几个数量级**：离线打分不需要编译、不需要物理步进，一份 trace 可以反复按不同口径评分；
- **不改契约就能给决策证据**：在不动 success 谓词的前提下，同一批轨迹可以并行打 v1（瞬时区判据）与 v2（区判据 + 释放 + 静止）两套分，对照结果直接回答「v2 会不会把这批金标翻掉」；
- **尺子本身要自检**：重算器从相邻 tick 的物体中心位移重算静止计数，并与 trace 里引擎记录的 `still` 列逐 tick 对齐；对齐不上（`still_max_mismatch != 0`）时，读数不可用，先查尺子。

判据语义、任务类别（`place` / `reach` / `pass-through`）与术语定义见 SSD-1 §4、§9.2；本文沿用其措辞，不另造词。

## 3. 三个工具

> 只想看「12 集现在什么结果」，别读这一节，直接跑 §11.1 那一条命令（`scripts/pick_place_table.py`）。下面三个是它和 CI 底下的零件。

### 3.1 `scripts/recompute_success.py`：离线重算成功判据

**解决什么问题**

给定一份 `embodied_sim_collect --trace` 写出的 JSONL 加它旁边的 `<trace>.meta.json`，把判据在 trace 上重新实现一遍，同一集同时按 v1 / v2 两套口径打分。不重跑仿真，不动引擎谓词。

两套口径（与 `crates/oriera-embodied/src/embodied_env/tasks.rs` 的 `success()` 同构）：

- `v1`（瞬时区判据）：`d_obj_goal < goal_xz_tol && goal_y_min < obj_y < goal_y_max`，即 `pick_place@v1` 的历史金标口径；
- `v2`（区判据 + 释放 + 静止）：`obj_in_zone && grip < release_below && still_steps >= rest_steps`，即 `pick_place@v2` 的判据形态。其中 `still_steps` 由本脚本从相邻 tick 位移重算（速度 < `rest_speed` 记一 tick，动一 tick 归零），并用 trace 的 `still` 列自校验。

**最小可用命令**（当前工作目录 = 仓库根，`python3`）：

```bash
# 逐集双口径 + v1/v2 对照，表格打到 stdout
python3 scripts/recompute_success.py --trace out/nat12/trace.jsonl --markdown

# 落成可提交的 JSON（CI / 台账用）
python3 scripts/recompute_success.py --trace out/noterm/trace.jsonl --json evidence/success-recompute-noterm.json
```

对应采集命令（trace 是纯旁路，不改轨迹；G-03 实证数据集逐字节不变）：

```bash
# 终止模式（金标轨迹，terminate_on_success=true）
./target/release/examples/embodied_sim_collect --task pick_place --episodes 12 \
  --seed0 1000 --out out/nat12 --trace out/nat12/trace.jsonl

# 非终止模式（v2 可比的轨迹）
./target/release/examples/embodied_sim_collect --task pick_place --episodes 12 \
  --seed0 1000 --out out/noterm --trace out/noterm/trace.jsonl \
  --set task.params.terminate_on_success=false --gate report
```

**输入**：trace JSONL（`step=-1` 是 reset 态，其后每行是「动作 k 执行之后」的状态）+ 边车 meta（schema `oriera.trace-meta/1`）。**输出**：每集的 `v1` / `v2` 各自 `once`、`at_end`、`first_step`、`success_ticks`、`longest_run`，以及汇总（成功率、翻转集、退化集、spawn-in-goal 集、尺子自检）。

**一个真实读数**（非终止轨迹，`evidence/success-recompute-noterm.json`，spec_hash `08cdbc1deb032368`）：v1 once 12/12、at_end 11/12；v2 once 12/12、at_end 11/12；v1→v2 逐集翻转 0/12（`flip_rate 0.000`）；尺子自检 `still_max_mismatch = 0`（重算的静止计数与引擎记录逐 tick 对齐）。

**常见误用**：

- **在终止轨迹上读 v2 分**：`terminate_on_success=true` 时轨迹在首次成功的 tick 就被切断，v2 需要成功之后再静止 10 个 tick，那段数据根本不存在。此时 v1→v2 标为「不可比」，MUST NOT 把 v2 的 0/12 解读成「v2 判据失败」；
- **忽略 `truncated_by_terminate` 标志**：`at_end` 是「轨迹最后一 tick」的状态；轨迹被切断时它不是「整集结束态」，读 `at_end` 前先看这个标志；
- **把退化集算进分母**：trace 落盘时还不知道某集会被剔除，脚本按引擎同款规则（`ticks < 5` 且末行 `terminated`）认出并排除；汇总里同时给出 `blocks_in_trace` 与 `episodes`，两者不一致时以 `episodes` 为分母；
- **尺子不对齐仍出报告**：`still_max_mismatch != 0` 时脚本在 stderr 报警，该批读数 MUST NOT 进入任何对外材料。

### 3.2 `scripts/measure_flip_rate.py`：N 集 × k 扰动的成功率与翻转

**解决什么问题**

同一 N 集、同一 spec 下，跑 k 种扰动/构建配置，逐集比对结局，输出各格成功率与两两之间的 `flip_rate`（定义见 SSD-1 §9.2）。扰动分三族：

| 族 | 怎么产生 | 为什么能翻面 |
| --- | --- | --- |
| `ulp` | `--perturb NAME=IX,IY,IZ`：reset 时对 `props[0]` 初始摆放按 IEEE-754 位模式 ±k ulp | 1 ulp 的初始差在接触事件上被放大（`docs/DETERMINISM.md` seed 66546） |
| `target`（跨目标） | `--wasm-glue DIR`：对参照格每个 seed 跑一次 `dump_episode_trace.mjs`；或把已有报告当 `--cell name=report.json` 喂进来 | 不同目标 = 不同浮点求值顺序（`nalgebra` gemm 分块 vs 标量） |
| `build`（en-d） | 另一份二进制（`--run name:BIN`），例如临时开 `rapier3d/enhanced-determinism` 重编的那份 | 同一份代码、不同浮点求值路径 |

**最小可用命令**：

```bash
# 默认三格：identity / ulp+1 / ulp-1；跨目标格接 wasm glue
python3 scripts/measure_flip_rate.py --out evidence/flip-rate-pick-place.json --wasm-glue out/wasm/glue

# 已有报告时把它当一格，不重跑 wasm
python3 scripts/measure_flip_rate.py --cell wasm=out/wasm/eval_report.json

# 显式指定扰动与二进制（en-d 构建用）
python3 scripts/measure_flip_rate.py \
  --perturb identity=0,0,0 --perturb ulp+x=1,0,0 \
  --run end:/path/to/en-d-bin --out /tmp/fr.json
```

**输入**：任务、集数、`seed0`、扰动格（缺省 identity / ulp+1 / ulp−1）、参照格（`--reference`，缺省 identity）。**输出**：每格逐集布尔与成功率、两两配对的 `flips`（seed 列表）、`flip_rate`、`agreement`，以及 `flip_rate_max` 与是否越警戒线（`over_alert`）。

**一个真实读数**（12 集，参照格 identity，`evidence/flip-rate-pick-place.json`，spec_hash `c90869dcf6a04875`）：identity 11/12；ulp+1（reset 处三轴各 +1 ulp）11/12，翻转 0 集；ulp−1 10/12，翻转集 = {66546}；跨目标 wasm 10/12，翻转集 = {66546}。`flip_rate_max = 0.0833 = 1/12`，**没有越过** SSD-1 G-04 的 1/12 警戒线；本轮 report-only，不拦。

**常见误用**：

- **把 `flip_rate` 当成物理一致性指标**：它只描述「判据离边界多近」，不描述谁的物理对；读数 MUST 与样本量一起出现；
- **跨目标格比两边没有的 seed**：配对只取两边都有的集；`--cell` 喂入的历史报告若 seed 集合不同，只按交集算；
- **在终止轨迹上用 v2 结局做翻转对照**：与 3.1 同一条限制，结局口径必须先可比。

### 3.3 `scripts/ssd_gates.py`：SSD-1 四道门（report-only）

**解决什么问题**

把 SSD-1 §6 里 G-02 / G-03 / G-05 / G-08 四道门脚本化。四道门只测「看起来无争议的事实」，阈值按标准写死在脚本里；改阈值 = 改标准，要单独一条提交。

**最小可用命令**：

```bash
# 四道全跑，人话摘要打到 stdout
python3 scripts/ssd_gates.py

# 结果落盘 JSON；G-08 可直接读一份已有 eval_report 省一次采集
python3 scripts/ssd_gates.py --json evidence/ssd-gates-baseline.json --report out/eval_report.json

# 只跑指定门；--strict 有 FAIL 时 exit 1（默认不拦）
python3 scripts/ssd_gates.py --only G-02,G-08 --strict
```

**输入**：采集器二进制（`--bin`，缺省 release 路径）、可选已有报告（`--report`）。**输出**：每道门的 `status`（pass/fail）、度量、逐条 `checks` 与人话 `detail`，外加汇总（total / pass / fail）。

**常见误用**：

- **把 report-only 当硬门**：脚本默认永远 exit 0，CI 只收集不拦；只有 `--strict` 才在 FAIL 时非零退出；
- **在脚本里改阈值**：阈值来自 SSD-1 §6，MUST NOT 在脚本内放宽；
- **用本机数字代替 CI artifact**：本机读数只作基线；跨平台数字以 CI artifact 为准。

## 4. 12 集逐集对照

同一批 `pick_place@v1` 课程（12 集，`seed0=1000` + 退化重抽）在两种采集配置下的离线重算结果。证据：`evidence/success-recompute-golden.json`、`evidence/success-recompute-noterm.json`。

| 配置 | spec_hash | v1 once | v1 at_end | v2 once | v2 at_end | v1→v2 翻转 |
| --- | --- | --- | --- | --- | --- | --- |
| 终止模式（`terminate_on_success=true`） | `c90869dcf6a04875` | 11/12（91.7%） | 11/12 | 0/12（**不可比**） | 0/12 | 不可比 |
| 非终止模式（`terminate_on_success=false`） | `08cdbc1deb032368` | 12/12 | 11/12 | 12/12 | 11/12 | 0/12（`flip_rate 0.000`） |

怎么读这张表：

- **终止模式下 v2 是 0/12 但不可比**：v1 判据在首次成功的那一 tick 就终止轨迹，v2 需要成功之后再静止 10 个 tick，那段数据不存在；金标轨迹里 v2 的 `longest_run` 全为 0。这是本轮最重要的方法论结论之一：v2 只能在非终止轨迹上评。
- **非终止模式下两口径结局一致**：v1 与 v2 都是 once 12/12、at_end 11/12，逐集翻转 0 集；尺子自检 `still_max_mismatch = 0`。
- **v2 判据时点明显更晚**：同一集（seed 1000）v1 首次成立在 step ≈340，v2 首次成立在 step ≈420，晚约 80 tick——这是静止窗 + 释放的代价。
- **spawn-in-goal 集**：非终止轨迹里 seed 1001 前 5 tick 已在区里（生成即入区）。终止模式下它会被当退化集重抽；非终止模式下集不会「在 5 步内结束」，退化滤器失效，需要用 spawn-in-goal 口径单独识别。排除它之后：v1 once 11/11、v2 once 11/11（`evidence/success-recompute-noterm.json` 的 `excluding_spawn_in_zone`）。
- **退化集落盘**：金标 trace 里还夹着一块退化集（seed 1001，1 个 tick）。`--trace` 落盘时还不知道该集会被剔除，脚本按引擎同款规则认出并排除：`blocks_in_trace=13 / episodes=12`。

### 4.1 `success_once` 与 `success_at_end` 何时相等

- `terminate_on_success=true` 时，**`success_once == success_at_end` 恒成立**：成功即终止，末态就是首次成功态；
- 只有 `terminate_on_success=false`，或判据本身是 `@v2`（静止窗）时，两者才会分开：`once` = 整集是否至少达成一次，`at_end` = 终点是否仍在成功态；
- 报成功率 MUST 双列 `success_once_rate` / `success_at_end_rate`，两者 MUST NOT 互相替代（SSD-1 SS-8）。

一个口径必须带前缀的实例：同一 12 集在非终止配置下，历史字段 `success`（= `terminated`）是 0/12，而 `success_once` 是 12/12。**不带口径的「成功率」三个字，同一批数据可以同时报成 0% 和 100%**——这就是 G-08 要把 `success_rate` 与逐集布尔均值锁死的原因。

## 5. `flip_rate` 怎么读

**定义**（SSD-1 §9.2）：同一 spec、同一 seed 集合下，两个目标（或两个构建配置）结局不同的集数占比。本工具里 `flip_rate = |{seed: 结局不同}| / N`，参照格由 `--reference` 指定（缺省 identity）。

**警戒线**：SSD-1 G-04 写死 `flip_rate ≤ 1/12`（12 集课程，即 8.3%）；劣于警戒线即红。本轮为 report-only，越线只记录、不拦。

**本轮读数**（12 集，`evidence/flip-rate-pick-place.json`）：

| 格 | 扰动 | 成功集 | 与 identity 翻转集 | `flip_rate` |
| --- | --- | --- | --- | --- |
| identity | reset 位模式 (0, 0, 0) | 11/12 | — | — |
| ulp+1 | reset 三轴各 +1 ulp | 11/12 | 无 | 0.000 |
| ulp−1 | reset 三轴各 −1 ulp | 10/12 | {66546} | 0.0833（1/12） |
| wasm | 跨目标（node 导出） | 10/12 | {66546} | 0.0833（1/12） |

`flip_rate_max = 0.0833 = 1/12`，未越警戒线；翻转集 66546 已登记在 `evidence/known-flips.json`（G-05 台账）。

**为什么「翻转 ≠ 物理错」**：翻转只说明该集判据贴边——`d_obj_goal` 距容差很近，1 ulp 的初始差或不同浮点求值顺序就足以把布尔量翻过去。它不说明哪一侧物理更正确；要判断物理一致性，走 SSD-1 DT-2 的自由飞行段 / 接触段可观测量上界，而不是看 `flip_rate`。贴边样本的定义与登记要求见 SSD-1 §9.2 与 G-05。

## 6. 四道门

证据：`evidence/ssd-gates-baseline.json`（本机，ubuntu 侧数字以 CI artifact 为准）。四道门本轮合计耗时约 1.1 s。

| ID | 断言 | 本轮读数 | 类别 |
| --- | --- | --- | --- |
| G-02 | 改 `goal_xz_tol` 0.09 → 0.0901 后 `spec_hash != c90869dcf6a04875`；还原后相等 | `c90869dcf6a04875` → `6d80558ed86c01ef`，还原相等 → **PASS** | report-only |
| G-03 | 同 seed 带/不带 `--trace`：`lerobot-v21/` 逐字节相同 + `eval_report.fingerprints` 相同 | 11 个文件逐字节相同、`fingerprints` 相同 → **PASS** | report-only |
| G-05 | `evidence/known-flips.json` 每条有 seed/spec_hash/证据路径/review 日期；条目 ≤ `floor(N/12)`；路径存在 | 台账 1 条（上限 `floor(12/12)=1`），字段与证据路径齐全 → **PASS** | report-only |
| G-08 | `eval_report.success_rate` == 逐集布尔均值（容差 1e-12）；`n=1` 时 MUST 标注 | `success_rate = 0.916667` == 逐集布尔均值（1e-12） → **PASS** | report-only |

**升级路径**：四道门当前是 report-only，CI 只收集不拦。按 SSD-1 §6，**连续 3 次越过警戒线**再升级为必备硬门；这是标准定的升级路径，不是放宽标准。G-04（跨目标对拍）同样在报告门与硬门之间，越线即红的阈值不变。

### 6.1 任务类别标注与 trace 边车 meta

- 10 个任务 id 钉在一条测试里（`task_classes_match_the_declared_table`，`crates/oriera-embodied/src/embodied_env/tasks.rs`）：`reach@v1` / `reach@v2` = `reach`，其余 = `place`；`pass-through` 目前无任务使用，但 `counts_as_success() == false` 的语义已钉住（只有 `pass-through` 不进成功率）。
- 标注**不进** `spec_hash`、**不进**指纹，只进 `eval_report.task_class` 与 trace 边车 meta。
- 边车 meta（`<trace>.meta.json`，schema `oriera.trace-meta/1`）记录重算判据需要的全部输入：`spec_hash`、`task_id`、`task_class`、`success_criteria`、`dt`、`max_steps`、`terminate_on_success`、`task_params`（含 `rest_speed` / `rest_steps` / `release_below`）、`reset_ulp`、`obs_dim`。
- 为让 v2 能离线重算，trace 行新增三列：`grip`（命令侧夹爪，即 `StepState::gripper`）、`still`（引擎的静止计数）、`goal_tol`。**只加键、不改已有键**；数据集与指纹逐位不变（G-03 实证）。对应只读 getter 为 `env.rs` 的 `obj_still_steps()` / `gripper_target()`。

## 7. 局限与下一步

1. **在 v1 终止的轨迹上读 v2 分属于误用**：v1 在首次入区那一 tick 就切断轨迹，静止窗所需的后续 tick 不存在；v2 读数 MUST 取自「按 v2 自己的判据终止」的轨迹（`tabletop-4dof-pick-v2.json`），或取自 `terminate_on_success=false` 的等长轨迹（见 3.1、§9）。
2. **退化滤器曾把课程集悄悄换掉（已修）**：旧规则按 `step < 5` 判「生成即入区」，而 v2 最早要等到 step 19，于是 spawn-in-goal 的 `1001` 在 v2 下不被剔除、位移带 `66538..66548` 一次没被抽到，v2 的「12 集」实际是 `1000..1011`（§9.5）。现已换成物理判据 `spawn_in_zone`（只看出生帧），两族跑同一批 seed，见 §10.1。
3. **离线重算器只覆盖部分判据**：目前覆盖 place 族的区判据 + 释放/静止两半；`drawer` 的 `pull_distance`、`push` 的 `ever_holding` 等半边判据还没进重算器。**加新任务族 MUST 先扩重算器**，再在该族上跑离线对照；重算器没覆盖的判据，离线读数 MUST NOT 对外引用。
4. **读数绑定 profile**：debug 与 release 的物理读数不保证逐位相同（v1 12 集：debug 12/12、`transitions 3847`；release 11/12、`4196`，同 seed 轨迹会分叉）。任何锚、`flip_rate`、`eval_report` 都 MUST 标名 profile，跨 profile 读数 MUST NOT 并列比较。见 §10.4。

5. **本轮不做「是否切 v2」的决策**：不动判据、不定阈值；本文的双口径对照与 `flip_rate` 证据是下一步的输入。是否把对外成功率口径切到 v2 形态，按 SSD-1 §7.2 与 SS-2 的迁移路径单独评审。

## 8. 与其它文档的关系

- `docs/STANDARD-SUCCESS-AND-DETERMINISM.md`：判据契约、门禁表、gap 表与术语定义的唯一来源；本文不重复其调研内容。
- `docs/DETERMINISM.md`：seed 66546 的逐步归因与 en-d 对照实验，是 G-04 / G-05 与 `flip_rate` 读数的数据来源。
- `evidence/`：本文所有读数的机器可读证据，schema 分别为 `oriera.success-recompute/1`、`oriera.flip-rate/1`、`oriera.ssd-gates/1`、`oriera.known-flips/1`。

## 9. v2 决策实验（2026-12-10）：并排 flip_rate、12 集对照、跨目标

本节是把 §3 的三把尺子套到「`pick_place@v2` 能不能当对外口径」这一个问题上的一次完整测量。证据：`evidence/pick-place-v2-decision.json`（schema `oriera.pick-place-v2-exp/1`）。

### 9.1 边界：v2 是新任务族，v1 一字未动

- v2 有自己的 spec（`crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json`）与 `spec_hash = 6370fe7e8d94ba64`，`pick_place@v1` 的 spec、锚、指纹 MUST 保持逐字节不变；本轮核过：`spec_hash` 仍是 `c90869dcf6a04875`，12 集 `eval_report` 逐集步数与 `evidence/flip-rate-pick-place.json` 一致。
- 判据代码本来就是两族并存（`PickPlaceTask` / `PickPlaceTaskV2`，`crates/oriera-embodied/src/embodied_env/tasks.rs`），本轮 MUST NOT 新增或修改任何谓词与阈值；所有改动都在「怎么量」与「怎么报」上。
- v2 的锚在本轮之后已单独立账：`contracts/golden/embodied_fingerprints.pick_place_v2.json`（`spec_hash 6370fe7e8d94ba64`、12 集 11 成、`transitions 5323`），与 v1 锚分文件存放，见 §10.2。

### 9.2 v1 / v2 差异表

| 维度 | `pick_place@v1` | `pick_place@v2` |
| --- | --- | --- |
| 判据表达式 | `obj_in_zone`（瞬时：`d_obj_goal < tol && y_min < y < y_max`） | `obj_in_zone && released_and_resting` |
| 静止窗 | 无 | `still_steps >= rest_steps`（10 tick）、`gripper < release_below`（0.5） |
| 是否有「松爪」条件 | 无（握着也算成功） | 有（`grip < 0.5` 才可能成功） |
| 终止时刻 | 首次 `obj_in_zone` 为真的 tick | 首次 v2 为真的 tick（松爪 + 入区 + 静止窗满三件同时成立） |
| `rest_speed` | 不使用 | 0.01 m/s（逐 tick 速度低于它才累加静止计数） |
| 容差 | `goal_xz_tol 0.09`、`goal_y ∈ (0.5, 0.62)` | 完全沿用（本轮 MUST NOT 动） |
| `spec_hash` | `c90869dcf6a04875` | `6370fe7e8d94ba64` |
| 上报的 `success_criteria` | `v1` | `v2`（`eval_report.success_criteria` 与 trace 边车 meta 都报任务自身口径；`protocol.success_criteria` 仍是协议口径 `v1`） |

两族的**策略完全相同**：脚本基线（`examples/embodied_sim_collect.rs` 的相位机 / wasm 的 `baseline_action`）只看「手臂该去哪」，不看成功规则。因此 v1 与 v2 的轨迹在同一个 seed 上必须逐 tick 一致，差别只出现在「哪一 tick 判成功、什么时候停」。

### 9.3 并排 flip_rate（同一批 seed）

参照格是各自引擎的 identity 格；12 集固定为 `1000, 66538..66548`（下称 A 集）。为什么必须固定成 A 集见 §9.5。

| 扰动族 | v1 成功率 | v1 翻转集 | v1 `flip_rate` | v2 成功率 | v2 翻转集 | v2 `flip_rate` |
| --- | --- | --- | --- | --- | --- | --- |
| identity（0 ulp，参照） | 11/12（0.9167） | ∅ | 0.000 | 11/12（0.9167） | ∅ | 0.000 |
| reset 三轴 +1 ulp | 11/12 | ∅ | 0.000 | 11/12 | ∅ | 0.000 |
| reset 三轴 −1 ulp | 10/12 | {66546} | 0.0833 | 10/12 | {66546} | 0.0833 |
| 跨目标（wasm，不同浮点求值顺序） | 10/12 | {66546} | 0.0833 | 10/12 | {66546} | 0.0833 |
| 换构建（`-C target-cpu=native`） | 11/12 | ∅ | 0.000 | 11/12 | ∅ | 0.000 |

四组扰动里 v1 与 v2 的成功集、翻转集、`flip_rate` **逐格相等**，且都未越 G-04 警戒线（`1/12 = 0.0833`）。v2 没有新增翻转；也没有一集被它救回来。

### 9.4 12 集逐集对照

**同一轨迹**（`terminate_on_success=false`，A 集 `1000, 66538..66548`，v1/v2 在同一份 trace 上离线打分；证据 `evidence/success-recompute-noterm-aset.json`）：

| seed | v1 首成功 tick | v2 首成功 tick | 多等（tick） | 松爪 tick | 静止窗（tick） | 判定时 `still` | 是否翻转 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1000 | 343 | 420 | 77 | 405 | 14 | 10 | 否 |
| 66538 | 72 | 418 | 346 | 405 | 12 | 10 | 否 |
| 66539 | 339 | 422 | 83 | 405 | 16 | 10 | 否 |
| 66540 | 344 | 417 | 73 | 405 | 11 | 10 | 否 |
| 66541 | — | — | — | 405 | — | — | 否（两族都没抓住） |
| 66542 | 341 | 420 | 79 | 405 | 14 | 10 | 否 |
| 66543 | 347 | 420 | 73 | 405 | 14 | 10 | 否 |
| 66544 | 337 | 420 | 83 | 405 | 14 | 10 | 否 |
| 66545 | 339 | 421 | 82 | 405 | 15 | 10 | 否 |
| 66546 | 341 | 418 | 77 | 405 | 12 | 10 | 否 |
| 66547 | 340 | 419 | 79 | 405 | 13 | 10 | 否 |
| 66548 | 342 | 417 | 75 | 405 | 11 | 10 | 否 |

读法：「多等」= v2 首成功 tick − v1 首成功 tick，除 `66538` 外都在 73–83 tick 之间（`66538` 的 346 属于正常：这一集 v1 在 72 tick 就摸到区里，v2 要等方块落稳到 418 tick）；「松爪 tick」是成功之前最后一次 `grip` 从 ≥0.5 掉到 <0.5 的下降沿，12 集全部落在 405（同一相位机，与 seed 无关）；「静止窗」= 首成功 tick − 松爪 tick，12–16 tick，比 `rest_steps = 10` 多出来的 2–6 tick 是松爪后方块还在微动、静止计数被反复复位的那一段。**没有一集因为「多等了 10 个 tick」从成功变失败或反过来。**

**端到端**（各自按自己的判据终止，同一批 A 集 seed）：

| seed | v1 结果 / 步数 | v2 结果 / 步数 | 是否翻转 |
| --- | --- | --- | --- |
| 1000 | 成功 / 344 | 成功 / 421 | 否 |
| 66538 | 成功 / 73 | 成功 / 419 | 否 |
| 66539 | 成功 / 340 | 成功 / 423 | 否 |
| 66540 | 成功 / 345 | 成功 / 418 | 否 |
| 66541 | **失败 / 700** | **失败 / 700** | 否 |
| 66542 | 成功 / 342 | 成功 / 421 | 否 |
| 66543 | 成功 / 348 | 成功 / 421 | 否 |
| 66544 | 成功 / 338 | 成功 / 421 | 否 |
| 66545 | 成功 / 340 | 成功 / 422 | 否 |
| 66546 | 成功 / 342 | 成功 / 419 | 否 |
| 66547 | 成功 / 341 | 成功 / 420 | 否 |
| 66548 | 成功 / 343 | 成功 / 418 | 否 |

`66541` 是抓取本身失败（700 tick 内方块从未入区），两族同时失败——静止窗救不回一个没抓住的集。

### 9.5 集合口径陷阱：v2 的 12/12 不是「更准」

用 `--seed0 1000 --episodes 12` 直接跑 v2 spec 会得到 **12/12**，而 v1 是 11/12。这两个数**不可比**：

- v1 的课程集会退化重抽：seed `1001` 在 step 1 就入区成功，被 `step < 5` 规则判为「生成即入区」并剔除，重抽到 `66538..66548`；
- v2 最早也要等静止窗（`1001` 在 v2 下是 step 19 才成功），`19 >= 5` 不再触发剔除，于是 `1001` 留在了集里，`66538..66548` 一次也没被抽到；
- 结果：v2 的课程集是 `1000..1011`（含一个 spawn-in-goal 集），v1 的课程集是 `1000, 66538..66548`（不含它）。

因此：

1. 报「v2 成功率」时 MUST 说明用的是哪个集；跨族比较 MUST 固定 seed 集合（本节全部用 A 集）。
2. v2 在自己那个集上 `ulp ±1` 两组扰动都是 0 翻转（12/12），但那个集既含 spawn-in-goal、又不含翻转易感集 `66546`，**`flip_rate = 0.000` MUST NOT 被引用为「v2 更稳」的证据**。
3. 这条副作用本身是切 v2 的前置条件，见 §9.7 迁移路径第 1 条；它已在 §10.1 修掉，本节读数保留为「修之前长什么样」的记录。

### 9.6 跨目标：wasm 侧一个真 bug，以及它的修复

第一次用 wasm glue 跑 v2 spec 时整集纹丝不动：700 tick、`ee` 恒 `[0.4878, 0.5753, 0]`、`cube` 恒 `[0.1598, 0.5249, -0.0562]`、速度全 0、`still` 虚增到 700、reward 恒 −0.204/tick、`success=false`。同一 glue 跑 v1 spec 完全正常（seed 1000 → 344 步成功）。

根因在 `crates/oriera-wasm/src/core.rs` 的 `SimCore::baseline_action`：

```rust
// 改前
if self.env.task_id() != "pick_place@v1" { return None; }
```

脚本基线的门禁被写成了**判据版本 id**，而不是**任务族**。v2 spec 因此拿到空动作集，环境照常步进但没有任何力矩——一个「冻住的仿真」在 v2 判据下还会让 `still` 计数一路涨，只在「方块恰好生成在区里」时才会判成功。这是静默退化，不是报错，MUST 当缺陷处理。

修复只改这一类判断，不动任何判据：

```rust
// 改后
if !self.env.task_id().starts_with("pick_place@") { return None; }
```

v1 路径逐位不变，实测复核：seed 1000 仍是 344 步、`fp_v2 = 11670307030126929583`（改前改后同值）。

修好后 wasm 侧的 v2 读数（A 集，`glue` 由本次源码重建；当时 vendor 目录里的 glue 未动，已在 §10.3 重打并复测，读数一致）：

- v2 10/12，翻转集 `{66546}`——与 v1 的跨目标翻转集完全相同；
- seed `66546` 在 v2 spec 与 v1 spec 下是**同一条轨迹**（两侧 `fp` 都是 `14360577835134782900`），两族都判失败：跨目标翻面的原因是方块物理上落到区外，静止窗无从补救。
- v2 的 wasm 步数与 native 逐集差 ≤ 1 tick（如 `66539` native 423 / wasm 422），属于跨目标浮点求值顺序的正常差，不改变结局。

### 9.7 结论与迁移路径

**判断：v2 的 `flip_rate` ≤ v1（四组扰动 + 换构建全部并列相等），12 集逐集不损失（同 seed 上结局完全相同）。→ 可以切。**

但「可以切」只说明 v2 不更差，不说明它更好：本轮没有任何一集因为静止窗而从失败变成功。切的价值在于语义（成功必须「放稳了」），不在于稳定性。

迁移路径（按此顺序执行，否则会出现静默变集）：

1. **先改退化滤器**：把「`step < 5` 即判生成即入区」换成物理判据（前 5 个 tick 已在区内 / `spawn_in_zone`）。不改这一步就切 v2，课程集会在切换当天从 `1000,66538..66548` 变成 `1000..1011`，`1001` 会以一个 19 步的 spawn-in-goal 集计入成功（§9.5）。
2. **对外报表切 v2**：`success_rate` 用 v2 口径，`success_once` / `success_at_end` 双列保留（SS-8 不变）。
3. **v1 冻结为历史**：v1 spec、锚、指纹一律不动，报表里标注「历史口径 v1」，用于回溯旧数据；MUST NOT 再新增 v1 式瞬时判据。
4. **CI 加 v2 门**：`ssd-gates` 里的 G-04 对拍与 12 集重算改成 v2 spec 跑一遍（report-only 转必备按 SSD-1 §6 的「连续 3 次」升级路径），G-08 断言双列口径；`known-flips.json` 把 v2 的 `{66546}` 按同一条登记（同一物理原因，不新增条目）。
5. **重立金标账**：步数分布从 340 量级变到 420 量级（+约 77 tick / 集），`success_ticks` 从几十变成 1（终止语义），`docs/GOLDEN-RECONCILIATION.md` 需要按 v2 重出一版。

### 9.8 本轮未做 / 下一轮

1. ~~**v2 的单独立锚没做**~~ → 已做，见 §10.2。
2. ~~**vendor glue 未重生成**~~ → 已重打，见 §10.3。
3. **静止判据的黑暗面**：`still` 只问「速度低于 `rest_speed`」，不问「有没有被驱动过」。§9.6 那个冻结仿真之所以危险，正是因为一个不动的方块天然满足静止条件；`min_separation = 0.12 >= goal_xz_tol = 0.09` 目前挡住了「生成即入区」的情形，但这条依赖是隐式的，SS-7 的可反证用例应当把它钉住。

## 10. v2 迁移前置项（2026-12-11）

§9 的结论是「v2 不更差」，但当时有三个洞：退化滤器按步数判、v2 没有自己的锚、浏览器 demo 的产物还停在旧源码。这一节记这三件事的状态，以及它们带来的口径约束。**边界不变：本轮没有改任何 success 谓词与阈值，也没有动 v1 的 spec、锚、指纹（逐字节核对过）。**

| 前置项 | 状态 | 证据 |
| --- | --- | --- |
| ① 退化滤器换物理判据 | **已改**，v1 课程集不变、v2 与之对齐（§10.1） | `evidence/course-set-degenerate-filter.json` |
| ② v2 独立锚 | **已立**，与 v1 锚分文件（§10.2） | `contracts/golden/embodied_fingerprints.pick_place_v2.json` |
| ③ vendor glue 重打 | **已重打**，符号面 35/35，跨目标读数复测一致（§10.3） | `out/wasm-sync/report-*.json`、§10.3 表 |
| ④ 读数绑 profile | 已写进锚与脚本（§10.4） | 锚内 `command` 字段 |
| ⑤ v1 锚刷新 | **未做**（违反本轮「v1 锚不动」的约束，另案） | `docs/GOLDEN-RECONCILIATION.md` |

### 10.1 退化滤器：判「出生点是否已在区里」，不判步数

旧规则在 `run_episode_once` 末尾按 `step < 5` 判「生成即入区」并 drop 重抽。它把「判据版本」偷带进了**课程集**：v2 最早要等到静止窗（spawn-in-goal 的 `1001` 在 v2 下 step 19 才成功），`19 >= 5` 不触发剔除，于是 `1001` 留下、位移带 `66538..66548` 一次没被抽到——v2 的「12 集」变成 `1000..1011`（§9.5）。这就是上一轮那个「12/12」的全部来源。

新判据 `TableTopEnv::spawn_in_goal_zone()`（`crates/oriera-embodied/src/embodied_env/env.rs`）：取 `reset(seed)` 之后、尚未 `step` 的那一帧，用与 `tasks::obj_in_zone` 完全相同的公式（3D 中心距 `< goal_xz_tol` 且 `obj_pos[1] ∈ [goal_y_min, goal_y_max]`）判一次。它只读、不参与成功判定，也与 episode 长度、判据版本无关。采集器在 `reset` 之后、写 trace/开数据集之前判退化。

实测（release，`course@v1`，12 集，`seed0=1000`，见 `evidence/course-set-degenerate-filter.json`）：

| seed | v1 结果 / 步数 | v2 结果 / 步数 |
| --- | --- | --- |
| 1000 | 成功 / 344 | 成功 / 421 |
| 66538 | 成功 / 73 | 成功 / 419 |
| 66539 | 成功 / 340 | 成功 / 423 |
| 66540 | 成功 / 345 | 成功 / 418 |
| 66541 | **失败 / 700** | **失败 / 700** |
| 66542 | 成功 / 342 | 成功 / 421 |
| 66543 | 成功 / 348 | 成功 / 421 |
| 66544 | 成功 / 338 | 成功 / 421 |
| 66545 | 成功 / 340 | 成功 / 422 |
| 66546 | 成功 / 342 | 成功 / 419 |
| 66547 | 成功 / 341 | 成功 / 420 |
| 66548 | 成功 / 343 | 成功 / 418 |

- **v1 课程集不变**：仍是 `1000, 66538..66548`，逐集步数与 `evidence/flip-rate-pick-place.json` 的 A 集逐位相同（344 / 73 / 340 / 345 / 700 / 342 / 348 / 338 / 340 / 342 / 341 / 343），11/12，唯一失败 `66541`。
- **v2 课程集与之对齐**：同一批 12 个 seed，11/12，失败同一集 `66541`。
- 非终止轨迹（`terminate_on_success=false`）也随之落到同一批集：`degenerate_seeds` 为空、`spawn_in_zone_seeds` 为空、`still_max_mismatch = 0`（`evidence/success-recompute-noterm-aset.json`）。

**口径约束（可机检）**：报「12 集成功率」时 MUST 同时给出 seed 列表；v1/v2 跨族比较 MUST 用同一 seed 列表。若某天两族的课程集再次不同，MUST 在 `evidence/` 里显式列出差异 seed 与原因，MUST NOT 只报成功率——「静默换集」是本轮要消灭的失败模式本身。

### 10.2 v2 独立锚

`spec_hash` 参与 v2 指纹的折叠，所以同一 seed 在两族下的 episode id 与 v2 轴必然不同：v1 的锚不能用来证明「v2 也对」。v2 的锚只能由它自己的 spec 生成：

| 字段 | 值 |
| --- | --- |
| 文件 | `contracts/golden/embodied_fingerprints.pick_place_v2.json` |
| `task_id` | `pick_place@v2`（spec 自带） |
| `spec_hash` | `6370fe7e8d94ba64` |
| 课程集 | `1000, 66538..66548`（12 集） |
| `successes` / `transitions` | `11` / `5323` |
| `features` / profile | `rigid3d+cam` / release |
| `engine_commit` | `3f8a3361459d`（生成时的 HEAD，非本提交自身的哈希） |

12 个 episode id（由 `spec_hash + seed` 定名，换族就换 id；命名口径与 v1 锚不同）：

| seed | episode id |
| --- | --- |
| 1000 | `oriera.episode/1:281cd71faf747952` |
| 66538 | `oriera.episode/1:3092d36551add5e2` |
| 66539 | `oriera.episode/1:17c68da519806d9d` |
| 66540 | `oriera.episode/1:0bcc48dbcb231c9a` |
| 66541 | `oriera.episode/1:7cd0a11e5b55404a` |
| 66542 | `oriera.episode/1:81988276dcc3180e` |
| 66543 | `oriera.episode/1:c84c4eb593d3ff25` |
| 66544 | `oriera.episode/1:4f1b4c1ff37c5bbb` |
| 66545 | `oriera.episode/1:92bf15459190203c` |
| 66546 | `oriera.episode/1:ac4462e884ee39db` |
| 66547 | `oriera.episode/1:9bd2682c1ea425ac` |
| 66548 | `oriera.episode/1:e4d7796b0f0bdc48` |

锚的自检（`crates/oriera-embodied/src/eval.rs` 的 `pick_place_v2_anchor_is_bound_to_its_own_spec_hash`，不跑物理）：`spec_hash` 必须等于 spec 文件算出来的哈希；`state → v1 → v2` 三口径逐集互推；与 v1 锚的 v2 轴不等；锚内 `command` 必须写明 `--spec` 与 `--release`。

复现：

```bash
python3 scripts/reanchor_golden.py --spec crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json \
    --bootstrap --anchor contracts/golden/embodied_fingerprints.pick_place_v2.json --write
```

**v1 锚逐字节未动**（sha256 核对）：`embodied_fingerprints.v2.json` = `07f986d3…41b3`、`embodied_fingerprints.pre-m0a.json` = `23563d47…167`。但两锚的 `engine_commit` 不同（v1 锚是 `35e3dad`、今日 release 现跑 `transitions 4196` 而锚里是 `4198`），**它们 MUST NOT 被当作「同一条轨迹」的互证**；v1 锚的刷新见 `docs/GOLDEN-RECONCILIATION.md` 的待办。

### 10.3 vendor glue 重打

`examples/15-embodied-sim/vendor/oriera/` 里的预编译产物是 demo 的物理、判定、指纹的唯一来源。§9.6 的 `baseline_action` 修复此前只在源码里，产物没跟上——仓库里的 demo 与源码是两套行为。

| 项 | 结果 |
| --- | --- |
| 重建（`scripts/wasm_sync.py`，体积档 `opt-level=z / lto=fat / panic=abort / strip`） | OK，wasm-bindgen `0.2.130`（与 `Cargo.lock` 同版） |
| 导出面 | vendor 35 = rebuilt 35，无漂移 |
| 重打后再跑 `--skip-build` | 重建与入库产物同尺寸（wasm `1849450 B`、glue `28145 B`） |
| 第二轮重打（同日，给 HUD 加只读访问器 `judge_json`，见 §11.3） | 导出面 vendor 36 = rebuilt 36；wasm `1850599 B`、glue `29021 B`，`--skip-build` 同尺寸 |
| wasm 内双跑逐位一致 | PASS（`tools/wasm_golden_check.mjs`） |
| 跨目标 v2（A 集） | **10/12，翻转集 `{66546}`，`flip_rate` 0.0833** —— 与 §9.6 记录一致 |
| `66546` 两侧指纹 | v1 spec 与 v2 spec 都是 `14360577835134782900`（同一条轨迹，都判失败） |
| v1 侧跨目标 | 10/12、翻 `{66546}`，未见变化；seed 1000 仍 344 步、`fp_v2 = 11670307030126929583` |

配套修了 `scripts/measure_flip_rate.py` 的一个可用性坑：`--cell`（直接喂已有报告当一格）原来在 wasm 块之后解析，导致「参照格来自已有报告」走不通；而脚本自己跑的 native 格固定注入 `--task`，`--task` 又会把 spec 的 `task.id` 改回 v1——拿它代跑 v2 会静默跑成 v1。v2 的 native 参照格因此必须由 `--spec` 单独跑出来再喂进去。

### 10.4 读数必须标 profile

同一份源码，debug 与 release 的物理读数不同：

| profile | v1 12 集 | `transitions` |
| --- | --- | --- |
| debug（`cargo run`） | 12/12（`66541` 在 debug 下过了） | 3847 |
| release | 11/12 | 4196（锚里是 4198，锚更旧） |

所以：锚 MUST 绑定 profile 并在 `command` 里写明（本轮已写入 `--release`）；`reanchor_golden.py` 的默认已从 debug 改为 `--release`（`--debug` 可退回）；`flip_rate`、`eval_report`、锚三者之间 MUST NOT 跨 profile 并列。

### 10.5 仍未做

1. **v1 锚刷新**：锚 `engine_commit 35e3dad`、`transitions 4198`，今日 release 是 `4196`——CI 的 `embodied-fingerprints-matrix` 只在手动触发时跑、`eval.rs` 的锚测试不跑物理，所以这条陈旧不会被拦住（`docs/GOLDEN-RECONCILIATION.md` 已记）。
2. **「能不能切对外口径」仍不在这两份文档的结论里**：v2 目前只是技术对照（§11.2 的静态表 + `pick_place@v2` 独立锚），对外数字仍用 v1。不做逐轮台账——要看现状就重跑 §11.1 那一条命令。

## 11. 实用入口与静态对照（2026-12-11）

这一节是新口径：**不要台账，只要能用的东西**。三件事——一条命令出表、浏览器里肉眼能看见判定、一张静态对照表。

### 11.1 一条命令出结果

```bash
# 默认就是 v2：12 集，人读表打到 stdout（不加 --out 则采集目录用完即删）
python3 scripts/pick_place_table.py

# 加 v1 历史对照列（`@v1` 只是对照参数，默认任务仍是 v2）
python3 scripts/pick_place_table.py --v1

# 想留下采集产物（trace / recompute / eval_report）就指定目录
python3 scripts/pick_place_table.py --v1 --out out/table-2026-12-11
```

表的四列语义：**结果** = 终止口径（`terminate_on_success=true`）那一跑的 `success`；**首成功 tick / 静止窗** = 同一批 seed 的 700 tick 等长轨迹（`terminate_on_success=false`）上离线重算出来的；**失败原因** = 脚本按 trace 自己算的四档文案（未进区 / 进了又出 / 松爪不达标 / 停稳不够），不是引擎吐的错误码。

实现上它串三次采集 + 一次 `scripts/recompute_success.py`，物理逐 tick 相同、不改任何判据。`--task pick_place@v2` 在 CLI 上不生效（只吃 `TaskKind`，会解析回 v1），脚本内部走的是 `--spec`。

### 11.2 v1 vs v2 静态对照

数据基准：release、A 集 `1000, 66538..66548`、12 集。**这一节是静态快照，不是趋势**——要看最新就重跑 §11.1。

| 指标 | v1 | v2 |
| --- | --- | --- |
| 成功率（12 集） | 11/12（91.7%） | 11/12（91.7%） |
| 失败集 | `{66541}` | `{66541}` |
| 结局翻转集（同一批 seed） | ∅ | ∅ |
| 步数：最短 / 中位 / 平均 / 最长（成功集） | 73 / 342 / 317.8 / 348 | 418 / 421 / 420.3 / 423 |
| 首成功 tick（等长轨迹重算） | 344 / 73 / 340 / 345 / 342 / 348 / 338 / 340 / 342 / 341 / 343 | 420 / 418 / 422 / 417 / 420 / 420 / 420 / 421 / 418 / 419 / 417 |
| 静止窗（首成功后连续静止 tick，成功集） | —（v1 无此判据） | 14 / 12 / 16 / 11 / 14 / 14 / 14 / 15 / 12 / 13 / 11 |
| 非终止轨迹 `success_once` / `success_at_end` | 11 once、10 at_end | 11 once、10 at_end |

三件事值得记住：

1. **成功率两边一模一样，但步数分布不一样**：v1 最短 73 步（`66538` 出生点离目标很近），v2 最短 418 步——因为 v2 要多等「松爪 + 静止 10 tick」。v1 的 73 步与 344 步在 v2 下被压成 418~423 的窄带，代价是**每一集都至少多花约 75 tick**。这不是变差，是判据多做了两件事。
2. **翻转集只有在扰动/换构建下才非空**：native 同一批 seed 两边都翻不了；跨目标（wasm）与 −1 ulp 扰动下都是 `{66546}`、`flip_rate 0.0833`，v1/v2 逐格相等（§9.3、§9.6）。
3. **失败原因可以定位到物理量**：`66541` 在两个口径下都失败，原因是方块从未进目标区——`d_min 0.157 m > tol 0.090 m`。这类原因现在直接印在表里，不用再去翻 trace。

### 11.3 浏览器 demo 里能看见判定

`examples/15-embodied-sim` 的 HUD 现在有一行判定，**不是只有 success 布尔**：

```
判定：不成立 · 在容差内 ✗ 0.143/0.090m · 已松爪 ✓ 0.00<0.50 · 停稳 ✗ 7/10（v1 判据只看第一盏；后两盏是 v2 要的条件）
上一集（tick 394）：成立（v1 入区即算） · 在容差内 ✓ 0.083/0.090m · 已松爪 ✗ 1.00<0.50 · 停稳 ✗ 0/10
```

- 三盏灯的数据来自 wasm 新增的只读访问器 `judge_json()`（`crates/oriera-wasm/src/core.rs`），公式与 `tasks::obj_in_zone` / `released_and_resting` 逐字对应，**不复用也不改 `step()` 的判据**，只是把同一份读数摊开。
- 「上一集」那行是必需的：成功那一 tick 紧跟着就 `envReset`，实时行永远来不及显示「成立」，不留这一行的话人眼看不到成功长什么样。上面那条实测记录正好说明 v2 想解决什么——v1 判成立的那一帧，夹爪还闭着（`1.00 > 0.50`）、静止窗 0 tick。
- 用 v2 spec 打开（`?spec=…tabletop-4dof-pick-v2.json`）时脚注消失、`criteria` 变成 `v2`，三盏灯全齐才成立。

### 11.4 这一轮的边界

- **没有台账**：不落 JSONL、不加 `DT-5` 退出条件、不加常驻 CI 门。历史对照就是 §11.2 这一张表，加 §11.1 能重跑的命令。
- **判据一字未改**：v1 / v2 的成功谓词表达式与阈值都没动；v1 金标锚与指纹逐字节不变（`contracts/golden/embodied_fingerprints.v2.json` 仍是 `07f986d3…b41b3`）。
- **对外口径仍是 v1**：本节的 v2 数字只用于技术对照，不作为对外成功率。
