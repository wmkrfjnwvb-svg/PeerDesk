import SwiftUI
import UIKit

struct GestureChange: Decodable {
    let type: String
    let factor, cx, cy, dx, dy: CGFloat?
}

enum DeviceAction: String, CaseIterable, Identifiable {
    case desktop, files, terminal
    var id: String { rawValue }
    var title: LocalizedStringKey {
        switch self {
        case .desktop: return "Remote control"
        case .terminal: return "Terminal"
        case .files: return "Files"
        }
    }
    var primaryTitle: LocalizedStringKey {
        switch self {
        case .desktop: return "Connect"
        case .files: return "Open files"
        case .terminal: return "Open terminal"
        }
    }

    var icon: String {
        switch self {
        case .desktop: return "desktopcomputer"
        case .terminal: return "terminal"
        case .files: return "folder"
        }
    }
}

// The password sheet may finish dismissing after the signed-in account changes.
// Bind confirmation to the displayed destination without keeping a secret copy.
struct ConnectionSelection: Equatable {
    let target: PasswordTarget
    let action: DeviceAction
}

@MainActor
final class Session: ObservableObject {
    @Published var form = ConnectionForm()
    @Published private(set) var video: PDVideo?
    @Published private(set) var tool: ToolSession?
    @Published private(set) var transfers: [TransferRecord] = []

    func recordTransfer(_ record: TransferRecord) {
        transfers = [record] + transfers.prefix(49)
    }

    func removeTransfer(_ record: TransferRecord) { transfers.removeAll { $0.id == record.id } }
    func clearTransfers() { transfers.removeAll() }

    @Published private(set) var remember = false
    @Published private(set) var action = DeviceAction.desktop
    @Published private(set) var passwordNotice = ""
    private let passwords: any DevicePasswords
    private let defaults: UserDefaults
    weak var account: Account?
    private var customLogin: SelfHosted? { account?.custom }
    private var authenticatedPin = ""
    private var cloud: CloudPassword?
    private var saving = false
    private var generation = UUID()
    private var vault: PasswordVault? {
        if officialServer(form.endpoint) {
            guard let account, let profile = account.profile, owner == profile.id else { return nil }
            return .official(account, profile.session)
        }
        guard let customLogin, !customLogin.credential(for: form.endpoint).isEmpty else { return nil }
        return .custom(customLogin, form.endpoint)
    }
    @Published var needsLogin = false
    private var owner: String?
    private func scoped(_ name: String) -> String {
        owner.map { name + "." + $0 } ?? name
    }
    // An app switch can also be a trip to the website or the document picker.
    // Keep this draft in process memory only, and only for exactly the same target.
    private var pausedDraft: (target: PasswordTarget, text: String)?
    var idle: Bool { handle == nil && tool == nil && video == nil }
    private var target: PasswordTarget? { PasswordTarget(owner: owner, form: form) }
    var selectedConnection: ConnectionSelection? {
        target.map { ConnectionSelection(target: $0, action: action) }
    }
    @Published private(set) var name = "PeerDesk"
    @Published private(set) var metrics = ""
    @Published private(set) var notice = ""
    @Published private(set) var controls = SessionControls()
    var connected: Bool { controls.authenticated }
    @Published private(set) var mac = false
    @Published private(set) var history = DeviceHistory()
    private var handle: OpaquePointer?
    private var timer: Timer?
    @Published private(set) var currentPath: DesktopPath?
    @Published private(set) var pendingPath: DesktopPath?
    @Published private(set) var sample: LinkSample?
    private var route: String {
        switch currentPath {
        case .direct: return "P2P"
        case .relay: return String(localized: "Relay")
        case nil: return "PeerDesk"
        }
    }
    private let decoder = JSONDecoder()

    init(defaults: UserDefaults = .standard, passwords: any DevicePasswords = LocalPasswords()) {
        self.defaults = defaults
        self.passwords = passwords
        #if DEBUG && targetEnvironment(simulator)
        if OfflinePeer.preview("TRANSFERS") {
            transfers = [
                TransferRecord(name: "Report.pdf", device: "000 000 001", upload: false),
                TransferRecord(name: "Notes.txt", device: "000 000 001", upload: true)
            ]
        }
        #endif
        history = DeviceHistory(data: defaults.data(forKey: scoped("recent")))
        form.server = LoginDestination(defaults).address
        form.code = defaults.string(forKey: scoped("code")) ?? ""
        restorePassword()
    }

