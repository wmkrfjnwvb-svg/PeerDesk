#!/usr/bin/env bash
# 只在 git archive 的副本运行。控制版本、单点诊断和探针不能用于发布。
set -euo pipefail
[[ $# == 1 && ! -e $1 ]]
mkdir "$1"
dest=$(cd "$1" && pwd)
proof=$(cd "$(dirname "$0")" && pwd)
attempts=$proof/../attempts
base=ad3782775ab5fc7462af55649db1ffc0831af1f3
old=6f42760e0156eff7906e6e19b8e183606abe3746
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
export CARGO_TARGET_DIR="$dest/target"
unset SWITCH_QP SWITCH_FEC AUDIT_CURSOR AUDIT_DATAGRAM AUDIT_CREDIT AUDIT_SPAN AUDIT_FRESH PD_TEST_ORDER PD_AUDIT_QUEUE
worlds=()
declare -A seedfile
while read -r key seed; do
    path="crates/e2e/bench/ms144/worlds/$key.world"
    worlds+=("$path")
    seedfile[$seed]=$path
done < <(awk -F, '$3=="ms-05719"{print $1,$38}' crates/e2e/bench/ms144/baseline.csv)
[[ ${#worlds[@]} == 12 ]]

source_tree() {
    local name=$1 sha=$2 patch
    shift 2
    mkdir "$dest/$name-src"
    git archive "$sha" | tar -xf - -C "$dest/$name-src"
    for patch in "$@"; do
        gzip -dc "$patch.patch.gz" | (cd "$dest/$name-src" && git apply -)
    done
}

build() {
    local name=$1
    (
        cd "$dest/$name-src"
        # 归档保留原提交时间。在同一目标目录交替编译路径依赖时显式更新四个本地入口。
        touch crates/{core,media,e2e,net}/src/lib.rs
        cargo build --locked --release -p peerdesk-e2e --example trace --example batch --features "$flags"
        for bin in batch trace; do
            cp "$CARGO_TARGET_DIR/release/examples/$bin" "$dest/$name-$bin"
        done
    )
}

record() {
    "$dest/$1-trace" --network --temporal "${seedfile[$3]}" "$dest/$2"
}

batch() {
    "$dest/$1-batch" --temporal --jobs 2 --out "$dest/$2.csv" "${worlds[@]}"
}

source_tree plain-ref "$base"
source_tree burst "$base" "$proof/burst"
source_tree cause "$base" "$proof/burst" "$proof/cause"
source_tree priority "$base" "$proof/priority"
source_tree combined "$base" "$proof/burst" "$proof/priority"
source_tree independent "$base" "$proof/priority" "$proof/independent"
source_tree inquiry "$base" "$proof/priority" "$proof/independent" "$proof/inquiry"
source_tree exchange "$base" "$proof/priority" "$proof/independent" "$proof/inquiry" "$proof/exchange"
source_tree receipt-only "$base" "$proof/inquiry" "$proof/exchange"
for name in plain-ref burst cause priority combined independent inquiry exchange receipt-only; do
    build "$name"
    case "$name" in
        cause)
            SWITCH_QP=1 record cause cause-qp 5
            SWITCH_FEC=1 record cause cause-fec 5
            SWITCH_QP=1 SWITCH_FEC=1 record cause cause-both 5
            ;;
        plain-ref)
            batch "$name" "$name"
            record "$name" plain-ref5 5
            record "$name" plain-ref-2 2
            ;;
        combined)
            batch "$name" joined
            record "$name" joined-5 5
            ;;
        *)
            batch "$name" "$name"
            record "$name" "$name-5" 5
            if [[ $name == priority ]]; then record priority priority-2 2; fi
            ;;
    esac
done

# 用已核对的历史实验还原同一帧，观察窗口不参与调速。
common=("$attempts/coded-replay" "$attempts/balance" "$attempts/question" "$attempts/evidence")
source_tree evidence "$old" "${common[@]}"
source_tree continuity "$old" "${common[@]}" "$attempts/continuity"
for name in evidence continuity; do
    cp -R "$dest/$name-src" "$dest/$name-shadow-src"
    (
        cd "$dest/$name-shadow-src"
        for file in budget.rs network/receipts.rs; do
            cp "$dest/plain-ref-src/crates/core/src/media/$file" "crates/core/src/media/$file"
        done
        gzip -dc "$proof/shadow.patch.gz" | git apply -
    )
    build "$name-shadow"
    record "$name-shadow" "$name-shadow5" 5
done

# 只交换仿真链路抽签位置，保留两端状态和已有回归。
for name in plain-ref priority; do
    cp -R "$dest/$name-src" "$dest/$name-x-src"
    gzip -dc "$attempts/cursor.patch.gz" | (cd "$dest/$name-x-src" && git apply --include=crates/core/src/sim.rs -)
    build "$name-x"
    pair=3583,3581
    if [[ $name == priority ]]; then pair=3581,3583; fi
    AUDIT_CURSOR=12499875,$pair "$dest/$name-x-batch" --temporal --jobs 1 --out "$dest/$name-x.csv" "${seedfile[2]}" 2>"$dest/$name-x.log"
done
python3 -B "$proof/verify_rates.py" "$dest" "$dest/results"

# 函数级常速与十倍慢放。只插桩未用于批跑的临时源码副本。
cargo build --locked --manifest-path scripts/trace-functions/Cargo.toml
sed -n '/^touch .trace-copy/,/^"\$CARGO_TARGET_DIR\/debug\/peerdesk-trace-functions"/p' \
    scripts/build-network-trace.sh >"$dest/instrument"
for name in evidence continuity burst combined; do
    cp -R "$dest/$name-src" "$dest/$name-inst-src"
    (cd "$dest/$name-inst-src" && bash "$dest/instrument")
    build "$name-inst"
    "$dest/$name-inst-trace" --slow --temporal "${seedfile[5]}" "$dest/$name-slow" &
    process=$!
    record "$name-inst" "$name-network" 5
    wait "$process"
    python3 -I scripts/network-trace.py "$dest/$name-network" --calls --compare "$dest/$name-slow" | tee "$dest/$name.cmp"
done
python3 -B "$proof/calls.py" "$dest" "$dest/results/calls.csv"
