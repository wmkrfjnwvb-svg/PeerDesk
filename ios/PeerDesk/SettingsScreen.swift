import SwiftUI

private enum SettingsPage: String, CaseIterable, Identifiable {
    case general, device, network, about
    var id: String { rawValue }

    var label: LocalizedStringKey {
        switch self {
        case .general: return "General"
        case .device: return "This device"
        case .network: return "Network"
        case .about: return "About"
        }
    }
}

struct SettingsScreen: View {
    @ObservedObject var session: Session
    @EnvironmentObject private var account: Account
    @AppStorage("appearance") private var appearance = "system"
    @State private var page = SettingsPage.general
    @State private var confirmRecent = false
    @State private var confirmPasswords = false
    @State private var server = ""
    @State private var saved = false
    @State private var update: UpdateCheck?
    @State private var checking = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                ForEach(SettingsPage.allCases) { item in
                    Button {
                        page = item
                    } label: {
                        Text(item.label).font(.subheadline.weight(item == page ? .semibold : .regular))
                            .foregroundStyle(item == page ? Color.accentColor : Color.secondary)
                            .multilineTextAlignment(.center)
                            .frame(maxWidth: .infinity, minHeight: 46)
                            .padding(.horizontal, 2)
                            .overlay(alignment: .bottom) {
                                if item == page { Capsule().fill(.tint).frame(width: 34, height: 3) }
                            }
                            .contentShape(Rectangle())
                    }
                    .accessibilityAddTraits(item == page ? .isSelected : [])
                }
            }.padding(.horizontal, 12).background(Color(uiColor: .systemBackground))
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch page {
                    case .general: general
                    case .device: device
                    case .network: network
                    case .about: about
                    }
                }.frame(maxWidth: 600).padding(18).frame(maxWidth: .infinity)
            }.id(page).scrollDismissesKeyboard(.interactively)
        }
        .background(Color(uiColor: .systemGroupedBackground))
        .navigationTitle("Settings")
        .onAppear { server = session.form.endpoint }
        .onChange(of: session.form.endpoint) { _, value in server = value }
    }

    private var general: some View {
        VStack(alignment: .leading, spacing: 16) {
            NavigationLink { AccountScreen() } label: {
                HStack(spacing: 14) {
                    Image(systemName: "person.crop.circle.fill").font(.largeTitle).foregroundStyle(.tint)
                    VStack(alignment: .leading, spacing: 4) {
                        if let user = account.profile {
                            Text(verbatim: user.name).font(.headline).foregroundStyle(.primary)
                            Text("Account devices").font(.footnote).foregroundStyle(.secondary)
                        } else {
                            Text("Sign in").font(.headline).foregroundStyle(.primary)
                            Text("Sign in to sync your devices.").font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right").font(.footnote).foregroundStyle(.secondary)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).card()
            VStack(alignment: .leading, spacing: 14) {
                caption("Appearance", "circle.lefthalf.filled")
                Picker("Appearance", selection: $appearance) {
                    Text("System").tag("system")
                    Text("Light").tag("light")
                    Text("Dark").tag("dark")
                }.pickerStyle(.segmented)
            }.card()
            VStack(alignment: .leading, spacing: 10) {
                caption("Touch gestures", "hand.tap")
                Text("Touch instructions").font(.subheadline).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }.card()
        }
    }

    private var device: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 12) {
                caption("This device", "iphone")
                Text("Use this device to control another device, open a terminal or transfer files.")
                    .font(.subheadline).foregroundStyle(.secondary)
                Divider()
                Text("iOS does not allow remote control of other apps on this device.")
                    .font(.footnote).foregroundStyle(.secondary)
            }.frame(maxWidth: .infinity, alignment: .leading).card()
            VStack(alignment: .leading, spacing: 10) {
                caption("Privacy", "lock.shield")
                Text("Remembered passwords stay in this device’s Keychain and are not synced with your account.")
                    .font(.footnote).foregroundStyle(.secondary)
                Button("Forget saved passwords", role: .destructive) {
                    confirmPasswords = true
                }.frame(minHeight: 44)
                    .confirmationDialog("Forget passwords on this device?", isPresented: $confirmPasswords) {
                        Button("Forget saved passwords", role: .destructive) { session.forgetPasswords() }
                    }
                if !session.passwordNotice.isEmpty {
                    Text(session.passwordNotice).font(.footnote).foregroundStyle(.orange)
                }
                Divider()
                HStack {
                    Button("Clear recent devices", role: .destructive) { confirmRecent = true }
                        .disabled(session.history.devices.isEmpty)
                        .confirmationDialog("Clear recent devices?", isPresented: $confirmRecent) {
                            Button("Clear recent devices", role: .destructive) {
                                for item in session.history.devices { session.remove(item) }
                            }
                        }
                    Spacer()
                    Text(verbatim: "\(session.history.devices.count)").foregroundStyle(.secondary)
                }.frame(minHeight: 44)
            }.card()
        }
    }

    private var network: some View {
        VStack(alignment: .leading, spacing: 14) {
            caption("PeerDesk server", "server.rack")
            TextField("Server address", text: $server)
                .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                .fieldStyle(false).onChange(of: server) { _, _ in saved = false }
            Text("Leave blank to use the PeerDesk server.").font(.subheadline).foregroundStyle(.secondary)
            Text("Account services always use peerdesk.cn.").font(.footnote).foregroundStyle(.secondary)
            HStack {
                Button {
                    session.saveServer(server)
                    saved = true
                } label: {
                    Label("Save", systemImage: "checkmark").frame(minHeight: 32)
                }.buttonStyle(.borderedProminent)
                    .disabled(server.utf8.contains(0))
                Button("Use default") { server = "" }.frame(minHeight: 44)
                Spacer()
            }
            if saved { Label("Saved", systemImage: "checkmark.circle.fill").font(.footnote).foregroundStyle(.green) }
        }.card()
    }

    private var about: some View {
        VStack(alignment: .leading, spacing: 16) {
            Brand()
            let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "—"
            let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "—"
            LabeledContent("Version") { Text(verbatim: "\(version) (\(build))").monospacedDigit() }
            Divider()
            Button {
                checking = true
                update = nil
                Task {
                    update = await StoreUpdate.check()
                    checking = false
                }
            } label: {
                HStack(spacing: 10) {
                    Label("Check for updates", systemImage: "arrow.clockwise")
                    if checking { ProgressView() }
                }.frame(maxWidth: .infinity, minHeight: 34)
            }.buttonStyle(.borderedProminent).disabled(checking)
            if let update {
                switch update {
                case .available(let release):
                    if let url = release.url {
                        Link(destination: url) {
                            Label("Update in App Store", systemImage: "arrow.down.circle")
                            Text(verbatim: " \(release.version)")
                        }
                    }
                case .current: Text("You’re up to date.").font(.footnote).foregroundStyle(.secondary)
                case .notFromStore:
                    Text("This build uses its original installation channel for updates.")
                        .font(.footnote).foregroundStyle(.secondary)
                case .unavailable:
                    Text("Could not verify an update. Try again later.")
                        .font(.footnote).foregroundStyle(.secondary)
                }
            }
            if let url = URL(string: "https://peerdesk.ai") {
                Link(destination: url) {
                    HStack {
                        Label("Website", systemImage: "globe")
                        Spacer()
                        Text(verbatim: "peerdesk.ai").font(.subheadline)
                        Image(systemName: "arrow.up.right")
                    }.frame(minHeight: 44)
                }
            }
        }.card()
    }

    private func caption(_ title: LocalizedStringKey, _ icon: String) -> some View {
        Label { Text(title).font(.headline) } icon: { Image(systemName: icon).foregroundStyle(.tint) }
    }
}
