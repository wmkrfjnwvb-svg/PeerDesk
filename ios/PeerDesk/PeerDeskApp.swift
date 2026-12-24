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
            .environmentObject(session)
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
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.horizontalSizeClass) private var widthClass
    @Environment(\.verticalSizeClass) private var heightClass
    @State private var serverOpen = false
    @Binding var askingPassword: Bool
    @State private var search = ""
    @State private var expanded = false
    @State private var platform = ""
    @State private var showCodeError = false
    @FocusState private var field: Field?
    private enum Field { case code, server }

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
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
                .frame(maxWidth: (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize ? 1120 : 560)
                .padding(.horizontal, widthClass == .regular ? 36 : 20)
                .padding(.vertical, heightClass == .compact ? 6 : 8)
                .frame(maxWidth: .infinity)
                .background(Color.peerBackground)
                content
            }
        }
        .background(Color.peerPage)
        .scrollDismissesKeyboard(.interactively)
        .onChange(of: session.form.code) { _, _ in showCodeError = false }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: heightClass == .compact ? 12 : 24) {
            if !session.notice.isEmpty {
                Label(session.notice, systemImage: "info.circle")
                    .font(.callout).foregroundStyle(Color.peerMuted)
            }
            let wide = (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize
            let layout = wide ? AnyLayout(HStackLayout(alignment: .top, spacing: 40)) :
                AnyLayout(VStackLayout(alignment: .leading, spacing: 24))
            layout {
                credentials.frame(maxWidth: .infinity, alignment: .leading)
                options.frame(maxWidth: wide ? 380 : .infinity, alignment: .leading)
            }
            recent
            Text("Leaving PeerDesk ends the session.")
                .font(.footnote).foregroundStyle(Color.peerMuted)
        }
        .frame(maxWidth: (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize ? 1120 : 560)
        .padding(.horizontal, widthClass == .regular ? 36 : 20)
        .padding(.vertical, heightClass == .compact ? 6 : 14)
        .frame(maxWidth: .infinity)
    }

    private func requestPassword() {
        guard session.form.code.count == 9 else {
            showCodeError = true
            field = .code
            return
        }
        field = nil
        askingPassword = true
    }

    private var modePicker: some View {
        let actions: [DeviceAction] = [.desktop, .files, .terminal]
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 18) {
                ForEach(actions) { action in
                    let selected = session.action == action
                    Button { session.selectTool(action) } label: {
                        HStack(spacing: 6) {
                            Image(systemName: action.icon)
                            Text(action.title)
                        }
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(selected ? Color.peerAction : Color.peerMuted)
                        .frame(minHeight: 44)
                        .overlay(alignment: .bottom) {
                            if selected { Capsule().fill(Color.peerAction).frame(height: 3) }
                        }
                    }
                    .accessibilityIdentifier("home.mode." + action.rawValue)
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    private var credentials: some View {
        VStack(alignment: .leading, spacing: heightClass == .compact ? 6 : 14) {
            Text("Connect to a device")
                .font(heightClass == .compact ? .title2.bold() : .largeTitle.bold())
                .fixedSize(horizontal: false, vertical: true)
            modePicker
            HStack(spacing: 4) {
                TextField("Device code", text: Binding(get: { session.form.code }, set: { session.edit(code: $0) }),
                          prompt: Text("9 digits"))
                    .keyboardType(.numberPad).textContentType(.none)
                    .font(.body.monospacedDigit()).tracking(0.6)
                    .focused($field, equals: .code).onSubmit { requestPassword() }
                    .accessibilityIdentifier("home.code")
                if !session.form.code.isEmpty {
                    Button {
                        session.edit(code: "")
                        field = .code
                    } label: {
                        Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                    }
                    .foregroundStyle(Color.peerMuted).accessibilityLabel("Clear device code")
                } else {
                    PasteButton(payloadType: String.self) { values in
                        guard let raw = values.first else { return }
                        let digits = raw.filter { !$0.isWhitespace }
                        guard digits.count == 9, digits.allSatisfy({ $0.isASCII && $0.isNumber }) else {
                            showCodeError = true
                            return
                        }
                        session.edit(code: digits)
                    }
                    .labelStyle(.iconOnly).buttonBorderShape(.roundedRectangle)
                }
                Button(action: requestPassword) {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 5) {
                            Text("Connect")
                            Image(systemName: "arrow.right")
                        }.fixedSize()
                        Image(systemName: "arrow.right").accessibilityLabel("Connect")
                    }
                    .font(.subheadline.weight(.semibold))
                }
                .buttonStyle(PeerActionStyle()).accessibilityIdentifier("connect")
            }
            .padding(.leading, 14).padding(.trailing, 5).padding(.vertical, 5)
            .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12)
                .strokeBorder(showCodeError ? Color.peerWarning :
                              (field == .code ? Color.peerAction : Color.peerMuted.opacity(0.44))))
            .overlay(RoundedRectangle(cornerRadius: 12)
                .stroke(Color.peerAction.opacity(field == .code ? 0.14 : 0), lineWidth: 4))
            if showCodeError {
                Label("Enter a 9-digit device code.", systemImage: "exclamationmark.circle")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            }
        }
    }

    private func connect(_ device: RecentDevice, action: DeviceAction) {
        session.select(device)
        session.selectTool(action)
        serverOpen = false
        requestPassword()
    }

    private var recent: some View {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let devices = session.history.devices.filter { device in
            (platform.isEmpty || device.os == platform) &&
                (query.isEmpty || device.name.localizedCaseInsensitiveContains(query) ||
                 device.code.contains(query.filter { !$0.isWhitespace }) ||
                 device.server.localizedCaseInsensitiveContains(query))
        }
        let platforms = Set(session.history.devices.map(\.os).filter { !$0.isEmpty }).sorted()
        let wide = (widthClass == .regular || heightClass == .compact) && !typeSize.isAccessibilitySize
        return VStack(alignment: .leading, spacing: 0) {
            let heading = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 6))
            heading {
                Text("Recent devices").font(.headline).lineLimit(2)
                Spacer(minLength: 0)
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                    TextField("Search", text: $search).textInputAutocapitalization(.never)
                        .autocorrectionDisabled().accessibilityIdentifier("home.search")
                    if !search.isEmpty {
                        Button { search = "" } label: {
                            Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                        }.accessibilityLabel("Clear search")
                    }
                }
                .font(.subheadline).padding(.horizontal, 8).frame(maxWidth: wide ? 230 : 142, minHeight: 44)
                .background(Color.peerField, in: RoundedRectangle(cornerRadius: 8))
                Menu {
                    Button("All devices") { platform = "" }
                    ForEach(platforms, id: \.self) { option in
                        Button { platform = option } label: {
                            if platform == option { Label(option, systemImage: "checkmark") }
                            else { Text(verbatim: option) }
                        }
                    }
                } label: {
                    Image(systemName: platform.isEmpty ? "line.3.horizontal.decrease" : "line.3.horizontal.decrease.circle.fill")
                        .frame(width: 44, height: 44)
                }.accessibilityLabel("Filter devices")
            }
            .padding(.bottom, 10)
            Divider()
            if devices.isEmpty {
                Group {
                    if session.history.devices.isEmpty { Text("No recent devices") }
                    else { Text("No matching devices") }
                }
                    .font(.subheadline).foregroundStyle(Color.peerMuted).padding(.vertical, 18)
            }
            ForEach(devices.prefix(expanded ? devices.count : 3)) { device in
                recentRow(device, wide: wide)
                Divider()
            }
            if devices.count > 3 {
                Button { expanded.toggle() } label: {
                    if expanded { Text("Show less") } else { Text("Show all") }
                }.frame(minHeight: 44)
            }
        }
    }

    private func recentRow(_ device: RecentDevice, wide: Bool) -> some View {
        HStack(spacing: 6) {
            Button {
                session.select(device)
                field = .code
            } label: { deviceLabel(device) }
            .buttonStyle(.plain)
            if wide {
                ForEach([DeviceAction.files, .terminal]) { action in
                    Button { connect(device, action: action) } label: {
                        Label(action.title, systemImage: action.icon)
                            .font(.subheadline).fixedSize().frame(minHeight: 44)
                    }.foregroundStyle(Color.peerMuted)
                }
            }
            Button { connect(device, action: .desktop) } label: {
                HStack(spacing: 4) { Text("Connect"); Image(systemName: "arrow.up.right") }
                    .font(.subheadline.weight(.semibold)).frame(minHeight: 44)
                    .padding(.horizontal, wide ? 12 : 0)
                    .overlay(RoundedRectangle(cornerRadius: 8)
                        .strokeBorder(Color.peerMuted.opacity(wide ? 0.25 : 0)))
            }
            Menu {
                ForEach(DeviceAction.allCases) { action in
                    Button { connect(device, action: action) } label: {
                        Label(action.title, systemImage: action.icon)
                    }
                }
                Divider()
                Button("Remove from recent devices", role: .destructive) { session.remove(device) }
            } label: {
                Image(systemName: "ellipsis").frame(width: 44, height: 44)
            }.accessibilityLabel("More actions")
        }
        .frame(minHeight: wide ? 82 : 76)
    }

    private func deviceLabel(_ device: RecentDevice) -> some View {
        HStack(spacing: 12) {
            Image(systemName: device.os == "macOS" ? "laptopcomputer" : "desktopcomputer")
                .font(.title2).frame(width: 32)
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
        .padding(.horizontal, 18).padding(.vertical, 10)
        .background {
            ZStack(alignment: .bottom) {
                Color.peerSoft
                Canvas { context, size in
                    let w = size.width, h = size.height
                    for index in 0..<20 {
                        let t = CGFloat(index) / 20
                        var line = Path()
                        line.move(to: CGPoint(x: 0, y: h * (0.6 + t * 0.4)))
                        line.addCurve(to: CGPoint(x: w, y: h * t),
                                      control1: CGPoint(x: w * 0.5, y: h * (1.6 - t)),
                                      control2: CGPoint(x: w * 0.7, y: h * (0.2 + t)))
                        context.stroke(line, with: .color(Color.peerAction.opacity(0.12)), lineWidth: 0.7)
                    }
                }
                .frame(height: 35)
            }
            .clipShape(RoundedRectangle(cornerRadius: 16))
            .allowsHitTesting(false)
        }
    }
}

