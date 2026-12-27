import SwiftUI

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
    @State private var confirm = false
    @State private var failedSwitch = false

    private var canForwardInput: Bool {
        scene == .active && session.connected && !information && destination == nil && !confirm && !failedSwitch
    }

    var body: some View {
        VStack(spacing: 0) {
            GeometryReader { proxy in
                let strip = AssistantLayout(canvas: proxy.size, video: pictureSize,
                                            preferredVertical: verticalOverride, collapsed: collapsed)
                let frame = strip.frame(anchor: anchor)
                let visible = session.connected && !session.controls.typing
                DesktopCanvas(session: session, video: video, overlay: visible ? frame : .zero,
                              inputEnabled: canForwardInput, zoomRequest: zoomRequest) { picture, range in
                    pictureSize = picture
                    zoomRange = range
                }
                    .frame(width: proxy.size.width, height: proxy.size.height)
                    .overlay {
                        if visible { assistant(strip, frame: frame) }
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
            confirm = false
        }
        .onChange(of: session.connected) { _, connected in
            if connected {
                reveal()
            } else {
                information = false
                destination = nil
                confirm = false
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
        .sheet(isPresented: $information) { connectionDetails }
        .alert("Switch tools and end this session?", isPresented: Binding(
            get: { destination != nil }, set: { if !$0 { destination = nil } }
        ), presenting: destination) { action in
            Button(action.title) { session.switchTool(to: action) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in Text(verbatim: session.name) }
        .background(Color.black.ignoresSafeArea())
        .foregroundStyle(Color.primary)
        .statusBarHidden()
        .alert("Couldn’t change session settings", isPresented: $failedSwitch) {
            Button("OK") {}
        }
        .alert("Disconnect?", isPresented: $confirm) {
            Button("Disconnect", role: .destructive) { session.stop() }
            Button("Cancel", role: .cancel) {}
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

    // Draw the strip and exclude it from UIKit gesture forwarding with the
    // same rect, even on the very first layout pass after a rotation.
    private func assistant(_ strip: AssistantLayout, frame: CGRect) -> some View {
        let left = frame.midX < strip.canvas.width / 2
        let axis = strip.vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
        return Group {
            if collapsed {
                Button { if !moving && dragOrigin == nil { reveal() } } label: {
                    Image(systemName: session.controls.access != .control ? "eye.fill" :
                            (left ? "chevron.right" : "chevron.left"))
                        .toolGlyph(.semibold)
                        .frame(width: tucked ? 26 : 40, height: min(frame.height, tucked ? 54 : 64))
                        .background(Color.peerSurface.opacity(tucked ? 0.86 : 1),
                                    in: RoundedRectangle(cornerRadius: 8))
                        .frame(width: frame.width, height: frame.height, alignment: left ? .leading : .trailing)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Show toolbar")
                .accessibilityIdentifier("assistant.show")
                .accessibilityAction(named: Text("Move to opposite edge")) {
                    anchor = strip.oppositeAnchor(from: frame)
                    tucked = false
                }
                .simultaneousGesture(drag(in: strip.canvas, from: frame))
            } else {
                axis {
                    ForEach(strip.controls, id: \.self) { item in
                        assistantControl(item, strip: strip, frame: frame)
                    }
                }
                .padding(3)
                .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.peerMuted.opacity(0.38)).allowsHitTesting(false))
            }
        }
        .frame(width: frame.width, height: frame.height)
        .buttonStyle(.plain)
        .foregroundStyle(Color.primary)
        .tint(Color.peerPrimary)
        .position(x: frame.midX, y: frame.midY)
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
            .background(active ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 6))
            .modifier(SelectionOutline(selected: active))
            .contentShape(Rectangle())
    }

    @ViewBuilder
    private func assistantControl(_ item: AssistantLayout.Control, strip: AssistantLayout, frame: CGRect) -> some View {
        let access = session.controls.access
        switch item {
        case .drag:
            symbol("circle.grid.2x2.fill")
                .foregroundStyle(Color.peerMuted)
                .gesture(drag(in: strip.canvas, from: frame))
                .accessibilityHidden(true)
        case .access:
            if access == .control {
                Button { failedSwitch = !session.setViewOnly(true) } label: { symbol("eye") }
                    .accessibilityLabel("View only")
            } else {
                Button { information = true } label: { symbol("info.circle") }
                    .accessibilityLabel("Connection details")
            }
        case .keyboard:
            if access == .control {
                let inputID = session.controls.inputID
                Button { session.setTyping(!session.controls.typing, from: inputID) } label: {
                    symbol("keyboard", active: session.controls.typing)
                }
                .accessibilityLabel("Keyboard")
                .accessibilityIdentifier("assistant.keyboard")
                .accessibilityAddTraits(session.controls.typing ? .isSelected : [])
            } else if access == .viewOnly {
                Button { failedSwitch = !session.setViewOnly(false) } label: {
                    symbol("eye.fill", active: true).foregroundStyle(Color.peerPrimary)
                }.accessibilityLabel("Resume control")
            } else {
                Button { information = true } label: {
                    symbol(access == .pending ? "hourglass" : "lock.fill").foregroundStyle(Color.peerWarning)
                }.accessibilityLabel(access == .pending ? Text("Checking access…") : Text("View only · host"))
            }
        case .files: toolButton(.files)
        case .terminal: toolButton(.terminal)
        case .rotate:
            Button { verticalOverride = !strip.vertical } label: { symbol("arrow.triangle.2.circlepath") }
                .accessibilityLabel("Rotate toolbar")
                .accessibilityIdentifier("assistant.rotate")
        case .more: assistantMenu(strip)
        case .collapse:
            Button { collapsed = true; information = false } label: {
                symbol(strip.vertical ? (frame.midX < strip.canvas.width / 2 ? "chevron.left" : "chevron.right")
                                      : "chevron.down")
            }
            .accessibilityLabel("Hide toolbar")
            .accessibilityIdentifier("assistant.hide")
        case .disconnect:
            Button { confirm = true } label: { symbol("power").foregroundStyle(Color.peerDanger) }
                .accessibilityLabel("Disconnect")
        }
    }

    private func toolButton(_ action: DeviceAction) -> some View {
        Button { destination = action } label: { symbol(action.icon) }
            .accessibilityLabel(Text(action.title))
            .accessibilityIdentifier("assistant." + action.rawValue)
            .disabled(session.controls.access != .control)
    }

    private func assistantMenu(_ strip: AssistantLayout?) -> some View {
        Menu {
            Button { information = true } label: {
                Label("Connection details", systemImage: session.notice.isEmpty ? "info.circle" : "exclamationmark.circle")
            }
            if pictureSize != .zero { zoomControls }
            if strip?.controls.contains(.access) != true && session.controls.access == .control {
                Button { failedSwitch = !session.setViewOnly(true) } label: {
                    Label("View only", systemImage: "eye")
                }
            }
            if let strip, !strip.controls.contains(.rotate) && min(strip.canvas.width, strip.canvas.height) >= 270 {
                Button { verticalOverride = !strip.vertical } label: {
                    Label("Rotate toolbar", systemImage: "arrow.triangle.2.circlepath")
                }
            }
            if let strip {
                Button { anchor = strip.oppositeAnchor(from: strip.frame(anchor: anchor)) } label: {
                    Label("Move to opposite edge", systemImage: strip.vertical ? "arrow.left.and.right" : "arrow.up.and.down")
                }
            }
            if anchor != nil || verticalOverride != nil {
                Button { anchor = nil; verticalOverride = nil } label: {
                    Label("Reset toolbar position", systemImage: "arrow.counterclockwise")
                }
            }
            if strip?.controls.contains(.disconnect) != true {
                Divider()
                Button(role: .destructive) { confirm = true } label: {
                    Label("Disconnect", systemImage: "power")
                }
            }
        } label: {
            symbol(session.notice.isEmpty ? "ellipsis.circle" : "exclamationmark.circle")
                .foregroundStyle(session.notice.isEmpty ? Color.primary : Color.peerWarning)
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

    private var connectionDetails: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    let code = RecentDevice(form: session.form, name: nil, os: nil).formattedCode
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: session.name).font(.headline).textSelection(.enabled)
                        if session.name != code {
                            Text(verbatim: code).font(.subheadline.monospacedDigit())
                                .foregroundStyle(Color.peerMuted).textSelection(.enabled)
                        }
                    }
                    connectionStatus
                    if !session.notice.isEmpty {
                        Label(session.notice, systemImage: "exclamationmark.triangle")
                            .font(.callout).foregroundStyle(Color.peerWarning)
                    }
                    Divider()
                    Label("Touch gestures", systemImage: "hand.tap").font(.headline)
                    TouchGuide()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(20)
            }
            .navigationTitle("Connection details")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { information = false }
                }
            }
        }
        .modifier(PrivacyCover())
        .presentationDetents([.medium, .large])
    }

    private var connectionStatus: some View {
        let route = HStack {
            Circle().fill(Color.peerSuccess).frame(width: 7, height: 7)
            Text(verbatim: session.metrics).font(.caption.monospacedDigit())
        }
        let status = AccessLabel(access: session.controls.access).font(.caption.bold())
        return ViewThatFits(in: .horizontal) {
            HStack {
                route.fixedSize()
                Spacer(minLength: 4)
                status.fixedSize()
            }
            VStack(alignment: .leading, spacing: 3) {
                status
                route
            }
        }
    }

    private var shortcuts: some View {
        let inputID = session.controls.inputID
        return HStack(spacing: 4) {
            toolButton(.files)
            toolButton(.terminal)
            Divider().frame(height: 24)
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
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
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            assistantMenu(nil)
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
            .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 6))
    }
}

private struct AccessLabel: View {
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
