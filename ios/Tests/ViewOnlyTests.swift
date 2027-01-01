import Foundation
import XCTest
@testable import PeerDesk

final class ViewOnlyTests: XCTestCase {
    func testDisconnectPromptIsBoundToTheCurrentConnection() {
        var controls = SessionControls()
        controls.receive(.peer("Studio", nil))
        controls.receive(.viewOnly(false))
        let prompt = DisconnectPrompt(controls: controls, name: "  Studio\n  Mac\u{2028}工作站  ")
        XCTAssertEqual(prompt.device, "Studio Mac 工作站")
        controls.setTyping(true)
        XCTAssertTrue(prompt.isCurrent(in: controls))
        controls.setTyping(false)
        XCTAssertTrue(prompt.isCurrent(in: controls))
        controls.receive(.reconnecting(1))
        XCTAssertFalse(prompt.isCurrent(in: controls))
        controls.receive(.peer("Studio", nil))
        controls.receive(.viewOnly(false))
        XCTAssertFalse(prompt.isCurrent(in: controls))
        controls.receive(.viewOnly(true))
        let restricted = DisconnectPrompt(controls: controls, name: "  \n\t ")
        XCTAssertNil(restricted.device)
        XCTAssertTrue(restricted.isCurrent(in: controls))
        controls.receive(.ended(true, nil))
        XCTAssertFalse(restricted.isCurrent(in: controls))
    }

    func testDisconnectNamePreservesTheDistinguishingSuffix() throws {
        let raw = "Lab-" + String(repeating: "🖥️", count: 80) + "-42"
        let name = try XCTUnwrap(DisconnectPrompt(controls: SessionControls(), name: raw).device)
        XCTAssertLessThanOrEqual(name.count, 32)
        XCTAssertTrue(name.hasPrefix("Lab-"))
        XCTAssertTrue(name.hasSuffix("-42"))
        XCTAssertTrue(name.contains("…"))
    }

    func testSwitchFailureLeavesAuthenticatedSessionAndTypingIntact() throws {
        var state = SessionControls()
        state.receive(.connected("Direct"))
        state.receive(.viewOnly(false))
        state.receive(.peer("Mac", "Mac"))
        state.setTyping(true)
        let id = state.inputID
        let json = #"{"type":"switch_failed","to":"Relay","why":"Unavailable","reason":"offline"}"#
        let event = try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
        guard case .switchFailed(let why) = event else { return XCTFail("Unexpected event") }
        XCTAssertEqual(why, "Unavailable")
        state.receive(event)
        XCTAssertTrue(state.acceptsKey(from: id))
        state.receive(.connected("Relay"))
        XCTAssertFalse(state.acceptsKey(from: id))
    }

    func testSignalReadsLatencyAndLossOnlyFromMeasurements() throws {
        let json = #"{"type":"quality","rtt_ms":24,"fps":60,"loss_permille":20,"width":1280,"height":720}"#
        let event = try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
        guard case .quality(let sample) = event else { return XCTFail("Unexpected event") }
        XCTAssertEqual(sample.bars, 2)
        XCTAssertEqual(sample.height, 720)
        let empty = try JSONDecoder().decode(LinkSample.self, from: Data("{}".utf8))
        XCTAssertEqual(empty.bars, 0)
    }

    private func policy(_ value: String) throws -> SessionEvent {
        let json = #"{"type":"view_only","restricted":\#(value)}"#
        return try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
    }

