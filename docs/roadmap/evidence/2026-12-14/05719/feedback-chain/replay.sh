#!/usr/bin/env bash
# 在仓库根目录运行。负对照和抽样干预只进入临时源码。保留结果供复核。
set -euo pipefail
root=$(git rev-parse --show-toplevel)
cd "$root"
evidence="$root/docs/roadmap/evidence/2026-12-14/05719/feedback-chain"
export PYTHONPATH="$root/scripts:$evidence/../ownership"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_INCREMENTAL=0
unset AUDIT_CURSOR
out=$(mktemp -d)
echo "本次复验目录 $out"
declare -a worlds
while read -r hash seed; do
    worlds[seed]="$root/crates/e2e/bench/ms144/worlds/$hash.world"
done < <(awk -F, 'NR>1 {print $1,$38}' "$evidence/original.csv")
test "${#worlds[@]}" = 12

extract() {
    mkdir "$out/$1"
    git archive "$2" | tar -xf - -C "$out/$1"
}

build() (
    cd "$out/$1"
    export CARGO_TARGET_DIR="$PWD/target"
    cargo build --release --locked -p peerdesk-e2e --example batch --example trace \
        --features h264-link-service,h264-batch-confidence
    mkdir "$out/$2"
    cp "$CARGO_TARGET_DIR"/release/examples/{batch,trace} "$out/$2/"
)

record() {
    local run="$1" n
    "$out/$run/batch" --temporal --jobs "${JOBS:-4}" --out "$out/$run.csv" "${worlds[@]}"
    for n in {1..12}; do
        "$out/$run/trace" --temporal --encode --departures "${worlds[n]}" "$out/$run/s$n"
    done
}

patch_lab() {
    gzip -dc "$evidence/$1.patch.gz" | (cd "$out/lab" && patch -p1 --fuzz=0)
}

extract lab 70a604a7a7127047af7cc3d4d060ec7156d5c334
build lab ledger
record ledger
patch_lab no-timeout-action
build lab silent
record silent
patch_lab cursor
build lab matched
python3 -B "$evidence/swap.py" "$out" "$out/matched/batch" "$out/cross"
cp "$out/cross/"{matched,exchange}.csv "$out/"
python3 -B "$evidence/audit.py" "$out/ledger" "$out/silent" > "$out/link.csv"
python3 -B "$evidence/classify.py" "$out/ledger" "$out/silent" > "$out/impact.csv"
python3 -B "$evidence/resume.py" "$out" > "$out/resume.csv"

extract source 7aebb4b9a03b931b0ed42db7a05dfd5dfc071fb1
build source reference
record reference
python3 -B "$evidence/equivalence.py" "$out/ledger" "$out/reference" > "$out/traces.csv"
for name in link impact exchange resume traces; do
    cmp "$out/$name.csv" "$evidence/$name.csv"
done
python3 -B "$evidence/verify.py" "$out/reference.csv" "$out"
