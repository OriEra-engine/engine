#!/usr/bin/env bash
# 提交前基线 —— 逐条对齐 CI 的 rust 矩阵腿与门禁脚本。
#
# 为什么要有这个文件：CI 首跑红过一次「本地全绿」，原因就两处——
#   1) 本地只跑 `cargo test`，从没跑 `cargo clippy --all-targets -- -D warnings`；
#      unused_assignments / unused_mut / dead_code 这类只在 clippy 下才是 error，
#      test 编译通过、clippy 编译失败。
#   2) 本地没有按 CI 的 **feature 组合** 跑：CI 是 `rigid3d,cam` 一腿、
#      `spec,urdf,rigid3d,cam,json` 一腿，而 example 又只在 oriera-agent 的
#      feature 下才被编译——单跑 workspace 默认 feature 覆盖不到。
#
# 用法：
#   scripts/preflight.sh          # 快速档（约 1–3 分钟，增量）：改 Rust 必跑
#   scripts/preflight.sh --full   # 追加 workspace clippy/test（合 PR 前跑）
#   scripts/preflight.sh --smoke  # 追加需要 pyarrow 的数据管线冒烟（oracle 对账）
#
# 退出码 0 才允许 commit；非 0 会打印失败步骤的尾部输出。
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2

FULL=0
SMOKE=0
for arg in "$@"; do
  case "$arg" in
    --full) FULL=1 ;;
    --smoke) SMOKE=1 ;;
    -h | --help)
      sed -n '2,20p' "$0"
      exit 0
      ;;
    *)
      echo "未知参数：${arg}（只接受 --full / --smoke）" >&2
      exit 2
      ;;
  esac
done

# check_manifests.py 要 pyyaml（CI 里是 `pip install pyyaml`）。本机优先用
# 项目 venv，其次系统 python3——选不到能 import yaml 的就明说跳过，而不是
# 让一条环境缺失伪装成"门禁失败"。
PY=""
for cand in "${PYTHON:-}" "$PWD/../.venv-train/bin/python" "../.venv-train/bin/python" python3; do
  [ -n "$cand" ] || continue
  if "$cand" -c 'import yaml' >/dev/null 2>&1; then
    PY="$cand"
    break
  fi
done
PY="${PY:-python3}"

