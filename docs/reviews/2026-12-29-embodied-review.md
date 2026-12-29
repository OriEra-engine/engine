# embodied 核心模块代码审查报告（2026-12-29）

范围：`crates/oriera-embodied`（src 共 23,539 行 Rust；含测试 26,374 行）。方法：本地摸结构后选 4 个关键片段用 SCNet GLM-5.3-Flash 审查（env reset/step、lerobot 导出、spec 校验/hash/--set、eval 协议），逐条回源码核实；误报删除、存疑标注。本报告只出报告，不改代码。

模块地图：`embodied_env/`（TableTopEnv 环境+任务族+场景+相机，确定性采集核心）、`lerobot.rs`（LeRobot v2.1/v3 数据导出）、`spec.rs`（oriera.scene/2 实验文件、spec_hash、extends/--set）、`eval.rs`（course@v1/paper@v1 评测协议与闸门）、`urdf.rs`/`meshres.rs`（机器人描述导入）、`ik.rs`（DLS 数值 IK）、`manifest.rs`（运行溯源）、`hazard*.rs`/`leak2.rs`/`chlorine_room.rs`/`causal_ledger.rs`（垂直切片）。本次深审前四者，其余未审。

## 已核实发现（按严重度）

### 高
1. **NaN/Inf 动作不递增步数，episode 可无限循环** — `embodied_env/env.rs:1167-1175`。step 对非有限动作提前返回，但不递增 `steps`/`tick`，`max_steps` 永不达到、`truncated` 永不触发；策略持续发散输出 NaN 时训练/采集循环死循环，且 reward=0 可能优于正常负奖励。修复：提前返回前仍递增步数并置 truncated/惩罚。
2. **LeRobot 导出可写出非法 JSON** — `lerobot.rs:338-347`（row_jsonl 用 `{:?}` 序列化 f32 向量）、`lerobot.rs:1424-1451`（stats 同样）。state/action/统计含 NaN/±inf 时输出 `NaN`/`inf` 字面量，破坏 JSONL 合法承诺，下游解析器直接报错或静默丢行。修复：`push_step` 校验 is_finite 返回 Err，stats 同步防御。

### 中
3. **PhysicsPerturbation 参数无正数/有限校验** — `embodied_env/env.rs:1062-1064`，且 CLI 入口（`crates/oriera-agent/examples/embodied_sim_collect.rs:955-972`）只 parse 不验界。`density_scale/dt_scale/mass_scale ≤ 0` 或 NaN（`--dt-scale NaN` 可 parse 成功）直接污染整条轨迹；只有 friction 有 `.max(0.0)`。修复：reset 入口统一校验三 scale 有限且 >0。
4. **randomization 语义界缺失** — `spec.rs:279-306`。prop_density/prop_friction 只验有限+lo≤hi，负密度/负摩擦可过 validate；kp_jitter/mass_jitter 只验 ≥0，>1 时增益因子 `1-j+2j·u` 可为负（env.rs:1041-1055），伺服增益反号。修复：density/friction 下界 ≥0（density 单位 kg/m³，非 [0,1]），jitter 上界 ≤1。
5. **start_episode 静默丢弃未 finish 的 episode** — `lerobot.rs:279-294`。current 已存在时直接覆盖，rows 静默丢失且 `next_index` 未回退（与 drop_episode 的回减逻辑失衡），后续 index/receipt 计数失真。修复：current 存在时返回 Err 或自动 finish。
6. **fps 未校验** — `lerobot.rs:129-178` 构造器不验 fps，`row_jsonl:340` 与 stats 时间戳 `i/fps` 在 fps=0 时产生 NaN/inf 并写入数据集。修复：构造或 write 入口校验 fps 有限且 >0。
7. **episode_seed 算术无防线** — `eval.rs:215-217`。`draw=0` 时 `draw-1` 下溢（debug panic/release 回绕）；seed0 接近 u64::MAX 时线性相加回绕撞号。内部 evaluate 路径 draw 从 1 起、seed 单调，不受影响；pub API 直调可踩。修复：断言 draw≥1 + wrapping 显式化（注意改派生公式会破坏 course@v1 历史 seed 列表，只能加防线不能换公式）。
8. **wilson95 不校验 k≤n** — `eval.rs:364-378`。k>n 时 p(1-p)<0，sqrt 得 NaN，clamp 透传 NaN，静默返回 (NaN,NaN)。内部路径 k=successes≤rows 不可达，pub 直调可踩。修复：k=min(k,n) 或 debug_assert。
9. **reset 中 panic 留半重置状态** — `embodied_env/env.rs:1000-1010,1145-1150`。计数器/frames 先清空，make_task 与 MultibodySystem 构建失败 panic 后环境处于混合态；catch_unwind 后继续采样会产出脏轨迹。修复：先构造成功再覆盖状态，或 try_reset 返回 Result。
10. **step 不校验物理状态有限性** — `embodied_env/env.rs:1227-1255`。只验 action；ee_pos/obj.pos 含 NaN 或大坐标 powi(2) 溢出 inf 时 reward/success 被污染且 success 静默失效。修复：状态非有限时按无效 step 处理并计数。
11. **spec_hash 的 -0.0 canonical 缺口** — `spec.rs:320-336`。-0.0 与 0.0 序列化为不同字节，语义相同 spec 得不同 hash。修复：序列化前遍历 Value 归一零值浮点（注意会改变含 -0.0 的既有 spec 的 hash，属身份变更，需走版本纪律）。

