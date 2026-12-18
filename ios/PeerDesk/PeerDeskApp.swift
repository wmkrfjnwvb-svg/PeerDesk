import SwiftUI
import UIKit

@main
struct PeerDeskApp: App {
    @StateObject private var session = Session()
    @StateObject private var account = Account()
    @AppStorage("appearance") private var appearance = "system"
    @Environment(\.scenePhase) private var scene

    init() {
        ToolFiles.discardStaleTransfers(in: FileManager.default.temporaryDirectory)
    }

    var body: some Scene {
        WindowGroup {
            Group {
                if let video = session.video {
                    RemoteScreen(session: session, video: video)
                        .id(ObjectIdentifier(video))
                } else if let tool = session.tool {
                    ToolScreen(tool: tool) { session.stop() }
                        .id(ObjectIdentifier(tool))
                } else {
                    Home(session: session)
                }
            }
            .overlay {
                if scene != .active {
                    Color(uiColor: .systemBackground).ignoresSafeArea().overlay { Brand() }
                }
            }
            .onReceive(NotificationCenter.default.publisher(for: UIApplication.protectedDataWillBecomeUnavailableNotification)) { _ in
                session.deviceLocked()
            }
            .environmentObject(account)
            .task { account.restore() }
            .preferredColorScheme(appearance == "dark" ? .dark : appearance == "light" ? .light : nil)
            .onChange(of: account.profile?.id) { _, id in session.setOwner(id) }
            .tint(Color(red: 0.09, green: 0.40, blue: 0.91))
            .modifier(StoreUpdate(idle: session.idle && scene == .active))
            .onChange(of: scene) { _, phase in
                if phase == .background { session.background() }
                if phase == .active { session.foreground() }
            }
        }
    }
}

struct Brand: View {
    var body: some View {
        HStack(spacing: 10) {
            Image("PeerDeskMark").resizable().scaledToFit()
                .frame(width: 28, height: 28)
                .accessibilityHidden(true)
            Text(verbatim: "PeerDesk").font(.title2.bold())
        }
    }
}

/// The same screen and phone motif appears on the connection form and during handshaking.
struct DevicePair: View {
    var body: some View {
        ZStack {
            Circle().fill(.blue.opacity(0.09))
            RoundedRectangle(cornerRadius: 3).fill(.blue.opacity(0.58))
                .frame(width: 14, height: 14).offset(x: -12, y: 23)
            Capsule().fill(.blue).frame(width: 38, height: 3).offset(x: -12, y: 30)
            RoundedRectangle(cornerRadius: 7)
                .fill(LinearGradient(colors: [Color(red: 0.60, green: 0.8, blue: 1), .blue, .indigo],
                                     startPoint: .topLeading, endPoint: .bottomTrailing))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.white.opacity(0.85), lineWidth: 3))
                .overlay(Image(systemName: "arrow.left.arrow.right").font(.headline).foregroundStyle(.white))
                .frame(width: 88, height: 54).offset(x: -12, y: -6)
            RoundedRectangle(cornerRadius: 7)
                .fill(Color(red: 0.73, green: 0.84, blue: 1))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.white, lineWidth: 3))
                .overlay(Circle().stroke(.blue, lineWidth: 3).frame(width: 9, height: 9))
                .frame(width: 34, height: 54).offset(x: 34, y: 12)
        }
        .frame(width: 114, height: 84)
        .accessibilityHidden(true)
    }
}

