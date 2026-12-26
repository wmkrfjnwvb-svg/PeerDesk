#!/usr/bin/env bash
# 在已应用累计补丁和 trace-only.patch 的独立工作树执行。
set -euo pipefail
out=$1
mkdir "$out"
out=$(cd "$out" && pwd)
export CARGO_TARGET_DIR="$out/target" CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_PROFILE_DEV_OPT_LEVEL=2 CARGO_PROFILE_TEST_OPT_LEVEL=2
cargo test --locked -p peerdesk-net --features input-trace --test office_latency \
  --no-run --message-format=json -j 3 > "$out/build.jsonl"
exe=$(python3 - "$out/build.jsonl" <<'PY'
import json,sys
with open(sys.argv[1]) as f:
    rows = [r for r in map(json.loads,f) if r['reason']=='compiler-artifact'
            and r['target']['name'] in ('peerdesk_core','peerdesk_media','peerdesk_net','peerdesk_term','office_latency')]
if len(rows)!=5 or any(r['fresh'] for r in rows):
    raise ValueError("请核实五个本地目标均从独立工作树重新构建")
print(next(r['executable'] for r in rows if r['target']['name']=='office_latency'))
PY
)
cp "$exe" "$out/office-trace"
sha256sum "$out/office-trace"