### 低
12. **success_once/at_end 注释与行为不一致** — `eval.rs:260-268`。注释称 serde(default) 时"读成与 success 相同"，实际 default=false；老回执按 once/at_end 口径统计会系统性偏低。修复：改注释或自定义 default。
13. **receipt 有损记录** — `embodied_env/env.rs:1080-1088`。rand_note 用 `{density:.0}`/`{g:.3}` 取整记录抽签，凭 receipt 无法复核精确采样值。修复：全精度或位模式记录，展示层另行取整（改格式影响 receipt 对账口径，需版本标注）。
14. **reset 注释与抽签顺序不符 + 死代码** — `env.rs:1002`。`let _ = &mut self.rng;` 无效；"obj first, then goal" 漏掉中间 density/friction/gain/mass 抽签，后人按注释改序会破坏同 seed 同轨迹。修复：删死语句、写全抽签顺序。
15. **props 索引 panic 无上下文** — `env.rs:1032,1079,1109`。scene.validate 已挡空 props（scene.rs:402），但 env 直接构造（from_parts）可绕过；placements.props 短于 scene.props 时索引越界无上下文。修复：reset 入口校验长度并给明确错误。
16. **组件缺失静默零值兜底** — `env.rs:1185-1188,1227-1236`。JointTargets/JointTelemetry/Pose3 缺失时动作被丢弃或以原点/未持有结算 reward。这些是环境不变量，正常路径不可达；风险是初始化 bug 被静默掩盖成错误训练标签。修复：expect 或计数告警。
17. **相机帧 Err 静默丢弃** — `env.rs:1203,1216`。frame_png/spec_camera_frame 失败无日志无计数，frames 数据集悄然不一致。修复：计数并写入 receipt。注：帧在 sys.run 前捕获是设计（frame t = state_t，与 obs row t 对齐），非错位。
18. **robot_type/相机名未转义** — `lerobot.rs:385,394,442` 及相机路径拼接。含引号/换行时 info.json 非法，相机名含 `../` 可路径注入；task 已转义（:501）但标识符未统一。修复：统一 json_escape + 相机名白名单校验。
19. **--set 空段守卫为死代码** — `spec.rs:531-562`。split('.') 恒产出 ≥1 段，空路径守卫永不触发；`--set "=5"`/`"physics.=5"` 插入 "" 键后由 unknown_key_report 报误导性错误（不会静默通过，已核实）。修复：入口校验每段非空。
20. **gate_verdict/success_rate 空集与 NaN 静默** — `eval.rs:228-240,304-315`。rate=NaN 静默产出 Fail{rate:NaN}；空 rows 成功率算作 0.0 出 Fail 而非报错。内部路径不可达。修复：报告路径先判空/有限。
21. **unknown_key_report skip 表两键误报（存疑）** — `spec.rs:616-620`。同层出现 ≥2 个 skip 键且均为默认值时 `a_wo == b` 恒假，合法键被误报不存在。现有官方 spec 未触发（slide 非默认值时在 roundtrip 中存在）；构造"friction=默认+slide=None 同层"可触发。修复：比较前一次性剔除所有 skip 键。
22. **数组 zip 尾部静默跳过（存疑）** — `spec.rs:633-640`。input/roundtrip 数组长度不等时尾部未知键查不出；当前 roundtrip 不增删元素，实际不可达。修复：先比长度。

## 误报（已核实删除，4 条）
- lerobot data_path 声明 .parquet 而实际写 .jsonl：设计如此，info.json 指向转换器（scripts/jsonl_to_lerobot_v21.py）产出的 parquet 布局，模块头注释明示。
- 空 episode 导出 stats 出现 NaN：stats_of/vec_stats 已处理空集，输出空数组+count 0。
- spec_hash 对 NaN 浮点 panic：serde_json 将非有限浮点序列化为 null，不 Err；expect 不触发（但 NaN 与 null 撞 hash 是另一回事，归入存疑，未单列）。
- max_steps 负值过校验：字段为 u64，无负值。

## GLM 调用与消耗
成功 6 次（eval 16,797 + lerobot 12,202 + env-reset 7,767 + env-step 7,556 + spec---set 14,493 + spec-validate 15,959 = **74,774 Token**，远低于 50 万目标；其中 reasoning 占大头）。失败 7 次（并行 4 次 + 大片段 3 次，服务端约 270 秒断开连接，无 usage 返回，实际扣费未知）。经验：单 prompt 控制在 ~7KB 内、串行调用、max_tokens=16000，可稳定成功。

## 建议修复顺序
1. 先堵数据污染：#1 NaN 动作步数、#2 导出有限性、#3/#4 参数验界——都直接影响训练数据正确性，改动小。
2. 再堵静默失真：#5 start_episode、#6 fps、#12 注释/default、#17 帧丢弃计数。
3. pub API 防线：#7 seed、#8 wilson、#20 空集——内部不可达，顺手加。
4. 身份/口径变更类（需版本纪律，单独决策）：#11 -0.0 归一、#13 receipt 全精度、#14 注释补全（纯注释可先行）。
5. 存疑项 #21/#22 有空再修。
