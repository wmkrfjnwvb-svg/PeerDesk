import Foundation
import XCTest
@testable import PeerDesk

final class ViewOnlyTests: XCTestCase {
    private func policy(_ value: String) throws -> SessionEvent {
        let json = #"{"type":"view_only","restricted":\#(value)}"#
        return try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
    }

    func testControlRequiresAuthenticationAndExplicitPermission() throws {
        var controls = SessionControls()
        let never: (Bool) -> Bool = { _ in XCTFail("权限未确认"); return true }
        controls.receive(.connected("Relay", generation: 1))
        XCTAssertThrowsError(try policy("0"))
        XCTAssertThrowsError(try policy("null"))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(1)
        XCTAssertEqual(controls.access, .pending)
        controls.setTyping(true)
        XCTAssertFalse(controls.typing)
        XCTAssertFalse(controls.setViewOnly(false, send: never))
        controls.receive(.connected("Direct", generation: 2))
        controls.receive(try policy("false"))
        XCTAssertEqual(controls.access, .pending)
        XCTAssertFalse(controls.setViewOnly(true, send: never))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(2)
        XCTAssertEqual(controls.access, .control)
        controls.setTyping(true)
        XCTAssertTrue(controls.acceptsKey(from: controls.inputID))
    }

    func testForceCannotBeOverriddenButDisplayRemainsAvailable() throws {
        var controls = SessionControls()
        controls.receive(.connected("Direct", generation: 1))
        controls.receive(try policy("true"))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(1)
        controls.receive(.display(.init(fps: true, picture: false, resolution: false)))
        XCTAssertEqual(controls.access, .restricted)
        XCTAssertFalse(controls.setViewOnly(false) { _ in XCTFail("不能解除对方的限制"); return true })
        controls.setTyping(true)
        XCTAssertFalse(controls.acceptsKey(from: controls.inputID))
        XCTAssertTrue(controls.change(.frameRate(.fps60)) { $0 == 1 && $1 == 60 })
        controls.receive(.connected("Relay", generation: 2))
        controls.receive(try policy("false"))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(2)
        XCTAssertEqual(controls.access, .control)
    }

    func testOnlyCurrentGesturesCanReachTheLocalRecognizer() {
        var controls = SessionControls()
        controls.receive(.connected("Relay", generation: 1))
        XCTAssertFalse(controls.acceptsTouch(from: controls.inputID))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(1)
        controls.setTyping(true)
        let first = controls.inputID
        XCTAssertTrue(controls.acceptsTouch(from: first))
        controls.receive(.viewOnly(true))
        XCTAssertFalse(controls.acceptsTouch(from: first))
        XCTAssertFalse(controls.typing)
        XCTAssertTrue(controls.acceptsTouch(from: controls.inputID))
        controls.receive(.connected("Direct", generation: 2))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(2)
        XCTAssertTrue(controls.setViewOnly(true) { _ in true })
        let second = controls.inputID
        XCTAssertTrue(controls.acceptsTouch(from: second))
        XCTAssertTrue(controls.setViewOnly(false) { _ in true })
        XCTAssertFalse(controls.acceptsTouch(from: second))
    }

    func testFailedToggleDoesNotChangeModeOrInterruptInput() {
        var controls = SessionControls()
        controls.connectAndRender()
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
        controls.connectAndRender()
        controls.setTyping(true)
        let first = controls.inputID
        controls.receive(.reconnecting(1))
        XCTAssertNotEqual(first, controls.inputID)
        XCTAssertFalse(controls.typing)
        XCTAssertEqual(controls.access, .pending)
        controls.receive(.connected("Relay", generation: 2))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(2)
        XCTAssertTrue(controls.setViewOnly(true) { _ in true })
        let second = controls.inputID
        controls.receive(.connected("Direct", generation: 3))
        XCTAssertNotEqual(second, controls.inputID)
        controls.receive(.viewOnly(true))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(3)
        XCTAssertEqual(controls.access, .restricted)
        controls.receive(.connected("Relay", generation: 4))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(4)
        XCTAssertEqual(controls.access, .viewOnly)
        controls.receive(.ended(true, nil))
        controls.receive(.connected("Relay", generation: 5))
        controls.receive(.viewOnly(false))
        controls.receive(.peer(nil, nil))
        controls.activateFrame(5)
        XCTAssertEqual(controls.access, .control)
    }
}
