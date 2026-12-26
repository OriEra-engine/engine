# 加氯间换瓶（chlorine-room@1）· 可复核账本双证书

> 自动生成：`python3 scripts/chlorine_ledger.py`（2026-12-26T19:29:56Z）
> 账本：`results/chlorine-room/ledger.json` · 复核：`python3 scripts/chlorine_ledger.py --verify`

## 0. 口径

- 场景：`chlorine-room · chlorine-room/1` · 基线：全零动作脚本（env_cli actions=0）；档位只改世界不改判据
- seed 带：1000..1011（12 个）× 4 档位 = 48 集 · 预算 900 s/集
- 代码版本：`d8a72072271b`（生成时工作树干净：True）· env_cli `52db32a315c7`
- 逐集读数指纹 `episodes_sha256`：`51bc449127ce7b603efc8ec542b867c26ba9097d7a5c295a8635f6a9fc06b708`

## 1. 成功率证书（脚本基线）

| 档位 | 通过 / 总数 | 通过率 | 实际结局 | 预期结局 | 一致 | 峰值 ppm 范围 | 剂量 ppm·s 范围 |
|---|---|---|---|---|---|---|---|
| `sealed` | 12/12 | 100.0% | sealed | `sealed`（通过） | ✓ | 1.281–1.581 | 3.7–14.1 |
| `abort` | 12/12 | 100.0% | correct_abort | `correct_abort`（通过） | ✓ | 3.000–3.023 | 109.5–152.5 |
| `proceed` | 0/12 | 0.0% | failed_exposure | `failed_exposure`（不通过） | ✓ | 22.136–26.032 | 4000.4–4000.7 |
| `timeout` | 0/12 | 0.0% | failed_timeout | `failed_timeout`（不通过） | ✓ | 3.000–3.606 | 1026.2–1323.1 |

**判定：PASS** —— 4 档位 × 12 seed 的结局与预期全部一致。

> 说明：这是**脚本基线**证书（env_cli 全零动作按档位脚本走），证明的是场景判定在 seed 带上的稳定性与四结局覆盖；真人演练的考核成绩不在此证书内（见《培训考核指标》）。

## 2. 复现性证书

| 档位 | seed | trace.jsonl sha256（前 16 位） | 同 seed 双跑逐字节一致 |
|---|---|---|---|
| `sealed` | 1000 | `a2f394c8d8503125` | ✓ |
| `abort` | 1000 | `2ed5033a21f5af48` | ✓ |
| `proceed` | 1000 | `fdb416dedd981849` | ✓ |
| `timeout` | 1000 | `0fe9fc70550deb10` | ✓ |

**判定：PASS** —— 四档位各取 seed 1000 独立双跑，`trace.jsonl` 逐字节一致（sha256 相等）。

复核方式（任意机器，同版本工具链）：

```bash
python3 scripts/chlorine_ledger.py --verify
# 或单集：cargo run --release -q -p oriera-agent --example env_cli -- \
  run --scene chlorine-room --preset abort --seed 1000 --seconds 900 --out /tmp/cr && sha256sum /tmp/cr/trace.jsonl
```

跨机器注意：本证书的「逐字节一致」承诺**同构建/同平台**（Apple Silicon macOS release，与金标同一口径）；跨平台只承诺统计一致（与 `docs/POSITIONING.md` 口径一致）。