    func testControlRequiresAuthenticationAndExplicitPermission() throws {
        var controls = SessionControls()
        let never: (Bool) -> Bool = { _ in XCTFail("权限未确认"); return true }
        controls.receive(.connected("Relay"))
        XCTAssertThrowsError(try policy("0"))
        XCTAssertThrowsError(try policy("null"))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .pending)
        controls.setTyping(true)
        XCTAssertFalse(controls.typing)
        XCTAssertFalse(controls.setViewOnly(false, send: never))
        controls.receive(.connected("Direct"))
        controls.receive(try policy("false"))
        XCTAssertEqual(controls.access, .pending)
        XCTAssertFalse(controls.setViewOnly(true, send: never))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .control)
        controls.setTyping(true)
        XCTAssertTrue(controls.acceptsKey(from: controls.inputID))
    }

    func testForceCannotBeOverridden() throws {
        var controls = SessionControls()
        controls.receive(.connected("Direct"))
        controls.receive(try policy("true"))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .restricted)
        XCTAssertFalse(controls.setViewOnly(false) { _ in XCTFail("不能解除对方的限制"); return true })
        controls.setTyping(true)
        XCTAssertFalse(controls.acceptsKey(from: controls.inputID))
        controls.receive(.connected("Relay"))
        controls.receive(try policy("false"))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .control)
    }

    func testOnlyCurrentGesturesCanReachTheLocalRecognizer() {
        var controls = SessionControls()
        controls.receive(.connected("Relay"))
        XCTAssertFalse(controls.acceptsTouch(from: controls.inputID))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.setTyping(true)
        let first = controls.inputID
        XCTAssertTrue(controls.acceptsTouch(from: first))
        controls.receive(.viewOnly(true))
        XCTAssertFalse(controls.acceptsTouch(from: first))
        XCTAssertFalse(controls.typing)
        XCTAssertTrue(controls.acceptsTouch(from: controls.inputID))
        controls.receive(.connected("Direct"))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        XCTAssertTrue(controls.setViewOnly(true) { _ in true })
        let second = controls.inputID
        XCTAssertTrue(controls.acceptsTouch(from: second))
        XCTAssertTrue(controls.setViewOnly(false) { _ in true })
        XCTAssertFalse(controls.acceptsTouch(from: second))
    }

    func testFailedToggleDoesNotChangeModeOrInterruptInput() {
        var controls = SessionControls()
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.setTyping(true)
        let before = controls.inputID
        XCTAssertTrue(controls.setViewOnly(false) { _ in XCTFail("重复设置"); return false })
        XCTAssertEqual(controls.inputID, before)
        XCTAssertFalse(controls.setViewOnly(true) { _ in false })
        XCTAssertEqual(controls.access, .control)
        XCTAssertTrue(controls.acceptsKey(from: before))
        XCTAssertTrue(controls.setViewOnly(true) { $0 })
        XCTAssertEqual(controls.access, .viewOnly)
        XCTAssertNotEqual(controls.inputID, before)
        XCTAssertFalse(controls.typing)
        XCTAssertFalse(controls.setViewOnly(false) { _ in false })
        XCTAssertEqual(controls.access, .viewOnly)
        XCTAssertTrue(controls.setViewOnly(false) { !$0 })
        XCTAssertFalse(controls.typing)
        XCTAssertFalse(controls.acceptsKey(from: controls.inputID))
        controls.setTyping(true)
        XCTAssertFalse(controls.acceptsKey(from: before))
        XCTAssertTrue(controls.acceptsKey(from: controls.inputID))
    }

    func testReconnectDiscardsGesturesAndKeyboardButKeepsLocalChoice() {
        var controls = SessionControls()
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.setTyping(true)
        let first = controls.inputID
        controls.receive(.reconnecting(1))
        XCTAssertNotEqual(first, controls.inputID)
        XCTAssertFalse(controls.typing)
        XCTAssertEqual(controls.access, .pending)
        controls.receive(.connected("Relay"))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        XCTAssertTrue(controls.setViewOnly(true) { _ in true })
        let second = controls.inputID
        controls.receive(.connected("Direct"))
        XCTAssertNotEqual(second, controls.inputID)
        controls.receive(.viewOnly(true))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .restricted)
        controls.receive(.connected("Relay"))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .viewOnly)
        controls.receive(.ended(true, nil))
        controls.receive(.connected("Relay"))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        XCTAssertEqual(controls.access, .control)
    }
}
