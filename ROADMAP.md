# 路线图 / Roadmap

对齐系统论三阶段演化，按年滚动更新。最近 12 个月细颗粒度，更远只列方向。
底层法则（发展路径 / 自进化 / 可复现测评）见 [docs/FOUNDATION.md](docs/FOUNDATION.md)：立项与验收受其约束。

## 阶段一：AR 适配完备期（2026 Q4 – 2028）

**目标版本：0.x → 1.0**
**核心目标**：五端跑通、闭环成立、能在 AR 眼镜上 90fps 跑 demo。

### 2026 Q4（当前，v0.12）
- [x] Monorepo 骨架（Rust + pnpm workspace）
- [x] L1 PAL 能力位图 + 五端入口
- [x] 开源治理文件（CONTRIBUTING / GOVERNANCE / Code of Conduct）
- [x] 02-ecs-spawn：ECS demo 已上线（浏览器 20 万粒子 SoA；demo 已随 slim-core 删除）
- [x] 架构整理：层↔crate 对照、LayerManifest、依赖规则（见 docs/ARCHITECTURE.md）
- [x] L8 骨架提前落地：GenerationProvider 边界 + Mock + 校验 + L4 热替换（ADR 0003，2028 管线做深）
- [x] ~~L5 高斯泼溅 CPU 参考内核提前落地：`oriera-splat`~~（渲染内核已随 slim-core 移除；L4 `ply` 解码保留）
- [x] P0-5 确定性验证扩面：物理轨迹金样（`oriera-subsys/tests/physics_golden.rs`，rigid3d 检查点指纹 + 末端位姿 1e-5）与 AI 行为金样（`oriera-agent/tests/goal_behavior_golden.rs`，GoalSystem 完成/受挫/记忆三路径）入 CI（2026-11-13，战略路线图 P0-5 判据）
- [x] 数据集交付纵切：确定性 bundle（`scripts/episode_bundle.py`）+ 零依赖第三方校验（`scripts/verify_episode_bundle.py`，raw 16 / converted 18 项含引擎 MANIFEST 复算与 `core_digest`）+ CI 三连门（打包校验 / 换进程复采 core_digest 相等 / 篡改必红），见 `docs/EPISODE-DELIVERY.md`（2026-11-30）
- [x] 语义场景层 `oriera.scene/1`：运行时状态 → 稳定 id 节点 + `on`/`in`/`holds`/`can_reach`/`near` 关系 + 可供性，整数微米 + house 折叠摘要；`--scene-graph` 每集落 initial/final 两帧，CI 断两跑逐集摘要相同，见 `docs/SEMANTIC-SCENE.md`（2026-11-30）
- [x] 帧预算探针入 CI：`frame_budget` 分项测物理/俯视光栅/PNG/640×480 RGBD，p50-p95-max 进 `docs/PERF.md`，90fps 预算当闸；实测俯视整帧 p95 0.88 ms 在预算内、640×480 软光栅 p95 30.7 ms 到不了 90fps（GPU 路径是硬前提，见 #152/#91）
- [x] 推理回放包 `oriera.replay-bundle/1`：全量调用文本 + 双指纹 + 状态检查点 + 链式摘要；`replay_bundle` 示例一键导出，零依赖 `verify_replay_bundle.py` 离线重算，CI 双跑逐字节 + 两处篡改必红；见 `docs/AUDITABILITY.md`（2026-11-30）
- [x] Run ledger `oriera.run-ledger/1`：`InferSystem` 执行序命令日志（预算延迟后真实帧）+ `infer_seed` + 逐帧 `state_hash`；`run_ledger` 示例录制/回放，首帧分歧点名，CI 双跑逐字节 + 三处篡改必红；见 `docs/rfcs/0003-run-ledger.md`（2026-11-30）
- [x] L2 种子化随机源：`Scheduler::with_rng` + `FrameCtx::rng`（SplitMix64，抽序=系统注册顺序，`fork` 独立子流）；同 seed 两次离线运行逐帧哈希/逐次抽取一致，不消费随机的系统不受 seed 影响，CI 静态拒绝系统随机直调；见 `docs/rfcs/0004-seeded-rng.md`（2026-11-30）
- [ ] ~~01-hello-triangle 升级为 wgpu 原生窗口~~（随 demo 01 删除关闭；wgpu 原生窗口目标并入 L5 Render Graph）

