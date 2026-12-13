#!/usr/bin/env bash
# 在仓库根目录运行，只在临时目录导出源码和构建。严格拒绝的结果保留，逐次打印退出状态。
set -euo pipefail
unset PEERDESK_ESTIMATOR
export LC_ALL=C CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
e="$PWD/docs/roadmap/evidence/2026-12-13/scale-attribution"
out=$(mktemp -d)
echo "$out"
export CARGO_TARGET_DIR="$out/target"
mapfile -t tests <"$e/five.txt"
test "${#tests[@]}" = 5
m=crates/e2e/bench/ms144/worlds
s=crates/e2e/bench/mmsys-startup/observations/replay-4fc78650
python3 -IB scripts/mmsys_worlds.py --catalog crates/e2e/traces/mmsys24/dev \
  --cases ms24-09002 --out "$out/static" --workload startup --rtt-ms 180 \
  --sizes 1440x900 --seconds 10 --fps 30 --encode-us 150000
for arm in lab permit cap control; do
  p="$out/$arm"
  mkdir -p "$p/src"
  ref=acafbebb5d3af5078235a054d9d583f32c99c20a
  if [ "$arm" = lab ]; then ref=420162c69c30c7ceac54b973823f952c7e56bae1; fi
  git archive "$ref" | tar -xf - -C "$p/src"
  if [ "$arm" = permit ] || [ "$arm" = cap ]; then
    git show "$ref:crates/core/src/media.rs" | python3 -IB "$e/ablate.py" "$arm" >"$p/src/crates/core/src/media.rs"
  fi
  (
    cd "$p/src"
    status=0
    cargo --config 'profile.release.package.peerdesk-core.opt-level=0' test --release --locked \
      -p peerdesk-core --lib -- --exact "${tests[@]}" --test-threads 1 >"$p/tests.log" 2>&1 || status=$?
    echo "$arm core=$status"
    grep '^test media::tests::' "$p/tests.log"
    test "$(grep -c '^test media::tests::' "$p/tests.log")" = 5
    if [ "$arm" = cap ]; then
      status=0
      cargo --config 'profile.release.package.peerdesk-core.opt-level=0' test --release --locked \
        -p peerdesk-core --lib -- --exact "${tests[@]}" --test-threads 1 --nocapture >"$p/nocapture.log" 2>&1 || status=$?
      test "$status" = 101
    fi
    cargo --config 'profile.release.package.peerdesk-e2e.opt-level=3' build --release --locked \
      -p peerdesk-e2e --example batch --example desktop_metrics --example trace
  )
  b="$CARGO_TARGET_DIR/release/examples"
  "$b/batch" --jobs 1 "$m"/{4470478e18e2e176,513f2901ec789db8,c8699f6bd667384b}.world \
    >"$p/ms.csv" 2>"$p/batch.log"
  for baseline in v1 frozen; do
    status=0
    python3 -IB scripts/paired-compare.py --strict "$e/$baseline.csv" "$p/ms.csv" \
      >"$p/$baseline.log" 2>&1 || status=$?
    echo "$arm $baseline=$status"
    tail -1 "$p/$baseline.log"
  done
  PEERDESK_E2E_FINGERPRINTS="$p/static.fp" "$b/desktop_metrics" --frames "$p/static-frames.csv" \
    "$s"/*.world "$s"/drops/*.world "$out/static"/*.world >"$p/static.csv" 2>"$p/static.log"
  sha256sum "$p/static.csv" "$p/static-frames.csv"
  cmp "$out/lab/static.csv" "$p/static.csv"
  cmp "$out/lab/static-frames.csv" "$p/static-frames.csv"
done
for w in "$s"/*.world "$s"/drops/*.world "$out/static"/*.world; do
  "$b/trace" --departures --encode "$w" "$out/control/$(basename "$w" .world)"
done
