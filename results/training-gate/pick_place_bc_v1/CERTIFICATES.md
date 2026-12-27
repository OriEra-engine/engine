# P2-⑨ 闭环回灌 · 训练→ONNX→12 seed 闸门证书

**结论：PASS** · 11/12 （91.7%） · 闸门 `oriera.training-gate/1`

> 训练：500 集脚本专家采集（保留 472 集成功集 / 159788 帧）→ BC MLP （22→256×2→5，72,965 参数）→ ONNX opset17 → `oriera-infer::OnnxPolicy`（ONNX Runtime 真执行，单线程确定性）。
> 协议：`course@v1`（12 seed：1000 + 66538..66548）· 金标 spec `c90869dcf6a04875` · 同一把尺子对齐 `results/reference/c90869dc/course_v1.json`。

## 闸门判定

| 闸门 | 阈值 | 实测 | 结论 |
|---|---|---|---|
| holdout 动作空间 MSE | < 0.01 | 0.002885 | ✓ PASS |
| torch ↔ ONNX Runtime 对账 max_abs | < 0.0001 | 5.960464477539062e-07 | ✓ PASS |
| course@v1 固定 12 seed 闭环成功率 | ≥ 8/12 | 11/12 (91.7%) | ✓ PASS |
| Rust ONNX 双跑逐位一致 | true | True | ✓ PASS |
| 同一把尺子：spec_hash / protocol_hash / 12 seed | c90869dcf6a04875 · aa75f55bdad047c1 · 12 seed | c90869dcf6a04875 · aa75f55bdad047c1 · 12 集 seed0=1000 | ✓ PASS |
| Rust ONNX ↔ Python Gym 桥逐 seed 成功判定差 | ≤ 1 集 | 0 集不一致（共 12 seed） | ✓ PASS |

参考：金标 dls-ik 基线 11/12（91.7%）；本 BC 首版 11 / 12（91.7%）
（BC 首版验收为 ≥ 8/12，即 dls-ik 的 70%；本次 Rust 报告的 dls-ik `baseline_gate` verdict = `pass`，threshold=0.9）。

## 六元组与指纹

| 项 | 值 |
|---|---|
| engine_commit（代码） | `96fae3a2de31123b00306495e021e3574bb709f4` |
| spec_hash | `c90869dcf6a04875` |
| protocol | `course@v1` / `aa75f55bdad047c1` / 12 集 seed0=1000 / 判据 v1 |
| dataset 原始 | out/bc500 · 500 集 · digest `3e315c7f68aa8f6154d11874fd4045838bce22cd71bd1208184d5702de2d287e` |
| dataset 过成功集 | 472 集 / 159788 帧 · digest `1093019ebc62e5352f889a598f3b6d252e5577a1ee3f2f6e90c2a1a8585dc846` |
| 过滤规则 | eval_report.runs[i].success == true（sorted episode_*.jsonl ↔ runs[i]） |
| torch / device | 2.15.0 / cpu |
| 训练 seed / 超参 | seed=0 · 120 epochs · hidden=256×2 · lr=0.0003 · cosine=True · normalize_io=True · time_feat=True（scale=700.0） |
| weight_sha256_16 | `3fefe17b4a99d258` |
| model.onnx | `results/training-gate/pick_place_bc_v1/bc.onnx` · 293529 bytes · sha256 `a7bd58e20b2c7bf64921caca7e3efc325cab81317c26d5782ab33d02964a12a2` |
| 推理契约 | `obs21 + step/700 (22→5)` · 72,965 params |

## 固定 12 seed 逐集结果（Rust `OnnxPolicy`）

| seed | success | at_end | steps | reward_sum |
|---:|:---:|:---:|---:|---:|
| 1000 | ✓ | ✓ | 350 | 24.345 |
| 66538 | ✓ | ✓ | 254 | 1.571 |
| 66539 | ✓ | ✓ | 301 | 23.35 |
| 66540 | ✓ | ✓ | 344 | 28.04 |
| 66541 | ✗ | ✗ | 700 | -153.746 |
| 66542 | ✓ | ✓ | 335 | 23.311 |
| 66543 | ✓ | ✓ | 318 | 13.491 |
| 66544 | ✓ | ✓ | 329 | 19.151 |
| 66545 | ✓ | ✓ | 183 | 4.634 |
| 66546 | ✓ | ✓ | 336 | 19.507 |
| 66547 | ✓ | ✓ | 212 | 7.755 |
| 66548 | ✓ | ✓ | 316 | 21.708 |

Python Gym 桥交叉复核：11/12 集成功；与 Rust 成功判定不一致 seed：[]；steps 不一致 seed：[]；reward_sum 最大差 0.0。

## 复现 / 校验

```bash
# 全量复跑（需要 torch、onnxruntime==1.24.1、已编译 Rust 评测例）
# ORT_DYLIB_PATH=<.../libonnxruntime.1.24.1.dylib>
python scripts/train_gate.py --run out/bc500

# 只校验已提交产物（CI：不训练，Rust 双跑 + 同平台逐集对账）
python scripts/train_gate.py --verify
```

## 边界与已知事实

- **任务边界**：仅 `pick_place@v1` 桌面 4-DoF 金标 spec；成功率 11/12 不代表跨任务/跨 spec 泛化。
- **相位特征契约**：第 22 维是 episode 内步数 / 700；部署节点需维护步数计数器（评测器已内置，与采集 `frame_index` 同口径）。
- **专家数据**：脚本专家 DLS-IK 在 500 集里成功 472 集（94.4%）；失败集为 700 步发散轨迹，不进入 BC 训练。
- **数值底座**：ONNX Runtime 钉 1.24.1（`ort` 2.0.0-rc.15 `load-dynamic` + api-24）；torch↔ORT 对账 max_abs = 5.960464477539062e-07。
- **跨平台复核**：同平台双跑逐位一致；不同 OS/CPU 的 ONNX Runtime f32 内核不同，闭环轨迹会分叉——2026-12-27 GitHub Actions Linux x86_64 复跑 12/12（3,551 transitions），macOS arm64 落库 11/12（3,978 transitions）：成功率差 1 集（seed 66541 在 Linux 成功），且 12 集的 steps / reward_sum / fingerprint 均有跨平台浮点差异。CI `--verify` 校验重跑确定性 + 固定 12 seed ≥ 8/12 + spec/protocol/模型 sha，不把跨平台差异伪装成逐位相同。
- 结果由 `scripts/train_gate.py` 自动生成；`results/training-gate/pick_place_bc_v1/` 随代码提交进仓，CI `training-gate` job 常驻 `--verify`。
