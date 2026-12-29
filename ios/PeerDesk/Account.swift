import SwiftUI

extension AccountError {
    static var secureConnectionMessage: String {
        String(localized: "Could not connect securely. Check your network, the server certificate and support for TLS 1.3 with hybrid key exchange.")
    }
}

/// All session operations enter through perform. A suspended request keeps the gate
/// until publication, so logout and a subsequent login cannot overtake a book load.
@MainActor
final class Account: ObservableObject {
    @Published private(set) var profile: AccountProfile?
    @Published private(set) var peers: [AccountPeers.Peer] = []
    @Published private(set) var book = DeviceBook()
    @Published private(set) var organization = DeviceOrganization()
    @Published private(set) var busy = false
    @Published private(set) var restoring = true
    @Published private(set) var message: String?
    @Published private(set) var loaded = false
    private(set) var custom: SelfHosted?
    @Published private(set) var destination = LoginDestination.official
    private var server: String { destination.address }
    private var bookVersion: String?
    private var directoryPath: String {
        "device/peers" + (bookVersion.map { "?book_version=\($0)" } ?? "")
    }
    private var access = ""
    private var deadline = Date.distantPast

    private func perform(_ operation: @escaping () async throws -> Void) {
        guard !busy else { return }
        busy = true
        message = nil
        Task {
            defer { busy = false }
            do { try await operation() }
            catch AccountError.storage {
                message = String(localized: "Keychain unavailable. Unlock this device and retry.")
            } catch AccountError.bookFull {
                loaded = true
                message = String(localized: "You can save up to 5,000 devices. Remove a device to add another.")
            } catch AccountError.secureConnection {
                message = AccountError.secureConnectionMessage
            } catch AccountError.unauthorized {
                do {
                    try RefreshKey.clear()
                    reset()
                    message = String(localized: "Please sign in again.")
                } catch {
                    reset()
                    message = String(localized: "Keychain unavailable. Unlock this device and retry.")
                }
            } catch {
                message = profile == nil ? String(localized: "Sign-in failed. Start again on peerdesk.cn.")
                    : String(localized: "Could not update devices. Reload before editing.")
            }
        }
    }

    func clearSignInMessage() {
        if !busy && profile == nil { message = nil }
    }

    private func reset() {
        peers = []
        book = DeviceBook()
        bookVersion = nil
        organization = DeviceOrganization()
        loaded = false
        profile = nil
        custom = nil
        access = ""
        deadline = .distantPast
    }

    func restore(_ selected: LoginDestination) {
        destination = selected
        guard selected == .official else {
            restoring = false
            return
        }
        guard profile == nil else { restoring = false; return }
        perform {
            defer { self.restoring = false }
            guard let refresh = try RefreshKey.read() else { return }
            try await self.rotate(refresh)
        }
    }

    func selectServer(_ next: LoginDestination) -> Bool {
        guard !busy else { return false }
        if next != destination {
            if profile != nil { logout() }
            destination = next
            message = nil
        }
        return true
    }

    func loginCustom(address: String, username: String, password: String) {
        guard !invalidCustomAddress(server), profile == nil else { return }
        let endpoint = server
        perform {
            do {
                let user = username.trimmingCharacters(in: .whitespacesAndNewlines)
                let login = try await AccountAPI.loginCustom(server: endpoint, address: address, username: user, password: password)
                guard let origin = login.origin, endpoint == self.server else { throw AccountError.invalid }
                let id = "local." + Data([endpoint, origin.absoluteString, user].joined(separator: "\u{0}").utf8).base64EncodedString()
                self.custom = login
                self.deadline = Date(timeIntervalSince1970: login.expires)
                self.profile = AccountProfile(id: id, name: user, session: UUID().uuidString,
                    relay_token: "", signal_pin: nil, membership: nil)
            } catch {
                self.message = String(localized: "Check the server URL and the credentials set during installation.")
            }
        }
    }

    func login(_ request: LoginRequest, code: String) {
        guard destination == .official, profile == nil, LoginRequest.valid(code) else { return }
        perform {
            let tokens: Credentials = try await AccountAPI.send("auth/device/exchange", "POST",
                body: ["verifier": request.verifier, "code": code])
            try await self.accept(tokens, previous: nil)
        }
    }

    func login(_ sms: SMSChallenge, code: String) {
        guard destination == .official, profile == nil, SMSChallenge.validCode(code), !sms.challenge.isEmpty else { return }
        perform {
            do {
                let tokens: Credentials = try await AccountAPI.send("auth/device/sms", "POST",
                    body: ["challenge": sms.challenge, "code": code, "platform": "ios"])
                try await self.accept(tokens, previous: nil)
            } catch AccountError.storage {
                throw AccountError.storage
            } catch AccountError.secureConnection {
                throw AccountError.secureConnection
            } catch AccountError.tooManyRequests {
                self.message = String(localized: "Too many requests. Please try again later.")
                return
            } catch {
                self.message = String(localized: "Check the SMS code or request a new one.")
                return
            }
        }
    }

