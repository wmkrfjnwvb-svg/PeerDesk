import SwiftUI

/// All session operations enter through perform. A suspended request keeps the gate
/// until publication, so logout and a subsequent login cannot overtake a book load.
@MainActor
final class Account: ObservableObject {
    @Published private(set) var profile: AccountProfile?
    @Published private(set) var book = DeviceBook()
    @Published private(set) var organization = DeviceOrganization()
    @Published private(set) var busy = false
    @Published private(set) var message: String?
    @Published private(set) var loaded = false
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

    private func reset() {
        book = DeviceBook()
        organization = DeviceOrganization()
        loaded = false
        profile = nil
        access = ""
        deadline = .distantPast
    }

    func restore() {
        guard profile == nil else { return }
        perform {
            guard let refresh = try RefreshKey.read() else { return }
            try await self.rotate(refresh)
            try await self.fetch()
        }
    }

    func login(_ request: LoginRequest, code: String) {
        guard profile == nil, LoginRequest.valid(code) else { return }
        perform {
            let tokens: Credentials = try await AccountAPI.send("auth/device/exchange", "POST",
                body: ["verifier": request.verifier, "code": code])
            try await self.accept(tokens, previous: nil)
            try await self.fetch()
        }
    }

    private func accept(_ tokens: Credentials, previous: String?) async throws {
        try tokens.validate(previous: previous)
        let until = Date().addingTimeInterval(Double(tokens.expires_in) - 30)
        let user: AccountProfile = try await AccountAPI.send("device/me", bearer: tokens.access)
        guard !user.id.isEmpty, user.session == tokens.session,
              profile == nil || profile?.id == user.id else { throw AccountError.unauthorized }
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

    private func ensureAccess() async throws {
        if deadline > Date() { return }
        guard let refresh = try RefreshKey.read(), let profile,
              refresh.hasPrefix(profile.session + ".") else { throw AccountError.unauthorized }
        try await rotate(refresh)
    }

    func logout() {
        guard profile != nil else { return }
        perform {
            do {
                try await self.ensureAccess()
                try RefreshKey.clear()
                let token = self.access
                self.reset()
                let response: AccountAPI.Reply = try await AccountAPI.send("auth/device/logout", "POST", bearer: token)
                guard response.ok else { throw AccountError.invalid }
            } catch AccountError.storage {
                throw AccountError.storage
            } catch {
                try RefreshKey.clear()
                self.reset()
                self.message = String(localized: "Signed out locally. Revoke this device on peerdesk.cn.")
            }
        }
    }

    // Scope presentation preferences to the stable account ID, never to a bearer token.
    private var organizationKey: String? { profile.map { "book.layout." + $0.id } }

    func organize(_ layout: DeviceOrganization, owner: String) {
        guard profile?.session == owner, let key = organizationKey else { return }
        var current = layout
        current.retain(book)
        organization = current
        if let encoded = try? JSONEncoder().encode(current) { UserDefaults.standard.set(encoded, forKey: key) }
    }

    private func fetch() async throws {
        let result: DeviceBook = try await AccountAPI.send("device/book", bearer: access)
        guard result.devices.count <= 200 else { throw AccountError.invalid }
        book = result
        if let key = organizationKey, let owner = profile?.session {
            let data = UserDefaults.standard.data(forKey: key) ?? Data()
            organize((try? JSONDecoder().decode(DeviceOrganization.self, from: data)) ?? DeviceOrganization(), owner: owner)
        }
        loaded = true
    }

    func reload() {
        guard profile != nil else { return }
        perform {
            self.loaded = false
            try await self.ensureAccess()
            try await self.fetch()
        }
    }

    func change(_ entry: BookEntry, remove: Bool, owner: String, newGroup: String? = nil) {
        guard profile?.session == owner, loaded else { return }
        perform {
            self.loaded = false
            try await self.ensureAccess()
            let response: AccountAPI.Reply = try await AccountAPI.send("device/book/" + entry.code,
                remove ? "DELETE" : "PUT", bearer: self.access,
                body: remove ? nil : ["name": entry.name, "favorite": entry.favorite])
            guard response.ok else { throw AccountError.invalid }
            try await self.fetch()
            if let newGroup, !remove {
                var layout = self.organization
                layout.move(entry.code, to: newGroup)
                self.organize(layout, owner: owner)
            }
        }
    }
}
