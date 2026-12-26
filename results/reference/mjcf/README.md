# MuJoCo × OriEra 交叉对照（Franka Panda 7 关节）

> 第三方参照系对照的**归档读数**。复跑：`python scripts/mjcf_crosscheck.py`（需 `mujoco` + `numpy`；脚本会稀疏克隆
> [google-deepmind/mujoco_menagerie](https://github.com/google-deepmind/mujoco_menagerie) 的 `franka_emika_panda`，Apache-2.0）。

- 复跑时间：2026-12-26（UTC 18:18）· 机器：macOS arm64（Apple Silicon）· mujoco **4.2.0** · numpy 2.5.5
- menagerie revision：`0b8773ab17`（`google-deepmind/mujoco_menagerie` main，contents 经 GitHub API 拉取为快照；
  `scripts/mjcf_crosscheck.py` 的快照模式读取 `UPSTREAM_REV`）
- 判定：**运动学/参数 VERDICT: PASS**（PASS 125 · TOLERANCE 0 · FAIL 0 · STRUCTURAL 7 / 共 132 项）
  · FK 10 组随机构型误差 **0.0 mm**（阈值 ≤ 5 mm）
  · **DYNAMICS: PASS**（measurement-only）：601 tick × 7 关节，max |dq| **0.0440 rad**（worst joint6 @ tick 5）、
  mean 0.0024 rad、settled max **0.0005 rad**（阈 0.05）
- 与 `docs/PHYSICS-FIDELITY.md` 记录的同口径读数一致（max 0.0440 / settled 0.0005 / PASS）。

## 文件

| 文件 | 内容 |
|---|---|
| `report.json` | 全量机读报告：逐项参数对照（joint type/axis/range/damping/armature/mass/inertia/body pos/effort）、FK 10 采样、`dynamics` 节、`summary` |
| `console.log` | 本次复跑的控制台输出（末行 `SUMMARY: PASS=125 … VERDICT: PASS | DYNAMICS: … PASS`） |

## 复跑环境

```bash
uv venv out/mjcf-venv --python 3.13 && uv pip install --python out/mjcf-venv/bin/python mujoco numpy
out/mjcf-venv/bin/python scripts/mjcf_crosscheck.py
# → out/mjcf-crosscheck/report.json（本目录 report.json 即此文件归档）
```

> 注意：本机若把 git 全局代理指到已停的本地端口，稀疏克隆会失败——可先
> `git config --global --unset http.https://github.com.proxy`，或用 GitHub API 快照（脚本支持 `UPSTREAM_REV`）。