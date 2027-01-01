import XCTest
@testable import PeerDesk

final class SignInFlowTests: XCTestCase {
    func testLoginChoiceSurvivesRelaunchIndependentlyOfRecentConnections() throws {
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set("old.example", forKey: "server")
        XCTAssertEqual(LoginDestination(defaults), .official)
        for mode in [LoginDestination.selfHosted(""), .selfHosted("node.example"), .official] {
            mode.save(to: defaults)
            XCTAssertEqual(LoginDestination(defaults), mode)
        }
        XCTAssertFalse(officialServer("api.peerdesk.cn:4433"))
        XCTAssertTrue(invalidCustomAddress("signal.peerdesk.cn:4433"))
    }

    func testCustomAddressValidationDoesNotSelectAuthentication() {
        for endpoint in ["", "signal.peerdesk.cn", "SIGNAL.PEERDESK.CN:443", "api.peerdesk.cn:4433",
                         "signal。peerdesk.cn：４４３", "bad port", "https://example.com", "host:0", "host:65536"] {
            XCTAssertTrue(invalidCustomAddress(endpoint), endpoint)
        }
        for endpoint in ["localhost", "node.example.org", "10.0.0.1:4433", "[::1]:4433"] {
            XCTAssertFalse(invalidCustomAddress(endpoint), endpoint)
        }
    }

    func testCaptchaAndSMSAreDistinctAndBoundToThePhone() throws {
        let phone = "13800138000"
        let encoded = "iVBORw0KGgoAAAANSUhEUgAAAL4AAABACAAAAACBh5IoAAAAWklEQVR4nO3OQQ0AMAgAMfybnQVE7NGQXBV03mmjA3/qS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ovLSyxWxVgyMh+AAAAAElFTkSuQmCC"
        let imageJSON: [String: Any] = ["captcha_required": true, "captcha_id": "opaque-id",
            "captcha_png": encoded, "captcha_error": true, "expires_in": 120]
        func parse(_ value: [String: Any]) throws -> SMSReply {
            try JSONDecoder().decode(SMSReply.self, from: JSONSerialization.data(withJSONObject: value))
        }
        let request = try SMSRequest.send(phone)
        XCTAssertEqual(request.body.keys.sorted(), ["phone"])
        let prompt = try request.receive(parse(imageJSON), now: 5)
        XCTAssertTrue(prompt.image?.incorrect == true)
        XCTAssertNil(prompt.sms)
        XCTAssertEqual(prompt.remaining(5.1), 120)
        XCTAssertEqual(prompt.remaining(125), 0)
        let refresh = try SMSRequest.refresh(prompt)
        XCTAssertEqual(refresh.body.keys.sorted(), ["captcha_refresh", "phone"])
        XCTAssertEqual(refresh.body["captcha_refresh"] as? Bool, true)
        let reply = try parse(["challenge": "login"])
        XCTAssertThrowsError(try refresh.receive(reply, now: 0))
        let submitted = try SMSRequest.answer(prompt, "a3B8Z")
        XCTAssertEqual(submitted.body["captcha_id"] as? String, "opaque-id")
        XCTAssertEqual(submitted.body["captcha_answer"] as? String, "a3B8Z")
        XCTAssertEqual(submitted.body["phone"] as? String, phone)
        let sent = try submitted.receive(reply, now: 10)
        XCTAssertNil(sent.image)
        XCTAssertEqual(sent.sms?.challenge, "login")
        XCTAssertEqual(sent.remaining(10.2), 10)
        XCTAssertEqual(sent.remaining(19.9), 1)
        XCTAssertEqual(sent.remaining(20), 0)
        for bad in ["1234", "abc!?", "Ａ1234", " abcde", "123456"] {
            XCTAssertThrowsError(try SMSRequest.answer(prompt, bad))
        }
        for override in [["captcha_png": "***"], ["captcha_id": ""], ["challenge": "unexpected"]] {
            XCTAssertThrowsError(try parse(imageJSON.merging(override) { _, new in new }))
        }
        XCTAssertEqual(SMSRequest.normalizedPhone("+86 138-0013-8000"), phone)
        XCTAssertNil(SMSRequest.normalizedPhone("12345a67890"))
    }

    func testOnlyAnExplicitCurrentPrivacyChoiceEnablesServices() {
        for value in [nil, "", "yes", "accepted", "accepted-v0"] as [String?] {
            let choice = PrivacyChoice(stored: value)
            XCTAssertTrue(choice.needsDecision)
            XCTAssertFalse(choice.allowsServices)
        }
        let declined = PrivacyChoice(stored: PrivacyChoice.declined.rawValue)
        XCTAssertFalse(declined.needsDecision)
        XCTAssertFalse(declined.allowsServices)
        XCTAssertTrue(PrivacyChoice(stored: PrivacyChoice.accepted.rawValue).allowsServices)
    }
}
