#!/bin/bash
# 编 Android 控制端 APK：设了 PEERDESK_KEYSTORE 时编 release（固定密钥签名，可覆盖安装），否则编 debug。先编 Rust 核心 .so，拷进 jniLibs，再跑 Gradle。
# 前提：已跑过 scripts/android-setup.sh（SDK、NDK、Rust 的 Android 目标）。失败时说明原因并以非零退出，不静默。
# 用法：scripts/android-build.sh [--skip-rust]   （--skip-rust：.so 已经编好，只跑 Gradle）
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
fail() { echo "错误：$*" >&2; exit 1; }

SKIP_RUST=0
[ "${1:-}" = "--skip-rust" ] && SKIP_RUST=1

# shellcheck source=android-env.sh
source "$ROOT/scripts/android-env.sh"
[ -d "$ANDROID_HOME/platforms" ] || fail "找不到 Android SDK（$ANDROID_HOME）。先跑 scripts/android-setup.sh。"
[ -d "$ANDROID_NDK_HOME" ] || fail "找不到 NDK（$ANDROID_NDK_HOME）。先跑 scripts/android-setup.sh。"

SO_SRC="$ROOT/target-android/aarch64-linux-android/release/libpeerdesk_mobile.so"
if [ "$SKIP_RUST" = 0 ]; then
  echo "== 编 Rust 核心 =="
  # 提交号写进上传的诊断日志，和被控端的对得上版本
  PEERDESK_COMMIT="${PEERDESK_COMMIT:-$(git rev-parse --short=7 HEAD 2>/dev/null || echo dev)}" \
  CARGO_INCREMENTAL=0 CARGO_TARGET_DIR="$ROOT/target-android" \
    cargo build -p peerdesk-mobile --target aarch64-linux-android --release \
    || fail "Rust 核心编译失败（见上面的 cargo 输出）。"
fi
[ -f "$SO_SRC" ] || fail "没有找到 $SO_SRC。去掉 --skip-rust 重新编。"

JNI_DIR="$ROOT/android/app/src/main/jniLibs/arm64-v8a"
mkdir -p "$JNI_DIR"
cp "$SO_SRC" "$JNI_DIR/libpeerdesk_mobile.so"
# Android 被控端的软件 H.264 编码器包含 C++。Android 系统不提供 NDK 的 libc++_shared。
# 按已链接的产物决定是否随包带上运行时，不能只验证 Rust 编译通过。
LLVM="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64"
NEEDED="$("$LLVM/bin/llvm-readelf" -d "$SO_SRC")"
if grep -Fq '[libc++_shared.so]' <<< "$NEEDED"; then
  cp "$LLVM/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so" "$JNI_DIR/libc++_shared.so"
fi
echo "已拷贝 .so（$(du -h "$JNI_DIR/libpeerdesk_mobile.so" | cut -f1)）到 $JNI_DIR"

# local.properties 不进仓库，sdk.dir 每次由这里写
printf 'sdk.dir=%s\n' "$ANDROID_HOME" > "$ROOT/android/local.properties"

if [ -n "${PEERDESK_KEYSTORE:-}" ]; then
  [ -f "$PEERDESK_KEYSTORE" ] || fail "PEERDESK_KEYSTORE 指向的文件不存在：$PEERDESK_KEYSTORE。"
  [ -n "${PEERDESK_KEYSTORE_PASSWORD:-}" ] || fail "设了 PEERDESK_KEYSTORE 但没有 PEERDESK_KEYSTORE_PASSWORD。"
  TASK=assembleRelease
  APK="$ROOT/android/app/build/outputs/apk/release/app-release.apk"
  echo "== Gradle assembleRelease（release，固定密钥签名）=="
else
  TASK=assembleDebug
  APK="$ROOT/android/app/build/outputs/apk/debug/app-debug.apk"
  echo "== Gradle assembleDebug（debug，每台机器的调试密钥，不能覆盖安装别处编的包）=="
fi
(cd "$ROOT/android" && ./gradlew --no-daemon "$TASK") \
  || fail "Gradle 构建失败（见上面的输出）。首次构建要联网下载依赖；离线时会失败。"

[ -f "$APK" ] || fail "Gradle 说成功了，但没有找到 $APK。"
if grep -Fq '[libc++_shared.so]' <<< "$NEEDED"; then
  unzip -tqq "$APK" 'lib/arm64-v8a/libc++_shared.so' || fail "APK 缺少 Android C++ 运行时。"
fi
echo "APK：$APK（$(du -h "$APK" | cut -f1)）"
