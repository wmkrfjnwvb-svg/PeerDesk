import SwiftUI

struct AccountScreen: View {
    @EnvironmentObject private var account: Account
    @Environment(\.openURL) private var openURL
    @State private var methods: LoginMethods?
    @State private var loading = false
    @State private var request: LoginRequest?
    @State private var code = ""
    @State private var failed = false
    @State private var confirmingSignOut = false

    var body: some View {
        Form {
            if let user = account.profile {
                Section {
                    Label(user.name, systemImage: "person.crop.circle.fill")
                    Text(verbatim: user.id).font(.caption.monospaced())
                    Button("Sign out on this device", role: .destructive) { confirmingSignOut = true }
                        .confirmationDialog("Sign out on this device?", isPresented: $confirmingSignOut,
                                            titleVisibility: .visible) {
                            Button("Sign out on this device", role: .destructive) { account.logout() }
                            Button("Cancel", role: .cancel) {}
                        }
                }
            } else if let request {
                Section {
                    Text("Match these six characters on peerdesk.cn before approving this device.")
                    Text(verbatim: request.prefix).font(.title.monospaced().bold())
                    VStack(alignment: .leading, spacing: 6) {
                        Text("8-digit approval code").font(.subheadline.weight(.medium))
                        SecureField("8-digit approval code", text: $code).keyboardType(.numberPad)
                            .privacySensitive()
                    }
                    Text("Enter the website approval code, not the SMS code. It expires in 3 minutes.")
                        .font(.footnote).foregroundStyle(Color.peerMuted)
                    Button("Sign in") {
                        account.login(request, code: code)
                        cancel()
                    }.disabled(!LoginRequest.valid(code))
                    Button("Cancel", role: .cancel) { cancel() }
                }
            } else {
                Section {
                    if loading {
                        ProgressView("Checking sign-in options…")
                    } else {
                        if let title = methods?.title {
                            Button(title) { start() }
                        } else {
                            Label("Sign-in unavailable.", systemImage: "exclamationmark.circle")
                                .foregroundStyle(Color.peerWarning)
                        }
                        Button("Refresh sign-in options") { Task { await load() } }
                    }
                    if failed {
                        Label("Unable to open peerdesk.cn.", systemImage: "exclamationmark.circle")
                            .foregroundStyle(Color.peerWarning)
                    }
                }
            }
            if account.busy { ProgressView() }
            if let message = account.message { Text(message).foregroundStyle(Color.peerMuted) }
            Text("Sign in on multiple devices to share your account list. Connecting still requires remote authorization.")
                .font(.footnote).foregroundStyle(Color.peerMuted)
        }
        .scrollContentBackground(.hidden)
        .background(Color.peerBackground)
        .disabled(account.busy)
        .navigationTitle("Account")
        .task(id: account.profile?.session) {
            cancel()
            methods = nil
            if account.profile == nil { await load() }
        }
    }

    private func load() async {
        guard !AppRuntime.offline, !loading else { return }
        loading = true
        failed = false
        methods = try? await AccountAPI.send("auth/methods")
        loading = false
    }

    private func start() {
        failed = false
        guard let new = try? LoginRequest.make() else { failed = true; return }
        request = new
        openURL(new.url) { opened in
            if !opened, request?.url == new.url {
                cancel()
                failed = true
            }
        }
    }

    private func cancel() {
        code = ""
        request = nil
    }
}