private struct ConnectScreen: View {
    @ObservedObject var session: Session
    @Environment(\.scenePhase) private var scene
    @State private var reveal = false
    @State private var serverOpen = false
    @State private var expanded = false
    @FocusState private var field: Field?
    private enum Field { case password, code, server }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack {
                    Brand()
                    Spacer()
                    NavigationLink { AccountScreen() } label: {
                        Label("Account", systemImage: "person.crop.circle")
                    }.frame(minHeight: 44)
                }
                if !session.notice.isEmpty {
                    Label(session.notice, systemImage: "info.circle")
                        .font(.callout).foregroundStyle(.secondary)
                }
                credentials
                if !session.history.devices.isEmpty { recent }
                options
                Text("Leaving PeerDesk ends the session.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
            .frame(maxWidth: 510)
            .padding(20)
            .frame(maxWidth: .infinity)
        }
        .background(Color(uiColor: .systemGroupedBackground))
        .scrollDismissesKeyboard(.interactively)
        .onAppear {
            if session.form.code.count == 9 && !session.form.ready { field = .password }
        }
        .onChange(of: session.form.code) { _, value in
            reveal = false
            if value.count == 9 && field == .code { field = .password }
        }
        .onChange(of: session.form.endpoint) { _, _ in reveal = false }
        .onChange(of: scene) { _, state in
            if state != .active { reveal = false }
        }
    }

    private var credentials: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Connect to a device").font(.title3.bold())
                Spacer(minLength: 0)
                DevicePair().scaleEffect(0.72).frame(width: 82, height: 60)
            }
            TextField("Device code", text: Binding(get: { session.form.code }, set: { session.edit(code: $0) }))
                .keyboardType(.numberPad).textContentType(.none)
                .font(.body.monospacedDigit()).tracking(1.4)
                .focused($field, equals: .code).fieldStyle(field == .code)
            HStack {
                Group {
                    if reveal {
                        TextField("Password", text: $session.form.password)
                    } else {
                        SecureField("Password", text: $session.form.password)
                    }
                }
                .textContentType(.password)
                .privacySensitive()
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .focused($field, equals: .password)
                .submitLabel(.go)
                .onSubmit { session.start() }
                Button { reveal.toggle() } label: {
                    Image(systemName: reveal ? "eye.slash" : "eye")
                        .frame(width: 44, height: 44)
                }
                .foregroundStyle(.secondary)
                .accessibilityLabel(reveal ? Text("Hide password") : Text("Show password"))
            }
            .fieldStyle(field == .password)
            Toggle("Remember password", isOn: Binding(get: { session.remember }, set: session.setRemember))
                .font(.subheadline)
                .disabled(session.form.code.count != 9)
            if session.passwordNotice.isEmpty {
                Text("Use a temporary or security password.").font(.footnote).foregroundStyle(.secondary)
            } else {
                Label(session.passwordNotice, systemImage: "lock.trianglebadge.exclamationmark")
                    .font(.footnote).foregroundStyle(.orange)
            }
            HStack(spacing: 10) {
                Button(action: session.start) {
                    Label(session.action.title, systemImage: session.action.icon)
                        .font(.headline)
                        .frame(maxWidth: .infinity, minHeight: 34)
                }
                .buttonStyle(.borderedProminent)
                .buttonBorderShape(.roundedRectangle(radius: 12))
                .accessibilityIdentifier("connect")
                ForEach(DeviceAction.allCases.filter { $0 != session.action }) { action in
                    Button {
                        session.choose(action, code: session.form.code)
                    } label: {
                        Image(systemName: action.icon).font(.title3)
                            .frame(width: 48, height: 48)
                            .background(.blue.opacity(0.08), in: RoundedRectangle(cornerRadius: 12))
                    }.accessibilityLabel(Text(action.title))
                }
            }
            .disabled(!session.form.ready)
        }
        .card()
    }

    private var recent: some View {
        let devices = session.history.devices
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Recent devices").font(.headline)
                Spacer()
                if devices.count > 3 {
                    Button { expanded.toggle() } label: {
                        if expanded { Text("Show less") } else { Text("Show all") }
                    }
                }
            }
            VStack(spacing: 8) {
                ForEach(devices.prefix(expanded ? devices.count : 3)) { device in
                    if device.id != devices.first?.id { Divider().padding(.leading, 52) }
                    HStack(spacing: 4) {
                        Button {
                            session.select(device)
                            serverOpen = false
                            field = .password
                        } label: {
                            deviceLabel(device)
                        }
                        .buttonStyle(.plain)
                        Menu {
                            ForEach(DeviceAction.allCases) { action in
                                Button {
                                    session.choose(action, code: device.code, server: device.server)
                                    if !session.form.ready { field = .password }
                                } label: { Label(action.title, systemImage: action.icon) }
                            }
                            Divider()
                            Button("Remove from recent devices", role: .destructive) { session.remove(device) }
                        } label: {
                            Image(systemName: "ellipsis").frame(width: 44, height: 44)
                        }
                        .accessibilityLabel("More actions")
                    }
                }
            }
            .card()
        }
    }

    private func deviceLabel(_ device: RecentDevice) -> some View {
        HStack(spacing: 12) {
            Image(systemName: "desktopcomputer").foregroundStyle(.tint)
                .frame(width: 40, height: 40)
                .background(.blue.opacity(0.1), in: RoundedRectangle(cornerRadius: 12))
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: device.name.isEmpty ? device.formattedCode : device.name)
                    .font(.subheadline.bold()).lineLimit(1).truncationMode(.middle)
                let details = [device.name.isEmpty ? "" : device.formattedCode, device.os]
                    .filter { !$0.isEmpty }.joined(separator: "  ·  ")
                if !details.isEmpty { Text(verbatim: details).font(.caption).foregroundStyle(.secondary) }
                if !device.server.isEmpty {
                    Text(verbatim: device.server).lineLimit(1).truncationMode(.middle)
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 0)
        }
        .frame(minHeight: 48)
        .contentShape(Rectangle())
    }

    private var options: some View {
        VStack(alignment: .leading, spacing: 14) {
            DisclosureGroup(isExpanded: $serverOpen) {
                TextField("Server address", text: Binding(get: { session.form.server }, set: { session.edit(server: $0) }))
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .keyboardType(.URL).focused($field, equals: .server)
                    .fieldStyle(field == .server).padding(.top, 12)
                Text("Leave blank to use the PeerDesk server.").font(.footnote).foregroundStyle(.secondary)
            } label: {
                Label {
                    if session.form.endpoint.isEmpty { Text("PeerDesk server") }
                    else { Text(verbatim: session.form.endpoint).lineLimit(1).truncationMode(.middle) }
                } icon: { Image(systemName: "server.rack").foregroundStyle(.tint) }
                .frame(minHeight: 32)
            }
            Divider()
            DisclosureGroup {
                Text("Touch instructions").font(.callout).foregroundStyle(.secondary).padding(.top, 10)
            } label: {
                Label("Touch gestures", systemImage: "hand.tap").frame(minHeight: 32)
            }
        }
        .card()
    }
}

