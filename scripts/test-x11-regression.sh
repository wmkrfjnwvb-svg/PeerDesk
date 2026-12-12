#!/usr/bin/env bash
# 仅在隔离桌面操作剪贴板和键鼠。先编译再计时，空剪贴板死锁也必须使测试失败。
set -euo pipefail
cd "$(dirname "$0")/.."
test_args=(--locked -p peerdesk-platform --test x11_regression --test virtual_paste)
cargo test "${test_args[@]}" --no-run
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
timeout 35 xvfb-run -a -s '-noreset -nolisten tcp -screen 0 1440x900x24' \
    env -u WAYLAND_DISPLAY TMPDIR="$scratch" XDG_SESSION_TYPE=x11 PEERDESK_TEST_XVFB=1 \
    cargo test "${test_args[@]}" -- --ignored --test-threads 1
