import SwiftUI
import UIKit

@main
struct PeerDeskApp: App {
    @AppStorage(PrivacyChoice.key, store: AppRuntime.defaults) private var consent = ""
    @AppStorage("appearance", store: AppRuntime.defaults) private var appearance = "system"

    init() {
        // Delete only our own abandoned temporary exports, including after withdrawal.
        if !AppRuntime.offline { ToolFiles.discardStaleTransfers(in: FileManager.default.temporaryDirectory) }
    }

    var body: some Scene {
        WindowGroup {
            Group {
                if PrivacyChoice(stored: consent).allowsServices {
                    PeerDeskWorkspace()
                } else {
                    PrivacyWelcome(choice: PrivacyChoice(stored: consent)) { consent = $0.rawValue }
                }
            }
            .defaultAppStorage(AppRuntime.defaults)
            .transformEnvironment(\.openURL) { action in
                if AppRuntime.offline { action = OpenURLAction { _ in .discarded } }
            }
            .preferredColorScheme(appearance == "dark" ? .dark : appearance == "light" ? .light : nil)
            .tint(.peerAction)
        }
    }
}

// No Session, Keychain restoration, presence or update task exists before consent.
private struct PeerDeskWorkspace: View {
    @StateObject private var session = AppRuntime.makeSession()
    @StateObject private var account = Account()
    @AppStorage("reduceMotion", store: AppRuntime.defaults) private var reduceMotion = false
    @Environment(\.scenePhase) private var scene

    var body: some View {
        Group {
            if let video = session.video {
                RemoteScreen(session: session, video: video)
                    .id(ObjectIdentifier(video))
            } else if let tool = session.tool {
                ToolScreen(tool: tool, switchTool: session.switchTool(to:)) { session.stop() }
                    .id(ObjectIdentifier(tool))
            } else if !AppRuntime.offline && account.restoring {
                ProgressView()
            } else if !AppRuntime.previewHome && needsAccount(session.form.endpoint, signedIn: account.profile != nil) {
                NavigationStack { AccountScreen(atLaunch: true) }
            } else {
                Home(session: session)
            }
        }
        .modifier(PrivacyCover())
        .transaction { phase in
            if reduceMotion { phase.animation = nil; phase.disablesAnimations = true }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.protectedDataWillBecomeUnavailableNotification)) { _ in
            session.deviceLocked()
        }
        .environmentObject(account)
        .environmentObject(session)
        .task {
            session.account = account
            if !AppRuntime.offline { account.restore() }
        }
        .task(id: Maintenance(session: account.profile?.session, server: session.form.endpoint, active: scene == .active)) {
            guard !AppRuntime.offline, scene == .active else { return }
            await account.maintain(official: officialServer(session.form.endpoint), name: UIDevice.current.model)
        }
        .onChange(of: account.profile?.id) { _, id in session.setOwner(id) }
        .modifier(StoreUpdate(idle: session.idle && scene == .active))
        .onChange(of: scene) { _, phase in
            if phase == .background { session.background() }
            if phase == .active { session.foreground() }
        }
    }
}

private struct Maintenance: Equatable {
    let session: String?
    let server: String
    let active: Bool
}

struct Brand: View {
    var body: some View {
        HStack(spacing: 10) {
            Image("PeerDeskMark").resizable().scaledToFit()
                .frame(width: 28, height: 28)
                .accessibilityHidden(true)
            Text(verbatim: "PeerDesk").font(.title2.bold()).lineLimit(1).minimumScaleFactor(0.7)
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

private enum Area: String, CaseIterable, Identifiable {
    case connect, devices, transfers, settings
    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .connect: return "Connect"
        case .devices: return "Devices"
        case .transfers: return "Transfers"
        case .settings: return "Settings"
        }
    }

    var icon: String {
        switch self {
        case .connect: return "desktopcomputer"
        case .devices: return "laptopcomputer.and.iphone"
        case .transfers: return "arrow.up.arrow.down"
        case .settings: return "gearshape"
        }
    }
}

private struct Home: View {
    @Environment(\.scenePhase) private var scene
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var approval: ConnectionSelection?
    @ObservedObject var session: Session
    @State private var tab = Area.connect
    @State private var passwordSheet = false
    @State private var peerError = false
    @State private var passwordScreen = false
    @State private var showingAccount = false

    // Choose the presentation once, before the secure field takes focus.
    // Rotating or changing the keyboard must not dismiss and reissue approval.
    private var askingPassword: Binding<Bool> {
        Binding(get: { passwordSheet || passwordScreen }, set: { show in
            if !show { passwordSheet = false; passwordScreen = false }
            else if typeSize.isAccessibilitySize { passwordScreen = true }
            else { passwordSheet = true }
        })
    }

    private func completeApproval() {
        defer { approval = nil }
        guard let approved = approval, approved == session.selectedConnection, scene == .active else { return }
        session.start()
    }

