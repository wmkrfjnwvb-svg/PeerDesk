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
        let access = String(repeating: "A", count: 43)
        let tokens = Credentials(session: "one", refresh: "one.2.tag", access: access, expires_in: 600)
        XCTAssertNoThrow(try tokens.validate(previous: "one.1.tag"))
        XCTAssertThrowsError(try tokens.validate(previous: "two.1.tag"))
        XCTAssertThrowsError(try tokens.validate(previous: tokens.refresh))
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
