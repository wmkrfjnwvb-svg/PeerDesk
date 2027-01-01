import SwiftUI
import UIKit

struct RemoteScreen: View {
    @ObservedObject var session: Session
    let video: PDVideo
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.scenePhase) private var scene
    @State private var pictureSize: CGSize = .zero
    @State private var zoomRange: DesktopGeometry.ZoomRange = .minimum
    @State private var zoomRequest: DesktopZoomRequest?
    @State private var collapsed = false
    @State private var tucked = false
    @State private var information = false
    @State private var verticalOverride: Bool?
    @State private var anchor: CGPoint?
    @GestureState private var moving = false
    @State private var dragOrigin: CGPoint?
    @State private var destination: DeviceAction?
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @State private var disconnect: DisconnectPrompt?
    @State private var failedSwitch = false
    @State private var rotateFailed = false
    @Environment(\.accessibilityReduceMotion) private var systemReduceMotion
    @AppStorage("reduceMotion") private var reduceMotion = false

    private var canForwardInput: Bool {
        scene == .active && session.connected && !information && destination == nil && disconnect == nil && !failedSwitch && !rotateFailed
    }

    var body: some View {
        VStack(spacing: 0) {
            GeometryReader { proxy in
                let strip = AssistantLayout(canvas: proxy.size, preferredVertical: verticalOverride,
                                            collapsed: collapsed, largeType: typeSize >= .xxLarge)
                let frame = strip.frame(anchor: anchor)
                let visible = session.connected && !session.controls.typing
                DesktopCanvas(session: session, video: video, overlay: visible ? frame : .zero,
                              inputEnabled: canForwardInput, zoomRequest: zoomRequest) { picture, range in
                    pictureSize = picture
                    zoomRange = range
                }
                    .frame(width: proxy.size.width, height: proxy.size.height)
                    .overlay {
                        if visible {
                            assistant(strip, frame: frame)
                                .accessibilityHidden(information)
                            if information {
                                let panel = strip.detailFrame(anchor: anchor)
                                Color.black.opacity(0.06).contentShape(Rectangle())
                                    .onTapGesture { information = false }.accessibilityHidden(true)
                                ConnectionDetails(session: session, close: { information = false },
                                                  collapse: { information = false; collapsed = true })
                                    .frame(width: panel.width, height: panel.height)
                                    .overlay(alignment: .topLeading) {
                                        if !panel.intersects(frame) && !strip.vertical {
                                            Rectangle().fill(Color.peerSurface).frame(width: 10, height: 10)
                                                .rotationEffect(.degrees(45))
                                                .offset(x: strip.meterX(in: frame) - panel.minX - 5,
                                                        y: panel.minY > frame.maxY ? -5 : panel.height - 5)
                                                .allowsHitTesting(false)
                                        }
                                    }
                                    .position(x: panel.midX, y: panel.midY)
                            }
                        }
                    }
                    .coordinateSpace(name: "remoteCanvas")
            }
            // One keyboard row. Avoid a second floating strip over the image.
            if session.controls.typing { shortcuts }
        }
        .accessibilityHidden(!session.connected)
        .allowsHitTesting(session.connected)
        .overlay { if !session.connected { connectionProgress } }
        .task(id: collapsed && !moving && !voiceOver) {
            guard collapsed && !moving && !voiceOver else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { tucked = true }
        }
        .onChange(of: voiceOver) { _, enabled in if enabled { tucked = false } }
        .onChange(of: session.controls.inputID) { _, _ in
            destination = nil
            disconnect = nil
        }
        .onChange(of: session.connected) { _, connected in
            if connected {
                reveal()
            } else {
                information = false
                destination = nil
                disconnect = nil
                failedSwitch = false
            }
        }
        .onChange(of: session.notice) { _, text in
            if session.connected && !text.isEmpty && !information { reveal() }
        }
        .onChange(of: session.controls.access) { _, _ in
            reveal()
            if session.connected && session.controls.access == .restricted { information = true }
        }
        .onChange(of: moving) { _, active in if !active { dragOrigin = nil } }
        .alert("Couldn’t rotate the display", isPresented: $rotateFailed) {
            Button("OK") {}
        }
        .alert("Switch tools and end this session?", isPresented: Binding(
            get: { destination != nil }, set: { if !$0 { destination = nil } }
        ), presenting: destination) { action in
            Button(action.title) { session.switchTool(to: action) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in Text(verbatim: session.name) }
        .background(Color(red: 0.067, green: 0.075, blue: 0.094).ignoresSafeArea())
        .foregroundStyle(Color.peerInk)
        .statusBarHidden()
        .alert("Couldn’t change session settings", isPresented: $failedSwitch) {
            Button("OK") {}
        }
        .alert("Disconnect from remote desktop?", isPresented: Binding(
            get: { disconnect != nil }, set: { if !$0 { disconnect = nil } }
        ), presenting: disconnect) { request in
            Button("Cancel", role: .cancel) {}
            Button("Disconnect", role: .destructive) {
                if request.isCurrent(in: session.controls) { session.stop() }
            }
        } message: { request in
            if let device = request.device {
                Text("To view \(device) again, you’ll need to reconnect.")
            } else {
                Text("You’ll need to reconnect to see the remote screen again.")
            }
        }
    }

    private var connectionProgress: some View {
        ZStack {
            Color.peerBackground.ignoresSafeArea()
            GeometryReader { geometry in
                ScrollView {
                    VStack(spacing: 18) {
                        if heightClass != .compact && !typeSize.isAccessibilitySize {
                            DevicePair()
                        }
                        Text(verbatim: session.name)
                            .font(.title2.monospacedDigit()).lineLimit(1).truncationMode(.middle)
                        HStack(spacing: 10) {
                            ProgressView().tint(.peerPrimary).controlSize(.small)
                            Text(verbatim: session.metrics).font(.callout)
                        }
                        .foregroundStyle(.secondary)
                        if !session.notice.isEmpty {
                            Text(verbatim: session.notice).font(.footnote).lineLimit(2)
                        }
                        Button("Cancel") { session.stop() }
                            .buttonStyle(PeerActionStyle(subtle: true))
                    }
                    .padding(20)
                    .frame(minHeight: geometry.size.height)
                }
                .scrollBounceBehavior(.basedOnSize)
            }
        }
    }

    private func reveal() {
        collapsed = false
        tucked = false
        information = false
    }

    // Use the same safe-area frame to render and to exclude touches from
    // the remote canvas. Only the grip moves the expanded toolbar.
    private func assistant(_ strip: AssistantLayout, frame: CGRect) -> some View {
        let axis = strip.vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
        return Group {
            if collapsed {
                handle(strip, frame: frame)
            } else {
                axis {
                    VStack(spacing: 2) {
                        ForEach(0..<3, id: \.self) { _ in
                            HStack(spacing: 2) {
                                Circle().frame(width: 3, height: 3)
                                Circle().frame(width: 3, height: 3)
                            }
                        }
                    }
                    .foregroundStyle(Color.peerMuted)
                    .toolTarget()
                    .gesture(drag(in: strip.canvas, from: frame))
                    .onTapGesture(count: 2) { resetPosition() }
                    .accessibilityHidden(true)
                    Button { information = true } label: {
                        LinkMeter(bars: session.sample?.bars ?? 0).toolTarget()
                            .background(information ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 8))
                    }
                    .accessibilityLabel("Connection details")
                    .accessibilityIdentifier("assistant.signal")
                    .accessibilityValue(Text(verbatim: session.metrics))
                    ControlStrip(vertical: strip.vertical, belt: true) {
                        ForEach(strip.controls, id: \.self) { item in
                            assistantControl(item, strip: strip)
                        }
                    }
                    Button {
                        collapsed = true
                        information = false
                    } label: {
                        symbol("chevron.up")
                    }
                    .accessibilityLabel("Hide toolbar")
                    .accessibilityIdentifier("assistant.hide")
                }
                .padding(.horizontal, strip.vertical ? 4 : 5)
                .padding(.vertical, strip.vertical ? 5 : 4)
                .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Color.peerEdge).allowsHitTesting(false))
                .shadow(color: .black.opacity(0.18), radius: 10, y: 3)
            }
        }
        .frame(width: frame.width, height: frame.height)
        .buttonStyle(.plain)
        .foregroundStyle(Color.peerInk)
        .tint(Color.peerPrimary)
        .position(x: frame.midX, y: frame.midY)
    }

    private func askToDisconnect() {
        disconnect = DisconnectPrompt(controls: session.controls, name: session.name)
    }

    private func resetPosition() {
        anchor = nil
        verticalOverride = nil
    }

    private func handle(_ strip: AssistantLayout, frame: CGRect) -> some View {
        let edge = strip.edge(anchor: anchor)
        let rotation: Double = edge == .left ? -90 : edge == .right ? 90 : edge == .bottom ? 180 : 0
        let alignment: Alignment = edge == .left ? .leading : edge == .right ? .trailing : edge == .bottom ? .bottom : .top
        return Canvas { context, _ in
            var stroke = Path()
            stroke.move(to: CGPoint(x: 16, y: 7))
            stroke.addLine(to: CGPoint(x: 30, y: 7))
            stroke.addQuadCurve(to: CGPoint(x: 36, y: 10), control: CGPoint(x: 32, y: 7))
            stroke.addQuadCurve(to: CGPoint(x: 42, y: 7), control: CGPoint(x: 40, y: 7))
            stroke.addLine(to: CGPoint(x: 56, y: 7))
            context.stroke(stroke, with: .color(Color(red: 0.17, green: 0.22, blue: 0.29).opacity(0.65)), style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
        .frame(width: 76, height: 17)
        .background(Color.white.opacity(0.52),
                    in: UnevenRoundedRectangle(bottomLeadingRadius: 10, bottomTrailingRadius: 10))
        .overlay {
            UnevenRoundedRectangle(bottomLeadingRadius: 10, bottomTrailingRadius: 10)
                .strokeBorder(Color.black.opacity(0.18), lineWidth: 1)
        }
        .opacity(tucked ? 0.88 : 1)
        .animation((reduceMotion || systemReduceMotion) ? nil : .easeOut(duration: 0.16), value: tucked)
        .rotationEffect(.degrees(rotation))
        .frame(width: edge.side ? 17 : 76, height: edge.side ? 76 : 17)
        .overlay {
            // 收起后仍要看得出当前只能观看。
            if let symbol = session.controls.access.symbol {
                Image(systemName: symbol).font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(Color(red: 0.17, green: 0.22, blue: 0.29))
                    .offset(x: edge.side ? 0 : -28, y: edge.side ? -28 : 0)
            }
        }
        .frame(width: frame.width, height: frame.height, alignment: alignment)
        .contentShape(Rectangle())
        // Once a drag wins it cannot also fire the reveal action.
        .gesture(drag(in: strip.canvas, from: frame).exclusively(before: TapGesture().onEnded { reveal() }))
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel("Show toolbar")
        .accessibilityValue(Text(session.controls.access.label))
        .accessibilityIdentifier("assistant.show")
        .accessibilityAction { reveal() }
        .accessibilityAction(named: Text("Move to opposite edge")) {
            anchor = strip.oppositeAnchor(from: frame)
            tucked = false
        }
        .accessibilityAction(named: Text("Reset toolbar position")) { resetPosition() }
    }

    private func drag(in area: CGSize, from frame: CGRect) -> some Gesture {
        DragGesture(minimumDistance: 5, coordinateSpace: .named("remoteCanvas"))
            .updating($moving) { _, state, _ in state = true }
            .onChanged { value in
                if dragOrigin == nil { dragOrigin = CGPoint(x: frame.midX, y: frame.midY) }
                guard let origin = dragOrigin else { return }
                tucked = false
                anchor = CGPoint(x: min(1, max(0, (origin.x + value.translation.width) / max(1, area.width))),
                                 y: min(1, max(0, (origin.y + value.translation.height) / max(1, area.height))))
            }
    }

    private func symbol(_ name: String, active: Bool = false) -> some View {
        Image(systemName: name)
            .toolGlyph()
            .frame(width: 44, height: 44)
            .background(active ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 8))
            .modifier(SelectionOutline(selected: active))
            .contentShape(Rectangle())
    }

    private func toolbarItem(_ name: String, _ title: LocalizedStringKey, _ strip: AssistantLayout) -> some View {
        VStack(spacing: 3) {
            Image(systemName: name).font(.system(size: 18, weight: .regular))
            if strip.labeled {
                Text(title).font(.caption2.weight(.medium)).lineLimit(1).minimumScaleFactor(0.77)
            }
        }
        .frame(width: strip.vertical ? 46 : strip.cell, height: strip.vertical ? strip.cell : 46)
        .contentShape(Rectangle())
    }

    private func rotateScreen() {
        guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
            .first(where: { $0.activationState == .foregroundActive && $0.windows.contains(where: \.isKeyWindow) })
        else { rotateFailed = true; return }
        let requested: UIInterfaceOrientationMask = scene.interfaceOrientation.isLandscape ? .portrait : .landscape
        scene.requestGeometryUpdate(.iOS(interfaceOrientations: requested)) { _ in
            Task { @MainActor in rotateFailed = true }
        }
    }

    @ViewBuilder
    private func assistantControl(_ item: AssistantLayout.Control, strip: AssistantLayout) -> some View {
        let access = session.controls.access
        switch item {
        case .access:
            if access == .control {
                Button { failedSwitch = !session.setViewOnly(true) } label: {
                    toolbarItem("hand.tap", "Touch", strip)
                        .foregroundStyle(Color.peerAction)
                }.accessibilityLabel("View only")
            } else if access == .viewOnly {
                Button { failedSwitch = !session.setViewOnly(false) } label: {
                    toolbarItem("eye.fill", "View only", strip).foregroundStyle(Color.peerAction)
                }.accessibilityLabel("Resume control")
            } else {
                Button { information = true } label: {
                    toolbarItem(access == .pending ? "hourglass" : "lock.fill", "View only", strip)
                        .foregroundStyle(Color.peerWarning)
                }.accessibilityLabel(access == .pending ? Text("Checking access…") : Text("View only · host"))
            }
        case .keyboard:
            if access == .control {
                let inputID = session.controls.inputID
                Button { session.setTyping(true, from: inputID) } label: {
                    toolbarItem("keyboard", "Keyboard", strip)
                }
                .accessibilityLabel("Keyboard")
                .accessibilityIdentifier("assistant.keyboard")
            }
        case .files: toolButton(.files, strip: strip)
        case .terminal: toolButton(.terminal, strip: strip)
        case .rotate:
            let landscape = strip.canvas.width > strip.canvas.height
            Button(action: rotateScreen) {
                toolbarItem("rectangle.portrait.rotate", landscape ? "Portrait" : "Landscape", strip)
            }
            .accessibilityLabel(landscape ? Text("Portrait") : Text("Landscape"))
            .accessibilityIdentifier("assistant.rotate")
        case .session: assistantMenu(strip)
        case .disconnect:
            Button(action: askToDisconnect) {
                toolbarItem("power", "Disconnect", strip).foregroundStyle(Color.peerDanger)
            }
            .accessibilityLabel("Disconnect")
            .accessibilityIdentifier("assistant.disconnect")
        }
    }

    private func toolButton(_ action: DeviceAction, strip: AssistantLayout? = nil) -> some View {
        Button { destination = action } label: {
            if let strip { toolbarItem(action.icon, action.title, strip) }
            else { symbol(action.icon) }
        }
        .accessibilityLabel(Text(action.title))
        .accessibilityIdentifier("assistant." + action.rawValue)
        .disabled(session.controls.access != .control)
    }

    private func assistantMenu(_ strip: AssistantLayout?) -> some View {
        Menu {
            if pictureSize != .zero { zoomControls }
            if let strip {
                if strip.canRotateBar {
                    Button { verticalOverride = !strip.vertical } label: {
                        Label("Rotate toolbar", systemImage: "arrow.triangle.2.circlepath")
                    }
                }
                Button { anchor = strip.oppositeAnchor(from: strip.frame(anchor: anchor)) } label: {
                    Label("Move to opposite edge", systemImage: strip.vertical ? "arrow.left.and.right" : "arrow.up.and.down")
                }
            }
            if anchor != nil || verticalOverride != nil {
                Button(action: resetPosition) {
                    Label("Reset toolbar position", systemImage: "arrow.counterclockwise")
                }
            }
            if strip?.controls.contains(.disconnect) != true {
                Divider()
                Button(role: .destructive, action: askToDisconnect) {
                    Label("Disconnect", systemImage: "power")
                }
                .accessibilityIdentifier("assistant.disconnect")
            }
        } label: {
            let glyph = session.notice.isEmpty ? "slider.horizontal.3" : "exclamationmark.circle"
            if let strip {
                toolbarItem(glyph, "Session", strip)
                    .foregroundStyle(session.notice.isEmpty ? Color.peerInk : Color.peerWarning)
            } else { symbol(glyph) }
        }
        .accessibilityLabel("More actions")
        .accessibilityValue(Text(verbatim: session.notice))
        .accessibilityIdentifier("assistant.more")
    }

    // Single-touch alternatives for pinch gestures also work in view-only
    // sessions. These adjust only the local canvas and send no remote keys.
    private var zoomControls: some View {
        ControlGroup {
            Button { zoomRequest = DesktopZoomRequest(change: .smaller) } label: {
                Label("Zoom out", systemImage: "minus.magnifyingglass")
            }.disabled(zoomRange == .minimum)
            Button { zoomRequest = DesktopZoomRequest(change: .fit) } label: {
                Label("Fit desktop to screen", systemImage: "arrow.down.right.and.arrow.up.left")
            }
            .disabled(zoomRange == .minimum)
            .accessibilityIdentifier("assistant.fit")
            Button { zoomRequest = DesktopZoomRequest(change: .larger) } label: {
                Label("Zoom in", systemImage: "plus.magnifyingglass")
            }.disabled(zoomRange == .maximum)
        }
    }

    private var shortcuts: some View {
        let inputID = session.controls.inputID
        return HStack(spacing: 4) {
            toolButton(.files)
            toolButton(.terminal)
            Divider().frame(height: 24)
            ControlStrip(spacing: 6) {
                ForEach(RemoteShortcut.allCases, id: \.self) { action in
                    Button { session.shortcut(action, from: inputID) } label: {
                        keyLabel(action.label(mac: session.mac))
                    }
                    .accessibilityLabel(action == .copy ? Text("Copy on remote computer") : Text("Paste on remote computer"))
                }
                ForEach(Array(["Esc", "Tab", "←", "↑", "↓", "→", "⌫"].enumerated()), id: \.offset) { index, title in
                    Button { session.press([0x29, 0x2B, 0x50, 0x52, 0x51, 0x4F, 0x2A][index], from: inputID) } label: {
                        keyLabel(title)
                    }.accessibilityLabel(shortcutName(title))
                }
                assistantMenu(nil)
            }.frame(height: 44)
            Button(action: rotateScreen) {
                Image(systemName: "rectangle.portrait.rotate").toolGlyph().toolTarget()
            }
            .accessibilityLabel("Rotate screen")
            .accessibilityIdentifier("assistant.rotate")
            Button { session.setTyping(false, from: inputID) } label: {
                Image(systemName: "keyboard.chevron.compact.down").toolGlyph().toolTarget()
            }
            .accessibilityLabel("Hide keyboard")
            .accessibilityIdentifier("assistant.dismissKeyboard")
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .background(Color.peerSurface)
    }

    private func keyLabel(_ title: String) -> some View {
        Text(verbatim: title).font(.subheadline.weight(.medium)).lineLimit(1)
            .padding(.horizontal, 10).frame(minWidth: 44, minHeight: 44)
            .foregroundStyle(Color.peerInk)
            .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 8))
    }
}

private extension RemoteAccess {
    var symbol: String? {
        switch self {
        case .control: return nil
        case .viewOnly: return "eye.fill"
        case .restricted: return "lock.fill"
        case .pending: return "hourglass"
        }
    }

    var label: LocalizedStringKey {
        switch self {
        case .control: return "Remote control"
        case .viewOnly: return "View only"
        case .restricted: return "View only · host"
        case .pending: return "Checking access…"
        }
    }
}

struct AccessLabel: View {
    let access: RemoteAccess

    var body: some View {
        switch access {
        case .control:
            Label("Remote control", systemImage: "desktopcomputer").foregroundStyle(Color.peerAction)
        case .viewOnly:
            Label("View only", systemImage: "eye.fill").foregroundStyle(Color.peerAction)
        case .restricted:
            Label("View only · host", systemImage: "lock.fill").foregroundStyle(Color.peerWarning)
        case .pending:
            Label("Checking access…", systemImage: "hourglass").foregroundStyle(.secondary)
        }
    }
}
