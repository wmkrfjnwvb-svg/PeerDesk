import SwiftUI
import UIKit

@main
struct PeerDeskApp: App {
    @StateObject private var session = AppRuntime.makeSession()
    @StateObject private var account = Account()
    @AppStorage("appearance", store: AppRuntime.defaults) private var appearance = "system"
    @Environment(\.scenePhase) private var scene

    init() {
        if !AppRuntime.offline { ToolFiles.discardStaleTransfers(in: FileManager.default.temporaryDirectory) }
    }

    var body: some Scene {
        WindowGroup {
            Group {
                if let video = session.video {
                    RemoteScreen(session: session, video: video)
                        .id(ObjectIdentifier(video))
                } else if let tool = session.tool {
                    ToolScreen(tool: tool, switchTool: session.switchTool(to:)) { session.stop() }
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
            .defaultAppStorage(AppRuntime.defaults)
            .transformEnvironment(\.openURL) { action in
                if AppRuntime.offline { action = OpenURLAction { _ in .discarded } }
            }
            .task { if !AppRuntime.offline { account.restore() } }
            .preferredColorScheme(appearance == "dark" ? .dark : appearance == "light" ? .light : nil)
            .onChange(of: account.profile?.id) { _, id in session.setOwner(id) }
            .tint(.peerAction)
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

struct DevicePair: View {
    var body: some View {
        Image(systemName: "laptopcomputer.and.iphone")
            .font(.system(size: 48, weight: .light))
            .foregroundStyle(Color.peerAction)
            .accessibilityHidden(true)
    }
}

private struct ConnectScreen: View {
    @ObservedObject var session: Session
    @Environment(\.scenePhase) private var scene
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.horizontalSizeClass) private var widthClass
    @Environment(\.verticalSizeClass) private var heightClass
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
                        ViewThatFits(in: .horizontal) {
                            Label("Account", systemImage: "person.crop.circle").fixedSize()
                            Image(systemName: "person.crop.circle").accessibilityLabel("Account")
                        }.frame(minWidth: 44, minHeight: 44)
                    }.accessibilityIdentifier("home.account")
                }
                if !session.notice.isEmpty {
                    Label(session.notice, systemImage: "info.circle")
                        .font(.callout).foregroundStyle(Color.peerMuted)
                }
                let wide = (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize
                let layout = wide ? AnyLayout(HStackLayout(alignment: .top, spacing: 40)) :
                    AnyLayout(VStackLayout(alignment: .leading, spacing: 24))
                layout {
                    credentials.frame(maxWidth: .infinity, alignment: .leading)
                    VStack(alignment: .leading, spacing: 18) {
                        if !session.history.devices.isEmpty { recent }
                        options
                        Text("Leaving PeerDesk ends the session.")
                            .font(.footnote).foregroundStyle(Color.peerMuted)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .frame(maxWidth: (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize ? 1056 : 560)
            .padding(20)
            .frame(maxWidth: .infinity)
        }
        .background(Color.peerBackground)
        .scrollDismissesKeyboard(.interactively)
        .onAppear {
            if session.form.code.count == 9 && !session.form.ready { field = .password }
        }
        .onDisappear { reveal = false }
        .onChange(of: session.form.code) { _, value in
            reveal = false
            if value.count == 9 && field == .code { field = .password }
        }
        .onChange(of: session.form.endpoint) { _, _ in reveal = false }
        .onChange(of: scene) { _, state in
            if state != .active { reveal = false }
        }
    }

    private var modePicker: some View {
        Picker("Connect", selection: Binding(get: { session.action }, set: session.selectTool)) {
            ForEach([DeviceAction.desktop, .files, .terminal]) { action in
                Text(action.title).tag(action)
            }
        }
        .accessibilityIdentifier("home.mode")
    }

    private var credentials: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Connect to a device").font(.largeTitle.bold())
                .fixedSize(horizontal: false, vertical: true)
            if typeSize.isAccessibilitySize || (heightClass == .compact && widthClass == .compact) {
                modePicker.pickerStyle(.menu)
            } else {
                modePicker.pickerStyle(.segmented)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Device code").font(.subheadline.weight(.medium))
                TextField("Device code", text: Binding(get: { session.form.code }, set: { session.edit(code: $0) }),
                          prompt: Text("9 digits"))
                    .keyboardType(.numberPad).textContentType(.none)
                    .font(.body.monospacedDigit()).tracking(1.4)
                    .focused($field, equals: .code).fieldStyle(field == .code)
                    .accessibilityIdentifier("home.code")
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("Password").font(.subheadline.weight(.medium))
                password
            }
            Toggle("Remember password", isOn: Binding(get: { session.remember }, set: session.setRemember))
                .font(.subheadline).frame(minHeight: 44)
                .disabled(session.form.code.count != 9)
            if session.passwordNotice.isEmpty {
                Text("Use a temporary or security password.").font(.footnote).foregroundStyle(Color.peerMuted)
            } else {
                Label(session.passwordNotice, systemImage: "lock.trianglebadge.exclamationmark")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            }
            Button {
                reveal = false
                field = nil
                session.start()
            } label: {
                Label("Connect", systemImage: "arrow.right")
                    .font(.headline).frame(maxWidth: .infinity)
            }
            .buttonStyle(PeerActionStyle())
            .accessibilityIdentifier("connect")
            .disabled(!session.form.ready)
        }
    }

    private var password: some View {
        HStack {
            Group {
                if reveal {
                    TextField("Password", text: $session.form.password)
                } else {
                    SecureField("Password", text: $session.form.password)
                }
            }
            .accessibilityIdentifier("home.password")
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
            .foregroundStyle(Color.peerMuted)
            .accessibilityLabel(reveal ? Text("Hide password") : Text("Show password"))
        }
        .fieldStyle(field == .password)
    }

    private var recent: some View {
        let devices = session.history.devices
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Recent devices").font(.headline)
                Spacer()
                if devices.count > 3 {
                    Button { expanded.toggle() } label: {
                        if expanded { Text("Show less").frame(minHeight: 44) } else { Text("Show all").frame(minHeight: 44) }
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
                .background(Color.peerSoft, in: RoundedRectangle(cornerRadius: 12))
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: device.name.isEmpty ? device.formattedCode : device.name)
                    .font(.subheadline.bold()).lineLimit(1).truncationMode(.middle)
                let details = [device.name.isEmpty ? "" : device.formattedCode, device.os]
                    .filter { !$0.isEmpty }.joined(separator: "  ·  ")
                if !details.isEmpty { Text(verbatim: details).font(.caption).foregroundStyle(Color.peerMuted) }
                if !device.server.isEmpty {
                    Text(verbatim: device.server).lineLimit(1).truncationMode(.middle)
                        .font(.caption).foregroundStyle(Color.peerMuted)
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
                Text("Leave blank to use the PeerDesk server.").font(.footnote).foregroundStyle(Color.peerMuted)
            } label: {
                Label {
                    if session.form.endpoint.isEmpty { Text("PeerDesk server") }
                    else { Text(verbatim: session.form.endpoint).lineLimit(1).truncationMode(.middle) }
                } icon: { Image(systemName: "server.rack").foregroundStyle(.tint) }
                .frame(minHeight: 44)
            }
            Divider()
            DisclosureGroup {
                Text("Touch instructions").font(.callout).foregroundStyle(Color.peerMuted).padding(.top, 10)
            } label: {
                Label("Touch gestures", systemImage: "hand.tap").frame(minHeight: 44)
            }
        }
        .card()
    }
}

extension View {
    func fieldStyle(_ focused: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
        return self.padding(.horizontal, 12).frame(minHeight: 52)
            .background(Color.peerInset, in: shape)
            .overlay(shape.strokeBorder(focused ? Color.peerBlue : Color.peerMuted.opacity(0.42),
                                        lineWidth: focused ? 2 : 1))
    }

    func card() -> some View {
        self.padding(.vertical, 12)
            .overlay(alignment: .top) { Divider() }
    }
}

private struct Home: View {
    @ObservedObject var session: Session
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
        .tint(.peerAction)
    }
}
