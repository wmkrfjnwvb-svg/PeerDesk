#!/usr/bin/env bash
# 从仓库根目录运行。默认十二场和两组逐帧记录。full 增加两个 144 场。
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
here="$PWD/docs/roadmap/evidence/2026-12-14/05719/feedback-chain/band"
out=$(mktemp -d)
echo "复验目录 $out"
git archive 310367b2469836b08762388b744a953cc1047dc1 | tar -xf - -C "$out"
export CARGO_TARGET_DIR="$out/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_INCREMENTAL=0
unset PEERDESK_ESTIMATOR AUDIT_CURSOR
flags=h264-link-service,h264-batch-confidence
dir=crates/e2e/bench/ms144/worlds
declare -a worlds
while read -r hash seed; do
    worlds[seed]="$dir/$hash.world"
done < <(awk -F, 'NR>1 {print $1,$38}' "$here/trial.csv")
test "${#worlds[@]}" = 12

run() (
    cd "$out"
    local label="$1" seed
    mkdir "$label"
    cargo build --locked --release -p peerdesk-e2e --example batch --example trace --features "$2"
    local bin="$CARGO_TARGET_DIR/release/examples"
    "$bin/batch" --temporal --jobs "${JOBS:-4}" --out "$label.csv" "${worlds[@]}"
    for seed in {1..12}; do
        "$bin/trace" --temporal --encode --departures "${worlds[seed]}" "$label/s$seed"
    done
    if [[ "$3" == full ]]; then
        cp "$bin/trace" "$label/trace"
        "$bin/batch" --temporal --jobs "${JOBS:-4}" --out "$label-144.csv" "$dir"
    fi
)

run control "$flags" "${1:-line}"
run trial "$flags,h264-stationary-band" "${1:-line}"
python3 -B "$here/../verify.py" "$out/control.csv"
python3 -B "$here/rank.py" "$out/control" > "$out/rank.csv"
python3 -B "$here/rank.py" "$out/trial" | cmp - "$out/rank.csv"
gzip -dc "$here/rank.csv.gz" | cmp - "$out/rank.csv"
python3 -B "$here/compare.py" "$out/control" "$out/trial" >"$out/shown.csv"
python3 -B "$here/check.py" "$out/trial.csv" "$out/shown.csv"
if [[ "${1:-line}" == full ]]; then
    python3 -B "$here/../verify.py" "$out/control-144.csv"
    python3 -B "$here/changed.py" "$out/control-144.csv" "$out/trial-144.csv" \
        "$out/control/trace" "$out/trial/trace" "$out/cases" > "$out/changed.csv"
    cmp "$out/changed.csv" "$here/changed.csv"
    python3 -B "$here/check.py" "$out/trial-144.csv"
fi