extension View {
    func fieldStyle(_ focused: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return self.padding(.horizontal, 14).frame(minHeight: 54)
            .overlay(shape.stroke(focused ? Color.blue : Color.secondary.opacity(0.45), lineWidth: focused ? 1.6 : 1))
    }

    func card() -> some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        return self.padding(18).background(Color(uiColor: .secondarySystemGroupedBackground), in: shape)
            .overlay(shape.stroke(.secondary.opacity(0.16)))
    }
}

private struct Home: View {
    @ObservedObject var session: Session
    @Environment(\.colorScheme) private var appearance
    @State private var tab = 0

    var body: some View {
        TabView(selection: $tab) {
            NavigationStack { ConnectScreen(session: session) }
                .tabItem { Label("Connect", systemImage: "desktopcomputer") }.tag(0)
            NavigationStack {
                DevicesScreen(session: session) { code, action in
                    session.choose(action, code: code)
                    tab = 0
                }
            }.tabItem { Label("Devices", systemImage: "laptopcomputer.and.iphone") }.tag(1)
            NavigationStack { SettingsScreen(session: session) }
                .tabItem { Label("Settings", systemImage: "gearshape") }.tag(2)
        }
        .toolbarBackground(.visible, for: .tabBar)
        .toolbarBackground(Color(uiColor: .systemBackground), for: .tabBar)
        .tint(appearance == .dark
              ? Color(red: 128 / 255.0, green: 179 / 255.0, blue: 1)
              : Color(red: 25 / 255.0, green: 104 / 255.0, blue: 232 / 255.0))
    }
}
