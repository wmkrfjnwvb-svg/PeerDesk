import SwiftUI

struct AccountScreen: View {
    var atLaunch = false
    @AppStorage(PrivacyChoice.key) private var consent = ""
    @EnvironmentObject private var account: Account
    @EnvironmentObject private var session: Session
    @State private var address = ""
    @State private var username = ""
    @State private var password = ""
    @State private var verifying = false
    @State private var signInError: String?
    @Environment(\.openURL) private var openURL
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var methods: LoginMethods?
    @State private var loading = false
    @State private var loaded = false
    @State private var request: LoginRequest?
    @State private var code = ""
    @State private var failed = false
    @State private var confirmingSignOut = false
    @FocusState private var enteringCode: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                if let user = account.profile {
                    profile(user)
                } else if !officialServer(session.form.endpoint) {
                    serverSignIn
                } else if let request {
                    approval(request)
                } else {
                    signIn
                }
                if account.busy { ProgressView() }
                if let message = account.message {
                    Label(message, systemImage: "info.circle")
                        .font(.callout).foregroundStyle(Color.peerMuted)
                }
                NavigationLink {
                    if atLaunch { StartSelfHosted() }
                    else { SettingsScreen(session: session, network: true) }
                } label: {
                    Label("Use a self-hosted server", systemImage: "server.rack").frame(minHeight: 44)
                }
                .accessibilityIdentifier("account.selfHosted")
                if atLaunch {
                    NavigationLink {
                        PrivacyDetails(withdraw: { consent = PrivacyChoice.declined.rawValue },
                                       canWithdraw: session.idle && !account.busy)
                    } label: {
                        Label("Privacy policy", systemImage: "hand.raised").frame(minHeight: 44)
                    }
                }
                Divider()
                Text("Sign in with the same account to see your devices.")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
            }
            .frame(maxWidth: 560, alignment: .leading)
            .padding(20)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Color.peerBackground)
        .disabled(account.busy)
        .navigationTitle(atLaunch ? "PeerDesk" : "Account")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if request != nil {
                ToolbarItem(placement: .primaryAction) {
                    Button("Cancel", action: cancel)
                }
            }
        }
        .task(id: account.profile?.session) {
            guard officialServer(session.form.endpoint) else { return }
            if account.profile != nil {
                cancel()
                methods = nil
                loaded = false
                return
            }
            // Returning from the browser or rebuilding the tab bar must not
            // discard an active approval challenge or its partially typed code.
            guard request == nil, !loaded else { return }
            #if DEBUG && targetEnvironment(simulator)
            if OfflinePeer.preview("APPROVAL") {
                loaded = true
                request = LoginRequest(verifier: "offline-preview-only")
                return
            }
            #endif
            await load()
        }
    }

    private var serverSignIn: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Sign in to your server").font(.title2.bold())
            Text(verbatim: session.form.endpoint).foregroundStyle(Color.peerMuted)
            TextField("HTTPS account URL", text: $address).keyboardType(.URL)
                .textInputAutocapitalization(.never).autocorrectionDisabled().fieldStyle(false)
            TextField("Username", text: $username).textInputAutocapitalization(.never).accessibilityIdentifier("custom.username")
                .autocorrectionDisabled().fieldStyle(false)
            SecureField("Password", text: $password).privacySensitive().fieldStyle(false)
            Button("Sign in") {
                guard !AppRuntime.offline else { return }
                account.loginCustom(address: address, username: username, password: password)
                password = ""
            }.buttonStyle(PeerActionStyle())
                .disabled(account.busy || username.isEmpty || password.isEmpty || address.isEmpty)
            Button("Use default") { session.saveServer("") }.frame(minHeight: 44).accessibilityIdentifier("custom.official")
        }
    }

    private func profile(_ user: AccountProfile) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(user.name, systemImage: "person.crop.circle.fill").font(.headline)
            Text(verbatim: account.custom == nil ? user.id : session.form.endpoint)
                .font(.caption.monospaced()).foregroundStyle(Color.peerMuted).textSelection(.enabled)
            if account.custom == nil && user.signalCredential == nil {
                Text("Cannot verify the official server yet. Try again in a minute.")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            }
            if let plan = user.membership {
                Text(plan.vip ? "VIP membership" : "Free plan").font(.headline).foregroundStyle(Color.peerAction)
                if plan.vip && plan.expires_at > 0 {
                    LabeledContent("Expires", value: Date(timeIntervalSince1970: Double(plan.expires_at)).formatted(date: .abbreviated, time: .omitted))
                }
                if plan.unlimited {
                    Text("Unlimited VIP relay")
                } else {
                    LabeledContent("Relay left this month") {
                        Text(verbatim: String(format: "%.2f / %.0f GB", Double(plan.remaining_bytes) / 1000000000,
                                              Double(plan.monthly_bytes) / 1000000000))
                    }
                }
                Text("P2P is preferred and uses no relay data.").font(.footnote).foregroundStyle(Color.peerMuted)
            }
            Button(role: .destructive) { confirmingSignOut = true } label: {
                Text("Sign out on this device").frame(minHeight: 44)
            }
            .confirmationDialog("Sign out on this device?", isPresented: $confirmingSignOut,
                                titleVisibility: .visible) {
                Button("Sign out on this device", role: .destructive) { account.logout() }
                Button("Cancel", role: .cancel) {}
            }
        }
    }

    private var signIn: some View {
        VStack(alignment: .leading, spacing: 12) {
            if loading || !loaded {
                ProgressView("Checking sign-in options…").frame(minHeight: 44)
            } else {
                if methods?.sms == true { SMSSignIn(active: $verifying) }
                if methods?.wechat == true && !verifying {
                    let title = String(localized: "Sign in with WeChat")
                    Button(action: start) {
                        Label(title, systemImage: "arrow.up.right.square")
                            .font(.body.weight(.semibold)).frame(maxWidth: .infinity)
                    }.buttonStyle(PeerActionStyle(subtle: methods?.sms == true))
                } else if methods?.sms != true && signInError == nil {
                    Label("Sign-in unavailable.", systemImage: "exclamationmark.circle")
                        .foregroundStyle(Color.peerWarning)
                }
                if let signInError {
                    Text(signInError).foregroundStyle(Color.peerWarning)
                }
                if failed {
                    Label("Unable to open peerdesk.cn.", systemImage: "exclamationmark.circle")
                        .foregroundStyle(Color.peerWarning)
                }
                if methods?.sms != true {
                    Button { Task { await load() } } label: {
                        Label("Refresh sign-in options", systemImage: "arrow.clockwise")
                            .frame(minHeight: 44)
                    }
                }
            }
        }
    }

    private func approval(_ pending: LoginRequest) -> some View {
        let invalid = code.count > 8 || code.contains { !$0.isASCII || !$0.isNumber }
        return VStack(alignment: .leading, spacing: 14) {
            Text("Match these six characters on peerdesk.cn before approving this device.")
            Text(verbatim: pending.prefix)
                .font(.title.monospaced().bold()).tracking(3)
                .lineLimit(1).minimumScaleFactor(0.72)
                .accessibilityLabel(Text(verbatim: pending.prefix.map(String.init).joined(separator: " ")))
                .foregroundStyle(Color.peerAction)
            Divider()
            Text("8-digit approval code").font(.subheadline.weight(.medium))
            HStack(spacing: 8) {
                HStack(spacing: 0) {
                    SecureField("8-digit approval code", text: $code)
                        .keyboardType(.numberPad)
                        .privacySensitive()
                        .focused($enteringCode)
                        .submitLabel(.go)
                        .onSubmit { approve(pending) }
                        .accessibilityIdentifier("account.code")
                    if !code.isEmpty {
                        Button {
                            code = ""
                            enteringCode = true
                        } label: {
                            Image(systemName: "xmark.circle.fill").toolGlyph().toolTarget()
                        }
                        .foregroundStyle(Color.peerMuted)
                        .accessibilityLabel("Clear approval code")
                        .accessibilityIdentifier("account.clear")
                    }
                }
                .padding(.leading, 12).padding(.trailing, code.isEmpty ? 12 : 4)
                .frame(minHeight: 52).inputSurface(focused: enteringCode, warning: invalid)
                Button { approve(pending) } label: {
                    if typeSize >= .xxLarge {
                        Image(systemName: "arrow.right").toolGlyph()
                    } else {
                        Text("Sign in").font(.body.weight(.semibold)).fixedSize()
                    }
                }
                .buttonStyle(PeerActionStyle())
                .disabled(!LoginRequest.valid(code))
                .accessibilityLabel("Sign in")
                .accessibilityIdentifier("account.approve")
            }
            if invalid {
                Label("Enter exactly 8 digits.", systemImage: "exclamationmark.circle")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            }
            Text("Enter the 8 digits from the website within 3 minutes. SMS codes cannot approve this device.")
                .font(.footnote).foregroundStyle(Color.peerMuted)
        }
    }

    private func approve(_ pending: LoginRequest) {
        guard !account.busy, LoginRequest.valid(code), request?.url == pending.url else { return }
        if !AppRuntime.offline { account.login(pending, code: code) }
        cancel()
    }

    private func load() async {
        guard !loading else { return }
        loading = true
        defer { loading = false; loaded = true }
        failed = false
        #if DEBUG && targetEnvironment(simulator)
        if OfflinePeer.preview("SMS") {
            methods = LoginMethods(sms: true, wechat: false)
            return
        }
        #endif
        guard !AppRuntime.offline else { return }
        methods = nil
        signInError = nil
        do { methods = try await AccountAPI.send("auth/methods") }
        catch AccountError.secureConnection { signInError = AccountError.secureConnectionMessage }
        catch { signInError = String(localized: "Sign-in unavailable.") }
    }

    private func start() {
        failed = false
        guard !AppRuntime.offline, let new = try? LoginRequest.make() else { failed = true; return }
        request = new
        openURL(new.url) { opened in
            if !opened, request?.url == new.url {
                cancel()
                failed = true
            }
        }
    }

    private func cancel() {
        enteringCode = false
        code = ""
        request = nil
        verifying = false
        signInError = nil
    }
}

private struct StartSelfHosted: View {
    @EnvironmentObject private var session: Session
    @State private var address = ""
    @FocusState private var focused: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                TextField("Server address", text: $address)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                    .focused($focused).fieldStyle(focused).accessibilityIdentifier("network.server")
                if !address.isEmpty && invalidCustomAddress(address) {
                    Text("Enter the hostname or IP address of your own server.")
                        .font(.footnote).foregroundStyle(Color.peerWarning)
                } else {
                    Text(verbatim: "server.example.com:4433").font(.footnote).foregroundStyle(Color.peerMuted)
                }
                Text("Next, enter the HTTPS account URL and sign in with the account created during installation.")
                    .font(.callout).foregroundStyle(Color.peerMuted)
                Button { session.saveServer(address) } label: { Label("Save", systemImage: "checkmark") }
                    .buttonStyle(PeerActionStyle()).accessibilityIdentifier("network.save")
                    .disabled(invalidCustomAddress(address))
            }
            .frame(maxWidth: 480, alignment: .leading).padding(20).frame(maxWidth: .infinity)
        }
        .background(Color.peerBackground)
        .navigationTitle("Use a self-hosted server")
        .navigationBarTitleDisplayMode(.inline)
    }
}
