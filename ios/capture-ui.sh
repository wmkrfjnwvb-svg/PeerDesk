#!/usr/bin/env bash
# Run from a macOS host with Xcode 16+, XcodeGen and the iOS simulator Rust target.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
output="${1:-$(mktemp -d "${TMPDIR:-/tmp}/peerdesk-ui.XXXXXX")}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"
printf 'UI evidence: %s\n' "$output"

pick_simulator() {
    xcrun simctl list devices available -j | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
family = sys.argv[1]
for runtime, values in reversed(list(devices.items())):
    for device in values:
        if ".iOS-" in runtime and device["name"].startswith(family):
            print(device["udid"])
            sys.exit(0)
sys.exit("Missing " + family + " simulator")
' "$1"
}

phone="${IPHONE_SIMULATOR_UDID:-$(pick_simulator iPhone)}"
tablet="${IPAD_SIMULATOR_UDID:-$(pick_simulator iPad)}"
status=0
for family in iPhone iPad; do
    device="$phone"
    if [[ "$family" == iPad ]]; then device="$tablet"; fi
    result="$output/$family.xcresult"
    if [[ -e "$result" ]]; then
        printf 'Output already exists: %s\n' "$result" >&2
        exit 1
    fi
    printf 'Testing %s %s\n' "$family" "$device"
    IPHONE_SIMULATOR_UDID="$device" scripts/ui-e2e.sh ios \
        -resultBundlePath "$result" || status=1
    if [[ -d "$result" ]]; then
        xcrun xcresulttool export attachments --path "$result" \
            --output-path "$output/$family" || status=1
    fi
done
exit "$status"
