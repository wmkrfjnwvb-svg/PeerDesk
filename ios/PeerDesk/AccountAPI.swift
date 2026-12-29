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

enum AccountError: Error { case storage, unauthorized, invalid }

struct AccountProfile: Decodable, Equatable {
    let id, name, session: String
}

struct Credentials: Decodable {
    let session, refresh, access: String
    let expires_in: Int

    func validate(previous: String?) throws {
        guard !session.isEmpty, (1...600).contains(expires_in),
              access.count == 43, access.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") }),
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

private final class RefuseRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

enum AccountEndpoints {
    static let website = URL(string: "https://peerdesk.cn")!

    static func api(_ path: String) -> URL? {
        URL(string: "https://api.peerdesk.cn/api/v1/" + path)
    }
}

enum AccountAPI {
    struct Reply: Decodable { let ok: Bool }

    private static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.httpShouldSetCookies = false
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.timeoutIntervalForRequest = 15
        config.timeoutIntervalForResource = 25
        return URLSession(configuration: config, delegate: RefuseRedirect(), delegateQueue: nil)
    }()

    static func send<T: Decodable>(_ path: String, _ method: String = "GET", bearer: String? = nil,
                                   body: [String: Any]? = nil) async throws -> T {
        guard let url = AccountEndpoints.api(path) else { throw AccountError.invalid }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let body {
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if let bearer { request.setValue("Bearer " + bearer, forHTTPHeaderField: "Authorization") }
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else { throw AccountError.invalid }
        if http.statusCode == 401 { throw AccountError.unauthorized }
        guard http.statusCode == 200 else { throw AccountError.invalid }
        return try JSONDecoder().decode(T.self, from: data)
    }
}
