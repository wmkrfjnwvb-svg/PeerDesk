import SwiftUI

struct RemoteScreen: View {
    @ObservedObject var session: Session
    let video: PDVideo
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .caption) private var detailsHeight: CGFloat = 112
    @State private var toolbarBounds = CGRect.zero
    @State private var collapsed = false
    @State private var information = false
    @State private var verticalOverride: Bool?
    @State private var anchor: CGPoint?
    @State private var dragOrigin: CGPoint?
    @State private var destination: DeviceAction?
    @State private var disconnect: DisconnectPrompt?
    @State private var failedSwitch = false

    var body: some View {
        VStack(spacing: 0) {
            DesktopCanvas(session: session, video: video, overlay: toolbarBounds)
                .overlay {
                    if session.connected {
                        GeometryReader { proxy in
                            assistant(in: proxy.size)
                        }
                    }
                }
            if session.controls.typing { shortcuts }
        }
        .accessibilityHidden(!session.connected)
        .allowsHitTesting(session.connected)
        .overlay { if !session.connected { connectionProgress } }
        .onChange(of: session.connected) { _, connected in
            if connected { reveal() }
        }
        .onChange(of: session.controls.inputID) { _, _ in disconnect = nil }
        .onChange(of: session.notice) { _, text in
            if !text.isEmpty { reveal(); information = true }
        }
        .onChange(of: session.controls.access) { _, _ in
            reveal()
            if session.controls.access == .restricted || !session.notice.isEmpty { information = true }
        }
        .confirmationDialog("Switch tools and end this session?", isPresented: Binding(
            get: { destination != nil }, set: { if !$0 { destination = nil } }
        ), titleVisibility: .visible, presenting: destination) { action in
            Button(action.title) { session.switchTool(to: action) }
            Button("Cancel", role: .cancel) {}
        }
        .coordinateSpace(name: "remoteCanvas")
        .preferredColorScheme(.dark)
        .background(Color.black.ignoresSafeArea())
        .foregroundStyle(.white)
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
            Color(red: 0.063, green: 0.11, blue: 0.19).ignoresSafeArea()
            GeometryReader { geometry in
                ScrollView {
                    VStack(spacing: 18) {
                        if heightClass != .compact && !typeSize.isAccessibilitySize {
                            DevicePair()
                        }
                        Text(verbatim: session.name)
                            .font(.title2.monospacedDigit()).lineLimit(1).truncationMode(.middle)
                        HStack(spacing: 10) {
                            ProgressView().tint(.cyan).controlSize(.small)
                            Text(verbatim: session.metrics).font(.callout)
                        }
                        .foregroundStyle(.secondary)
                        if !session.notice.isEmpty {
                            Text(verbatim: session.notice).font(.footnote).lineLimit(2)
                        }
                        Button("Cancel") { session.stop() }
                            .buttonStyle(.bordered).controlSize(.large).tint(.white)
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
        information = false
    }

    // Positions are normalized in canvas coordinates. Switching the strip layout
    // or hiding it must never change video size or the remote input transform.
    private func assistant(in area: CGSize) -> some View {
        let vertical = !information && (verticalOverride ?? (area.width > area.height)) && area.height >= 198
        let layout = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
        let stripWidth = min(264, max(44, area.width - 142))
        let center = AssistantPlacement.center(canvas: area, video: video.pictureSize,
                                               toolbar: toolbarBounds.size, vertical: vertical,
                                               collapsed: collapsed, anchor: anchor)
        let left = center.x < area.width / 2
        return Group {
            if collapsed {
                Button(action: reveal) {
                    VStack(spacing: 3) {
                        if let symbol = session.controls.access.symbol {
                            Image(systemName: symbol).font(.caption)
                        }
                        Image(systemName: left ? "chevron.right" : "chevron.left").font(.headline)
                    }
                    .dynamicTypeSize(...DynamicTypeSize.xLarge)
                    .frame(width: 32, height: 56)
                    .background(Color.white.opacity(0.94), in: Capsule())
                    .frame(width: 44, height: 76, alignment: left ? .leading : .trailing)
                    .contentShape(Rectangle())
                }
                .accessibilityLabel("Show toolbar")
                .accessibilityValue(Text(session.controls.access.label))
                .accessibilityIdentifier("assistant.show")
                .simultaneousGesture(drag(in: area))
            } else {
                layout {
                    Image(systemName: "circle.grid.2x2.fill")
                        .foregroundStyle(.secondary)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                        .gesture(drag(in: area))
                        .accessibilityHidden(true)
                    if information {
                        details.frame(width: stripWidth, height: min(detailsHeight, 180, max(44, area.height - 12)))
                    } else {
                        ScrollView(vertical ? .vertical : .horizontal) {
                            layout { toolbar(vertical: vertical) }
                        }
                        .scrollBounceBehavior(.basedOnSize)
                        .frame(width: vertical ? 44 : stripWidth,
                               height: vertical ? min(264, max(44, area.height - 142)) : 44)
                    }
                    Button { collapsed = true; information = false } label: {
                        Image(systemName: "chevron.down")
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Hide toolbar")
                    .accessibilityIdentifier("assistant.hide")
                    Button { disconnect = DisconnectPrompt(controls: session.controls, name: session.name) } label: {
                        Image(systemName: "power").foregroundStyle(Color(red: 0.72, green: 0.16, blue: 0.2))
                            .frame(width: 44, height: 44)
                    }
                    .accessibilityLabel("Disconnect")
                    .accessibilityIdentifier("assistant.disconnect")
                }
                .padding(3)
                .background(.white, in: RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Color.black.opacity(0.09)))
            }
        }
        .buttonStyle(.plain)
        .foregroundStyle(Color(red: 0.11, green: 0.19, blue: 0.30))
        .shadow(color: .black.opacity(0.14), radius: 6, y: 2)
        .onGeometryChange(for: CGRect.self) { proxy in
            proxy.frame(in: .named("remoteCanvas"))
        } action: { toolbarBounds = $0 }
        .position(center)
    }

    private func drag(in area: CGSize) -> some Gesture {
        DragGesture(minimumDistance: 5, coordinateSpace: .named("remoteCanvas"))
            .onChanged { value in
                if dragOrigin == nil {
                    dragOrigin = CGPoint(x: toolbarBounds.midX, y: toolbarBounds.midY)
                }
                guard let origin = dragOrigin else { return }
                anchor = CGPoint(x: min(1, max(0, (origin.x + value.translation.width) / max(1, area.width))),
                                 y: min(1, max(0, (origin.y + value.translation.height) / max(1, area.height))))
            }
            .onEnded { _ in dragOrigin = nil }
    }

    private var details: some View {
        HStack(spacing: 0) {
            Button { information = false } label: {
                Image(systemName: "arrow.uturn.backward").frame(width: 44, height: 44)
            }.accessibilityLabel("Back").accessibilityIdentifier("assistant.back")
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: session.name).font(.caption.bold()).truncationMode(.middle).lineLimit(1)
                        .accessibilityIdentifier("assistant.peer")
                    connectionStatus
                    if !session.notice.isEmpty {
                        Text(verbatim: session.notice).font(.caption).foregroundStyle(.orange)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8).background(Color(red: 0.08, green: 0.13, blue: 0.19), in: RoundedRectangle(cornerRadius: 10))
                .foregroundStyle(.white)
            }
            .scrollBounceBehavior(.basedOnSize)
        }
    }

    @ViewBuilder private func toolbar(vertical: Bool) -> some View {
        let inputID = session.controls.inputID
        if session.controls.access == .control || session.controls.access == .viewOnly {
            let paused = session.controls.access == .viewOnly
            Button { failedSwitch = !session.setViewOnly(!paused) } label: {
                Image(systemName: paused ? "eye.fill" : "eye").frame(width: 44, height: 44)
                    .background(paused ? Color.blue.opacity(0.16) : Color.clear, in: RoundedRectangle(cornerRadius: 9))
            }.accessibilityLabel(paused ? Text("Resume control") : Text("View only"))
        } else if let symbol = session.controls.access.symbol {
            Image(systemName: symbol).frame(width: 44, height: 44)
                .accessibilityLabel(Text(session.controls.access.label))
        }
        if session.controls.access == .control {
            Button { session.setTyping(!session.controls.typing, from: inputID) } label: {
                Image(systemName: session.controls.typing ? "keyboard.chevron.compact.down" : "keyboard")
                    .frame(width: 44, height: 44)
                    .background(session.controls.typing ? Color.blue.opacity(0.16) : Color.clear,
                                in: RoundedRectangle(cornerRadius: 9))
            }
            .accessibilityLabel(session.controls.typing ? Text("Hide keyboard") : Text("Keyboard"))
            .accessibilityIdentifier("assistant.keyboard")
        }
        ForEach([DeviceAction.files, .terminal]) { action in
            Button { destination = action } label: {
                Image(systemName: action.icon).frame(width: 44, height: 44)
            }.accessibilityLabel(Text(action.title))
                .disabled(session.controls.access != .control)
        }
        Button { verticalOverride = !vertical } label: {
            Image(systemName: "arrow.triangle.2.circlepath").frame(width: 44, height: 44)
        }.accessibilityLabel("Rotate toolbar").accessibilityIdentifier("assistant.rotate")
        Button { information = true } label: {
            Image(systemName: "slider.horizontal.3").frame(width: 44, height: 44)
        }.accessibilityLabel("Connection details")
    }

    private var connectionStatus: some View {
        let route = HStack {
            Circle().fill(Color.mint).frame(width: 7, height: 7)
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
        return HStack(spacing: 6) {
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
            Button { session.setTyping(false, from: inputID) } label: {
                Image(systemName: "keyboard.chevron.compact.down").frame(width: 44, height: 44)
            }
            .accessibilityLabel("Hide keyboard")
            .accessibilityIdentifier("remote.hideKeyboard")
        }
        .padding(.horizontal, 8).padding(.vertical, 4)
        .background(Color(red: 0.07, green: 0.12, blue: 0.19))
    }

    private func keyLabel(_ title: String) -> some View {
        Text(verbatim: title).font(.subheadline.weight(.medium))
            .padding(.horizontal, 10).frame(minWidth: 44, minHeight: 44)
            .background(.white.opacity(0.11), in: RoundedRectangle(cornerRadius: 10))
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

private struct AccessLabel: View {
    let access: RemoteAccess

    var body: some View {
        switch access {
        case .control:
            EmptyView()
        case .viewOnly:
            Label(access.label, systemImage: "eye.fill").foregroundStyle(.cyan)
        case .restricted:
            Label(access.label, systemImage: "lock.fill").foregroundStyle(.orange)
        case .pending:
            Label(access.label, systemImage: "hourglass").foregroundStyle(.secondary)
        }
    }
}
