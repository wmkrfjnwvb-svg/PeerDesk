import SwiftUI

@main
struct PeerDeskApp: App {
    @StateObject private var session = Session()
    @StateObject private var account = Account()
    @Environment(\.scenePhase) private var scene

    var body: some Scene {
        WindowGroup {
            Group {
                if let video = session.video {
                    RemoteScreen(session: session, video: video)
                        .id(ObjectIdentifier(video))
                } else {
                    Home(session: session)
                }
            }
            .environmentObject(account)
            .task { account.restore() }
            .tint(Color(red: 0.09, green: 0.40, blue: 0.91))
            .modifier(StoreUpdate(idle: session.video == nil && scene == .active))
            .onChange(of: scene) { _, phase in
                if phase == .background {
                    session.stop(String(localized: "Session ended in the background."))
                    session.form.password = ""
                }
            }
        }
    }
}

private struct Brand: View {
    var body: some View {
        HStack(spacing: 10) {
            Canvas { context, size in
                context.scaleBy(x: size.width / 20, y: size.height / 20)
                for point in [CGPoint(x: 2.4, y: 7), CGPoint(x: 12.6, y: 8)] {
                    let circle = CGRect(origin: point, size: CGSize(width: 5, height: 5))
                    context.stroke(Path(ellipseIn: circle), with: .color(.blue), lineWidth: 2.4)
                }
                for point in [CGPoint(x: 1.2, y: 9.2), CGPoint(x: 16.4, y: 1.2)] {
                    let stem = CGRect(origin: point, size: CGSize(width: 2.4, height: 9.6))
                    context.fill(Path(roundedRect: stem, cornerRadius: 1.2), with: .color(.blue))
                }
                let dot = CGRect(x: 8.8, y: 8.8, width: 2.4, height: 2.4)
                context.fill(Path(ellipseIn: dot), with: .color(.teal))
            }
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
                Text("Connect to a computer").font(.title3.bold())
                Spacer(minLength: 0)
                DevicePair().scaleEffect(0.72).frame(width: 82, height: 60)
            }
            TextField("Device code", text: $session.form.code)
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
            Text("Use a temporary or security password.").font(.footnote).foregroundStyle(.secondary)
            Button(action: session.start) {
                Label("Connect", systemImage: "desktopcomputer").font(.headline)
                    .frame(maxWidth: .infinity, minHeight: 34)
            }
            .buttonStyle(.borderedProminent)
            .buttonBorderShape(.roundedRectangle(radius: 12))
            .disabled(!session.form.ready)
            .accessibilityIdentifier("connect")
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
                TextField("Server address", text: $session.form.server)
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

private extension View {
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
    @EnvironmentObject private var account: Account
    @State private var tab = 0
    @State private var confirm = false

    var body: some View {
        TabView(selection: $tab) {
            NavigationStack { ConnectScreen(session: session) }
                .tabItem { Label("Connect", systemImage: "desktopcomputer") }.tag(0)
            NavigationStack {
                DevicesScreen { code in
                    session.form.password = ""
                    session.form.code = code
                    tab = 0
                }
            }.tabItem { Label("Devices", systemImage: "rectangle.stack") }.tag(1)
            NavigationStack {
                Form {
                    Section {
                        NavigationLink { AccountScreen() } label: {
                            LabeledContent {
                                if let profile = account.profile { Text(verbatim: profile.name) }
                                else { Text("Signed out") }
                            } label: { Label("Account", systemImage: "person.crop.circle") }
                        }
                    }
                    Section("PeerDesk server") {
                        TextField("Server address", text: $session.form.server)
                            .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                        Text("Leave blank to use the PeerDesk server.")
                        Text("The server is saved after connecting. Account services always use peerdesk.cn.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                    Section("Recent devices") {
                        Button("Clear recent devices", role: .destructive) { confirm = true }
                            .disabled(session.history.devices.isEmpty)
                            .confirmationDialog("Clear recent devices?", isPresented: $confirm) {
                                Button("Clear recent devices", role: .destructive) {
                                    for device in session.history.devices { session.remove(device) }
                                }
                            }
                    }
                    Section("Touch gestures") { Text("Touch instructions") }
                }.navigationTitle("Settings")
            }.tabItem { Label("Settings", systemImage: "gearshape") }.tag(2)
        }
        .onChange(of: account.profile?.session) { old, _ in
            if old != nil {
                session.form.code = ""
                session.form.password = ""
            }
        }
        .onChange(of: tab) { _, _ in session.form.password = "" }
    }
}
