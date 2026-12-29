import CryptoKit
import Foundation
import Security

struct LoginMethods: Decodable {
    let sms, wechat: Bool
    var title: String? {
        switch (sms, wechat) {
        case (true, true): return String(localized: "Choose SMS or WeChat on peerdesk.cn")
        case (true, false): return String(localized: "Sign in with SMS")
        case (false, true): return String(localized: "Sign in with WeChat")
        default: return nil
        }
    }
}

private extension Data {
    var base64URL: String {
        base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }
}

struct LoginRequest {
    let verifier: String
    private var challenge: String { Data(SHA256.hash(data: Data(verifier.utf8))).base64URL }
    var prefix: String { String(challenge.prefix(6)) }
    var url: URL {
        URL(string: "/#account/ios/\(challenge)", relativeTo: AccountEndpoints.website)!.absoluteURL
    }

    static func make() throws -> Self {
        var random = [UInt8](repeating: 0, count: 32)
        guard SecRandomCopyBytes(kSecRandomDefault, 32, &random) == errSecSuccess else {
            throw AccountError.storage
        }
        return Self(verifier: Data(random).base64URL)
    }

    static func valid(_ code: String) -> Bool {
        code.utf8.count == 8 && code.utf8.allSatisfy { (48...57).contains($0) }
    }
}

enum AccountError: Error { case storage, unauthorized, invalid, missing, secureConnection, tooManyRequests, bookFull }

struct PeerAccess: Decodable {
    let ticket, fingerprint: String
    static func isTicket(_ text: String) -> Bool {
        (text.hasPrefix("p0.") || text.hasPrefix("p1.")) && text.utf8.count == 67
            && text.dropFirst(3).allSatisfy { $0.isASCII && $0.isHexDigit && !$0.isUppercase }
    }
    var valid: Bool {
        Self.isTicket(ticket) && ticket.dropFirst(3).contains { $0 != "0" }
            && fingerprint.utf8.count == 64 && fingerprint.contains { $0 != "0" }
            && fingerprint.allSatisfy { $0.isASCII && $0.isHexDigit }
    }
}

struct CloudPassword: Decodable {
    let password, fingerprint: String
    var valid: Bool {
        guard !PeerAccess.isTicket(password), (1...1024).contains(password.utf8.count), !password.utf8.contains(0), fingerprint.utf8.count == 64,
              fingerprint.contains(where: { $0 != "0" }),
              fingerprint.allSatisfy({ $0.isASCII && $0.isHexDigit }) else { return false }
        if password.count == 8 && password.allSatisfy({ "abcdefghjkmnpqrstuvwxyz23456789".contains($0) }) { return false }
        if password.count == 10 && password.allSatisfy({ "23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains($0) }) { return false }
        return true
    }
}

struct SelfHosted {
    let server: String
    private let token: String
    let expires: TimeInterval
    let origin: URL?

    static func validToken(_ value: String) -> Bool {
        value.hasPrefix("s1.") && value.utf8.count == 67 &&
            value.dropFirst(3).allSatisfy { $0.isASCII && $0.isHexDigit && !$0.isUppercase }
    }

    init(server: String, token: String, expires: TimeInterval, origin: URL? = nil) throws {
        guard !invalidCustomAddress(server), Self.validToken(token) else {
            throw AccountError.invalid
        }
        self.server = server
        self.token = token
        self.expires = expires
        self.origin = origin
    }

    func credential(for server: String, now: TimeInterval = Date().timeIntervalSince1970) -> String {
        self.server == server && now < expires ? token : ""
    }

    static func endpoint(_ address: String) throws -> URL {
        guard var origin = URLComponents(string: address.trimmingCharacters(in: .whitespacesAndNewlines)),
              origin.scheme == "https", let host = origin.host?.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: ".")),
              !host.isEmpty, host != "peerdesk.cn", !host.hasSuffix(".peerdesk.cn"),
              origin.user == nil, origin.password == nil, origin.query == nil, origin.fragment == nil,
              ["", "/"].contains(origin.path), (1...65535).contains(origin.port ?? 443) else { throw AccountError.invalid }
        origin.path = "/api/login"
        guard let url = origin.url else { throw AccountError.invalid }
        return url
    }
}

