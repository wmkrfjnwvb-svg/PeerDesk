# PeerDesk iOS

The native iOS 17 client uses SwiftUI for the connection screen and UIKit for multitouch input. The existing Rust mobile session handles authentication, routing, reconnection, gesture recognition and H.264 transport. The Apple renderer receives length-prefixed H.264 access units. It never keeps a pointer into a Rust buffer.

## Local development

On macOS with Xcode 16 or newer, install XcodeGen and the repository Rust toolchain. In the repository root, add the Rust targets for the device and the simulators you use.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
cd ios
xcodegen generate
open PeerDesk.xcodeproj
```

The PeerDesk scheme contains the app and its XCTest target. The application target invokes Cargo in DerivedData. Choose the signing team for a physical device. The initial identifier is `cn.peerdesk.remote`. No signing credentials, distribution profiles or store IDs are included.

## Validation

Run the unit tests in the scheme. Use a real Mac or Windows host to verify the first frame, screen rotation, in-session resolution changes, text entry, left and right clicks, zoom, reconnect and disconnect. Check a second session after backgrounding. A frame accepted by AVFoundation does not prove the display time or visual quality on a device. The Linux checks cover the Rust bridge, Swift model and Swift syntax only.

## App Store updates

The release client checks for an update only while the connection page is active. StoreKit must verify a production AppTransaction that matches the installed bundle. The product ID comes from that transaction. The Apple lookup response must match both the ID and bundle identifier, and contain a newer numeric version. The button opens the matching App Store listing. Local debug builds, TestFlight and unsigned builds do not issue these prompts. The query uses the device region when available. Store availability and the installation itself are controlled by Apple.
