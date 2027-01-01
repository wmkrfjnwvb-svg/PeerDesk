#!/usr/bin/env bash
# Foundation-only smoke tests for hosts without the iOS SDK.
set -euo pipefail
cd "$(dirname "$0")"
swiftc -frontend -parse -target arm64-apple-ios17.0-simulator -D DEBUG PeerDesk/*.swift Tests/*.swift UITests/*.swift
swiftc -frontend -parse -target arm64-apple-ios17.0 PeerDesk/*.swift
if command -v plutil >/dev/null; then
    plutil -lint -- PeerDesk/PrivacyInfo.xcprivacy PeerDesk/*.lproj/*.strings
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/peerdesk-layout.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/Sources/PeerDesk" "$work/Tests/PeerDeskTests"
cp PeerDesk/{DeviceBook,MobileLayout,Model,PrivacyChoice,SessionControls,SMSRequest,StoreRelease,ToolModel}.swift "$work/Sources/PeerDesk/"
cp Tests/{DesktopTouch,MobileLayout,Model,SignInFlow,ToolModel,ViewOnly}Tests.swift "$work/Tests/PeerDeskTests/"
cat > "$work/Package.swift" <<'SWIFT'
// swift-tools-version:5.9
import PackageDescription

let package = Package(name: "PeerDesk", targets: [
    .target(name: "PeerDesk"),
    .testTarget(name: "PeerDeskTests", dependencies: ["PeerDesk"])
])
SWIFT
swift test --package-path "$work" -j 2
