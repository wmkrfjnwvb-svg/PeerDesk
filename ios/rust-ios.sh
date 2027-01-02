#!/usr/bin/env bash
# Called only from the iOS application target. Use DerivedData so the desktop codec cache stays separate.
set -euo pipefail
cd "${SRCROOT:?}/.."
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
export CARGO_TARGET_DIR="${PROJECT_TEMP_DIR:?}/mobile"
# Shown in uploaded diagnostics so both ends can be matched to a build.
export PEERDESK_COMMIT="${PEERDESK_COMMIT:-$(git rev-parse --short=7 HEAD 2>/dev/null || echo dev)}"
profile=debug
opts=(--locked)
if [[ "$CONFIGURATION" == Release ]]; then
    profile=release
    opts+=(--release)
fi
libraries=()
for arch in ${ARCHS:?}; do
    case "$PLATFORM_NAME/$arch" in
        iphoneos/arm64) target=aarch64-apple-ios ;;
        iphonesimulator/arm64) target=aarch64-apple-ios-sim ;;
        iphonesimulator/x86_64) target=x86_64-apple-ios ;;
        *) echo "Unsupported iOS architecture $PLATFORM_NAME/$arch" >&2; exit 1 ;;
    esac
    cargo rustc -p peerdesk-mobile --lib --crate-type staticlib --target "$target" "${opts[@]}"
    libraries+=("$CARGO_TARGET_DIR/$target/$profile/libpeerdesk_mobile.a")
done
xcrun lipo -create "${libraries[@]}" -output "${BUILT_PRODUCTS_DIR:?}/libpeerdesk_mobile.a"