    func setOwner(_ value: String?) {
        guard owner != value else { return }
        stop()
        clearTransfers()
        owner = value
        history = value == nil ? DeviceHistory() : DeviceHistory(data: defaults.data(forKey: scoped("recent")))
        form.code = value == nil ? "" : (defaults.string(forKey: scoped("code")) ?? "")
        name = "PeerDesk"
        notice = ""
        pausedDraft = nil
        form.password = ""
        action = .desktop
        restorePassword()
    }

    func edit(code: String? = nil, server: String? = nil) {
        guard idle else { return }
        let previous = target
        if let server {
            guard account?.profile == nil || form.endpoint == server.trimmingCharacters(in: .whitespacesAndNewlines) else { return }
            form.server = server
        }
        if let code { form.code = code }
        notice = ""
        if previous != target {
            // Changing credentials never changes the operation the user picked.
            endRequest()
            pausedDraft = nil
            restorePassword()
        }
    }

    var loginDestination: LoginDestination { LoginDestination(defaults) }

    @discardableResult
    func chooseLogin(_ next: LoginDestination) -> Bool {
        guard idle, account?.selectServer(next) != false else { return false }
        edit(server: next.address)
        next.save(to: defaults)
        return true
    }

    func saveServer(_ server: String) {
        let next = server.trimmingCharacters(in: .whitespacesAndNewlines)
        if officialServer(next) { chooseLogin(.official) }
        else if !invalidCustomAddress(next) { chooseLogin(.selfHosted(next)) }
    }

    func select(_ device: RecentDevice) {
        edit(code: device.code, server: device.server)
        action = .desktop
    }

    func choose(_ mode: DeviceAction, code: String, server: String? = nil) {
        guard idle else { return }
        if let server, server != form.endpoint, account?.profile != nil { return }
        edit(code: code, server: server)
        action = mode
        if form.ready && !sameAccount(form.code) { start() }
    }

    private func keychainFailed() {
        passwordNotice = String(localized: "Keychain unavailable. Unlock this device and retry.")
    }

    @Published private(set) var peerRequest: UUID?

    func requestPeer() -> Bool {
        guard idle, sameAccount(form.code), account?.profile != nil else { return false }
        peerRequest = UUID()
        return true
    }

    func endRequest() { peerRequest = nil }

    func verifyPeer(_ request: UUID) async throws {
        guard request == peerRequest else { throw CancellationError() }
        do {
            try await connectPeer(code: form.code, action: action)
            endRequest()
        } catch {
            guard peerRequest == request, !Task.isCancelled else { throw CancellationError() }
            throw error
        }
    }

    func sameAccount(_ code: String) -> Bool {
        code.count == 9 && account?.peers.contains(where: { $0.code == code }) == true
    }

    private func connectPeer(code: String, action mode: DeviceAction) async throws {
        guard idle, sameAccount(code), let account, let session = account.profile?.session else { throw AccountError.invalid }
        edit(code: code)
        generation = UUID()
        let attempt = generation
        cloud = nil
        form.password = ""
        pausedDraft = nil
        remember = false
        saving = false
        passwordNotice = ""
        let access = try await account.peerAccess(owner: session, code: code)
        try Task.checkCancellation()
        guard generation == attempt, peerRequest != nil, form.code == code, action == mode, idle, form.password.isEmpty, sameAccount(code),
              session == account.profile?.session else { throw CancellationError() }
        action = mode
        start(peer: access)
    }

    private func restorePassword() {
        generation = UUID()
        saving = false
        cloud = nil
        remember = false
        passwordNotice = ""
        guard let target, !sameAccount(target.code) else { return }
        guard let vault, !AppRuntime.offline else { return }
        let request = generation
        Task {
            do {
                try await Task.sleep(for: .milliseconds(250))
                guard generation == request, idle, form.password.isEmpty else { return }
                guard let saved = try await vault.read(target.code), generation == request, idle, form.password.isEmpty else { return }
                cloud = saved
                form.password = saved.password
                remember = true
            } catch {
                if generation == request && idle && form.password.isEmpty {
                    passwordNotice = String(localized: "Could not read the saved password. Enter the remote password to continue.")
                }
            }
        }
    }