    var body: some View {
        GeometryReader { proxy in
            let layout = SidebarLayout(width: proxy.size.width, compactHeight: heightClass == .compact,
                                       largeType: typeSize >= .xxLarge)
            HStack(spacing: 0) {
                if layout.leading { sidebar(layout, height: proxy.size.height) }
                // Keep each navigation stack and draft alive when rotating.
                TabView(selection: $tab) {
                    ForEach(Area.allCases) { area in
                        NavigationStack { page(area, hasSidebar: layout.leading) }
                            .toolbar(layout.leading ? .hidden : .visible, for: .tabBar)
                            .tabItem { Label(area.title, systemImage: area.icon) }
                            .tag(area)
                    }
                }
            }
        }
        .overlay {
            if session.peerRequest != nil {
                ZStack {
                    Color.black.opacity(0.12).ignoresSafeArea()
                    HStack(spacing: 14) {
                        ProgressView()
                        Text("Verifying your device…")
                        Button("Cancel") { session.endRequest() }
                    }.padding().background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                }
            }
        }
        .task(id: session.peerRequest) {
            guard let request = session.peerRequest else { return }
            do { try await session.verifyPeer(request) }
            catch is CancellationError { if request == session.peerRequest { session.endRequest() } }
            catch {
                guard !Task.isCancelled, session.idle, scene == .active else { return }
                session.endRequest()
                peerError = true
            }
        }
        .onChange(of: scene) { _, phase in
            if phase != .active { session.endRequest() }
        }
        .alert("Unable to verify this device", isPresented: $peerError) {
            Button("Enter password") { askingPassword.wrappedValue = true }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Check that the other device is signed in and sharing its screen.")
        }
        .onChange(of: session.needsLogin) { _, needed in
            if needed {
                tab = .connect
                showingAccount = true
                session.needsLogin = false
            }
        }
        .sheet(isPresented: $passwordSheet, onDismiss: completeApproval) {
            PasswordPrompt(session: session, askingPassword: $passwordSheet, approval: $approval, fullScreen: false)
                .presentationDetents([.height(448), .large])
                .presentationDragIndicator(.visible)
        }
        .fullScreenCover(isPresented: $passwordScreen, onDismiss: completeApproval) {
            PasswordPrompt(session: session, askingPassword: $passwordScreen, approval: $approval, fullScreen: true)
        }
        .tint(.peerAction)
    }

    @ViewBuilder private func page(_ area: Area, hasSidebar: Bool) -> some View {
        switch area {
        case .connect:
            ConnectScreen(session: session, hasSidebar: hasSidebar,
                          askingPassword: askingPassword, showingAccount: $showingAccount)
        case .devices:
            DevicesScreen(session: session, newConnection: {
                showingAccount = false
                session.edit(code: "")
                session.selectTool(.desktop)
                tab = .connect
            }) { code, action in
                showingAccount = false
                session.choose(action, code: code)
                tab = .connect
                if session.idle && session.form.code.count == 9 && !session.requestPeer() { askingPassword.wrappedValue = true }
            }
        case .transfers:
            TransfersScreen(isTab: true, openFiles: {
                showingAccount = false
                session.selectTool(.files)
                tab = .connect
            })
        case .settings:
            SettingsScreen(session: session)
        }
    }

    private func sidebar(_ layout: SidebarLayout, height: CGFloat) -> some View {
        let rows = HomeRailLayout(height: height, labeled: layout.labeled, largeType: typeSize >= .xxLarge)
        return ScrollView {
            VStack(spacing: 6) {
                if rows.brand {
                    if layout.labeled { Brand().frame(height: 44) }
                    else {
                        Image("PeerDeskMark").resizable().scaledToFit()
                            .frame(width: 28, height: 28).frame(height: 44)
                            .accessibilityLabel(Text(verbatim: "PeerDesk"))
                    }
                }
                ForEach(Area.allCases) { area in
                    let active = tab == area
                    Button { tab = area } label: {
                        Group {
                            if rows.captions {
                                RailCaption(icon: area.icon, title: area.title, active: active)
                            } else {
                                HStack(spacing: 0) {
                                    Image(systemName: area.icon)
                                        .toolGlyph(active ? .semibold : .regular)
                                        .frame(width: 44, height: 44)
                                    if layout.labeled {
                                        Text(area.title).font(.subheadline.weight(active ? .semibold : .regular))
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                    }
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .foregroundStyle(active ? Color.peerAction : Color.peerMuted)
                        .background(active ? Color.peerSoft : Color.clear, in: RoundedRectangle(cornerRadius: 8))
                        .modifier(SelectionOutline(selected: active))
                        .contentShape(Rectangle())
                    }
                    .accessibilityLabel(Text(area.title))
                    .accessibilityIdentifier("workspace." + area.rawValue)
                    .accessibilityAddTraits(active ? .isSelected : [])
                }
            }.padding(.horizontal, 8).padding(.vertical, rows.inset)
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(width: layout.sidebarWidth)
        .background(Color.peerNav)
        .overlay(alignment: .trailing) { Divider() }
    }
}
