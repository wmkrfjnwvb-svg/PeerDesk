#!/usr/bin/env bash
# 从仓库根执行。第一个参数为新建的临时输出目录。只生成合成桌面，不读取用户屏幕。
set -euo pipefail
dst="${1:?请指定一个不存在的输出目录}"
mkdir "$dst"
p=docs/roadmap/evidence/2026-12-17
cp "$p/cpu/bench.rs" "$dst/"
gzip -dc "$p/motion/confirmed-frames.csv.gz" | sed -n '1p;70,115p' > "$dst/input.csv"
git show ecabfbfb:crates/media/src/color.rs | sed '/^\/\/\/ RGB 字节/,$d' > "$dst/old.rs"
sed '/^\/\/\/ RGB 字节/,$d' crates/media/src/color.rs > "$dst/new.rs"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
flags=h264-link-service,h264-batch-confidence,h264-stationary-band
cargo build --offline --locked --release -p peerdesk-e2e --lib --features "$flags"
folder="${CARGO_TARGET_DIR:-target}/release"
rustc --edition 2021 -Copt-level=3 -Cpanic=abort -Ccodegen-units=1 \
  -L "dependency=$folder/deps" --extern "peerdesk_e2e=$folder/libpeerdesk_e2e.rlib" \
  "$dst/bench.rs" -o "$dst/paired"
"$dst/paired" 2560 1440 < "$dst/input.csv" > "$dst/pairs.csv"
