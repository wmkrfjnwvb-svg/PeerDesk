import SwiftUI

/// The sheet asks for a product choice. iOS remains responsible for system permissions.
struct PrivacyWelcome: View {
    let choose: (PrivacyChoice) -> Void
    @State private var reviewing: Bool

    init(choice: PrivacyChoice, choose: @escaping (PrivacyChoice) -> Void) {
        self.choose = choose
        _reviewing = State(initialValue: choice.needsDecision)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Brand().padding(.bottom, 8)
                    Text("Remote access is paused").font(.title2.bold())
                    Text("You can review how PeerDesk uses your data offline. Sign-in, remote connections and update checks are paused.")
                        .font(.body).foregroundStyle(Color.peerMuted)
                    Button { reviewing = true } label: {
                        Text("Review privacy choices").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(PeerActionStyle())
                    .accessibilityIdentifier("privacy.review")
                    NavigationLink("Privacy and permissions") { PrivacyDetails() }.frame(minHeight: 44)
                }.frame(maxWidth: 480, alignment: .leading)
                    .padding(.horizontal, 24).padding(.vertical, 36)
                    .frame(maxWidth: .infinity)
            }
            .background(Color.peerBackground)
        }
        .sheet(isPresented: $reviewing) {
            NavigationStack {
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        Text("Your privacy in PeerDesk").font(.title2.bold()).accessibilityAddTraits(.isHeader)
                        Text("When you sign in, PeerDesk verifies your account and syncs your device list. SMS sign-in sends your number to our SMS provider.")
                        Text("Connecting uses network addresses and device codes to reach the device you choose. iOS asks separately if local network access is needed.")
                        Text("You choose which files to transfer. Saving a remote password is optional.")
                        NavigationLink {
                            PrivacyDetails()
                        } label: {
                            HStack(spacing: 8) {
                                Text("Privacy and permissions").font(.body.weight(.medium))
                                Image(systemName: "chevron.right").font(.footnote)
                            }.frame(minHeight: 44)
                        }.accessibilityIdentifier("privacy.details")
                        VStack(spacing: 4) {
                            Button {
                                reviewing = false
                                choose(.accepted)
                            } label: {
                                Text("Agree and continue").font(.body.weight(.semibold)).frame(maxWidth: .infinity)
                            }.buttonStyle(PeerActionStyle()).accessibilityIdentifier("privacy.agree")
                            Button {
                                reviewing = false
                                choose(.declined)
                            } label: {
                                Text("Not now").frame(maxWidth: .infinity, minHeight: 44)
                            }.accessibilityIdentifier("privacy.decline")
                        }
                    }
                    .frame(maxWidth: 480, alignment: .leading).padding(24).frame(maxWidth: .infinity)
                }
                .navigationBarTitleDisplayMode(.inline)
                .background(Color.peerBackground)
            }
            .interactiveDismissDisabled()
        }
    }
}

struct PrivacyDetails: View {
    var withdraw: (() -> Void)?
    var canWithdraw = false
    @State private var confirming = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                entry("Account and sign-in",
                      "SMS sign-in uses your phone number and code. Alibaba Cloud delivers the message. PeerDesk does not read your messages. A refresh token in Keychain keeps you signed in.")
                entry("Connecting to a device",
                      "PeerDesk exchanges network addresses and device codes to try a direct connection. If a relay is needed, the server tracks relay use for your plan. A self-hosted server is operated by its administrator.")
                entry("Remote sessions",
                      "Screen content, control input, terminal commands and file transfers travel between the connected devices. Only connect to devices you trust.")
                entry("Local network",
                      "iOS may ask to reach a computer or server on the same network. If you decline, local connections may fail. You can change this later in iOS Settings.")
                entry("Files you choose",
                      "Use the system picker to select a file. PeerDesk stages a temporary copy for transfer and asks you to confirm the upload. Downloads go to the destination you choose.")
                    .accessibilityIdentifier("privacy.files")
                entry("Devices and saved passwords",
                      "Your account syncs device names, codes and favorites. Your device type and last activity identify login sessions. If you remember a remote password, the selected account server stores it encrypted with the remote device fingerprint.")
                entry("On this device",
                      "Recent connections and preferences stay on this device. App Store builds may contact Apple to check for updates. Your privacy choice does not grant system permissions.")
                if let url = URL(string: "https://peerdesk.cn/privacy") {
                    Link(destination: url) {
                        Label("Open full privacy policy", systemImage: "arrow.up.right.square")
                            .frame(minHeight: 44)
                    }.disabled(AppRuntime.offline)
                }
                if let withdraw {
                    Divider()
                    Button("Withdraw consent", role: .destructive) { confirming = true }
                        .frame(minHeight: 44).disabled(!canWithdraw)
                        .accessibilityIdentifier("privacy.withdraw")
                        .confirmationDialog("Pause remote access?", isPresented: $confirming, titleVisibility: .visible) {
                            Button("Withdraw consent", role: .destructive) { if canWithdraw { withdraw() } }
                            Button("Cancel", role: .cancel) {}
                        } message: {
                            Text("Account sync, remote access and update checks will pause. This does not sign you out or delete data. You can agree again later.")
                        }
                }
            }
            .frame(maxWidth: 520, alignment: .leading)
            .padding(20).frame(maxWidth: .infinity)
        }
        .navigationTitle("Privacy and permissions")
        .navigationBarTitleDisplayMode(.inline)
        .background(Color.peerBackground)
    }

    private func entry(_ title: LocalizedStringKey, _ detail: LocalizedStringKey) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.headline).accessibilityAddTraits(.isHeader)
            Text(detail).font(.body).foregroundStyle(Color.peerMuted)
        }.accessibilityElement(children: .combine)
    }
}
