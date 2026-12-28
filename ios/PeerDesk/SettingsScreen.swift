import SwiftUI
import UIKit

private enum SettingsPage: String, CaseIterable, Identifiable {
    case general, device, network, about
    var id: String { rawValue }

    var label: LocalizedStringKey {
        switch self {
        case .general: return "General"
        case .device: return "Device permissions"
        case .network: return "Network"
        case .about: return "About"
        }
    }
}

struct SettingsScreen: View {
    @ObservedObject var session: Session
    @EnvironmentObject private var account: Account
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass
    @FocusState private var editingAddress: Bool
    @AppStorage("reduceMotion") private var reduceMotion = false
    @AppStorage("appearance") private var appearance = "system"
    @State private var page = SettingsPage.general
    @State private var confirmRecent = false
    @State private var confirmPasswords = false
    @State private var server = ""
    @State private var appliedServer: String?
    @State private var customServer = false
    @State private var saved = false
    @State private var update: UpdateCheck?
    @State private var checking = false

    var body: some View {
        let compact = heightClass == .compact || typeSize.isAccessibilitySize
        VStack(spacing: 0) {
            if !compact { tabs }
            ScrollView {
                if compact { tabs }
                VStack(alignment: .leading, spacing: 16) {
                    switch page {
                    case .general: general
                    case .device: device
                    case .network: network
                    case .about: about
                    }
                }.frame(maxWidth: 720).padding(.horizontal, 16).padding(.vertical, 12).frame(maxWidth: .infinity)
            }.id(page).scrollDismissesKeyboard(.interactively)
        }
        .modifier(MainPageBackground())
        .background(Color.peerBackground)
        .navigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: session.form.endpoint, initial: true) { _, value in
            // A tab change may rerun the initial callback. Only a different
            // active server should replace unsaved network settings.
            guard appliedServer != value else { return }
            appliedServer = value
            server = value
            saved = false
            customServer = !value.isEmpty
        }
    }

    private var tabs: some View {
        VStack(spacing: 0) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 0) {
                    ForEach(SettingsPage.allCases) { tab($0) }
                }
                Grid(horizontalSpacing: 4, verticalSpacing: 4) {
                    GridRow { tab(.general); tab(.device) }
                    GridRow { tab(.network); tab(.about) }
                }
            }.frame(maxWidth: 760).padding(.horizontal, 16)
            Divider()
        }.background(Color.peerSurface)
    }

    private func tab(_ item: SettingsPage) -> some View {
        Button {
            editingAddress = false
            page = item
        } label: {
            Text(item.label).font(.subheadline.weight(item == page ? .semibold : .regular))
                .foregroundStyle(item == page ? Color.peerAction : Color.peerMuted)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 6).padding(.vertical, 10)
                .frame(maxWidth: .infinity, minHeight: 44)
                .overlay(alignment: .bottom) {
                    if item == page { Rectangle().fill(Color.peerAction).frame(height: 2) }
                }
                .contentShape(Rectangle())
        }
        .accessibilityAddTraits(item == page ? .isSelected : [])
    }

    private func theme(_ title: LocalizedStringKey, id: String) -> some View {
        let selected = appearance == id
        return Button {
            appearance = id
        } label: {
            Text(title).font(.subheadline.weight(selected ? .semibold : .regular))
                .padding(.horizontal, 4)
            .frame(maxWidth: .infinity, minHeight: 44)
            .foregroundStyle(selected ? Color.peerInk : Color.peerMuted)
            .background {
                if selected {
                    RoundedRectangle(cornerRadius: 7).fill(Color.peerSurface)
                        .shadow(color: .black.opacity(0.12), radius: 2, y: 1)
                }
            }
            .modifier(SelectionOutline(selected: selected))
            .contentShape(Rectangle())
        }.accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var general: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let link = URL(string: UIApplication.openSettingsURLString) {
                Link(destination: link) {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Language").font(.subheadline.weight(.semibold)).foregroundStyle(Color.peerInk)
                            Text("Interface language").font(.caption).foregroundStyle(Color.peerMuted)
                        }
                        Spacer(minLength: 0)
                        HStack(spacing: 6) {
                            Text(verbatim: Locale.current.localizedString(forIdentifier: Bundle.main.preferredLocalizations.first ?? "en") ?? "—")
                                .font(.subheadline).lineLimit(1)
                            Image(systemName: "arrow.up.right").font(.caption)
                        }
                        .foregroundStyle(Color.peerInk).padding(.horizontal, 10).frame(minHeight: 44)
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.peerLine))
                    }
                }.disabled(AppRuntime.offline).padding(.vertical, 4)
            }
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Appearance").font(.subheadline.weight(.semibold)).foregroundStyle(Color.peerInk)
                    Text("Choose the app color scheme").font(.caption).foregroundStyle(Color.peerMuted)
                }
                let layout = typeSize >= .xxLarge
                    ? AnyLayout(VStackLayout(spacing: 4)) : AnyLayout(HStackLayout(spacing: 4))
                layout {
                    theme("Light", id: "light")
                    theme("Dark", id: "dark")
                    theme("System", id: "system")
                }
                .padding(4)
                .background(Color.peerInset, in: RoundedRectangle(cornerRadius: 10))
            }.card()
            Toggle(isOn: $reduceMotion) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Reduce motion").font(.subheadline.weight(.semibold)).foregroundStyle(Color.peerInk)
                    Text("Limit toolbar and transition animations.").font(.caption).foregroundStyle(Color.peerMuted)
                }
            }.card()
            NavigationLink { AccountScreen() } label: {
                HStack(spacing: 14) {
                    Image(systemName: "person.crop.circle").font(.title2).frame(width: 24)
                    VStack(alignment: .leading, spacing: 4) {
                        if let user = account.profile {
                            Text(verbatim: user.name).font(.headline).foregroundStyle(.primary)
                            Text("Account devices").font(.footnote).foregroundStyle(Color.peerMuted)
                        } else {
                            Text("Sign in").font(.headline).foregroundStyle(.primary)
                            Text("Sign in to sync your devices.").font(.footnote).foregroundStyle(Color.peerMuted)
                        }
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right").font(.footnote).foregroundStyle(Color.peerMuted)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).card()
            VStack(alignment: .leading, spacing: 10) {
                caption("Touch gestures", "hand.tap")
                TouchGuide()
                    .frame(maxWidth: .infinity, alignment: .leading)
            }.card()
        }
    }

    private var device: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 12) {
                caption("This device", "iphone")
                Text("Use this device to control another device, open a terminal or transfer files.")
                    .font(.subheadline).foregroundStyle(Color.peerMuted)
                Divider()
                Text("iOS does not allow remote control of other apps on this device.")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
            }.frame(maxWidth: .infinity, alignment: .leading).card()
            VStack(alignment: .leading, spacing: 10) {
                caption("Privacy", "lock.shield")
                Text("Remembered passwords stay in this device’s Keychain and are not synced with your account.")
                    .font(.footnote).foregroundStyle(Color.peerMuted)
                Button(role: .destructive) { confirmPasswords = true } label: {
                    Text("Forget saved passwords").frame(minHeight: 44)
                }
                .confirmationDialog("Forget passwords on this device?", isPresented: $confirmPasswords,
                                    titleVisibility: .visible) {
                    Button("Forget saved passwords", role: .destructive) { session.forgetPasswords() }
                    Button("Cancel", role: .cancel) {}
                }
                if !session.passwordNotice.isEmpty {
                    Text(session.passwordNotice).font(.footnote).foregroundStyle(Color.peerWarning)
                }
                Divider()
                HStack {
                    Button(role: .destructive) { confirmRecent = true } label: {
                        Text("Clear recent devices").frame(minHeight: 44)
                    }
                    .disabled(session.history.devices.isEmpty)
                    .confirmationDialog("Clear recent devices?", isPresented: $confirmRecent,
                                        titleVisibility: .visible) {
                        Button("Clear recent devices", role: .destructive) {
                            for item in session.history.devices { session.remove(item) }
                        }
                        Button("Cancel", role: .cancel) {}
                    }
                    Spacer()
                    Text(verbatim: "\(session.history.devices.count)").foregroundStyle(Color.peerMuted)
                }.frame(minHeight: 44)
            }.card()
        }
    }

    private var nextServer: String {
        customServer ? server.trimmingCharacters(in: .whitespacesAndNewlines) : ""
    }

    private var canSaveServer: Bool {
        !customServer || (!nextServer.isEmpty && !nextServer.utf8.contains(0))
    }

    private func saveServer() {
        guard canSaveServer else { return }
        editingAddress = false
        server = nextServer
        session.saveServer(server)
        appliedServer = session.form.endpoint
        saved = true
    }

    private var network: some View {
        VStack(alignment: .leading, spacing: 14) {
            Toggle(isOn: $customServer) {
                HStack(spacing: 12) {
                    Image(systemName: "network").frame(width: 24)
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Use a custom server").font(.body.weight(.medium))
                        Text("Network").font(.footnote).foregroundStyle(Color.peerMuted)
                    }
                }
            }
            .frame(minHeight: 52)
            .accessibilityIdentifier("network.custom")
            .onChange(of: customServer) { _, enabled in
                saved = false
                if !enabled { editingAddress = false }
            }
            if customServer {
                TextField("Server address", text: $server)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                    .focused($editingAddress).fieldStyle(editingAddress)
                    .submitLabel(.done).onSubmit(saveServer)
                    .onChange(of: server) { _, value in if value != session.form.endpoint { saved = false } }
                    .accessibilityIdentifier("network.server")
            } else {
                Label("PeerDesk server", systemImage: "server.rack")
                    .font(.subheadline).foregroundStyle(Color.peerMuted)
            }
            if !canSaveServer {
                Text("Enter a server address or use the default.")
                    .font(.footnote).foregroundStyle(Color.peerWarning)
            } else if nextServer != session.form.endpoint {
                Text("Save to apply the new server.").font(.footnote).foregroundStyle(Color.peerMuted)
            }
            Text("Account services always use peerdesk.cn.").font(.footnote).foregroundStyle(Color.peerMuted)
            let layout = typeSize.isAccessibilitySize
                ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 14))
            layout {
                Button(action: saveServer) {
                    Label("Save", systemImage: "checkmark")
                }
                .buttonStyle(PeerActionStyle())
                .accessibilityIdentifier("network.save")
                .disabled(!canSaveServer)
                if customServer {
                    Button { customServer = false } label: { Text("Use default").frame(minHeight: 44) }
                }
            }
            if saved { Label("Saved", systemImage: "checkmark.circle.fill").font(.footnote).foregroundStyle(Color.peerSuccess) }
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
            }.buttonStyle(PeerActionStyle()).disabled(checking)
            if let update {
                switch update {
                case .available(let release):
                    if let url = release.url {
                        Link(destination: url) {
                            Label("Update in App Store", systemImage: "arrow.down.circle")
                            Text(verbatim: " \(release.version)")
                        }
                    }
                case .current: Text("You’re up to date.").font(.footnote).foregroundStyle(Color.peerMuted)
                case .notFromStore:
                    Text("This build uses its original installation channel for updates.")
                        .font(.footnote).foregroundStyle(Color.peerMuted)
                case .unavailable:
                    Text("Could not verify an update. Try again later.")
                        .font(.footnote).foregroundStyle(Color.peerMuted)
                }
            }
            if let url = URL(string: "https://peerdesk.ai") {
                Link(destination: url) {
                    HStack {
                        Label("Website", systemImage: "globe")
                        Spacer()
                        if !typeSize.isAccessibilitySize { Text(verbatim: "peerdesk.ai").font(.subheadline) }
                        Image(systemName: "arrow.up.right").accessibilityHidden(true)
                    }.frame(minHeight: 44)
                }.accessibilityIdentifier("about.website")
            }
        }.card()
    }

    private func caption(_ title: LocalizedStringKey, _ icon: String) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon).frame(width: 24).accessibilityHidden(true)
            Text(title).font(.body.weight(.medium))
        }.accessibilityAddTraits(.isHeader)
    }
}