extension View {
    func fieldStyle(_ focused: Bool) -> some View {
        let shape = RoundedRectangle(cornerRadius: 9, style: .continuous)
        return self.padding(.horizontal, 12).frame(minHeight: 52)
            .background(Color.peerField, in: shape)
            .overlay(shape.strokeBorder(focused ? Color.peerBlue : Color.peerMuted.opacity(0.42),
                                        lineWidth: focused ? 2 : 1))
    }

    func card() -> some View {
        self.padding(.vertical, 12)
            .overlay(alignment: .top) { Divider() }
    }
}

// Present above the tab container. Device selection can change the selected
// tab in the same transaction, before its navigation stack is visible.
private struct PasswordPrompt: View {
    @ObservedObject var session: Session
    @Binding var askingPassword: Bool
    @Binding var confirmStart: Bool
    @Environment(\.scenePhase) private var scene
    @FocusState private var focused: Bool
    @State private var reveal = false

    private func submitPassword() {
        guard session.form.ready else { focused = true; return }
        confirmStart = true
        askingPassword = false
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Label(session.action.title, systemImage: session.action.icon).font(.title3.bold())
                    Text(verbatim: RecentDevice(form: session.form, name: nil, os: nil).formattedCode)
                        .font(.title.monospacedDigit())
                    if !session.form.endpoint.isEmpty {
                        Text(verbatim: session.form.endpoint).font(.footnote).foregroundStyle(Color.peerMuted)
                    }
                    password
                    Toggle("Remember password", isOn: Binding(get: { session.remember }, set: session.setRemember))
                        .font(.subheadline).frame(minHeight: 44)
                        .disabled(session.form.code.count != 9)
                    if session.passwordNotice.isEmpty {
                        Text("Use a temporary or security password.").font(.footnote).foregroundStyle(Color.peerMuted)
                    } else {
                        Label(session.passwordNotice, systemImage: "lock.trianglebadge.exclamationmark")
                            .font(.footnote).foregroundStyle(Color.peerWarning)
                    }
                    Button(action: submitPassword) {
                        Text("Connect").font(.headline).frame(maxWidth: .infinity)
                    }
                    .buttonStyle(PeerActionStyle())
                    .disabled(!session.form.ready)
                    .accessibilityIdentifier("home.authenticate")
                }
                .padding(20)
            }
            .navigationTitle("Password").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { askingPassword = false }
                }
            }
            .onAppear { if session.form.password.isEmpty { focused = true } }
        }
        .onChange(of: scene) { _, phase in
            if phase != .active { reveal = false }
        }
        .overlay {
            if scene != .active {
                Color.peerSurface.ignoresSafeArea().overlay { Brand() }
            }
        }
        .presentationDetents([.height(448), .large])
        .presentationDragIndicator(.visible)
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
            .focused($focused)
            .submitLabel(.go)
            .onSubmit { submitPassword() }
            Button { reveal.toggle() } label: {
                Image(systemName: reveal ? "eye.slash" : "eye")
                    .frame(width: 44, height: 44)
            }
            .foregroundStyle(Color.peerMuted)
            .accessibilityLabel(reveal ? Text("Hide password") : Text("Show password"))
        }
        .fieldStyle(focused)
    }
}

