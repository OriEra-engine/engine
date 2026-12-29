# 示例地图 — Examples Map

> demo ↔ 十一层 ↔ crate 三列对照。浏览器入口：https://oriera-engine.github.io/engine/
>（本表由 `scripts/check_numbers.py` 对拍实物目录，数字漂移 CI 即红。demo 01–08/14/16/17 已随 slim-core 瘦身删除，10/11/13 归档至 `examples-archive/`。）

| Demo | 层 | 主 crate | 一句话 | 本地入口 |
|---|---|---|---|---|
| 09 Full Architecture | L1-L11 | 全链 | 一次看懂分层协作全貌 | `examples/09-full-arch/` |
| 10 言灵世界 | L9 | oriera-agent | 文字驱动世界生成与演化（所说即所见） | `examples-archive/10-word-spirit/`（已归档） |
| 11 隅角咖啡馆 | L7-L11 旗舰 | oriera-agent+genai | 3D AI NPC：记忆/聊天/导演（配 key 后大模型驱动） | `examples-archive/11-ai-cafe/`（已归档） |
| 12 记忆图谱 | L9 | oriera-agent | MemoryStore 检索式记忆可视化（写入/衰减/召回） | `examples/12-memory-atlas/` |
| 13 生成式画廊 | L8+L4 | oriera-genai | 文生图/文生 3D + 命名热替换（原生 WebGL2 渲染，零依赖；GLB 道具解码金样对拍） | `examples-archive/13-genai-gallery/`（已归档） |
| 15 具身仿真台 | L6+L9 | oriera-wasm | rapier3d 机械臂桌面抓放：六预设卡片墙换装 + 键鼠遥操作/脚本策略演示（浏览器与 Rust 同物理） | `examples/15-embodied-sim/` |
| 18 危化泄漏处置 | L6 | oriera-embodied | 4-DOF 臂关阀垂直切片：浓度阈值 + 安全位判定 + 时间轴回放 | `examples/18-hazard-valve/` |

## 代码片段（库用户最小路径）

```rust
// L9 NPC 认知最小回路（rule 后端离线即可跑，无需任何 key）
use oriera_agent::cognition::CognitionSystem;
use oriera_infer::provider::{ModelProvider, RuleProvider};
use std::sync::Arc;

let provider = Arc::new(RuleProvider::new());
let mut cog = CognitionSystem::new(provider, 1); // 1 = 轮询间隔（tick 数，最小 1）
// cog.run(&ctx, &mut world); —— 每 tick 驱动一次 NPC 认知
```

## 离线验活

```bash
cargo run -p oriera-infer --example provider_smoke        # 供应商预设离线自检
ORIERA_SMOKE_PROVIDER=zhipu cargo run -p oriera-infer --example provider_smoke
node --test examples-archive/11-ai-cafe/engine/kernel.test.mjs    # 浏览器内核 38 条
```
