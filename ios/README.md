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

The PeerDesk scheme includes the app, unit tests and UI tests. The application target invokes Cargo in DerivedData. Choose the signing team for a physical device. The initial identifier is `cn.peerdesk.remote`. No signing credentials, distribution profiles or store IDs are included.

## Validation

On Linux or macOS with a Swift toolchain, run `./check-layout.sh` from this directory. The script parses app sources for iOS 17 device and Debug simulator targets and runs the Foundation-only tests in a temporary Swift package. It covers toolbar and keyboard geometry, desktop touch boundaries, access-state changes, terminal input, file sorting, file names, remote paths, SMS and image challenges, and versioned privacy choices. When available, `plutil` checks the privacy manifest and both languages’ app and system permission strings. Native SwiftUI rendering and dynamic color contrast checks require the Apple SDK.

From `ios/`, generate the project and select an available iPhone simulator. The UI tests run in the Debug configuration.

```sh
xcodegen generate
xcrun simctl list devices available
xcodebuild test -project PeerDesk.xcodeproj -scheme PeerDesk -configuration Debug \
  -destination "platform=iOS Simulator,id=$IPHONE_SIMULATOR_UDID" \
  -parallel-testing-enabled NO -only-testing:PeerDeskTests -only-testing:PeerDeskUITests \
  CODE_SIGNING_ALLOWED=NO
```

The UI tests set `PEERDESK_OFFLINE_UI=1` in the simulator process. This fixture is compiled only for Debug simulators. It resets a dedicated preferences suite on each launch, keeps synthetic credentials in memory and blocks account restoration, external links, live peer connections and local file access from the tools. Tests exercise the actual app menus, device search, password selection, connection cancellation, terminal input, remote file browsing, download confirmation, account error state, server save and update status. The result bundle includes screenshots in English and Simplified Chinese, with landscape, large text and dark appearance cases.

The isolated suite starts with consent for existing workflow tests. Set `PEERDESK_PREVIEW_PRIVACY=1` to start undecided and exercise the privacy sheet, refusal and reconsideration. With `PEERDESK_PREVIEW_SMS=1`, the simulator draws a local verification image and stops at SMS entry. It sends no message and never signs in.

The optional fixtures `PEERDESK_PREVIEW_CONNECTED`, `PEERDESK_PREVIEW_RESTRICTED`, `PEERDESK_PREVIEW_APPROVAL`, `PEERDESK_PREVIEW_FAIL_ONCE`, `PEERDESK_PREVIEW_TRANSFERS`, `PEERDESK_PREVIEW_BUSY_TRANSFER` and `PEERDESK_PREVIEW_OPENING` are active only in offline mode on a Debug simulator. They exercise the assistant, host-enforced viewing restrictions, the approval-code form, a pending shell, failed commands, sample transfer history and cancelling an in-progress transfer without contacting a host or sending a code. The simulator tests also check that switching tools and rotating during entry preserve or explicitly discard the right draft.

The fixture does not test real authentication, media, StoreKit availability or file providers. Use a real Mac or Windows host to verify the first frame, screen rotation, in-session resolution changes, text entry, left and right clicks, zoom, reconnect and disconnect. Check a second session after backgrounding. A frame accepted by AVFoundation does not prove the display time or visual quality on a device. Run the Rust bridge checks separately from `check-layout.sh`.

## Privacy and permission checks

First launch keeps account restoration, remote sessions and update checks behind a versioned consent choice. Declining keeps the local notice available. Settings → General → Privacy and permissions lets someone withdraw consent without deleting their account or signing out.

On a physical device, check first launch, decline, relaunch and reconsideration. Confirm that an iOS local network prompt appears only when the system needs it for a connection. Test local devices and a self-hosted address with access granted and denied. Verify the purpose string in both English and Simplified Chinese. Try the Files picker with a provider-backed document, cancel once and check that upload still requires confirmation.

Before a store release, compare the archive privacy report and App Store Connect disclosures with the deployed services. `PrivacyInfo.xcprivacy` declares first-party account and device data, saved user content and service use. The required-reason declarations cover app preferences, elapsed time for input events and metadata for app files and documents explicitly selected by the user. The app does not request SMS, photo library or broad storage access.

## App Store updates

The release client checks for an update only while the connection page is active. StoreKit must verify a production AppTransaction that matches the installed bundle. The product ID comes from that transaction. The Apple lookup response must match both the ID and bundle identifier, and contain a newer numeric version. The button opens the matching App Store listing. Local debug builds, TestFlight and unsigned builds do not issue these prompts. The query uses the device region when available. Store availability and the installation itself are controlled by Apple.

## Device actions and credentials

The connection form, recent devices and saved-device menus can open remote control, a terminal or remote files. The password sheet identifies the destination and selected action. Closing a tool returns to the matching mode on the connection form. The terminal and file browser each authenticate through their own tool connection. Neither requests video or system-wide input access.