private struct Home: View {
    @Environment(\.scenePhase) private var scene
    @State private var confirmStart = false
    @ObservedObject var session: Session
    @State private var tab = 0
    @State private var askingPassword = false

    var body: some View {
        TabView(selection: $tab) {
            NavigationStack { ConnectScreen(session: session, askingPassword: $askingPassword) }
                .tabItem { Label("Connect", systemImage: "desktopcomputer") }.tag(0)
            NavigationStack {
                DevicesScreen(session: session, newConnection: {
                    session.edit(code: "")
                    session.selectTool(.desktop)
                    tab = 0
                }) { code, action in
                    session.choose(action, code: code)
                    tab = 0
                    if session.idle && session.form.code.count == 9 { askingPassword = true }
                }
            }.tabItem { Label("Devices", systemImage: "laptopcomputer.and.iphone") }.tag(1)
            NavigationStack { TransfersScreen(isTab: true) }
                .tabItem { Label("Transfers", systemImage: "arrow.up.arrow.down") }.tag(3)
            NavigationStack { SettingsScreen(session: session) }
                .tabItem { Label("Settings", systemImage: "gearshape") }.tag(2)
        }
        .sheet(isPresented: $askingPassword, onDismiss: {
            guard confirmStart else { return }
            confirmStart = false
            if scene == .active { session.start() }
        }) {
            PasswordPrompt(session: session, askingPassword: $askingPassword, confirmStart: $confirmStart)
        }
        .toolbarBackground(.visible, for: .tabBar)
        .toolbarBackground(Color(uiColor: .systemBackground), for: .tabBar)
        .tint(.peerAction)
    }
}
