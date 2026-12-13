import Foundation
import XCTest
@testable import PeerDesk

final class PeerDisplayTests: XCTestCase {
    private let suite = "PeerDisplayTests." + UUID().uuidString
    private var defaults: UserDefaults? { UserDefaults(suiteName: suite) }
    private let a = String(repeating: "a1", count: 32)
    private let b = String(repeating: "b2", count: 32)
    private let all = DisplayAvailability(fps: true, picture: true, resolution: true)

    override func tearDown() {
        defaults?.removePersistentDomain(forName: suite)
        super.tearDown()
    }

    private func peer(_ key: String?) throws -> SessionEvent {
        let field = key.map { #","display_key":"\#($0)""# } ?? ""
        let json = #"{"type":"peer","name":"Same name","os":"Mac"\#(field)}"#
        return try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
    }

    private func open(_ key: String?) throws -> SessionControls {
        var state = SessionControls(defaults: try XCTUnwrap(defaults))
        state.receive(.connected("Relay", generation: 1))
        state.receive(.viewOnly(false))
        state.receive(try peer(key))
        state.activateFrame(1)
        state.receive(.display(all))
        return state
    }

    func testIndependentPreferencesSurviveSessionEndAndReturnToAutomatic() throws {
        var first = try open(a)
        XCTAssertTrue(first.change(.frameRate(.fps144)) { _, _ in true })
        XCTAssertTrue(first.change(.mode(.design)) { _, _ in true })
        XCTAssertTrue(first.change(.quality(.ultra)) { _, _ in true })
        XCTAssertTrue(first.change(.resolution(.p1440)) { _, _ in true })
        first.receive(.ended(true, nil))
        var other = try open(b)
        other.restoreDisplay { _, _ in XCTFail("设备 B 不继承 A 的设置"); return false }
        XCTAssertTrue(other.change(.quality(.smooth)) { _, _ in true })

        var reopened = try open(a)
        var requests = [[Int32]]()
        reopened.restoreDisplay { requests.append([$0, $1]); return true }
        XCTAssertEqual(requests, [[1, 144], [2, 19], [3, 1440]])
        XCTAssertEqual(reopened.mode, .design)
        XCTAssertEqual(reopened.quality, .ultra)
        XCTAssertTrue(reopened.resetDisplay { _, value in value == 0 })
        var reset = try open(a)
        reset.restoreDisplay { _, _ in XCTFail("已恢复自动"); return false }
        XCTAssertFalse(reset.canResetDisplay)
        var second = try open(b)
        second.restoreDisplay { $0 == 2 && $1 == 1 }
        XCTAssertEqual(second.quality, .smooth)
    }

    func testUnknownOrInvalidIdentityNeverPersists() throws {
        for key in [nil, "", "unverified", String(a.dropLast()), a.uppercased(), a + "0"] {
            var state = try open(key)
            XCTAssertFalse(state.remembersDisplay)
            XCTAssertTrue(state.change(.quality(.hd)) { _, _ in true })
            var later = try open(key)
            later.restoreDisplay { _, _ in XCTFail("身份无效"); return false }
            XCTAssertEqual(later.quality, .auto)
        }
        XCTAssertTrue(defaults?.persistentDomain(forName: suite)?.isEmpty ?? true)
    }

    func testPartialCapabilitiesDoNotEraseHiddenOrUnsentChoices() throws {
        var first = try open(a)
        XCTAssertTrue(first.change(.resolution(.native)) { _, _ in true })
        XCTAssertTrue(first.change(.quality(.original)) { _, _ in true })
        var next = try open(a)
        next.receive(.display(.init(fps: true, picture: false, resolution: false)))
        next.restoreDisplay { _, _ in XCTFail("此设备不支持"); return false }
        XCTAssertTrue(next.change(.frameRate(.fps60)) { _, _ in true })
        next.receive(.display(all))
        next.restoreDisplay { $0 == 2 && $1 == 4 }
        XCTAssertTrue(next.restoreFailed)
        XCTAssertEqual(next.resolution, .auto)
        next.restoreDisplay { _, _ in XCTFail("同代重复能力事件不重发"); return false }
        XCTAssertFalse(next.change(.quality(.hd)) { _, _ in false })
        var again = try open(a)
        again.restoreDisplay { _, _ in true }
        XCTAssertEqual(again.resolution, .native)
        XCTAssertEqual(again.quality, .original)
        XCTAssertEqual(again.frameRate, .fps60)
    }

    func testRetryAndResetOnlyTouchTheOutstandingFields() throws {
        var state = try open(a)
        XCTAssertTrue(state.change(.frameRate(.fps240)) { _, _ in true })
        XCTAssertTrue(state.change(.quality(.hd)) { _, _ in true })
        var next = try open(a)
        next.restoreDisplay { field, _ in field == 1 }
        XCTAssertTrue(next.restoreFailed)
        var calls = [Int32]()
        next.restoreDisplay(retry: true) { field, _ in calls.append(field); return true }
        XCTAssertEqual(calls, [2])
        XCTAssertFalse(next.restoreFailed)
        XCTAssertFalse(next.resetDisplay { field, _ in field == 2 })
        XCTAssertEqual(next.quality, .auto)
        XCTAssertEqual(next.frameRate, .fps240)
        var reopened = try open(a)
        reopened.restoreDisplay { field, value in
            XCTAssertEqual(field, 1)
            XCTAssertEqual(value, 240)
            return true
        }
        XCTAssertTrue(reopened.change(.frameRate(.auto)) { _, value in value == 0 })
        XCTAssertTrue(defaults?.persistentDomain(forName: suite)?.isEmpty ?? true)
    }

    func testMissingKeyAfterReconnectCannotWriteThroughToPreviousPeer() throws {
        var state = try open(a)
        XCTAssertTrue(state.change(.quality(.original)) { _, _ in true })
        state.receive(.connected("Direct", generation: 2))
        state.receive(.viewOnly(false))
        state.receive(try peer(nil))
        state.receive(.display(all))
        state.activateFrame(2)
        XCTAssertFalse(state.remembersDisplay)
        XCTAssertEqual(state.quality, .auto)
        XCTAssertTrue(state.change(.quality(.smooth)) { _, _ in true })
        var first = try open(a)
        first.restoreDisplay { _, _ in true }
        XCTAssertEqual(first.quality, .original)
        let domain = try XCTUnwrap(defaults?.persistentDomain(forName: suite))
        XCTAssertEqual(domain.count, 1)
        let data = try XCTUnwrap(domain.values.first as? Data)
        let fields = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Int])
        XCTAssertEqual(Set(fields.keys), ["mode", "quality", "frameRate", "resolution"])
    }

    func testReconnectOnlyReplaysNewlyAvailablePreferences() throws {
        var state = try open(a)
        XCTAssertTrue(state.change(.mode(.design)) { _, _ in true })
        state.receive(.connected("Direct", generation: 2))
        state.receive(.viewOnly(true))
        state.receive(.display(all))
        state.restoreDisplay { _, _ in XCTFail("未认证"); return true }
        state.receive(try peer(a))
        state.activateFrame(2)
        state.restoreDisplay { _, _ in XCTFail("同一会话由核心重发"); return true }
        XCTAssertEqual(state.mode, .design)
        state.receive(.connected("Direct", generation: 3))
        state.receive(.viewOnly(false))
        state.receive(try peer(b))
        state.receive(.display(all))
        state.activateFrame(3)
        XCTAssertEqual(state.mode, .everyday)
        XCTAssertTrue(state.change(.frameRate(.fps30)) { _, _ in true })
        var previous = try open(a)
        previous.restoreDisplay { _, _ in true }
        XCTAssertEqual(previous.mode, .design)
        XCTAssertEqual(previous.frameRate, .auto)
    }
}