Tap anywhere in the terminal to edit at the host cursor. Return submits the line. Swipe down or drag the indicator to read up to 512 lines above the live screen. The down arrow returns to the latest output. Search includes these lines. Command history sends arrow keys to the remote shell while the draft is empty. The scrollback stays in memory for this session only. On short landscape screens the shortcut strip moves beside the terminal, with the keyboard button pinned at the bottom.

Each completed transfer has a **More actions** menu. Open the source folder of an upload or the saved folder of a download in Files, share the local document using the system share sheet, or remove just that record. Folder positioning depends on the document provider. The app keeps document URLs only in memory. Removing a record leaves both copies intact.

Terminal input is limited to 64 KiB of UTF-8 per send, including the submitted key. Oversized input stays editable. When the remote shell exits, the final screen remains readable on the open page with input disabled. Closing the page, locking the device or moving into the background clears it.

Remembering a password is opt-in. The client updates the Keychain only after the desktop or tool connection authenticates. Each item is scoped to the account, server and device code, uses device-only accessibility while unlocked and disables synchronization. Removing a recent entry and explicitly forgetting saved passwords are separate actions.

The **About** panel can check the current App Store version and open the official website. The same production transaction and product checks apply to manual and automatic lookups. A local or TestFlight build must use its original distribution channel.

## On-device verification

Run `./capture-ui.sh` on a Mac to export UI test attachments for both an iPhone and an iPad. Include a small phone and an iPad split view in manual checks. Repeat with the software keyboard enabled, a hardware keyboard and larger accessibility text.

- Rotate the home screen with a connection mode selected. Confirm that all three actions remain reachable and the side rail switches back to the bottom tabs on a portrait phone.
- Drag the expanded toolbar by its grip. Collapse it, drag the handle to all four edges and confirm a drag never reopens it. Tap the signal bars and check that the panel stays pinned to the meter when rotating. Try switching to relay and back to P2P. Observe the pending state until authentication on the new path. Verify the old session remains usable when switching fails. Reopen the keyboard and start typing. Verify that both tools and keyboard dismissal remain on-screen, and that a modal prompt prevents input reaching the remote desktop.
- Pinch to enlarge a desktop and pan to one corner. Toggle the keyboard and rotate twice. Check that the same content stays centered whenever it fits. Try the assistant’s **Zoom in** and **Zoom out** commands in both control and view-only sessions. Choose **Fit desktop to screen** and check that the complete display is visible and touch mapping is still accurate.
- Enter a terminal command and rotate without sending. Confirm output, private entry, Return and keyboard dismissal remain reachable. Check line wrapping with emoji and Chinese input. Return during candidate selection must not send a command. Cancel a disconnect and verify the draft. Repeat with an empty prompt to protect a running shell. Check that a failed send retains input.
- Open a long directory path, change the sort order in **Folder details**, reload the list, filter the folder by name, dismiss the filter, enter transfer history and return. Rotate between split and single panes with an upload staged. Verify file selection, cancellation and the active directory.

1. Switch between tabs, choose the same device from several entry points and reconnect. Verify that a password typed for one server cannot carry over to another server using the same code. A failed sign-in must leave the previously saved credential intact.
2. Open a terminal on an authorized host. Check UTF-8 input, Tab, arrows, Ctrl+C, private input, rotation and disconnect. Verify that a host with terminal access disabled rejects the request.
3. On the files screen, browse to a remote folder before uploading. Create a new folder, verify the refreshed list and check that duplicate names and path separators are rejected. Pick one regular file in the system document picker and confirm the target. Repeat with a same-name file and verify the actual saved name. Download a file and select its local destination with the system export picker. Test cancellation and insufficient storage. The app does not request broad storage access at launch.
4. Verify dark and light themes, larger text and small screens in both languages. iOS can initiate control of an authorized remote device. This target does not provide cross-application input injection into an iPhone or iPad.

## Phone and tablet UI captures

Run `ios/capture-ui.sh` from the repository root on macOS with Xcode 16 or newer. It runs the simulator XCTest suite on one iPhone and one iPad and exports both result bundles and attachments into a new temporary directory. To choose specific devices, set `IPHONE_SIMULATOR_UDID` and `IPAD_SIMULATOR_UDID` from `xcrun simctl list devices available`. An optional first argument sets a fresh output directory.

The rotation tests cover remote toolbar expansion and collapse, switching its direction, terminal draft retention, and the remote folder path. The remote toolbar fixture requires both `PEERDESK_OFFLINE_UI=1` and `PEERDESK_PREVIEW_CONNECTED=1` in a Debug simulator. It displays the native toolbar over a blank video surface. These captures validate layout and controls only. Verify actual video, reconnection, permissions and input forwarding with an authorized host.