    private func passwordFailure() {
        passwordNotice = String(localized: "Password sync failed. Sign in to the selected server and use a permanent password.")
    }

    private func updateCloud(_ saved: CloudPassword?, target: PasswordTarget) {
        guard let vault, !AppRuntime.offline else { passwordFailure(); return }
        let request = generation
        Task {
            do { try await vault.write(saved, code: target.code) }
            catch { if generation == request { passwordFailure() } }
        }
    }

    func setRemember(_ enabled: Bool) {
        guard idle else { return }
        if enabled && vault == nil { passwordFailure(); return }
        generation = UUID()
        passwordNotice = ""
        if !enabled, let target {
            if vault != nil { updateCloud(nil, target: target) }
        }
        if !enabled && cloud != nil {
            cloud = nil
            form.password = ""
        }
        remember = enabled
        saving = enabled
    }

    func forgetPasswords() {
        guard idle else { return }
        do {
            try passwords.clear(owner: owner)
            if cloud != nil { return }
            pausedDraft = nil
            form.password = ""
            remember = false
            passwordNotice = ""
        } catch { keychainFailed() }
    }

    func background() {
        stop(String(localized: "Session ended in the background."))
        if let target, !form.password.isEmpty { pausedDraft = (target, form.password) }
        form.password = ""
    }

    func deviceLocked() {
        generation = UUID()
        cloud = nil
        clearTransfers()
        pausedDraft = nil
        form.password = ""
        stop(String(localized: "Session ended in the background."))
    }

    func foreground() {
        defer { pausedDraft = nil }
        guard idle, form.password.isEmpty else { return }
        if let draft = pausedDraft, draft.target == target { form.password = draft.text }
        else if remember { restorePassword() }
    }

    // Existing Keychain entries remain local. Only an explicit opt-in can
    // upload a password, and only after the remote host authenticated.
    func rememberAuthenticatedPassword() {
        guard remember, saving, form.ready, let target else { return }
        saving = false
        let secret = CloudPassword(password: form.password, fingerprint: authenticatedPin)
        guard secret.valid else { passwordFailure(); return }
        cloud = secret
        updateCloud(secret, target: target)
    }

    func remove(_ device: RecentDevice) {
        guard idle else { return }
        history.remove(device)
        defaults.set(history.data, forKey: scoped("recent"))
        if form.code == device.code && form.endpoint == device.server { edit(code: "") }
        let savedServer = loginDestination.address
        if defaults.string(forKey: scoped("code")) == device.code && savedServer == device.server {
            defaults.removeObject(forKey: scoped("code"))
        }
    }

    private func authenticated(name peer: String?, os: String?) {
        rememberAuthenticatedPassword()
        mac = os == "Mac" || os == "MacOs"
        metrics = route
        let old = history.devices.first { $0.code == form.code && $0.server == form.endpoint }
        let target = RecentDevice(form: form, name: peer ?? old?.name, os: os ?? old?.os)
        name = target.name.isEmpty ? target.formattedCode : target.name
        history.record(target)
        defaults.set(history.data, forKey: scoped("recent"))
        defaults.set(target.code, forKey: scoped("code"))
    }

    func selectTool(_ next: DeviceAction) {
        guard idle else { return }
        action = next
    }

    // The mobile core owns one session at a time. Only reconnect after the
    // user explicitly confirmed and never abandon an in-flight transfer.
    func switchTool(to next: DeviceAction) {
        guard !idle, next != action, tool?.transfer == nil else { return }
        // Access can change while the confirmation dialog is visible.
        guard tool != nil || controls.access == .control else { return }
        stop()
        selectTool(next)
        if form.ready { start() }
    }

    func start() { start(peer: nil) }

    /// Same-account tickets expire within minutes, so every reconnect needs a new one. Only the same
    /// login and the same device identity may supply it.
    private var grantRenewal: (() async -> String)?

    private func renewal(of peer: PeerAccess, code: String) -> (() async -> String)? {
        guard let account, let session = account.profile?.session else { return nil }
        return { [weak account] in
            guard let account,
                  let fresh = try? await account.peerAccess(owner: session, code: code),
                  fresh.fingerprint == peer.fingerprint else { return "" }
            return fresh.ticket
        }
    }

