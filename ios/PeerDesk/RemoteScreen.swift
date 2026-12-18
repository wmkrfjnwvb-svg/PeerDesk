import SwiftUI

struct RemoteScreen: View {
    @ObservedObject var session: Session
    let video: PDVideo
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var toolbarBounds = CGRect.zero
    @State private var collapsed = false
    @State private var confirm = false
    @State private var failedSwitch = false

    var body: some View {
        ZStack(alignment: .topTrailing) {
            VStack(spacing: 0) {
                if !collapsed { toolbar }
                DesktopCanvas(session: session, video: video, overlay: collapsed ? toolbarBounds : .zero)
                if session.controls.typing { shortcuts }
            }
            .accessibilityHidden(!session.connected)
            .allowsHitTesting(session.connected)
            if !session.connected {
                connectionProgress
            } else if collapsed {
                Button { collapsed = false } label: {
                    HStack(spacing: 0) {
                        if session.controls.access != .control {
                            AccessLabel(access: session.controls.access)
                                .font(.caption.bold()).padding(.leading, 12)
                        }
                        Image(systemName: "chevron.down").frame(width: 44, height: 44)
                            .accessibilityLabel("Show toolbar")
                    }
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(8)
                    .contentShape(Rectangle())
                }
                .onGeometryChange(for: CGRect.self) { proxy in
                    proxy.frame(in: .named("remoteCanvas"))
                } action: { toolbarBounds = $0 }
                .accessibilityElement(children: .combine)
            }
        }
        .coordinateSpace(name: "remoteCanvas")
        .preferredColorScheme(.dark)
        .background(Color.black.ignoresSafeArea())
        .foregroundStyle(.white)
        .statusBarHidden()
        .alert("Couldn’t change session settings", isPresented: $failedSwitch) {
            Button("OK") {}
        }
        .confirmationDialog("Disconnect?", isPresented: $confirm) {
            Button("Disconnect", role: .destructive) { session.stop() }
            Button("Cancel", role: .cancel) {}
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

    private var toolbar: some View {
        let inputID = session.controls.inputID
        return VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 4) {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 4) {
                        Text(verbatim: session.name).font(.headline).lineLimit(1).truncationMode(.middle)
                            .frame(minWidth: 52, maxWidth: 104, alignment: .leading)
                        if session.controls.access == .control || session.controls.access == .viewOnly {
                            let paused = session.controls.access == .viewOnly
                            Button {
                                failedSwitch = !session.setViewOnly(!paused)
                            } label: {
                                Image(systemName: paused ? "eye.fill" : "eye").frame(width: 44, height: 44)
                                    .background(paused ? Color.blue : Color.clear, in: RoundedRectangle(cornerRadius: 10))
                            }
                            .accessibilityLabel(paused ? Text("Resume control") : Text("View only"))
                        }
                        if session.controls.access == .control {
                            Button { session.setTyping(!session.controls.typing, from: inputID) } label: {
                                Image(systemName: "keyboard").frame(width: 44, height: 44)
                                    .background(session.controls.typing ? Color.blue : Color.clear, in: RoundedRectangle(cornerRadius: 10))
                            }
                            .accessibilityLabel("Keyboard")
                        }
                        Button { collapsed = true } label: {
                            Image(systemName: "chevron.up").frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("Hide toolbar")
                    }
                    .fixedSize(horizontal: true, vertical: false)
                }
                Button { confirm = true } label: {
                    if typeSize.isAccessibilitySize {
                        Image(systemName: "xmark.circle").accessibilityLabel("Disconnect")
                    } else {
                        Text("Disconnect").lineLimit(1).fixedSize(horizontal: true, vertical: false)
                    }
                }
                .controlSize(.large).foregroundStyle(Color(red: 1, green: 0.68, blue: 0.7))
                .buttonStyle(.bordered).tint(.red)
            }
            connectionStatus
            if !session.notice.isEmpty {
                Text(verbatim: session.notice).font(.footnote).foregroundStyle(.yellow)
            }
        }
        .padding(.horizontal, 14).padding(.bottom, 10)
        .background(Color(red: 0.07, green: 0.12, blue: 0.19))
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

private struct AccessLabel: View {
    let access: RemoteAccess

    var body: some View {
        switch access {
        case .control:
            EmptyView()
        case .viewOnly:
            Label("View only", systemImage: "eye.fill").foregroundStyle(.cyan)
        case .restricted:
            Label("View only · host", systemImage: "lock.fill").foregroundStyle(.orange)
        case .pending:
            Label("Checking access…", systemImage: "hourglass").foregroundStyle(.secondary)
        }
    }
}
