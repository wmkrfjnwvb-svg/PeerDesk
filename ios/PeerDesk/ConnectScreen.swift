import SwiftUI

struct ConnectScreen: View {
    @ObservedObject var session: Session
    let hasSidebar: Bool
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.locale) private var locale
    @State private var serverOpen = false
    @State private var serverDraft = ""
    @Binding var askingPassword: Bool
    @Binding var showingAccount: Bool
    @State private var search = ""
    @State private var expanded = false
    @State private var platform = ""
    @State private var showCodeError = false
    @FocusState private var field: Field?
    private enum Field { case code, server, search }

    var body: some View {
        GeometryReader { proxy in
            let page = DevicePageLayout(width: proxy.size.width, largeType: typeSize >= .xxLarge)
            ScrollView {
                VStack(alignment: .leading, spacing: heightClass == .compact ? 12 : 20) {
                    header
                    if !session.notice.isEmpty {
                        Label(session.notice, systemImage: "info.circle")
                            .font(.callout).foregroundStyle(Color.peerMuted)
                    }
                    if !session.passwordNotice.isEmpty {
                        Label(session.passwordNotice, systemImage: "lock.trianglebadge.exclamationmark")
                            .font(.footnote).foregroundStyle(Color.peerWarning)
                    }
                    content(page)
                    Text("Leaving PeerDesk ends the session.")
                        .font(.footnote).foregroundStyle(Color.peerMuted)
                        .frame(maxWidth: .infinity).multilineTextAlignment(.center)
                }
                .frame(maxWidth: page.pageWidth, alignment: .leading)
                .padding(.horizontal, page.margin)
                .padding(.top, heightClass == .compact ? 4 : 8).padding(.bottom, 20)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
        }
        .background(Color.peerPage)
        .navigationDestination(isPresented: $showingAccount) { AccountScreen() }
        .onChange(of: session.form.code) { _, _ in showCodeError = false }
        .toolbar {
            if field == .code || field == .server {
                ToolbarItemGroup(placement: .keyboard) {
                    Button { field = nil } label: {
                        Image(systemName: "keyboard.chevron.compact.down").toolGlyph().toolTarget()
                    }
                    .accessibilityLabel("Hide keyboard")
                    Spacer()
                    if field == .code {
                        Button(action: requestPassword) {
                            ViewThatFits(in: .horizontal) {
                                Text(session.action.primaryTitle).fixedSize()
                                Image(systemName: "arrow.right").toolGlyph().toolTarget()
                            }
                        }
                        .accessibilityLabel(Text(session.action.primaryTitle))
                        .disabled(session.form.code.count != 9)
                    }
                }
            }
        }
    }

    private var header: some View {
        HStack {
            if hasSidebar { heading } else { Brand() }
            Spacer(minLength: 4)
            Button { showingAccount = true } label: {
                ViewThatFits(in: .horizontal) {
                    Label("Account", systemImage: "person.crop.circle").fixedSize()
                    Image(systemName: "person.crop.circle").accessibilityLabel("Account")
                }.frame(minWidth: 44, minHeight: 44)
            }.accessibilityIdentifier("home.account")
        }
    }

    private var heading: some View {
        Text("Connect to a device")
            .font(heightClass == .compact ? .title3.bold() : .title2.bold())
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }

    private func content(_ page: DevicePageLayout) -> some View {
        let axis = page.twoColumns ? AnyLayout(HStackLayout(alignment: .top, spacing: DevicePageLayout.gap))
                                   : AnyLayout(VStackLayout(alignment: .leading, spacing: 20))
        return axis {
            VStack(alignment: .leading, spacing: 24) {
                credentials(page)
                recent(page)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            options.frame(maxWidth: page.twoColumns ? DevicePageLayout.optionsWidth : .infinity, alignment: .leading)
        }
    }

    private func requestPassword() {
        guard session.form.code.count == 9 else {
            showCodeError = true
            field = .code
            return
        }
        field = nil
        if !session.requestPeer() { askingPassword = true }
    }

    private func credentials(_ page: DevicePageLayout) -> some View {
        let chinese = locale.language.languageCode?.identifier == "zh"
        let required: CGFloat = session.action == .desktop || chinese ? 306 : 358
        let inline = typeSize <= .large && page.columnWidth >= required
        return VStack(alignment: .leading, spacing: heightClass == .compact ? 6 : 12) {
            if !hasSidebar { heading }
            ConnectionActions(prefix: "home.mode.", selection: session.action, choose: session.selectTool)
            HStack(spacing: 4) {
                TextField("Device code", text: Binding(get: { session.form.code }, set: { session.edit(code: $0) }),
                          prompt: Text("9 digits"))
                    .keyboardType(.numberPad).textContentType(.none)
                    .font(.title3.monospacedDigit().weight(.medium)).tracking(1.1)
                    .focused($field, equals: .code).onSubmit { requestPassword() }
                    .accessibilityIdentifier("home.code")
                if !session.form.code.isEmpty {
                    Button {
                        session.edit(code: "")
                        field = .code
                    } label: {
                        Image(systemName: "xmark.circle.fill").toolGlyph().toolTarget()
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
                    .labelStyle(.iconOnly).buttonBorderShape(.roundedRectangle).frame(minWidth: 44, minHeight: 44)
                }
                if inline { connectButton(inline: true) }
            }
            .padding(.leading, 14).padding(.trailing, 7).padding(.vertical, 4)
            .background(Color.peerSurface, in: RoundedRectangle(cornerRadius: 15))
            .overlay {
                RoundedRectangle(cornerRadius: 15)
                    .strokeBorder(showCodeError ? Color.peerDanger : field == .code ? Color.peerAction : Color.peerLine,
                                  lineWidth: field == .code ? 1.5 : 1)
                    .allowsHitTesting(false)
            }
            if showCodeError {
                Label("Enter a 9-digit device code.", systemImage: "exclamationmark.circle")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            }
            if !inline { connectButton(inline: false) }
        }
    }

    private func connectButton(inline: Bool) -> some View {
        Button(action: requestPassword) {
            HStack(spacing: 6) {
                Text(session.action.primaryTitle)
                if session.action == .desktop || !inline {
                    Image(systemName: "arrow.right").font(.footnote.weight(.semibold))
                }
            }
            .font(.subheadline.weight(.semibold))
            .fixedSize(horizontal: inline, vertical: true)
            .frame(maxWidth: inline ? nil : .infinity)
        }
        .buttonStyle(PeerActionStyle())
        .accessibilityIdentifier("connect")
    }

    private func connect(_ device: RecentDevice, action: DeviceAction) {
        session.select(device)
        session.selectTool(action)
        serverOpen = false
        requestPassword()
    }

    private func recent(_ page: DevicePageLayout) -> some View {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let history = session.history.devices.filter { $0.server == session.form.endpoint }
        let devices = history.filter { device in
            (platform.isEmpty || device.os == platform) &&
                (query.isEmpty || device.name.localizedCaseInsensitiveContains(query) ||
                 device.code.contains(query.filter { !$0.isWhitespace }) ||
                 device.server.localizedCaseInsensitiveContains(query))
        }
        let platforms = Set(history.map(\.os).filter { !$0.isEmpty }).sorted()
        return VStack(alignment: .leading, spacing: 0) {
            let heading = (page.inlineFilters || (page.columnWidth >= 340 && typeSize <= .large)) ? AnyLayout(HStackLayout(spacing: 8))
                                             : AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
            heading {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Recent devices").font(.headline)
                    if !platform.isEmpty {
                        Text(verbatim: platform).font(.subheadline).foregroundStyle(Color.peerAction)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if !history.isEmpty {
                    recentSearch(platforms: platforms)
                        .frame(maxWidth: page.inlineFilters ? 290 : (page.columnWidth >= 340 && typeSize <= .large) ? 186 : .infinity)
                }
            }
            .padding(.bottom, 10)
            .onChange(of: platforms) { _, current in
                if !current.contains(platform) { platform = "" }
            }
            if !history.isEmpty { Divider() }
            if devices.isEmpty {
                if history.isEmpty {
                    VStack(spacing: 9) {
                        if heightClass != .compact && typeSize < .xxLarge { EmptyDevicesArtwork().padding(.bottom, 8) }
                        Text("No recent devices").font(.subheadline.weight(.semibold))
                        Text("Devices you connect to will appear here.").font(.footnote).foregroundStyle(Color.peerMuted)
                    }
                    .frame(maxWidth: .infinity).multilineTextAlignment(.center).padding(.vertical, 20)
                } else {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("No matching devices").font(.subheadline).foregroundStyle(Color.peerMuted)
                        Button {
                            field = nil
                            search = ""
                            platform = ""
                        } label: { Text("Reset filters").frame(minHeight: 44) }
                    }
                    .padding(.vertical, 12)
                }
            }
            ForEach(devices.prefix(expanded ? devices.count : 3)) { device in
                recentRow(device)
                Divider()
            }
            if devices.count > 3 {
                Button { expanded.toggle() } label: {
                    Group {
                        if expanded { Text("Show less") } else { Text("Show all") }
                    }.frame(minWidth: 44, minHeight: 44)
                }
            }
        }
    }

    private func recentSearch(platforms: [String]) -> some View {
        HStack(spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass").accessibilityHidden(true)
                TextField("Search", text: $search).textInputAutocapitalization(.never)
                    .autocorrectionDisabled().accessibilityIdentifier("home.search")
                    .focused($field, equals: .search).submitLabel(.search)
                    .onSubmit { field = nil }
                if !search.isEmpty {
                    Button { search = "" } label: {
                        Image(systemName: "xmark.circle.fill").toolGlyph().toolTarget()
                    }.accessibilityLabel("Clear search")
                }
            }
            .font(.subheadline).padding(.leading, 10).padding(.trailing, search.isEmpty ? 10 : 0)
            .frame(maxWidth: .infinity, minHeight: 44)
            .inputSurface(focused: field == .search, inset: true)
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
                    .toolGlyph().toolTarget()
            }
            .accessibilityLabel("Filter devices")
            .accessibilityValue(platform.isEmpty ? Text("All devices") : Text(verbatim: platform))
            .disabled(platforms.isEmpty)
        }
    }

    private func recentRow(_ device: RecentDevice) -> some View {
        let destination = [device.name, device.formattedCode, device.server]
            .filter { !$0.isEmpty }.joined(separator: " · ")
        return HStack(spacing: 6) {
            Button {
                field = nil
                serverOpen = false
                session.choose(.desktop, code: device.code, server: device.server)
                if session.idle { requestPassword() }
            } label: { deviceLabel(device).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .accessibilityHint("Remote control")
            .accessibilityIdentifier("recent.connect." + device.code)
            .frame(maxWidth: .infinity, alignment: .leading)
            Menu {
                if !device.server.isEmpty { Text(verbatim: device.server) }
                ForEach(DeviceAction.allCases) { action in
                    Button { connect(device, action: action) } label: {
                        Label(action.title, systemImage: action.icon)
                    }
                }
                Divider()
                Button("Remove from recent devices", role: .destructive) { session.remove(device) }
            } label: {
                Image(systemName: "ellipsis").toolGlyph().toolTarget()
            }
            .accessibilityLabel("More actions")
            .accessibilityIdentifier("recent.more")
            .accessibilityValue(Text(verbatim: destination))
        }
        .padding(.vertical, 10)
    }

    private func deviceLabel(_ device: RecentDevice) -> some View {
        HStack(spacing: 12) {
            if !typeSize.isAccessibilitySize {
                DeviceArtwork(peer: device)
            }
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: device.name.isEmpty ? device.formattedCode : device.name)
                    .font(.subheadline.bold()).lineLimit(2).truncationMode(.middle)
                let details = [device.name.isEmpty ? "" : device.formattedCode, device.os]
                    .filter { !$0.isEmpty }.joined(separator: "  ·  ")
                if !details.isEmpty { Text(verbatim: details).font(.caption.monospacedDigit()).foregroundStyle(Color.peerMuted) }
                if device.server != session.form.endpoint || session.history.devices.contains(where: {
                    $0.code == device.code && $0.server != device.server
                }) {
                    Group {
                        if device.server.isEmpty { Text("PeerDesk server") }
                        else { Text(verbatim: device.server) }
                    }
                    .lineLimit(1).truncationMode(.middle).font(.caption).foregroundStyle(Color.peerMuted)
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
                TextField("Server address", text: $serverDraft)
                    .onChange(of: session.form.endpoint, initial: true) { _, value in serverDraft = value }
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .keyboardType(.URL).focused($field, equals: .server)
                    .fieldStyle(field == .server).padding(.top, 12)
                if serverDraft != session.form.endpoint {
                    Button("Save") { session.saveServer(serverDraft); field = nil }
                        .frame(minHeight: 44)
                        .disabled(!officialServer(serverDraft) && invalidCustomAddress(serverDraft))
                }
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
                TouchGuide().padding(.top, 10)
            } label: {
                Label("Touch gestures", systemImage: "hand.tap").frame(minHeight: 44)
            }
        }
        .padding(.horizontal, 18).padding(.vertical, 10)
        .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 8))
    }
}