    private func start(peer: PeerAccess?) {
        var connection = self.form
        if let peer {
            guard peer.valid, account?.profile?.id == owner else { return }
            connection.password = peer.ticket
        }
        guard connection.ready, idle else { return }
        #if DEBUG && targetEnvironment(simulator)
        if AppRuntime.offline {
            notice = ""
            if action == .desktop {
                name = RecentDevice(form: form, name: nil, os: nil).formattedCode
                metrics = String(localized: "Connecting…")
                if OfflinePeer.preview("CONNECTED") {
                    controls.receive(.peer("Studio", "Windows"))
                    let restricted = OfflinePeer.preview("RESTRICTED")
                    controls.receive(.viewOnly(restricted))
                    currentPath = .direct
                    sample = LinkSample(rtt_ms: 24, fps: 60, loss_permille: 0, width: nil, height: nil)
                    metrics = "P2P · 24 ms · 60 fps"
                }
                video = PDVideo()
            } else {
                tool = ToolSession(offline: form, action: action) { [weak self] in
                    self?.authenticated(name: nil, os: nil)
                }
            }
            return
        }
        #endif
        authenticatedPin = ""
        grantRenewal = peer.flatMap { renewal(of: $0, code: connection.code) }
        let pin = peer?.fingerprint ?? cloud?.fingerprint ?? ""
        let credential: String
        if officialServer(form.endpoint) {
            guard let profile = account?.profile, profile.id == owner else {
                needsLogin = true
                return
            }
            guard let verified = profile.signalCredential else {
                notice = String(localized: "Cannot verify the official server yet. Try again in a minute.")
                return
            }
            credential = verified
        } else {
            guard let token = customLogin?.credential(for: form.endpoint), !token.isEmpty,
                  account?.profile?.id == owner else { needsLogin = true; return }
            credential = token
        }
        let storage: URL
        do {
            storage = try FileManager.default.url(for: .applicationSupportDirectory,
                in: .userDomainMask, appropriateFor: nil, create: true)
        } catch {
            notice = error.localizedDescription
            return
        }
        if action != .desktop {
            guard let client = ToolSession(storage: storage, form: connection, action: action, relay: credential, pin: pin) else {
                notice = String(localized: "Check the device code and password.")
                return
            }
            client.renewGrant = grantRenewal
            client.onCompleted = { [weak self, weak client] record in
                guard let self, let client, self.tool === client else { return }
                self.recordTransfer(record)
            }
            client.onReady = { [weak self, weak client] in
                self?.authenticatedPin = client?.fingerprint ?? ""
                self?.authenticated(name: nil, os: nil)
            }
            tool = client
            notice = ""
            return
        }
        let output = PDVideo()
        guard let h = PDConnect(output, storage.path, form.endpoint, form.code, connection.password, credential, pin) else {
            notice = String(localized: "Check the device code and password.")
            return
        }
        handle = h
        notice = ""
        currentPath = nil
        name = RecentDevice(form: form, name: nil, os: nil).formattedCode
        metrics = String(localized: "Connecting…")
        video = output
        let poller = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.poll() }
        }
        timer = poller
        RunLoop.main.add(poller, forMode: .common)
    }

    func stop(_ message: String = "") {
        if let tool {
            tool.close()
            self.tool = nil
            // Return to the selected tool, without starting a new session.
            notice = message
        }
        guard handle != nil || video != nil else { return }
        let old = handle
        handle = nil
        timer?.invalidate()
        timer = nil
        currentPath = nil
        pendingPath = nil
        sample = nil
        controls = SessionControls()
        video = nil
        notice = message
        if let old { pd_stop(old) }
    }

    private func read<T: Decodable>(_ message: UnsafeMutablePointer<CChar>?, as: T.Type) -> T? {
        guard let message else { return nil }
        defer { pd_free_string(message) }
        return try? decoder.decode(T.self, from: Data(bytes: message, count: strlen(message)))
    }

    private func poll() {
        for _ in 0..<16 {
            guard let handle, let event = read(pd_poll(handle), as: SessionEvent.self) else { return }
            controls.receive(event)
            switch event {
            case .connected(let path, let fingerprint):
                authenticatedPin = fingerprint
                currentPath = path.flatMap { DesktopPath(rawValue: $0) }
                pendingPath = nil
                sample = nil
                metrics = String(localized: "Verifying access…")
                notice = ""
            case .peer(let name, let os):
                authenticated(name: name, os: os)
            case .quality(let reading):
                if connected {
                    sample = reading
                    let rtt = reading.rtt_ms.map { "\($0) ms" }
                    let frameRate = reading.fps.map { "\($0) fps" }
                    metrics = [route, rtt, frameRate].compactMap { $0 }.joined(separator: "  ·  ")
                }
            case .switchFailed(let reason):
                pendingPath = nil
                notice = reason.flatMap { $0.isEmpty ? nil : $0 } ?? String(localized: "Could not change connection path.")
            case .reconnecting(let attempt):
                pendingPath = nil
                sample = nil
                metrics = String(localized: "Reconnecting…") + " \(attempt)"
            case .notice(let text):
                notice = text
            case .ended(let ok, let text):
                stop(ok ? "" : text ?? String(localized: "Session ended"))
                return
            case .credentialNeeded:
                let ask = grantRenewal
                Task { [weak self] in
                    let ticket = await ask?() ?? ""
                    // The session may have ended meanwhile; never touch a released handle.
                    guard let self, self.handle == handle else { return }
                    pd_credential(handle, ticket)
                }
            case .viewOnly, .unknown: break
            }
        }
    }

    func requestPath(_ next: DesktopPath) {
        guard let handle, connected, currentPath != next, pendingPath == nil else { return }
        guard pd_switch_route(handle, next == .relay) else {
            notice = String(localized: "Could not change connection path.")
            return
        }
        // Never indicate success until Rust reports a connected event.
        pendingPath = next
        notice = ""
    }

    func setViewOnly(_ enabled: Bool) -> Bool {
        #if DEBUG && targetEnvironment(simulator)
        if AppRuntime.offline { return controls.setViewOnly(enabled) { _ in true } }
        #endif
        guard let handle else { return false }
        return controls.setViewOnly(enabled) { pd_view_only(handle, $0) }
    }

    func setTyping(_ enabled: Bool, from inputID: UUID) {
        guard inputID == controls.inputID else { return }
        controls.setTyping(enabled)
    }

    func setView(_ rect: CGRect, scale: CGFloat) {
        guard let handle, !rect.isEmpty else { return }
        pd_view(handle, Float(rect.minX), Float(rect.minY), Float(rect.width), Float(rect.height),
                UInt16(clamping: Int((rect.width * scale).rounded())),
                UInt16(clamping: Int((rect.height * scale).rounded())))
    }

    func touch(_ phase: Int32, _ points: [PDFinger], time: TimeInterval, from inputID: UUID) -> [GestureChange] {
        // 仅观看时核心仍需原始触点来识别本地缩放和平移，远端输入由核心统一丢弃。
        guard controls.acceptsTouch(from: inputID), let handle else { return [] }
        return points.withUnsafeBufferPointer { buffer in
            let json = pd_touch(handle, phase, buffer.baseAddress, buffer.count, UInt64(max(0, time) * 1000))
            return read(json, as: [GestureChange].self) ?? []
        }
    }

    func type(_ text: String, from inputID: UUID) {
        guard controls.acceptsKey(from: inputID), let handle else { return }
        if text == "\n" {
            press(0x28, from: inputID)
            return
        }
        for packet in text.inputPackets {
            if packet.utf8.contains(0) || !pd_text(handle, packet) {
                notice = String(localized: "Input interrupted. Please retry.")
                break
            }
        }
    }

    func shortcut(_ action: RemoteShortcut, from inputID: UUID) {
        guard controls.acceptsKey(from: inputID), let handle else { return }
        let sent = action.send(mac: mac) { code, down in pd_key(handle, code, down) }
        if !sent { stop(String(localized: "Input interrupted. Please retry.")) }
    }

    func press(_ key: UInt16, from inputID: UUID) {
        guard controls.acceptsKey(from: inputID), let handle, pd_key(handle, key, true) else { return }
        if !pd_key(handle, key, false) {
            stop(String(localized: "Input interrupted. Please retry."))
        }
    }
}
