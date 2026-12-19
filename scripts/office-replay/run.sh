#!/usr/bin/env bash
# bash scripts/office-replay/run.sh ARCHIVE_DIR NEW_PRIVATE_DIR [OLD_SUMMARY_JSON]
set -euo pipefail
umask 077
if (( $# < 2 || $# > 3 )); then
    echo "Usage: bash $0 ARCHIVE_DIR NEW_PRIVATE_DIR [OLD_SUMMARY_JSON]" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd -P)
export PEER_REPLAY_INPUT=$(cd "$1" && pwd -P)
test -d "$PEER_REPLAY_INPUT"
mkdir -p "$(dirname "$2")"
mkdir -m 700 "$2"
export PEER_REPLAY_DIR=$(cd "$2" && pwd -P)
out=$PEER_REPLAY_DIR
export PYTHONDONTWRITEBYTECODE=1
if [[ $# == 3 ]]; then
    test -f "$3"
    baseline=$(realpath "$3")
fi
cd "$here/../.."
cargo build --locked --release -p peerdesk-core --features h264-link-service,h264-batch-confidence,network-trace
target=${CARGO_TARGET_DIR:-target}/release
for name in recordings govern; do
    rustc -C panic=abort -O --edition 2021 -L "dependency=$target/deps" \
        --extern "peerdesk_core=$target/libpeerdesk_core.rlib" "$here/$name.rs" -o "$out/$name"
done
cd "$here"
python3 -m unittest discover
python3 ingest.py
python3 series.py
python3 mixed.py
python3 mixed.py --index > "$out/mixed_private.csv"
"$out/recordings" "$out"/pdsr/*.pdsr | gzip -n -1 > "$out/events.csv.gz"
python3 stages.py
"$out/govern" "$out" "$out/fit-events.csv" > "$out/gov.csv"
python3 simulate.py "$out"
python3 display.py "$out"
python3 check.py "$out" ${baseline:+"$baseline"}
