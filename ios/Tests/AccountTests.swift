import XCTest
@testable import PeerDesk

final class AccountTests: XCTestCase {
    func testWebsiteAndApprovalUseTheSameOrigin() {
        XCTAssertEqual(AccountEndpoints.website.absoluteString, "https://peerdesk.cn")
        XCTAssertEqual(LoginRequest(verifier: "test").url.host, AccountEndpoints.website.host)
    }

    func testNativeRequestsUseTheApiDomain() {
        for path in ["auth/methods", "auth/device/exchange", "auth/device/refresh", "auth/device/logout",
                     "device/me", "device/book", "device/book/123456789"] {
            XCTAssertEqual(AccountEndpoints.api(path)?.absoluteString, "https://api.peerdesk.cn/api/v1/" + path)
        }
    }

    @MainActor
    func testOfficialHTTPSIsOffMainAndPreservesStatusCodes() async throws {
        let transport = AccountTransport { custom, method, url, auth, body in
            XCTAssertFalse(custom)
            XCTAssertFalse(Thread.isMainThread)
            XCTAssertEqual(method, "POST")
            XCTAssertEqual(url, "https://api.peerdesk.cn/api/v1/auth/device/refresh")
            XCTAssertEqual(auth, "")
            XCTAssertTrue(body.contains("abc.0.tag"))
            return Data([0, 200]) + Data(#"{"challenge":"工作室😀"}"#.utf8)
        }
        let reply: SMSChallenge = try await transport.send("auth/device/refresh", "POST", body: ["refresh": "abc.0.tag"])
        XCTAssertEqual(reply.challenge, "工作室😀")
        for (status, expected) in [(401, AccountError.unauthorized), (404, .missing), (302, .invalid), (429, .tooManyRequests), (0, .secureConnection)] {
            let rejected = AccountTransport { _, _, _, _, _ in
                status == 0 ? nil : Data([UInt8(status >> 8), UInt8(status & 255)])
            }
            do {
                let _: SMSChallenge = try await rejected.send("device/me", bearer: "a.b.c")
                XCTFail("Accepted a failed native request")
            } catch {
                XCTAssertEqual(error as? AccountError, expected)
            }
        }
    }

    @MainActor
    func testCustomHTTPSUsesOnlySelfHostedCredentials() async throws {
        let token = "s1." + String(repeating: "a", count: 64)
        let transport = AccountTransport { custom, method, url, auth, body in
            XCTAssertTrue(custom)
            XCTAssertFalse(Thread.isMainThread)
            XCTAssertEqual(method, "GET")
            XCTAssertEqual(url, "https://console.example.org:8443/api/passwords/012345678")
            XCTAssertEqual(auth, token)
            XCTAssertTrue(body.isEmpty)
            return Data([1, 148])
        }
        let url = URL(string: "https://console.example.org:8443/api/passwords/012345678")!
        for (bearer, expected) in [(token, AccountError.missing), ("a.b.c", .invalid)] {
            do {
                let _: CloudPassword = try await transport.sendCustom(url, "GET", bearer: bearer, body: nil)
                XCTFail("Accepted a missing password or invalid token")
            } catch {
                XCTAssertEqual(error as? AccountError, expected)
            }
        }
    }

    func testMethodsRequireBothBooleans() throws {
        let decoder = JSONDecoder()
        let methods = try decoder.decode(LoginMethods.self, from: Data(#"{"sms":false,"wechat":true}"#.utf8))
        XCTAssertEqual(methods.title, String(localized: "Sign in with WeChat"))
        XCTAssertNil(LoginMethods(sms: false, wechat: false).title)
        for value in [#"{"sms":1,"wechat":false}"#, #"{"wechat":true}"#] {
            XCTAssertThrowsError(try decoder.decode(LoginMethods.self, from: Data(value.utf8)))
        }
    }

    func testS256AndApproval() throws {
        let request = LoginRequest(verifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
        XCTAssertEqual(request.url.absoluteString, "https://peerdesk.cn/#account/ios/E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
        XCTAssertEqual(request.prefix, "E9Melh")
        XCTAssertFalse(LoginRequest.valid("123456"))
        XCTAssertFalse(LoginRequest.valid("123456７８"))
        XCTAssertTrue(LoginRequest.valid("00000001"))
        XCTAssertNotEqual(try LoginRequest.make().url, try LoginRequest.make().url)
    }

    func testTokenRotationRejectsWrongSessionAndReplay() throws {
        let access = "header.payload.signature"
        let tokens = Credentials(session: "one", refresh: "one.2.tag", access: access, expires_in: 600)
        XCTAssertNoThrow(try tokens.validate(previous: "one.1.tag"))
        XCTAssertThrowsError(try tokens.validate(previous: "two.1.tag"))
        XCTAssertThrowsError(try tokens.validate(previous: tokens.refresh))
    }

    func testSMSAndJWT() throws {
        XCTAssertTrue(SMSChallenge.validPhone("13800138000"))
        XCTAssertFalse(SMSChallenge.validPhone("12800138000"))
        XCTAssertTrue(SMSChallenge.validCode("000014"))
        XCTAssertFalse(SMSChallenge.validCode("00001４"))
        let credentials = Credentials(session: "abc", refresh: "abc.2.tag", access: "header.payload.signature", expires_in: 600)
        XCTAssertNoThrow(try credentials.validate(previous: "abc.1.tag"))
        let json = #"{"id":"1","name":"A","session":"abc","relay_token":"r1.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","signal_pin":"babababababababababababababababababababababababababababababababa","membership":{"vip":true,"expires_at":1,"remaining_bytes":3000000000,"monthly_bytes":5368709120,"unlimited":false}}"#
        let user = try JSONDecoder().decode(AccountProfile.self, from: Data(json.utf8))
        XCTAssertEqual(user.membership?.remaining_bytes, 3_000_000_000)
        try user.validate(session: "abc", previous: nil)
        XCTAssertEqual(user.signalCredential, user.relay_token + "@" + String(repeating: "ba", count: 32))
    }

    func testSelfHostedLoginScope() throws {
        let url = try SelfHosted.endpoint("https://example.org:9000/")
        XCTAssertEqual(url.absoluteString, "https://example.org:9000/api/login")
        for bad in ["http://example.org", "https://user@example.org", "https://host/path",
                    "https://host?args", "https://api.peerdesk.cn", "https://peerdesk.cn."] {
            XCTAssertThrowsError(try SelfHosted.endpoint(bad))
        }
        let token = "s1." + String(repeating: "a", count: 64)
        let user = try SelfHosted(server: "example.org", token: token, expires: 5000)
        XCTAssertEqual(user.credential(for: "example.org", now: 1000), token)
        XCTAssertEqual(user.credential(for: "other.example", now: 1000), "")
        XCTAssertEqual(user.credential(for: "example.org", now: 5000), "")
        XCTAssertTrue(officialServer("signal.peerdesk.cn:443"))
        XCTAssertFalse(officialServer("signal.peerdesk.cn.example"))
    }

    func testDeviceLimitAllowsReplacingAndDeletingAtCapacity() throws {
        let entries = try (0..<5000).map { index in
            try XCTUnwrap(BookEntry(code: String(format: "%09d", index), name: "Desk", favorite: false))
        }
        let extra = try XCTUnwrap(BookEntry(code: "999999999", name: "New", favorite: true))
        var book = try DeviceBook(entries: entries)
        book.save(extra)
        XCTAssertEqual(book.devices.count, 5000)
        XCTAssertThrowsError(try DeviceBook(entries: entries + [extra]))
        var changed = entries[1]
        changed.favorite = true
        book.save(changed)
        XCTAssertTrue(book.devices.last?.favorite == true)
        book.remove(changed)
        book.save(extra)
        XCTAssertEqual(book.devices.last, extra)
    }

    func testAccountPeers() throws {
        let json = #"{"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","book":[{"code":"000123456","name":"Studio","favorite":true}],"devices":[{"name":"Mac","platform":"macos","code":"000000002","last_seen":100},{"name":"Phone","platform":"ios","code":"","last_seen":200}]}"#
        let peers = try JSONDecoder().decode(AccountPeers.self, from: Data(json.utf8))
        XCTAssertEqual(peers.devices.map(\.code), ["000000002", ""])
        XCTAssertEqual(try peers.updatedBook(since: nil)?.devices.first?.name, "Studio")
        let same = AccountPeers(devices: [], book_version: peers.book_version, book: nil)
        XCTAssertNil(try same.updatedBook(since: peers.book_version))
        XCTAssertThrowsError(try same.updatedBook(since: nil))
        let empty = AccountPeers(devices: [], book_version: String(repeating: "b", count: 64), book: [])
        XCTAssertEqual(try empty.updatedBook(since: peers.book_version)?.devices.count, 0)
        let malformed = AccountPeers(devices: [], book_version: "invalid", book: [])
        XCTAssertThrowsError(try malformed.updatedBook(since: nil))
    }

    func testRememberedPasswordsRequireVerifiedDeviceAndPermanentPassword() throws {
        let pin = String(repeating: "ab", count: 32)
        XCTAssertFalse(CloudPassword(password: "abcdefgh", fingerprint: pin).valid)
        XCTAssertFalse(CloudPassword(password: "AB23CD78EF", fingerprint: pin).valid)
        XCTAssertFalse(CloudPassword(password: "long-lived!", fingerprint: "bad").valid)
        XCTAssertFalse(CloudPassword(password: "long-lived!", fingerprint: String(repeating: "0", count: 64)).valid)
        XCTAssertTrue(CloudPassword(password: "long-lived!", fingerprint: pin).valid)
    }

    func testBook() throws {
        var book = DeviceBook()
        var desk = try XCTUnwrap(BookEntry(code: "000000001", name: " Desk ", favorite: false))
        XCTAssertEqual(desk.name, "Desk")
        book.save(desk)
        book.save(try XCTUnwrap(BookEntry(code: "000000002", name: "Mac", favorite: false)))
        desk = try XCTUnwrap(BookEntry(code: desk.code, name: "Work", favorite: false))
        desk.favorite = true
        book.save(desk)
        let restored = try JSONDecoder().decode(DeviceBook.self, from: JSONEncoder().encode(book))
        XCTAssertEqual(restored.matching("").map(\.name), ["Work","Mac"])
        XCTAssertEqual(restored.matching("wor"), [desk])
        XCTAssertEqual(restored.matching("000000001"), [desk])
        book.remove(desk)
        XCTAssertTrue(book.matching("work").isEmpty)
        XCTAssertNil(BookEntry(code: "12345678９", name: "Work", favorite: true))
        for name in ["  ", "a\tb", String(repeating: "森", count: 41)] {
            XCTAssertNil(BookEntry(code: desk.code, name: name, favorite: false))
        }
    }
}
