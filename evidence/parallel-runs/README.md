# 并行运行台账（`index.jsonl`）

v2 判据**不切对外口径**，先并行跑：同一批 seed、两套 spec、一条一条记账。这个目录是那份账。

- 一次跑 = 一行 JSON（追加，不覆盖）。字段与 SSD-1 **DT-5**（切换对外口径的退出条件）一一对应。
- 生成：`scripts/parallel_run.py`；判读：`scripts/parallel_exit_check.py`。
- 口径：对外数字（README / 报表 / BP）仍然只有 v1；本目录里的 v2 数字**只用于内部决策**，引用时必须带「并行运行中」。

## 为什么必须钉死题面

v1 与 v2 都支持 `--seed0/--episodes` 自己抽样，而两族的退化重抽行为不同（历史事故：v2 的 `1001` 不算退化，位移带 `66538..66548` 一次没被抽到，v2 的「12 集」其实是 `1000..1011`——见 `docs/SUCCESS-OBSERVABILITY.md` §9.5、§10.1）。

所以本台账的每一行：

1. 都跑 **v1 的冻结课程集**（`1000, 66538..66548`，共 12 集），不是 v2 自己抽出来的集；
2. `parallel_run.py` 跑完会**逐 seed 校验** v1 与 v2 抽到的是同一批；12 集规模还要等于冻结课程集，对不上直接 FAIL，不写台账。

## 每行字段

| 字段 | 含义 |
| --- | --- |
| `schema` | `oriera.parallel-run/1` |
| `date` | 跑完的本地时间（ISO 8601，带时区） |
| `git.commit` / `git.short` / `git.dirty` | 代码版本。`dirty=true` 说明跑的时候工作区有未提交改动，这一行的可复现性打折 |
| `toolchain` | `rustc` / `cargo` / `python` 版本，`profile`（release），`features`（`rigid3d,cam,spec,urdf`）。**profile 必须并列**：debug 与 release 的物理读数不同 |
| `spec_hash_v1` / `spec_hash_v2` | 两族 spec 的 `spec_hash`（v1 `c90869dcf6a04875`、v2 `6370fe7e8d94ba64`） |
| `task_id_v1` / `task_id_v2` | `pick_place@v1` / `pick_place@v2` |
| `episodes` / `seed0` / `seeds` / `seed_source` | 题面。`seeds` 是实际跑出来的 seed 列表，必须逐项相同 |
| `terminating.v1/v2` | **各自按自己的判据终止**的读数：`successes`、`success_rate`、`successes_once`、`successes_at_end`。终止语义下 once 与 at_end 必然相等 |
| `paired_noterm` | `terminate_on_success=false` 的等长轨迹（700 tick）上，用 `recompute_success.py` 打两套分的汇总；`at_end_lost_seeds_v1/v2` = 「首成功过、但末 tick 已出区」的 seed（两族必须相同，否则说明读的不是同一份物理） |
| `per_episode[]` | 逐集：`seed`；`v1/v2.success`、`steps`、`first_success_tick`（等长轨迹上的首成功 tick）、`at_end_noterm`；v2 另有 `release_first_tick`（松爪下降沿）、`rest_window_ticks`（首成功 − 松爪）、`still_at_first`、`delay_vs_v1_ticks`（多等） |
| `summary.flips` | 同一 seed 上 v1 与 v2 结局不同的集（**应该是空**）。`flip_rate_v1_v2 = len(flips)/episodes` |
| `summary.losses` | v1 成、v2 败的集（**必须是空**）；`gains` = v2 救回的集 |
| `flip_rate` / `perturbation` | 只有跑扰动（`--perturb`）时非空：`{v1:{ulp+1:{flips,flip_rate},ulp-1:{...}},v2:{...}}` 与两者最大值。默认 `null`（扰动慢，单独跑） |
| `note` | 这次为什么跑（人工填一句） |

## 复现命令

```bash
# 构建（release；锚与台账都绑这个 profile）
cargo build -q --release -p oriera-agent --example embodied_sim_collect \
    --features rigid3d,cam,spec,urdf

# 12 集双口径 + 追加一行台账
python3 scripts/parallel_run.py --note "首轮"

# 只跑 2 集（CI 冒烟用），不写台账
python3 scripts/parallel_run.py --episodes 2 --dry-run

# 扰动族（慢）：reset ±1 ulp，记 flip_rate
python3 scripts/parallel_run.py --perturb --note "带扰动的全量"

# 判读：够不够格谈切对外口径（SSD-1 DT-5）
python3 scripts/parallel_exit_check.py
```

单集复算（想核对某一行时）：

```bash
./target/release/examples/embodied_sim_collect --spec crates/oriera-embodied/specs/official/tabletop-4dof-pick-v2.json \
    --episodes 12 --seed0 1000 --out /tmp/v2 --gate report
```

## 读账顺序（人看的时候）

1. 先看 `git.dirty` 与 `toolchain`：不是 release、或工作区是脏的，这一行只能当参考。
2. 再看 `seeds`：不是 `1000, 66538..66548` 的行**不进** DT-5 的窗口。
3. 再看 `summary.flips` / `losses`：任何一个非空，就不必往下看了——v2 相对 v1 有代价。
4. 最后看 `per_episode` 的 `delay_vs_v1_ticks` 与 `rest_window_ticks`：多等 70–90 tick、静止窗 11–16 tick 是正常带；`66538` 的 346 是「v1 早早摸到区、v2 要等落稳」的已知个例。

## 台账与「切不切口径」

台账本身不是决定，只是证据。判据是 SSD-1 **DT-5**：连续两个迭代的台账里同时满足
「无新增翻转集」「无逐集损失」「`success_at_end` 与 `success_once` 的差值稳定且可解释」，
才**允许讨论**切换——讨论之后仍要走评审，且对外表述按 DT-4 带级数。
