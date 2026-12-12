# 语义场景层（`oriera.scene/1`）

一句话：把「场景里有什么、它们怎么摆着、谁能动谁」变成有稳定 id、有类型、能算摘要的 JSON，
让智能体读得懂、让第三方对得上，而不是只留一堆三角面。

## 1. 为什么单独一层

`crates/oriera-embodied/src/embodied_env/scene.rs` 里的 `SceneGraph` 是**实验定义**：
fixtures、props、相机，都是 spec 的一部分，决定世界怎么建。它回答「这个实验声明了什么」。

这一层回答的是另一组问题，而且答的是**运行时事实**：

- 方块现在到底在桌上还是被夹住了？
- 机械臂从当前位置够不够得到它？
- 桌上有几个可抓的东西，目标区在哪个支撑面上？
- 这一帧和下一帧之间，哪条关系变了？

大模型/规划器吃不了 AABB 浮点数组，也吃不了「props[0]」这种按数组下标说话的身份。
它需要 `prop:0` 这样的稳定 id、`on` / `holds` 这样的关系、`graspable` 这样的可供性。
所以这一层不是渲染辅助，是 **agent 与物理世界之间的接口**。

## 2. schema `oriera.scene/1`

```json
{
  "schema": "oriera.scene/1",
  "spec_hash": "c90869dcf6a04875",
  "task": { "id": "pick_place@v1", "phrase": "把方块放进目标区" },
  "tick": 0,
  "frame": "initial",
  "nodes": [
    {
      "id": "fixture:table",
      "kind": "fixture",
      "class": "surface",
      "label": "table",
      "affordances": ["support"],
      "state": "static",
      "center_um": [320000, 250000, 0],
      "box_um": { "min": [40000, 0, -320000], "max": [600000, 500000, 320000] }
    }
  ],
  "edges": [
    {
      "src": "prop:0",
      "rel": "on",
      "dst": "fixture:table",
      "evidence": { "gap_um": 0, "overlap_pct": 93 }
    }
  ],
  "digest": "1a2b3c4d5e6f7890"
}
```

几何一律用**整数微米**（`*_um`）。理由很实际：f32 打出来的十进制在不同平台/版本上可能
差最后几位，摘要就不可比了；整数化之后 JSON 字节稳定，摘要才敢当契约用。
1 µm 的分辨率对 5 cm 的物体、55 cm 的台面绰绰有余，也比物理求解器的实际精度细。

### 节点

| 字段 | 取值 |
|---|---|
| `id` | `fixture:<name>` / `prop:<index>` / `robot:tcp` / `region:goal` |
| `kind` | `fixture` / `prop` / `robot_part` / `region` |
| `class` | `ground` `surface` `shelf` `container` `task_object` `clutter` `openable_panel` `manipulator` `goal` `fixture` |
| `label` | spec 里的名字，原样 |
| `affordances` | `support` `container` `graspable` `openable` `manipulate` `target` |
| `state` | `static` / `held` / `supported` / `free` / `active` |
| `center_um` | 世界坐标中心 |
| `box_um` | 世界轴对齐包围盒（fixture 与 prop 有；robot/region 没有） |

### 关系

| `rel` | 语义 | evidence |
|---|---|---|
| `on` | prop 底面贴着某个 fixture 顶面 | `gap_um`（带符号，负=陷入）、`overlap_pct` |
| `in` | prop 中心在容器内部 | `depth_um`（低于容器口的深度） |
| `holds` | 夹爪夹着这个 prop | 无 |
| `can_reach` | 从当前 TCP 位置够得到 | `dist_um`、`reach_um` |
| `near` | 两个 prop 相距 ≤ 25 cm | `dist_um` |

## 3. 推导规则（都在 `scene_semantic.rs` 里，可测）

- **fixture class**：名字含 `ground` → `ground`；含 `table`/`desk`/`counter` → `surface`；
  含 `shelf` → `shelf`；含 `bin`/`tray`/`basket`/`bowl` → `container`；其余 `fixture`。
  名字即契约，spec 作者写什么名字就按什么算，不猜几何。
- **`on`**：`prop 底 = center.y − 半高`，`fixture 顶 = center.y + half.y`，
  `|gap| ≤ 5 mm` 且水平投影重叠 ≥ 50%（重叠面积 / prop 足迹面积）。
- **`in`**：只在 `container` fixture 上算——prop 中心 xz 在容器内、y 低于容器顶。
- **`holds`**：`env.holding()` 为真且对象是任务对象（`prop:0`）。
- **`can_reach`**：`|TCP − prop 中心| ≤ 链长上界`。**链长上界是几何上界**，按各关节父子
  link 原点距离累加，加末端 link 尺寸，不含关节限位——所以 `can_reach=false` 一定够不到，
  `true` 只说明距离上不排除。边界写在 §5，不装作是 IK 可行性。
