#!/usr/bin/env bash
# 仅在新复制的已插桩目录复核历史单点对照，永久保留正常二进制。
set -euo pipefail
if [[ $# != 2 ]]; then
  echo "用法：bash trace_counter.sh 本次构建的source目录 新的对照输出目录" >&2
  exit 2
fi
[[ -f "$1/.trace-copy" && ! -e "$1/.git" ]]
mkdir "$2"
dest=$(cd "$2" && pwd)
mkdir "$dest/isolated"
cp -R "$1/." "$dest/isolated/"
(
  cd "$dest/isolated"
  # 仅改这一帧控制比较时的上限，保持源文件行数、发包输入、随机序列和日志逻辑不变。
  python3 -I - <<'PY'
from pathlib import Path
path=Path("crates/core/src/framecc.rs")
text=path.read_text()
arm="None => span.trial_limit,"
if text.count(arm)!=1:
    raise SystemExit("需要匹配的出队对照版本")
change="None if span.first_send == Some(Time(24_499_755)) => span.dispatch_bps.unwrap() / 8, "
path.write_text(text.replace(arm,change+arm))
PY
  export CARGO_TARGET_DIR="$dest/build"
  cargo build --locked --release -p peerdesk-e2e --example trace \
    --features h264-link-service,h264-batch-confidence,h264-stationary-band
  "$CARGO_TARGET_DIR/release/examples/trace" --network --temporal \
    crates/e2e/bench/ms144/worlds/c2f111ab04790e8f.world "$dest/cap"
)
