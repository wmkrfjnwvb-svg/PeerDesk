import SwiftUI

struct AccountScreen: View {
    @EnvironmentObject private var account: Account
    @Environment(\.openURL) private var openURL
    @State private var methods: LoginMethods?
    @State private var loading = false
    @State private var request: LoginRequest?
    @State private var code = ""
    @State private var failed = false

    var body: some View {
        Form {
            if let user = account.profile {
                Section {
                    Label(user.name, systemImage: "person.crop.circle.fill")
                    Text(verbatim: user.id).font(.caption.monospaced())
                    Button("Sign out on this device", role: .destructive) { account.logout() }
                }
            } else if let request {
                Section {
                    Text("Match these six characters on peerdesk.cn before approving this device.")
                    Text(verbatim: request.prefix).font(.title.monospaced().bold())
                    SecureField("8-digit approval code", text: $code).keyboardType(.numberPad)
                    Text("Enter the website approval code, not the SMS code. It expires in 3 minutes.")
                        .font(.footnote).foregroundStyle(.secondary)
                    Button("Sign in") {
                        account.login(request, code: code)
                        cancel()
                    }.disabled(!LoginRequest.valid(code))
                    Button("Cancel", role: .cancel) { cancel() }
                }
            } else {
                Section {
                    if loading {
                        ProgressView()
                    } else {
                        if let title = methods?.title {
                            Button(title) { start() }
                        } else {
                            Text("Sign-in unavailable.")
                        }
                        Button("Refresh sign-in options") { Task { await load() } }
                    }
                    if failed { Text("Unable to open peerdesk.cn.") }
                }
            }
            if account.busy { ProgressView() }
            if let message = account.message { Text(message).foregroundStyle(.secondary) }
            Text("Sign in on multiple devices to share your account list. Connecting still requires remote authorization.")
                .font(.footnote).foregroundStyle(.secondary)
        }
        .disabled(account.busy)
        .navigationTitle("Account")
        .task(id: account.profile?.session) {
            cancel()
            methods = nil
            if account.profile == nil { await load() }
        }
    }

    private func load() async {
        guard !loading else { return }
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