    private func accept(_ tokens: Credentials, previous: String?) async throws {
        try tokens.validate(previous: previous)
        let until = Date().addingTimeInterval(Double(tokens.expires_in) - 30)
        let user: AccountProfile = try await AccountAPI.send("device/me", bearer: tokens.access)
        try user.validate(session: tokens.session, previous: profile)
        try RefreshKey.store(tokens.refresh)
        profile = user
        access = tokens.access
        deadline = until
    }

    private func rotate(_ refresh: String) async throws {
        // Remove before the first suspension. Even a crash or lost response must
        // never replay the old generation, which would revoke this session.
        try RefreshKey.clear()
        do {
            let tokens: Credentials = try await AccountAPI.send("auth/device/refresh", "POST",
                                                               body: ["refresh": refresh])
            try await accept(tokens, previous: refresh)
        } catch {
            reset()
            throw error
        }
    }

    private func ensureAccess(force: Bool = false) async throws {
        if let custom {
            guard !custom.credential(for: server).isEmpty else { throw AccountError.unauthorized }
            return
        }
        guard destination == .official else { throw AccountError.unauthorized }
        if !force && deadline > Date() { return }
        guard let refresh = try RefreshKey.read(), let profile,
              refresh.hasPrefix(profile.session + ".") else { throw AccountError.unauthorized }
        try await rotate(refresh)
    }

    private func authorized<T: Decodable>(_ path: String, _ method: String = "GET",
                                          body: [String: Any]? = nil) async throws -> T {
        try await ensureAccess()
        if let custom { return try await AccountAPI.customDevice(custom, path, method, body: body) }
        do {
            return try await AccountAPI.send(path, method, bearer: access, body: body)
        } catch AccountError.unauthorized {
            try await ensureAccess(force: true)
            return try await AccountAPI.send(path, method, bearer: access, body: body)
        }
    }

    // Called by the foreground lifecycle. A refresh always finishes through
    // perform, even when the view disappears or the scene goes into background.
    func maintain(endpoint: String, name: String) async {
        guard let session = profile?.session, server == endpoint else { return }
        var nextUpdate = Date.distantPast
        var nextPeers = Date.distantPast
        while !Task.isCancelled, profile?.session == session, server == endpoint {
            if !busy {
                let report = nextUpdate <= Date()
                if report || deadline <= Date() {
                    if report { nextUpdate = Date().addingTimeInterval(60) }
                    nextPeers = Date().addingTimeInterval(2)
                    perform {
                        try await self.ensureAccess()
                        guard report, let current = self.profile else { return }
                        var data = ["name": String(name.prefix(40)), "code": ""]
                        if self.custom == nil {
                            let updated: AccountProfile = try await self.authorized("device/me")
                            try updated.validate(session: current.session, previous: current)
                            self.profile = updated
                        } else { data["platform"] = "iOS" }
                        // iOS can control another device but cannot host a session.
                        let result: AccountPeers = try await self.authorized(self.directoryPath, "PUT", body: data)
                        try self.applySnapshot(result)
                    }
                } else if nextPeers <= Date() {
                    // A read never rotates tokens or disables the form. Ignore late results
                    // after switching accounts, a manual update or a background transition.
                    let token = access
                    let version = bookVersion
                    do {
                        let result: AccountPeers
                        if let custom {
                            result = try await AccountAPI.customDevice(custom, directoryPath, "GET", body: nil)
                        } else {
                            result = try await AccountAPI.send(directoryPath, bearer: token)
                        }
                        if !Task.isCancelled, !busy, profile?.session == session, token == access, version == bookVersion {
                            try applySnapshot(result)
                        }
                    } catch AccountError.unauthorized {
                        if !Task.isCancelled, !busy, profile?.session == session, token == access {
                            if custom != nil { reset(); return }
                            deadline = .distantPast
                        }
                    } catch {
                        // A transient network failure should not clear the directory.
                    }
                    nextPeers = Date().addingTimeInterval(2)
                }
            }
            let seconds = busy ? 0.5 : max(0.1, min(deadline.timeIntervalSinceNow,
                nextUpdate.timeIntervalSinceNow, nextPeers.timeIntervalSinceNow))
            do { try await Task.sleep(for: .seconds(seconds)) } catch { return }
        }
    }

    // Serialize vault requests with token rotation, including foreground sync.
    func peerAccess(owner: String, code: String) async throws -> PeerAccess {
        while busy { try await Task.sleep(for: .milliseconds(100)) }
        try Task.checkCancellation()
        guard profile?.session == owner, code.utf8.count == 9, code.allSatisfy({ $0.isASCII && $0.isNumber }),
              peers.contains(where: { $0.code == code }) else { throw AccountError.invalid }
        busy = true
        defer { busy = false }
        let access: PeerAccess = try await authorized("device/peers/access", "POST", body: ["code": code])
        guard profile?.session == owner, access.valid else { throw AccountError.invalid }
        return access
    }

