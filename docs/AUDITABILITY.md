# 可审计性 / Auditability —— 推理回放包 v1

一次世界运行里所有模型调用，能不能变成**第三方拿得走、离线验得了**的
证据？这是 #156 的问题，也是发行商/监管问「AI 世界出事怎么追责」时唯一
算数的回答。

v1 落的是一个文件：`oriera.replay-bundle/1`。它不依赖引擎进程，不依赖
厂商 key，校验器是零第三方依赖的 Python 脚本。

## 1. 包里有什么

```json
{
  "format": "oriera.replay-bundle/1",
  "engine": { "version": "0.13.0", "target": "x86_64-windows" },
  "run": { "task": "cafe-replay-audit", "provider": "rule:rule-v1", "seed": 7 },
  "states": [ { "tick": 0, "state": "…16 hex…", "chain": "…16 hex…" } ],
  "calls": [
    {
      "seq": 0,
      "tick": 0,
      "system": "cognition",
      "level": "strict",
      "provider": "rule:rule-v1",
      "seed": null,
      "prompt": "…16 hex…",
      "response": "…16 hex…",
      "chain": "…16 hex…",
      "messages": [
        { "role": "system", "content": "……" },
        { "role": "user", "content": "……" }
      ],
      "reply": "……"
    }
  ],
  "summary": {
    "calls": 80,
    "states": 60,
    "trail_digest": "…16 hex…",
    "bundle_digest": "…16 hex…"
  }
}
```

字段口径：

- `run.seed`：应用层选的运行种子（世界/RNG），与每条调用里 provider 自报
  的 `seed` 是两回事，分开记。
- `tick`：调用**提交**那一帧。异步作业在提交后若干帧才收割，`seq` 记的是
  收割落库顺序——两个字段一起，恰好把 #166 说的「命令序 vs 收割序」里
  收割这一侧留了痕。
- `level`：`strict` / `pinned` / `recorded`，直接来自 provider 的
  `determinism()`。别把三种承诺混成一个「可回放」。
- `prompt` / `response`：FNV-1a 64 指纹，与 #67 的世界状态哈希同一族。
- `chain`：折叠到这一条之后的中间值。它不进摘要（否则循环），只是**定位
  断点**的辅助——摘要变了能告诉你「被改了」，chain 能告诉你「第几条」。

## 2. 验证器证明什么、不证明什么

`scripts/verify_replay_bundle.py` 离线做四件事：

1. 用包里的 `messages` + `provider` + `seed` **重算**每条 prompt 指纹；
2. 用 `reply` 重算 response 指纹；
3. 重算 trail 摘要（状态检查点 + 调用折叠链）与整包摘要；
4. 用每条 entry 的 `chain` 定位第一个断点（`state[5]` / `call[3]`）；
5. 检查 `seq` 连续、state tick 严格递增、`summary` 与正文一致。

因此它能证明：

- **证据自洽**：每条指纹都能从自己的原文重算出来，改一个字就对不上；
- **完整且有序**：丢一条、插一条、换顺序，链式摘要必变；
- **摘要不可单独编辑**：`summary` 与正文任一被改都会红；
- **断点可定位**：不是只说「摘要不对」，而是指出第一个断掉的条目；
- **运行身份**：包声明了引擎版本、provider、task、run seed。

跨版本包不该误判：`--expect-engine-version` 与实际版本不同时只打 WARN、
继续验证——另一个构建出的包仍然可能是真包，验的是证据，不是版本号。

它**不能**证明：同一个 prompt 再问一次还会得到同一个回答。响应一致性是
provider 的属性（`strict` 的离线规则后端可以双跑比对；`recorded` 的远端
模型只能事后审计）。离线验证器没有模型可问，把 tamper-evidence 说成
reproducibility 就是过度承诺。

它也不是签名：能重写全文并重算所有摘要的人可以伪造一个自洽的包。真正的
信任锚在包外（签名发布、公开摘要），审计报告里要写清楚。

