#!/usr/bin/env bash
# 从仓库根执行。使用独立临时目录和合成游戏桌面。Linux 线程 CPU 时间与墙钟分开记录。
set -euo pipefail
dst="${1:?请给出新建的临时目录}"
frames="${2:-705}"
mkdir "$dst"
dst=$(realpath "$dst")
e=docs/roadmap/evidence/2026-12-17
cp "$e/cpu/nv12/bench.rs" "$e/cpu/nv12/rebuild.rs" Cargo.lock "$dst/"
part='/^pub struct Nv12 {/,/^\/\/\/ 解码出来/{ /^\/\/\/ 解码出来/!p;}'
git show dc062cd4:crates/core/src/frame.rs | sed -n "$part" > "$dst/original.rs"
sed -n "$part" crates/core/src/frame.rs > "$dst/candidate.rs"
cat > "$dst/Cargo.toml" <<TOML
[workspace]
[package]
name = "peerdesk-nv12-check"
version = "0.1.0"
edition = "2021"
publish = false
[[bin]]
name = "rebuild"
path = "rebuild.rs"
[[bin]]
name = "paired"
path = "bench.rs"
[dependencies]
openh264 = {version="=0.9.10", default-features=false}
rustix = {version="=1.1.6", features=["time"]}
peerdesk-e2e = {path="$PWD/crates/e2e", features=["h264-link-service","h264-batch-confidence","h264-stationary-band"]}
peerdesk-media = {path="$PWD/crates/media", features=["source"]}
[profile.release]
panic = "abort"
[profile.release.package.peerdesk-nv12-check]
opt-level = "z"
codegen-units = 1
TOML
gzip -dc "$e/motion/confirmed-frames.csv.gz" > "$dst/frames.csv"
export CARGO_TARGET_DIR="${NV12_TARGET_DIR:-$dst/target}"
cargo build --offline --release --manifest-path "$dst/Cargo.toml" --bins
"$CARGO_TARGET_DIR/release/rebuild" "$dst/streams" "$frames" < "$dst/frames.csv"
"$CARGO_TARGET_DIR/release/paired" "$dst/streams" "$frames" 4 > "$dst/times.csv"