    func password<T: Decodable>(owner: String, code: String, method: String, body: [String: Any]?) async throws -> T {
        while busy { try await Task.sleep(for: .milliseconds(100)) }
        guard profile?.session == owner else { throw AccountError.unauthorized }
        busy = true
        defer { busy = false }
        do {
            return try await authorized("device/passwords/" + code, method, body: body)
        } catch AccountError.unauthorized {
            reset()
            try RefreshKey.clear()
            message = String(localized: "Please sign in again.")
            throw AccountError.unauthorized
        }
    }

    func logout() {
        guard profile != nil, !busy else { return }
        let login = custom
        let token = access
        reset()
        perform {
            if login == nil { try RefreshKey.clear() }
            do {
                let response: AccountAPI.Reply
                if let login {
                    response = try await AccountAPI.customDevice(login, "auth/device/logout", "POST", body: [:])
                } else {
                    response = try await AccountAPI.send("auth/device/logout", "POST", bearer: token)
                }
                guard response.ok else { throw AccountError.invalid }
            } catch {
                self.message = String(localized: "Signed out locally. The server could not be reached.")
            }
        }
    }

    // Scope presentation preferences to the stable account ID, never to a bearer token.
    private var organizationKey: String? { profile.map { "book.layout." + $0.id } }

    var directory: DeviceBook {
        book.including(peers.compactMap { BookEntry(code: $0.code, name: $0.name, favorite: false) })
    }

    private func storeLayout(_ layout: DeviceOrganization, key: String) {
        organization = layout
        if let encoded = try? JSONEncoder().encode(layout) { UserDefaults.standard.set(encoded, forKey: key) }
    }

    func organize(_ layout: DeviceOrganization, owner: String) {
        guard profile?.session == owner, let key = organizationKey else { return }
        let moved = directory.devices.filter { layout.pathNames($0.code) != organization.pathNames($0.code) }
        if moved.isEmpty { storeLayout(layout, key: key); return }
        perform {
            for entry in moved {
                try await self.saveEntry(entry, remove: false, group: layout.pathNames(entry.code))
            }
            self.storeLayout(layout, key: key)
            try await self.fetch()
        }
    }

    private func applySnapshot(_ snapshot: AccountPeers) throws {
        let replacement = try snapshot.updatedBook(since: bookVersion)
        var seen = Set<String>()
        let visible = snapshot.devices.sorted { $0.last_seen > $1.last_seen }.filter {
            $0.code.utf8.count == 9 && $0.code.utf8.allSatisfy { (48...57).contains($0) } && seen.insert($0.code).inserted
        }
        if peers != visible { peers = visible }
        if let replacement {
            book = replacement
            bookVersion = snapshot.book_version
            if let key = organizationKey {
                let data = UserDefaults.standard.data(forKey: key) ?? Data()
                var layout = (try? JSONDecoder().decode(DeviceOrganization.self, from: data)) ?? DeviceOrganization()
                layout.applyPaths(replacement)
                storeLayout(layout, key: key)
            }
        }
        if !loaded { loaded = true }
    }

    private func fetch() async throws {
        let result: AccountPeers = try await authorized(directoryPath)
        try applySnapshot(result)
    }

    func reload() {
        guard profile != nil else { return }
        perform { try await self.fetch() }
    }

    private func saveEntry(_ entry: BookEntry, remove: Bool, group: [String]) async throws {
        if !remove && !book.canSave(entry) { throw AccountError.bookFull }
        let response: AccountAPI.Reply = try await authorized("device/book/" + entry.code,
            remove ? "DELETE" : "PUT",
            body: remove ? nil : ["name": entry.name, "favorite": entry.favorite, "group": group])
        guard response.ok else { throw AccountError.invalid }
    }

    func change(_ entry: BookEntry, remove: Bool, owner: String, newGroup: String? = nil) {
        guard profile?.session == owner, loaded else { return }
        perform {
            let group = self.organization.path(newGroup ?? self.organization.members[entry.code]).map(\.name)
            try await self.saveEntry(entry, remove: remove, group: group)
            try await self.fetch()
        }
    }
}

@MainActor
enum PasswordVault {
    case official(Account, String)
    case custom(SelfHosted, String)

    private func exchange<T: Decodable>(_ code: String, _ method: String, body: [String: Any]? = nil) async throws -> T {
        guard code.utf8.count == 9, code.utf8.allSatisfy({ (48...57).contains($0) }) else { throw AccountError.invalid }
        switch self {
        case .official(let account, let owner):
            return try await account.password(owner: owner, code: code, method: method, body: body)
        case .custom(let login, let server):
            return try await AccountAPI.customPassword(session: login, server: server, code: code, method: method, body: body)
        }
    }

    func read(_ code: String) async throws -> CloudPassword? {
        do {
            let result: CloudPassword = try await exchange(code, "GET")
            guard result.valid else { throw AccountError.invalid }
            return result
        } catch AccountError.missing { return nil }
    }

    func write(_ saved: CloudPassword?, code: String) async throws {
        let reply: AccountAPI.Reply
        if let saved {
            guard saved.valid else { throw AccountError.invalid }
            reply = try await exchange(code, "PUT", body: ["password": saved.password, "fingerprint": saved.fingerprint])
        } else {
            reply = try await exchange(code, "DELETE")
        }
        guard reply.ok else { throw AccountError.invalid }
    }
}