- **`graspable`**：最大全尺寸 ≤ 夹爪张开间隙（`gap_open`，缺省 0.08 m）。
- **`openable`**：prop 带 `slide`（抽屉面板）。

## 4. 稳定性与摘要

- 节点顺序固定：fixtures（spec 序）→ props（下标序）→ `robot:tcp` → `region:goal`；
- 边顺序固定：`on`（prop 序 × fixture 序）→ `in` → `holds` → `can_reach` → `near`；
- 所有几何先 `×1e6` 四舍五入成 `i64`，JSON 里没有浮点；
- `digest` = 去掉 `digest` 字段后的 canonical JSON 过 house splitmix64 折叠（16 hex）。
  和 `spec_hash`、数据集指纹同一族函数：**查篡改/查漂移，不是密码学**。

同一份状态构建两次，摘要必须相同；不同 tick 的状态只要有一个微米动了，摘要就变。
这就是它能进 CI、能进数据集旁证的原因。

## 5. 边界（明确不做的）

- **不是 IK 判定**：`can_reach` 是距离上界，关节限位、自碰、遮挡都不算；
- **容器靠名字**：spec 里没有 `class` 字段，v1 按名字识别；不认名字的容器就是普通 `surface`；
- **包围盒是近似的**：cuboid 按四元数算旋转后的轴对齐界（`Σ|R_ij|·half_j`，保守不缩水）；
  cylinder / sphere 按同尺寸盒处理，不细分曲面；
- **没有可见性/遮挡**：相机看不看得见不在这一层，视觉归相机管线；
- **单帧**：每次快照是某一 tick 的事实，不做跨帧跟踪；跨帧的「关系变化」由消费方比两份快照；
- **不参与奖励**：这一层只读，奖励仍由 task 定义，改它不会改轨迹与指纹；
- **候选臂的姿态**：`robot:tcp` 只给 TCP 点，不给整条臂的语义（关节名字在 obs layout 里）。

## 6. 怎么用

采集时加 `--scene-graph`：

```
embodied_sim_collect --task pick_place --episodes 2 --cam --scene-graph --out out/run1
```

落盘 `<out>/scene_graph/episode_000000.json`，每集一份，含 `initial`（reset 后）与
`final`（episode 结束）两帧，外加整包摘要：

```json
{
  "schema": "oriera.scene-pack/1",
  "episode": 0,
  "spec_hash": "c90869dcf6a04875",
  "frames": [ { "frame": "initial", "...": "..." }, { "frame": "final", "...": "..." } ],
  "digest": "…"
}
```

整包 `digest` = 去掉 `digest` 后 `{schema, episode, spec_hash, frames}` 的 canonical JSON
折叠。帧内 `digest` 各自独立，整包摘要再把两帧的顺序与归属钉住。

`scene_graph/` 是**派生物**，和 `lerobot-v21/` 并列：- `bundle_digest` 覆盖它（整包没被动过）；
- `dataset_digest` / `core_digest` 不覆盖它（世界内容仍是 LeRobot 那棵树）；
- 换一份数据集重采，`scene_graph` 能不能对上，比的是每集 `digest`；
- `--verify-determinism=full` 的第二跑（纯内存）不写快照；断点续跑时从 checkpoint
  读回的集不补历史快照——只对本次真跑的集负责，这一点不装作覆盖全量。

想直接看一帧，不落数据：

```
cargo run --release -p oriera-agent --example scene_snapshot --features "rigid3d,spec" \
  -- --task pick_place --seed 1000 [--steps N] [--json]
```

Rust 侧入口：

```rust
use oriera_embodied::scene_semantic::SceneSnapshot;
let snap = SceneSnapshot::from_env(&env, &spec_hash, tick, Frame::Initial);
snap.to_json();      // 稳定 JSON 字符串
snap.to_prompt();    // 给 LLM 的紧凑文本
snap.digest();       // 16 hex
```

`to_prompt()` 的输出是给人/模型读的，不承诺字节稳定——它只是同一份数据的另一种渲染；
要对比就比 `digest`，别比文本。

## 7. 与 spec `SceneGraph` 的分工

| | spec `SceneGraph` | `oriera.scene/1` |
|---|---|---|
| 来源 | 实验文件（`specs/*.json`） | 运行时物理状态 |
| 回答 | 世界怎么建 | 世界此刻是什么样 |
| 变不变 | 由 `spec_hash` 钉死 | 每 tick 可变 |
| 消费者 | 引擎构建、随机化 | 智能体、规划器、验收方 |
| 单位 | 米（f32） | 微米（i64） |

两者不互相替代。`spec_hash` 进快照，是为了让「这份快照属于哪个世界」一句话说清。