### 2027 H1（v0.2 – v0.4）
- [ ] L2 调度器：帧预算切片 + 无锁队列
- [ ] L3 完整 ECS：WorldObject、Scene、Signal 总线
- [ ] L5 Render Graph：清屏 → 渲染网格 → 加载 glTF（相机+深度随 #152 首刀、glTF 场景加载+纹理渲染随第二刀落地，2026-11-10；demo 切 three 留后续）
- [x] L6 rapier3d 具身后端：multibody 关节臂 + 确定性采集（PLAN-embodied-sim，2026-10-29落地；Jolt 评估结论：无 reduced-coordinate articulation，不做，见 growth/PLAN-embodied-sim.md）
- [ ] WebGPU Baseline 全绿（Chrome/Firefox/Safari/visionOS）

### 2027 H2（v0.5 – v0.7）
- [ ] L7 推理运行时：端侧 ONNX Runtime + 云端 vLLM 路由
- [ ] L9 单 Agent 闭环：感知-记忆-规划-行动，MCP 工具注册表
- [ ] L9 生成溯源一等化：画布/影游的生成档案（prompt→素材→采纳链）进引擎一等类型（PLAN-canvas M3 占位，2026-10-28）
- [ ] ~~04-agent-chat：对话 → 调一个工具 → 在场景里放物体~~（随 demo 04 删除暂缓；能力由已归档 demo 11 承载）
- [ ] L10 WebXR 手势/眼动接入

### 2028（v0.8 – v1.0）
- [ ] L8 文生3D 管线：Tripo/Meshy 适配器 + 几何修复
- [ ] AR 眼镜端到端：visionOS 原生包 + 90fps 实测
- [ ] 1.0 发布：契约全部 stable，提供迁移指南

## 阶段二：自组织生态期（2028 – 2031）

**目标版本：1.x → 2.0**
**核心目标**：UGC 编辑器上线，社区能自己造世界，"千人千叙事" A/B 跑出留存提升。

- L11 同源编辑器：自然语言 / 半可视化 / 专业三层创作
- AI 导演四状态机 + TrueSkill + PID 难度控制上线
- A2A 多 Agent 协议落地，跨组织 Agent 互通
- UGC 内容审核 + C2PA 水印合规
- 2.0 发布：生态 SLO 稳定，社区贡献占比 ≥50%

## 阶段三：物理-数字统一世界模型期（2031 – 2035）

**目标版本：2.x → 3.0**
**核心目标**：脑机接入、世界模型统一物理与数字。

- 脑机接口非侵入消费级接入（bit 40+ 从预留转正）
- 3DGS 动态化 + 可重光照达到电影级
- 物理引擎与神经渲染统一（可微物理）
- 3.0 发布

## 不在路线图上的事（明确不做）

战略级（定位红线，长期有效）：

- ❌ 自研游戏工作室 / 自研头部 IP
- ❌ 绑定单一云厂商的私有 API
- ❌ v1 阶段接侵入式 BCI（三类医疗器械，合规不允许）
- ❌ 做微信小程序 / 快应用等闭源分发渠道

引擎级冻结（2026-11-12 战略拍板，四权判据裁决：增强意图/审美/把关/所有权则做，把人拉回执行层则冻结；垂直客户明文付费且不违判据可申请解冻，走拍板不走默认）：

- 🧊 AAA 渲染竞赛 / 主机级画质 / 全局光（GI）——对齐"世界操作系统"定位，渲染只服务可玩与分发
- 🧊 人类 DCC 式编辑器深化（顶点 / 节点图 / 时间轴）——创作入口是自然语言 + agent，人不做执行层
- 🧊 多人网络同步——无付费场景前冻结，Roblox 式社交是终局不是起点
- 🧊 大世界流式加载 / 超远视距——服务 AAA 叙事的配套，随上一条一并冻结
- 🧊 自研物理扩展（软体 / 流体 / 精确接触动力学）——rapier same-build deterministic 已满足具身数据契约，只卖环境不卷仿真器
- 🧊 原生端 / 主机移植——Web 优先是分发优势（agent 管线友好），不是劣势
- 🧊 学情大数据 / LMS 全家桶 / 自适应学习引擎——教育科技公司的战场，引擎只做"教案→世界"组件位
- 🧊 城市级实时重建 / 人流仿真 / 投影硬件定制——集成商生态位，出接口不亲自做
- 🧊 学生端社交 / UGC 补贴 / 全功能社区——监管与阶段风险，先有买卖再社交
