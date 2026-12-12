#!/usr/bin/env bash
# 一条命令跑完一集并把记录打给页面：./run.sh [seed] [seconds] [preset]
# 跑完打印起服务的命令；页面只读 data/trace.json（引擎写下的记录）。
set -euo pipefail
cd "$(dirname "$0")"
SEED="${1:-7}"
SECONDS="${2:-90}"
PRESET="${3:-nominal}"
ROOT="$(cd ../.. && pwd)"

(cd "$ROOT" && cargo run -q --release -p oriera-agent \
    --example hazard_valve -- --seed "$SEED" --seconds "$SECONDS" --preset "$PRESET" \
      --out "examples/18-hazard-valve/out")

python3 scripts/pack.py out data/trace.json
echo
echo "起服务：  python3 -m http.server 8031"
echo "打开：    http://127.0.0.1:8031/"