// Present above the tab container. Device selection can change the selected
// tab in the same transaction, before its navigation stack is visible.
struct PasswordPrompt: View {
    @ObservedObject var session: Session
    @Binding var askingPassword: Bool
    @Binding var approval: ConnectionSelection?
    @Environment(\.scenePhase) private var scene
    let fullScreen: Bool
    @FocusState private var focused: Bool
    @State private var reveal = false

    private func submitPassword() {
        guard session.form.ready else { focused = true; return }
        approval = session.selectedConnection
        askingPassword = false
    }

    var body: some View {
        GeometryReader { proxy in
            // Keep the same submit control and field in the hierarchy while
            // the keyboard and the landscape size class change together.
            let short = fullScreen || proxy.size.height < 310
            VStack(spacing: 0) {
                promptHeader(short: short)
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: short ? 8 : 14) {
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: 12) { destination }.fixedSize()
                            VStack(alignment: .leading, spacing: 6) { destination }
                        }
                        if fullScreen || !session.form.endpoint.isEmpty || proxy.size.height >= 310 {
                            Group {
                                if session.form.endpoint.isEmpty { Text("PeerDesk server") }
                                else { Text(verbatim: session.form.endpoint) }
                            }
                            .font(.footnote).foregroundStyle(Color.peerMuted)
                            .accessibilityIdentifier("home.endpoint")
                        }
                        if !fullScreen { password }
                        Toggle("Remember in cloud", isOn: Binding(get: { session.remember }, set: session.setRemember))
                            .font(.subheadline).frame(minHeight: 44)
                            .disabled(session.form.code.count != 9)
                        if session.passwordNotice.isEmpty {
                            Text("Only permanent passwords can be saved to your signed-in server.").font(.footnote).foregroundStyle(Color.peerMuted)
                        } else {
                            Label(session.passwordNotice, systemImage: "lock.trianglebadge.exclamationmark")
                                .font(.footnote).foregroundStyle(Color.peerWarning)
                        }
                    }
                    .padding(.horizontal, 20).padding(.vertical, short ? 8 : 16)
                }
                .scrollDismissesKeyboard(.interactively)
                .scrollBounceBehavior(.basedOnSize)
                if !short {
                    Button(action: submitPassword) {
                        Text(session.action.primaryTitle).font(.headline).frame(maxWidth: .infinity)
                    }
                    .buttonStyle(PeerActionStyle())
                    .disabled(!session.form.ready)
                    .accessibilityIdentifier("home.authenticate")
                    .padding(.horizontal, 20).padding(.vertical, 12)
                }
            }
        }
        .onAppear { if session.form.password.isEmpty { focused = true } }
        .onChange(of: session.selectedConnection) { _, _ in
            reveal = false
            approval = nil
            askingPassword = false
        }
        .onChange(of: scene) { _, phase in
            if phase != .active { reveal = false }
        }
        .modifier(PrivacyCover())
    }

    @ViewBuilder private var destination: some View {
        Label(session.action.title, systemImage: session.action.icon).font(.headline)
        Text(verbatim: RecentDevice(form: session.form, name: nil, os: nil).formattedCode)
            .font(.title3.monospacedDigit()).lineLimit(1).minimumScaleFactor(0.65)
    }

    private func promptHeader(short: Bool) -> some View {
        HStack(spacing: 8) {
            Button { askingPassword = false } label: {
                Image(systemName: "xmark").toolGlyph().toolTarget()
            }
            .accessibilityLabel("Cancel")
            if fullScreen {
                // Keep the focused secure input outside the scrolling content.
                // All three controls fit above a landscape keyboard in one row.
                password.frame(maxWidth: .infinity)
            } else {
                Text("Password").font(.headline)
                    .frame(maxWidth: .infinity).accessibilityAddTraits(.isHeader)
            }
            if short {
                Button(action: submitPassword) {
                    Image(systemName: "arrow.right").toolGlyph(.semibold)
                        .toolTarget()
                        .background(Color.peerPrimary, in: RoundedRectangle(cornerRadius: 6))
                        .foregroundStyle(Color.peerOnPrimary)
                }
                .disabled(!session.form.ready)
                .opacity(session.form.ready ? 1 : 0.5)
                .accessibilityLabel(Text(session.action.primaryTitle))
                .accessibilityIdentifier("home.authenticate")
            } else {
                Color.clear.frame(width: 44, height: 44)
            }
        }
        .padding(.horizontal, 12).padding(.vertical, short ? 2 : 8)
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
            Button {
                let restoreKeyboard = focused
                reveal.toggle()
                if restoreKeyboard {
                    Task { @MainActor in
                        await Task.yield()
                        if scene == .active { focused = true }
                    }
                }
            } label: {
                Image(systemName: reveal ? "eye.slash" : "eye")
                    .toolGlyph().toolTarget()
            }
            .foregroundStyle(Color.peerMuted)
            .accessibilityLabel(reveal ? Text("Hide password") : Text("Show password"))
        }
        .fieldStyle(focused)
    }
}
