import CryptoKit
import Foundation
import Security

/// The server, account and device code are all part of the credential identity.
/// Names, favorites and the account device list never contain a password.
struct PasswordTarget: Hashable {
    let owner: String?
    let server: String
    let code: String

    init?(owner: String?, form: ConnectionForm) {
        guard form.code.count == 9, !form.endpoint.utf8.contains(0) else { return nil }
        self.owner = owner
        server = form.endpoint
        code = form.code
    }

    private static func digest(_ text: String) -> String {
        Data(SHA256.hash(data: Data(text.utf8))).base64EncodedString()
    }

    static func service(_ owner: String?) -> String {
        "cn.peerdesk.remote.password." + (owner.map { "user." + digest($0) } ?? "local")
    }

    var key: String { Self.digest(server + "\u{0}" + code) }
}

protocol DevicePasswords {
    func read(_ target: PasswordTarget) throws -> String?
    func deleteLegacy(_ target: PasswordTarget) throws
    func clear(owner: String?) throws
}

struct LocalPasswords: DevicePasswords {
    private func query(owner: String?) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: PasswordTarget.service(owner),
         kSecAttrSynchronizable as String: false]
    }

    private func query(_ target: PasswordTarget) -> [String: Any] {
        var key = query(owner: target.owner)
        key[kSecAttrAccount as String] = target.key
        return key
    }

    func read(_ target: PasswordTarget) throws -> String? {
        var lookup = query(target)
        lookup[kSecReturnData as String] = true
        var value: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &value)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let bytes = value as? Data,
              let password = String(data: bytes, encoding: .utf8),
              !password.isEmpty, !password.utf8.contains(0) else { throw AccountError.storage }
        return password
    }

    private func remove(_ query: [String: Any]) throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw AccountError.storage }
    }

    // Legacy credentials can still be read and removed. No new password
    // material is written to this device.
    func deleteLegacy(_ target: PasswordTarget) throws {
        try remove(query(target))
    }

    func clear(owner: String?) throws {
        try remove(query(owner: owner))
    }
}