# rust-toolchain.toml 与 workflows 的 pin 必须同版：只钉仓库文件、不钉 CI，
# 等于没钉（CI 用 action 装自己那版，本地用文件那版，指纹差异会被当成代码问题）。
check_toolchain_pin() {
  local want bad
  want=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)
  if [ -z "$want" ]; then
    echo "rust-toolchain.toml 里读不到 channel"
    return 1
  fi
  case "$want" in
    stable | beta | nightly)
      echo "channel=$want 是滚动频道，跨提交无法复现——请钉具体版本号"
      return 1
      ;;
  esac
  bad=$(grep -rho 'rust-toolchain@[A-Za-z0-9._-]*' .github/workflows/*.yml \
    | sed 's/rust-toolchain@//' | sort -u | grep -vx "$want" || true)
  if [ -n "$bad" ]; then
    echo "workflows 钉的版本与 rust-toolchain.toml（${want}）不一致：$(echo "$bad" | tr '\n' ' ')"
    return 1
  fi
  echo "channel=${want}，workflows 全部一致"
}

# python 依赖锁与 pyproject.toml 必须同步：训练脚本能不能在干净机器上装起来，
# 取决于 uv.lock 是不是在这一版 pyproject 上解的。没装 uv 就跳过（不是失败，
# 但会打印原因）——本地没有 uv 的人只跑 Rust 腿也能用。
check_python_lock() {
  if ! command -v uv >/dev/null 2>&1; then
    echo "跳过：本机没有 uv（CI 的 python-lock 腿仍会校验）"
    return 0
  fi
  uv lock --check
}

FAILED=()
STEP_LOG="$(mktemp -t oriera-preflight)"
trap 'rm -f "$STEP_LOG"' EXIT

step() {
  local name="$1"
  shift
  printf '▸ %-62s' "$name"
  if "$@" >"$STEP_LOG" 2>&1; then
    echo "ok"
  else
    echo "FAIL"
    echo "──── 失败输出（尾 40 行）────────────────────────────"
    tail -40 "$STEP_LOG"
    echo "────────────────────────────────────────────────────"
    FAILED+=("$name")
  fi
}

# ── 0. 工具链 pin：仓库文件与 workflows 必须同版 ───────────────────────
step "rust toolchain pin consistency" check_toolchain_pin

# ── 0b. python 依赖锁：pyproject.toml ↔ uv.lock ────────────────────────
step "python dependency lock (uv lock --check)" check_python_lock

# ── 0c. run ledger 往返：写两份 manifest → 都过 → 篡改 1 字节 → 必须红 ──
step "run ledger round-trip (manifest + verify)" \
  "$PY" scripts/verify_run.py --selftest

# ── 1. 格式：CI 每条腿第一步都是 `cargo fmt --all --check` ─────────────
step "fmt (workspace)" cargo fmt --all --check

# ── 2. clippy：与 CI 腿一一对应，-D warnings 才是 CI 的真实口径 ────────
step "clippy oriera-embodied [rigid3d,cam]" \
  cargo clippy -p oriera-embodied --all-targets --features rigid3d,cam -- -D warnings
step "clippy oriera-embodied [spec,urdf,rigid3d,cam,json]" \
  cargo clippy -p oriera-embodied --all-targets --features spec,urdf,rigid3d,cam,json -- -D warnings
step "clippy oriera-agent [json]" \
  cargo clippy -p oriera-agent --all-targets --features json -- -D warnings
# example 只在 agent 的 embodied feature 下被编译；单列一条，否则改了
# embodied_sim_collect.rs 没有任何腿会 clippy 它（2026-12 的实际教训）。
step "clippy oriera-agent example [rigid3d,cam,spec,urdf]" \
  cargo clippy -p oriera-agent --all-targets --features rigid3d,cam,spec,urdf -- -D warnings

# ── 3. 测试：同上，按腿跑，不用 `--workspace` 糊过去 ──────────────────
step "test oriera-embodied [rigid3d,cam]" \
  cargo test -q -p oriera-embodied --features rigid3d,cam
step "test oriera-embodied [spec,urdf,rigid3d,cam,json]" \
  cargo test -q -p oriera-embodied --features spec,urdf,rigid3d,cam,json
step "test oriera-agent [json]" cargo test -q -p oriera-agent --features json

# ── 4. 门禁脚本：纯 stdlib、秒级，改了对应文件就该跑 ──────────────────
step "layer gate (scripts/check_layers.py)" "$PY" scripts/check_layers.py
step "manifest gate (scripts/check_manifests.py)" "$PY" scripts/check_manifests.py
step "number guard (scripts/check_numbers.py)" "$PY" scripts/check_numbers.py
# --skip-build：只做 schema 对齐 + 符号对拍，不重建 wasm（重建要 wasm32 目标）
step "wasm schema/export-surface (no rebuild)" "$PY" scripts/wasm_sync.py --skip-build

# ── 5. 可选：数据管线冒烟（需要 pyarrow；CI 用 python -m pip 装）─────
if [ "$SMOKE" = 1 ]; then
  TMP_RUN="$(mktemp -d -t oriera-smoke)"
  step "collect 2 episodes (reach)" \
    cargo run -q -p oriera-agent --example embodied_sim_collect --features rigid3d,cam,spec,urdf -- \
    --task reach --episodes 2 --export npz --lerobot-v3 --out "$TMP_RUN/smoke"
  step "convert jsonl→v2.1 (needs pyarrow)" \
    "$PY" scripts/jsonl_to_lerobot_v21.py "$TMP_RUN/smoke/lerobot-v21"
  # 转换后 jsonl 归档进 raw_jsonl/、data/ 换成 parquet——oracle 两种布局都认，
  # 这一步就是 CI 上曾经红过的那个点。
  step "independent success oracle (post-conversion layout)" \
    "$PY" scripts/verify_episode_success.py --run "$TMP_RUN/smoke" --quiet
  rm -rf "$TMP_RUN"
fi

# ── 6. 可选：workspace 全量（合 PR 前）──────────────────────────────
if [ "$FULL" = 1 ]; then
  step "clippy workspace --all-targets" \
    cargo clippy --workspace --all-targets -- -D warnings
  step "test workspace" cargo test -q --workspace
fi

echo "python: $PY"
echo
if [ ${#FAILED[@]} -eq 0 ]; then
  echo "preflight 全绿：可以 commit。"
  exit 0
fi
echo "preflight 有 ${#FAILED[@]} 项失败："
for f in "${FAILED[@]}"; do echo "  ✗ $f"; done
exit 1
