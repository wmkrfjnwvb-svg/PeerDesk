#!/usr/bin/env bash
# 从仓库根目录运行。输入为 6f42760 的 12 份 --network --temporal 控制日志和一个新目录。
# 只在归档副本运行。干预构建不用于打包或验收。
set -euo pipefail
[[ $# == 2 && -f "$1/s12/network.csv" && ! -e "$2" ]]
proof=$(cd "$(dirname "$0")" && pwd)
base=$(cd "$1" && pwd)
mkdir "$2"
dest=$(cd "$2" && pwd)
source_commit=6f42760e0156eff7906e6e19b8e183606abe3746
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
export CARGO_TARGET_DIR="$dest/build"
unset AUDIT_SPAN AUDIT_FRESH PD_TEST_ORDER AUDIT_CURSOR AUDIT_DATAGRAM AUDIT_CREDIT PD_AUDIT_QUEUE
build_copy() {
  local kind=$1 file
  shift
  mkdir "$dest/$kind-src"
  git archive "$source_commit" | tar -xf - -C "$dest/$kind-src"
  (
    cd "$dest/$kind-src"
    for file in "$@"; do
      if [[ $file == loss ]]; then
        gzip -dc "$proof/single.patch.gz" | git apply --include=crates/core/src/sim.rs -
      else
        gzip -dc "$proof/$file.patch.gz" | git apply -
      fi
    done
    if [[ $kind != cursor && $kind != single ]]; then
      cargo test --release --locked -p peerdesk-core --lib \
        --features network-trace,h264-link-service,h264-batch-confidence
    fi
    cargo build --locked --release -p peerdesk-e2e --example trace --example batch --features "$flags"
    cp "$CARGO_TARGET_DIR/release/examples/trace" "$dest/$kind-trace"
    cp "$CARGO_TARGET_DIR/release/examples/batch" "$dest/$kind-batch"
  )
}
declare -A worlds
paths=()
while read -r key seed; do
  worlds[$seed]="crates/e2e/bench/ms144/worlds/$key.world"
  paths+=("${worlds[$seed]}")
done < <(awk -F, '$3=="ms-05719"{print $1,$38}' crates/e2e/bench/ms144/baseline.csv)
[[ ${#paths[@]} == 12 ]]
batch() {
  "$dest/$1-batch" --temporal --jobs 2 --out "$dest/$1.csv" "${paths[@]}"
}
record() {
  local kind=$1 seed=$2
  "$dest/$kind-trace" --network --temporal "${worlds[$seed]}" "$dest/$kind/s$seed"
}

python3 -B "$proof/symbols.py" "$base" "$dest/model"
build_copy coded coded-replay
batch coded
mkdir "$dest/coded"
for seed in 2 4 5 8 10 12; do record coded "$seed"; done
python3 -B "$proof/pressure.py" "$base" "$dest/coded" "$dest/pressure"
build_copy cursor coded-replay cursor
python3 -B "$proof/../order/cross.py" "$dest/cursor-batch" "$base" "$dest/coded" "$dest/cross"
python3 -B "$proof/results.py" "$base" "$dest/coded" "$dest/coded.csv" "$dest/cross" "$dest/result"
build_copy single coded-replay single
python3 -B "$proof/single.py" "$dest/single-trace" "$dest/causal"
restore() {
  local kind=$1
  AUDIT_DATAGRAM=1,0,10540000,65 "$dest/$kind-trace" --network --temporal     "${worlds[5]}" "$dest/$kind-fb240" 2>"$dest/$kind-fb240.log"
  [[ $(grep '^restored,' "$dest/$kind-fb240.log") == restored,1,0,10540000,65 ]]
}
build_copy bytes balance loss
batch bytes
mkdir "$dest/bytes"
for seed in {1..12}; do record bytes "$seed"; done
python3 -B "$proof/first.py" "$base" "$dest/bytes" "$dest/first"
restore bytes
build_copy both coded-replay balance loss
batch both
restore both
python3 -B "$proof/silence.py" "$base" "$dest/coded" "$dest/bytes"   "$dest/bytes-fb240" "$dest/both-fb240" "$dest/silence"
build_copy question coded-replay balance question
batch question
mkdir "$dest/question"
record question 5
build_copy limit coded-replay balance question limit
mkdir "$dest/limit"
AUDIT_FRESH=197 record limit 5 2>"$dest/stale.log"
[[ $(grep '^audit_fresh,' "$dest/stale.log") == audit_fresh,197 ]]
build_copy evidence coded-replay balance question evidence loss
batch evidence
mkdir "$dest/evidence"
record evidence 5
python3 -B "$proof/answers.py" "$dest/question/s5" "$dest/limit/s5" "$dest/evidence/s5" "$dest/both-fb240" "$dest/answers"
python3 -B "$proof/cuts.py" "$base/s5" "$dest/question/s5" "$dest/evidence/s5" "$dest/rates"
AUDIT_DATAGRAM=1,0,29080000,74 "$dest/evidence-trace" --network --temporal \
  "${worlds[5]}" "$dest/fb603" 2>"$dest/fb603.log"
[[ $(grep '^restored,' "$dest/fb603.log") == restored,1,0,29080000,74 ]]
build_copy short coded-replay balance question evidence short
mkdir "$dest/short"
AUDIT_SPAN=depart record short 5 2>"$dest/span.log"
[[ $(grep '^audit_span,' "$dest/span.log") == audit_span,500,1307 ]]
python3 -B "$proof/peak_path.py" "$dest/evidence/s5" "$dest/short/s5" "$dest/fb603" "$dest/peak"

build_copy continuity coded-replay balance question evidence continuity
batch continuity
mkdir "$dest/continuity"
record continuity 5
python3 -B "$proof/rounds.py" "$dest/evidence/s5" "$dest/continuity/s5" "$dest/streaks"
python3 -B "$proof/compare.py" "$dest"
