#!/usr/bin/env bash
# 从仓库根目录运行。输出到全新目录，诊断补丁只用于 H.264 离线仿真。
set -euo pipefail
[[ $# == 1 && ! -e $1 ]]
mkdir "$1"
out=$(cd "$1" && pwd)
proof=$(cd "$(dirname "$0")" && pwd)
old=c514825d8ab7cd9dfda01caf79576acefd8bba72
new=bea41ee4cd2ecc235b1f56b05f8a3145da1393e9
export CARGO_TARGET_DIR="$out/target"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_INCREMENTAL=0
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
burst=crates/e2e/bench/ms144/worlds/1e6802d059e9f2e4.world
declare -A world
while read -r hash seed; do
    world[$seed]=crates/e2e/bench/ms144/worlds/$hash.world
done < <(awk -F, '$3=="ms-05719"{print $1,$38}' crates/e2e/bench/ms144/baseline.csv)
[[ ${#world[@]} == 12 ]]
unset AUDIT_FEEDBACK SWITCH_QP SWITCH_FEC AUDIT_CURSOR AUDIT_DATAGRAM AUDIT_CREDIT AUDIT_SPAN AUDIT_FRESH PD_TEST_ORDER PD_AUDIT_QUEUE

build() (
    cd "$out/$1"
    touch crates/{core,e2e,media,net}/src/lib.rs
    cargo build --locked --release -p peerdesk-e2e --example batch --example trace --features "$flags"
    for exe in batch trace; do
        cp "$CARGO_TARGET_DIR/release/examples/$exe" "$out/$1-$exe"
    done
)

exchange() (
    cd "$1"
    for patch in priority independent inquiry exchange; do
        gzip -dc "$proof/../receipts/$patch.patch.gz" | git apply -
    done
)

for label in old new; do
    mkdir "$out/$label" "$out/$label-line"
    git archive "${!label}" | tar -xf - -C "$out/$label"
    build "$label"
    for i in {1..12}; do
        "$out/$label-trace" --network --temporal "${world[$i]}" "$out/$label-line/s$i"
    done
    if [[ $label == new ]]; then
        cp -R "$out/new" "$out/band"
        "$out/new-trace" --network --temporal "$burst" "$out/burst-final-band"
        "$out/new-batch" --jobs 2 --temporal --out "$out/band.csv" crates/e2e/bench/ms144/worlds
        (cd "$out/new" && cargo build --locked --release -p peerdesk-e2e --example batch)
        "$CARGO_TARGET_DIR/release/examples/batch" --jobs 2 --out "$out/default.csv" crates/e2e/bench/ms144/worlds
        python3 -B "$proof/../order/audit.py" "$out/default.csv" "$out/band.csv"
    fi
    exchange "$out/$label"
    build "$label"
    "$out/$label-trace" --network --temporal "${world[5]}" "$out/$label-5"
done
python3 -B "$proof/measure.py" "$out/old-line" "$out/new-line" "$out/old-5" "$out/new-5" "$out/results"
for table in proof rises; do cmp "$proof/$table.csv" "$out/results/$table.csv"; done
"$out/new-batch" --temporal --jobs 2 --out "$out/current.csv" "${world[@]}"
for arm in episode recheck; do
    cp -R "$out/new" "$out/$arm"
    gzip -dc "$proof/$arm.patch.gz" | (cd "$out/$arm" && git apply -)
    if (cd "$out/$arm" && touch crates/core/src/lib.rs && cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence) >"$out/$arm.tests" 2>&1; then
        [[ $arm == recheck ]]
    else
        [[ $arm == episode ]]
        grep -F '697 passed; 11 failed' "$out/$arm.tests"
    fi
done
build recheck
"$out/recheck-trace" --network --temporal "${world[5]}" "$out/recheck-5"
"$out/recheck-batch" --temporal --jobs 2 --out "$out/recheck.csv" "${world[@]}"

cp -R "$out/band" "$out/plain"
gzip -dc "$proof/recheck.patch.gz" | (cd "$out/plain" && git apply -)
build plain
"$out/plain-trace" --network --temporal "${world[5]}" "$out/plain-5"
"$out/plain-batch" --temporal --jobs 2 --out "$out/plain.csv" "${world[@]}"
python3 -B "$proof/first.py" "$out/new-line/s5" "$out/plain-5" "$out/new-5" "$out/recheck-5" "$out/results/first.csv"
# 同一组已结算低样本能否在新一轮继续计数。
mkdir "$out/generation"
git archive "$new" | tar -xf - -C "$out/generation"
gzip -dc "$proof/epoch.patch.gz" | (cd "$out/generation" && git apply -)
(cd "$out/generation" && touch crates/core/src/lib.rs && cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence)
build generation
"$out/generation-trace" --network --temporal "${world[4]}" "$out/generation-4"
"$out/generation-batch" --temporal --jobs 2 --out "$out/generation.csv" "${world[@]}"
for arm in band exchange; do
    src=plain
    if [[ $arm == exchange ]]; then src=recheck; fi
    cp -R "$out/$src" "$out/epoch-$arm"
    gzip -dc "$proof/epoch-band.patch.gz" | (cd "$out/epoch-$arm" && git apply -)
    build "epoch-$arm"
    "$out/epoch-$arm-trace" --network --temporal "${world[5]}" "$out/epoch-$arm-5"
done

for arm in band plain; do
    pair=8430,8131
    if [[ $arm == plain ]]; then pair=8131,8430; fi
    gzip -dc "$proof/../attempts/cursor.patch.gz" | (cd "$out/$arm" && git apply --include=crates/core/src/sim.rs -)
    build "$arm"
    AUDIT_CURSOR=23433099,$pair "$out/$arm-trace" --network --temporal "${world[5]}" "$out/$arm-x"
done
python3 -B "$proof/exchange_draws.py" "$out/new-line/s5" "$out/plain-5" "$out/band-x" "$out/plain-x" "$out/results/cross.csv"
for table in first cross; do cmp "$proof/$table.csv" "$out/results/$table.csv"; done
# 种子 4 的双向交换。band 在上一步已经应用过一次 cursor。
gzip -dc "$proof/../attempts/cursor.patch.gz" | (cd "$out/generation" && git apply --include=crates/core/src/sim.rs -)
build generation
AUDIT_CURSOR=18366483,7235,7318 "$out/band-trace" --network --temporal "${world[4]}" "$out/s4-band-x"
AUDIT_CURSOR=18366483,7318,7235 "$out/generation-trace" --network --temporal "${world[4]}" "$out/s4-trial-x"
for arm in band trial; do
    src=band
    if [[ $arm == trial ]]; then src=generation; fi
    gzip -dc "$proof/due.patch.gz" | (cd "$out/$src" && git apply -)
    build "$src"
    (
        if [[ $arm == trial ]]; then export AUDIT_CURSOR=18366483,7318,7235; fi
        for at in 18503300 18503301; do
            AUDIT_FEEDBACK=18520000,$at "$out/$src-trace" --network --temporal "${world[4]}" "$out/due-$arm-$at"
        done
    )
done
python3 -B "$proof/windows.py" "$out/new-line/s4" "$out/generation-4" "$out/plain-5" "$out/epoch-band-5" \
    "$out/recheck-5" "$out/epoch-exchange-5" "$out/s4-band-x" "$out/s4-trial-x" "$out" "$out/results"
for table in lows deadlines; do cmp "$proof/$table.csv" "$out/results/$table.csv"; done
mkdir "$out/wake"
git archive "$new" | tar -xf - -C "$out/wake"
gzip -dc "$proof/wake.patch.gz" | (cd "$out/wake" && git apply -)
(cd "$out/wake" && touch crates/core/src/lib.rs && cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence)
build wake
"$out/wake-trace" --network --temporal "${world[4]}" "$out/wake-4"
for table in frames pacing feedback measures; do
    cmp "$out/wake-4/$table.csv" "$out/due-band-18503301/$table.csv"
done
"$out/wake-batch" --temporal --jobs 2 --out "$out/wake.csv" "${world[@]}"
# 这次干预发生在操作已经显示之后。两边只交换后续丢包与抖动抽签位置。
gzip -dc "$proof/../attempts/cursor.patch.gz" | (cd "$out/wake" && git apply --include=crates/core/src/sim.rs -)
build wake
for arm in band wake; do
    label=post-cross-old
    pair=7264,7262
    if [[ $arm == wake ]]; then label=post-wake-x; pair=7262,7264; fi
    AUDIT_CURSOR=18600000,$pair "$out/$arm-batch" --temporal --jobs 1 --out "$out/$label.csv" "${world[4]}"
    AUDIT_CURSOR=18600000,$pair "$out/$arm-trace" --network --temporal "${world[4]}" "$out/$label"
done
python3 -B "$proof/after.py" "$out"
# 首次请求与后续重试共用实际请求时钟，常规反馈仍走原周期。
mkdir "$out/cadence"
git archive "$new" | tar -xf - -C "$out/cadence"
gzip -dc "$proof/cadence.patch.gz" | (cd "$out/cadence" && git apply -)
(cd "$out/cadence" && touch crates/core/src/lib.rs && cargo test --locked --release -p peerdesk-core --lib --features network-trace,h264-link-service,h264-batch-confidence)
build cadence
"$out/cadence-trace" --network --temporal "$burst" "$out/burst-cadence"
for i in 4 9 10; do
    "$out/cadence-trace" --network --temporal "${world[$i]}" "$out/cadence-$i"
done
"$out/cadence-batch" --temporal --jobs 2 --out "$out/cadence.csv" "${world[@]}"
"$out/cadence-batch" --temporal --jobs 2 --out "$out/cadence-144.csv" crates/e2e/bench/ms144/worlds
gzip -dc "$proof/../attempts/cursor.patch.gz" | (cd "$out/cadence" && git apply --include=crates/core/src/sim.rs -)
build cadence
AUDIT_CURSOR=2700000,1134,1136 "$out/band-batch" --temporal --jobs 1 --out "$out/nine-old.csv" "${world[9]}"
AUDIT_CURSOR=2700000,1136,1134 "$out/cadence-batch" --temporal --jobs 1 --out "$out/nine-new.csv" "${world[9]}"
AUDIT_CURSOR=23433099,4009,4068 "$out/band-batch" --temporal --jobs 1 --out "$out/burst-old.csv" "$burst"
AUDIT_CURSOR=23433099,4068,4009 "$out/cadence-batch" --temporal --jobs 1 --out "$out/burst-new.csv" "$burst"
python3 -B "$proof/late.py" "$out"
python3 -B "$proof/phase.py" "$out" "$out/new-line" "$out/results/quality.csv"
cmp "$out/results/quality.csv" "$proof/quality.csv"
python3 -B "$proof/score.py" "$out"

# 用独立副本执行函数插桩。不能从生产构建目录打包。
git clone --local --quiet --no-checkout . "$out/full"
git -C "$out/full" checkout --quiet --detach "$new"
exchange "$out/full"
git -C "$out/full" add -N crates
bash "$out/full/scripts/build-network-trace.sh" "$out/calls" --features "$flags"
"$out/calls/trace" --network --temporal "${world[5]}" "$out/fast"
"$out/calls/trace" --slow --temporal "${world[5]}" "$out/slow"
python3 -I scripts/network-trace.py "$out/fast" --calls --compare "$out/slow"
python3 -B "$proof/steps.py" "$out/fast"
