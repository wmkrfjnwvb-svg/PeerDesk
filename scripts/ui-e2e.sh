#!/usr/bin/env bash
# Exercise the real application controls with isolated profiles and synthetic peers.
# Use one target at a time. No device, account, desktop input, or external test server is required.
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-desktop}" in
  desktop)
    cargo test --locked -p peerdesk --lib -- \
      gui::app::appearance::tests:: \
      gui::app::permission_tests:: \
      gui::guide_art::tests:: \
      gui::terminal::colors::tests::schemes_are_readable_and_follow_the_ui \
      gui::app::device_flow:: \
      gui::app::device_tests:: \
      gui::app::recent_cards:: \
      gui::files_window::interaction_tests:: \
      gui::files_window::menu_tests:: \
      gui::terminal_window::ui_tests:: \
      gui::viewer::control_flow_tests:: \
      gui::viewer::toolbar_layout_tests::
    ;;
  android)
    cd android
    ./gradlew --no-daemon testDebugUnitTest --tests 'ai.peerdesk.app.*UiTest'
    ;;
  ios)
    cd ios
    xcodegen generate
    device="${IPHONE_SIMULATOR_UDID:-}"
    if [[ -z "$device" ]]; then
      device=$(xcrun simctl list devices available -j | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
print(next(d["udid"] for runtime, items in reversed(list(devices.items()))
           if ".iOS-" in runtime for d in items if d["name"].startswith("iPhone")))')
    fi
    xcodebuild test -project PeerDesk.xcodeproj -scheme PeerDesk -configuration Debug \
      -destination "platform=iOS Simulator,id=$device" \
      -only-testing:PeerDeskTests -only-testing:PeerDeskUITests \
      -parallel-testing-enabled NO CODE_SIGNING_ALLOWED=NO "${@:2}"
    ;;
  web)
    cd web
    npm ci --no-audit --no-fund
    npm run test:ui
    ;;
  *)
    echo "Usage: $0 {desktop|android|ios|web}" >&2
    exit 2
    ;;
esac
