import SwiftUI

struct AccountScreen: View {
    @EnvironmentObject private var account: Account
    @EnvironmentObject private var session: Session
    @State private var phone = ""
    @State private var sms: SMSChallenge?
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
                    SettingsScreen(session: session, network: true)
                } label: {
                    Label("Use a self-hosted server", systemImage: "server.rack").frame(minHeight: 44)
                }
                Divider()
                Text("Sign in on multiple devices to share your account list. Connecting still requires remote authorization.")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
            }
            .frame(maxWidth: 560, alignment: .leading)
            .padding(20)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Color.peerBackground)
        .disabled(account.busy)
        .navigationTitle("Account")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if request != nil {
                ToolbarItem(placement: .primaryAction) {
                    Button("Cancel", action: cancel)
                }
            }
        }
        .task(id: account.profile?.session) {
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

    private func profile(_ user: AccountProfile) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(user.name, systemImage: "person.crop.circle.fill").font(.headline)
            Text(verbatim: user.id).font(.caption.monospaced()).foregroundStyle(Color.peerMuted)
                .textSelection(.enabled)
            if user.signalCredential == nil {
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
                if methods?.sms == true {
                    if let sms {
                        SecureField("6-digit SMS code", text: $code)
                            .textContentType(.oneTimeCode).keyboardType(.numberPad)
                            .privacySensitive().focused($enteringCode).fieldStyle(enteringCode)
                        Button("Sign in") {
                            account.login(sms, code: code)
                            code = ""
                            enteringCode = false
                        }.buttonStyle(PeerActionStyle()).disabled(!SMSChallenge.validCode(code))
                        Button("Change number or resend", action: cancel).frame(minHeight: 44)
                    } else {
                        TextField("Mobile number (+86)", text: $phone).keyboardType(.phonePad)
                            .textContentType(.telephoneNumber).privacySensitive().fieldStyle(false)
                        Button("Send code") {
                            let number = phone
                            Task { await sendCode(number) }
                        }.buttonStyle(PeerActionStyle()).disabled(!SMSChallenge.validPhone(phone))
                    }
                }
                if methods?.wechat == true && sms == nil {
                    let title = String(localized: "Sign in with WeChat")
                    Button(action: start) {
                        Label(title, systemImage: "arrow.up.right.square")
                            .font(.body.weight(.semibold)).frame(maxWidth: .infinity)
                    }.buttonStyle(PeerActionStyle())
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
                Button { Task { await load() } } label: {
                    Label("Refresh sign-in options", systemImage: "arrow.clockwise")
                        .frame(minHeight: 44)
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

    private func sendCode(_ number: String) async {
        guard SMSChallenge.validPhone(number), !loading, !AppRuntime.offline else { return }
        loading = true
        defer { loading = false }
        signInError = nil
        do {
            let result: SMSChallenge = try await AccountAPI.send("auth/sms/send", "POST", body: ["phone": number])
            guard !result.challenge.isEmpty else { throw AccountError.invalid }
            sms = result
            enteringCode = true
        } catch AccountError.secureConnection {
            signInError = AccountError.secureConnectionMessage
        } catch {
            signInError = String(localized: "Check the number or try again in a minute.")
        }
    }

    private func load() async {
        guard !loading else { return }
        loading = true
        defer { loading = false; loaded = true }
        failed = false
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
        sms = nil
        signInError = nil
        if account.profile != nil { phone = "" }
    }
}