struct AccountPeers: Decodable {
    struct Peer: Decodable, Equatable {
        let name, platform, code: String
        let last_seen: Int64
    }
    let devices: [Peer]
    let book_version: String
    let book: [BookEntry]?

    // 没有 book 表示版本未变，空数组才表示删除了最后一项。
    func updatedBook(since previous: String?) throws -> DeviceBook? {
        guard book_version.utf8.count == 64,
              book_version.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
        else { throw AccountError.invalid }
        if previous == book_version { return nil }
        guard let book else { throw AccountError.invalid }
        return try DeviceBook(entries: book)
    }
}

struct AccountProfile: Decodable, Equatable {
    struct Membership: Decodable, Equatable {
        let vip, unlimited: Bool
        let expires_at: Int64
        let remaining_bytes, monthly_bytes: UInt64
    }
    let id, name, session, relay_token: String
    let signal_pin: String?
    var signalCredential: String? {
        guard let signal_pin, signal_pin.utf8.count == 64, signal_pin.contains(where: { $0 != "0" }),
              signal_pin.allSatisfy({ $0.isASCII && $0.isHexDigit && !$0.isUppercase }) else { return nil }
        return relay_token + "@" + signal_pin
    }
    let membership: Membership?

    func validate(session expected: String, previous: Self?) throws {
        guard !id.isEmpty, session == expected,
              relay_token.hasPrefix("r1."), relay_token.utf8.count == 46,
              relay_token.dropFirst(3).allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "-_".contains($0)) }),
              previous == nil || (previous?.id == id && previous?.session == session) else {
            throw AccountError.unauthorized
        }
    }
}

struct Credentials: Decodable {
    let session, refresh, access: String
    let expires_in: Int

    func validate(previous: String?) throws {
        guard !session.isEmpty, (1...600).contains(expires_in),
              access.split(separator: ".", omittingEmptySubsequences: false).count == 3,
              access.split(separator: ".").count == 3,
              access.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "-_.".contains($0)) }),
              refresh.hasPrefix(session + "."), previous != refresh,
              previous?.hasPrefix(session + ".") ?? true else { throw AccountError.invalid }
    }
}

enum RefreshKey {
    private static var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "cn.peerdesk.remote.device",
         kSecAttrAccount as String: "refresh"]
    }

    static func read() throws -> String? {
        var item = query
        item[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(item as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data,
              let value = String(data: data, encoding: .utf8) else { throw AccountError.storage }
        return value
    }

    static func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw AccountError.storage }
    }

    static func store(_ token: String) throws {
        var item = query
        item[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        item[kSecValueData as String] = Data(token.utf8)
        guard SecItemAdd(item as CFDictionary, nil) == errSecSuccess else { throw AccountError.storage }
    }
}

enum AccountEndpoints {
    static let website = URL(string: "https://peerdesk.cn")!

    static func api(_ path: String) -> URL? {
        URL(string: "https://api.peerdesk.cn/api/v1/" + path)
    }
}

// Exactly one blocking Rust request on a background queue. The account
// actor alone decides whether a rejected authenticated request can be retried.
struct AccountTransport: Sendable {
    let exchange: @Sendable (Bool, String, String, String, String) -> Data?

    static let native = Self { custom, method, url, bearer, body in
        var bytes = Data(count: Int(PD_ACCOUNT_CAPACITY))
        let count = bytes.withUnsafeMutableBytes { (buffer: UnsafeMutableRawBufferPointer) in
            pd_account_request(custom, method, url, bearer, body,
                               buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count)
        }
        guard count >= 2, count <= bytes.count else { return nil }
        return bytes.prefix(count)
    }