v1 未覆盖：引擎命令流、`InferSystem` 的 LCG 快照（因此**不能**从包中
间续跑）；tool 调用的完整 wire 字段只进 JSON/链、不进 prompt 指纹
（指纹函数 #67 定义在 role+content 上）。这几项是 #166 的逐帧回放器与
#84 的种子隔离要补的，不是本包的隐藏能力。

两个如实记录的边界：

- **异步收割序是运行事实**。`seq` 按落库顺序记，多线程作业谁先完成不由
  引擎保证——两次异步运行得到不同的包是如实记录，不是 bug。要逐字节
  比对就用同步路径（本包示例即同步）；异步世界的可复现性本身仍在 #84。
- **包只保留最近 256 条调用**（与 `InferenceLedger` 同界），状态检查点
  保留最近 8192 条。长跑世界需要分段导出，或等 #166 的流式台账。

## 3. 怎么用

生成（离线咖啡馆：认知 + 导演 + 粒子物理，120 帧）：

```bash
cargo run -p oriera-agent --example replay_bundle -- \
  --ticks 120 --seed 7 --out replay.json
```

验证：

```bash
python scripts/verify_replay_bundle.py --bundle replay.json \
  --require-calls 10 --require-strict --require-system director
```

跨版本审计（只警告、不误判失败）：

```bash
python scripts/verify_replay_bundle.py --bundle replay.json \
  --expect-engine-version 0.13.0
```

篡改自测（应输出 FAIL、退出码 1）：

```bash
python - <<'PY'
import json
d = json.load(open("replay.json", encoding="utf-8"))
d["calls"][3]["reply"] += "。"
json.dump(d, open("tampered.json", "w", encoding="utf-8"), ensure_ascii=False)
PY
python scripts/verify_replay_bundle.py --bundle tampered.json
```

## 4. CI 门（`replay-bundle` job）

1. 同构建双跑 60 帧，两个包**逐字节相等**（没有时间戳、主机名、耗时）；
2. 验证器对包做全量复核（`--require-strict --require-system director`）；
3. 三处篡改必红：改一条 `reply`、改一个世界哈希（必须点名 `state[5]`）、
   单独改 `summary.bundle_digest`；
4. 跨版本参数只出 WARN、退出码仍为 0（不许把版本差异误报成篡改）。

只要导出里混进任何一次非确定字段（时间、线程序、哈希表遍历序），第 1 步
就会红——这条门同时钉住了「包是可复现的**文件**」这件事。

## 5. 与 #166 / #84 的关系

- #156（本包）：调用级审计台账，回答「这次 AI 说了什么、能不能验」。
- #166（`oriera.run-ledger/1`，[RFC 0003](rfcs/0003-run-ledger.md)）：输入流
  台账——命令执行序 + `infer_seed` + 固定步长 + 每帧 `state_hash`，回放重建
  同一世界、首帧分歧点名。与 #156 互补：一个记「说了什么」，一个记「为什么
  走到这一步」。v1 只覆盖确定性仿真路径，不记 L9 转录与异步收割序。
- #84（[RFC 0004](rfcs/0004-seeded-rng.md)）：种子隔离已落 L2——`Scheduler::with_rng`
  + `FrameCtx::rng`，抽序即系统注册顺序；不消费随机流的系统行为与 seed 无关。
  全仓无 `rand`/`thread_rng` 直调；`InferSystem` 与 `scene_planner` 的种子
  仍各自持有（迁移会改既有世界）。run-ledger 把 `infer_seed` 作为输入，
  与本包的 `level` 承诺互补。

## 6. 兼容规则

格式号 `oriera.replay-bundle/1` 是线格式契约：字段增删、摘要折叠顺序、
指纹函数任一变化都要升号，并同步改
`crates/oriera-infer/src/replay.rs` 与 `scripts/verify_replay_bundle.py`。
`chain` 是增量可选字段：没有它的旧包仍能验摘要与指纹，只是失去断点定位。
两个实现必须逐字节同构——CI 的双跑 + 验证 + 三处篡改 + 跨版本警告就是这条
契约的执行者。
