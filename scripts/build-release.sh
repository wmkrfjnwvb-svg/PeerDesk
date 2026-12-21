#!/usr/bin/env bash
# 构建两个发布二进制。先构建管理页面，它会被嵌进服务端。
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/webrtc/package.sh

(cd web && npm ci --no-audit --no-fund && npm run build)
# 分开构建，避免客户端的 WebRTC 特性通过 peerdesk-net 传入独立服务端。
cargo build --release -p peerdesk-server
cargo build --release -p peerdesk
host=$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')
rtc_stage_runtime "$host" target/release
ext=
if [[ "$host" == *-windows-msvc ]]; then ext=.exe; fi
ls -lh "target/release/peerdesk$ext" "target/release/peerdesk-server$ext"