    func send<T: Decodable>(_ path: String, _ method: String = "GET", bearer: String? = nil,
                            body: [String: Any]? = nil) async throws -> T {
        guard let url = AccountEndpoints.api(path) else { throw AccountError.invalid }
        return try await request(custom: false, url, method, bearer: bearer, body: body)
    }

    func sendCustom<T: Decodable>(_ url: URL, _ method: String, bearer: String?,
                                   body: [String: Any]?) async throws -> T {
        if let bearer, !SelfHosted.validToken(bearer) { throw AccountError.invalid }
        return try await request(custom: true, url, method, bearer: bearer, body: body)
    }

    private func request<T: Decodable>(custom: Bool, _ endpoint: URL, _ method: String, bearer: String?,
                                       body: [String: Any]?) async throws -> T {
        let url = endpoint.absoluteString
        let payload = try body.map { String(decoding: try JSONSerialization.data(withJSONObject: $0), as: UTF8.self) } ?? ""
        let reply: Data? = await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .utility).async {
                continuation.resume(returning: exchange(custom, method, url, bearer ?? "", payload))
            }
        }
        guard let reply else { throw AccountError.secureConnection }
        guard reply.count >= 2, reply.count <= Int(PD_ACCOUNT_CAPACITY) else { throw AccountError.invalid }
        let status = reply.prefix(2).reduce(0) { ($0 << 8) | Int($1) }
        if status == 409, method == "PUT", endpoint.path.contains("/device/book/") { throw AccountError.bookFull }
        return try AccountAPI.decode(reply.dropFirst(2), status: status)
    }
}

enum AccountAPI {
    struct Reply: Decodable { let ok: Bool }

    static func send<T: Decodable>(_ path: String, _ method: String = "GET", bearer: String? = nil,
                                   body: [String: Any]? = nil) async throws -> T {
        try await AccountTransport.native.send(path, method, bearer: bearer, body: body)
    }

    static func loginCustom(server: String, address: String, username: String, password: String) async throws -> SelfHosted {
        struct Reply: Decodable { let token: String; let expires_in: Int }
        guard !invalidCustomAddress(server), !username.isEmpty, !password.isEmpty else { throw AccountError.invalid }
        let reply: Reply = try await AccountTransport.native.sendCustom(SelfHosted.endpoint(address), "POST", bearer: nil,
            body: ["username": username, "password": password])
        guard (1...86400).contains(reply.expires_in) else { throw AccountError.invalid }
        return try SelfHosted(server: server, token: reply.token, expires: Date().timeIntervalSince1970 + Double(reply.expires_in), origin: SelfHosted.endpoint(address))
    }

    static func customDevice<T: Decodable>(_ login: SelfHosted, _ path: String, _ method: String, body: [String: Any]?) async throws -> T {
        let bearer = login.credential(for: login.server)
        guard !bearer.isEmpty, let origin = login.origin else { throw AccountError.unauthorized }
        let route = path == "auth/device/logout" ? "logout" : path
        guard let url = URL(string: "/api/" + route, relativeTo: origin)?.absoluteURL else { throw AccountError.invalid }
        return try await AccountTransport.native.sendCustom(url, method, bearer: bearer, body: body)
    }

    static func customPassword<T: Decodable>(session: SelfHosted, server: String, code: String,
                                             method: String, body: [String: Any]?) async throws -> T {
        let bearer = session.credential(for: server)
        guard !bearer.isEmpty, let origin = session.origin,
              let url = URL(string: "/api/passwords/" + code, relativeTo: origin)?.absoluteURL else { throw AccountError.invalid }
        return try await AccountTransport.native.sendCustom(url, method, bearer: bearer, body: body)
    }

    fileprivate static func decode<T: Decodable>(_ data: Data, status: Int) throws -> T {
        if status == 429 { throw AccountError.tooManyRequests }
        if status == 404 { throw AccountError.missing }
        if status == 401 { throw AccountError.unauthorized }
        guard status == 200 else { throw AccountError.invalid }
        return try JSONDecoder().decode(T.self, from: data)
    }
}
