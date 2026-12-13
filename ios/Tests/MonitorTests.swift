import Foundation
import XCTest
@testable import PeerDesk

final class MonitorTests: XCTestCase {
    private func event(_ generation: Int64 = 1, active: Int = 0, count: Int = 2, width: Int = 1280) throws -> SessionEvent {
        let screen = #"{"x":-1280,"y":-10,"width":\#(width),"height":720}"#
        let screens = Array(repeating: screen, count: count).joined(separator: ",")
        let json = #"{"type":"monitors","generation":\#(generation),"active":\#(active),"screens":[\#(screens)]}"#
        return try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
    }

    func testMonitorWireBoundsAndNegativeCoordinates() throws {
        let handshake = #"{"type":"connected","route":"Relay","generation":9223372036854775807}"#
        let decoded = try JSONDecoder().decode(SessionEvent.self, from: Data(handshake.utf8))
        guard case .connected("Relay", Int64.max) = decoded else { return XCTFail("连接代次丢失") }
        guard case .monitors(let list) = try event(Int64.max, active: 15, count: 16) else {
            return XCTFail("未能解析有效的多屏事件")
        }
        XCTAssertEqual(list.generation, Int64.max)
        XCTAssertEqual(list.active, 15)
        XCTAssertEqual(list.screens.first?.x, -1280)
        XCTAssertEqual(list.screens.first?.y, -10)
        for count in [0, 1, 17] { XCTAssertThrowsError(try event(count: count)) }
        for index in [-1, 2] { XCTAssertThrowsError(try event(active: index)) }
        for width in [-1, 0, Int.max] { XCTAssertThrowsError(try event(width: width)) }
        XCTAssertThrowsError(try event(0))
        XCTAssertThrowsError(try event(-1))
    }

    func testOldPeersIncompleteAuthorizationAndStaleChoices() throws {
        var state = SessionControls()
        let reject: (Int64, Int32) -> Bool = { _, _ in XCTFail("不应发送"); return true }
        state.receive(.connected("Relay", generation: 1))
        state.receive(.viewOnly(false))
        state.receive(.peer(nil, nil))
        state.activateFrame(1)
        XCTAssertNil(state.monitors)
        state.receive(.connected("Direct", generation: 2))
        state.receive(try event(1))
        state.receive(.viewOnly(false))
        XCTAssertNil(state.monitors)
        state.receive(try event(2))
        XCTAssertNil(state.monitors)
        XCTAssertFalse(state.selectMonitor(generation: 2, index: 1, send: reject))
        state.receive(.peer(nil, nil))
        state.activateFrame(2)
        XCTAssertEqual(state.monitors?.active, 0)
        for index in [-1, 0, 2, Int.max] {
            XCTAssertFalse(state.selectMonitor(generation: 2, index: index, send: reject))
        }
        XCTAssertFalse(state.selectMonitor(generation: 1, index: 1, send: reject))
        let input = state.inputID
        state.setTyping(true)
        XCTAssertFalse(state.selectMonitor(generation: 2, index: 1) { _, _ in false })
        XCTAssertEqual(state.monitors?.active, 0)
        XCTAssertTrue(state.acceptsKey(from: input))
        XCTAssertFalse(state.switching)
        state.receive(.reconnecting(1))
        XCTAssertNil(state.monitors)
    }

    func testSwitchBlocksUntilNewFrameAndAuthorization() throws {
        var state = SessionControls()
        state.receive(.connected("Relay", generation: 1))
        state.receive(.viewOnly(false))
        state.receive(try event())
        state.receive(.peer(nil, nil))
        state.activateFrame(1)
        state.receive(.display(.init(fps: true, picture: false, resolution: false)))
        XCTAssertTrue(state.change(.frameRate(.fps60)) { _, _ in true })
        state.setTyping(true)
        let previous = state.inputID
        XCTAssertTrue(state.selectMonitor(generation: 1, index: 1) { $0 == 1 && $1 == 1 })
        XCTAssertEqual(state.phase, .switching)
        XCTAssertFalse(state.typing)
        XCTAssertFalse(state.acceptsTouch(from: previous))
        XCTAssertFalse(state.acceptsTouch(from: state.inputID))
        XCTAssertNil(state.monitors)
        XCTAssertFalse(state.selectMonitor(generation: 1, index: 1) { _, _ in true })
        state.receive(.connected("Direct", generation: 2))
        state.receive(try event(2, active: 1))
        state.activateFrame(2)
        XCTAssertTrue(state.switching)
        state.receive(.peer(nil, nil))
        state.activateFrame(2)
        XCTAssertTrue(state.switching)
        state.receive(.viewOnly(false))
        state.activateFrame(1)
        state.activateFrame(3)
        XCTAssertFalse(state.ready)
        state.activateFrame(2)
        XCTAssertTrue(state.ready)
        XCTAssertEqual(state.monitors?.active, 1)
        XCTAssertEqual(state.frameRate, .fps60)
        XCTAssertFalse(state.acceptsTouch(from: previous))
        XCTAssertFalse(state.typing)
    }

    func testRepeatedGenerationCannotRevealThePreviousScreen() throws {
        var state = SessionControls()
        state.receive(.connected("Direct", generation: 7))
        state.receive(.viewOnly(false))
        state.receive(try event(7))
        state.receive(.peer(nil, nil))
        state.activateFrame(7)
        XCTAssertTrue(state.selectMonitor(generation: 7, index: 1) { _, _ in true })
        state.receive(.connected("Direct", generation: 7))
        state.receive(.viewOnly(false))
        state.receive(.peer(nil, nil))
        state.activateFrame(7)
        XCTAssertTrue(state.switching)
        XCTAssertFalse(state.ready)
        state.receive(.ended(false, "offline"))
        XCTAssertFalse(state.switching)
    }

    func testViewOnlyCanSwitchAndNeverRestoresControl() throws {
        for forced in [true, false] {
            var state = SessionControls()
            state.receive(.connected("Direct", generation: 1))
            state.receive(.viewOnly(forced))
            state.receive(try event())
            state.receive(.peer(nil, nil))
            state.activateFrame(1)
            if !forced { XCTAssertTrue(state.setViewOnly(true) { _ in true }) }
            XCTAssertTrue(state.selectMonitor(generation: 1, index: 1) { _, _ in true })
            state.receive(.reconnecting(1))
            state.receive(.connected("Relay", generation: 2))
            state.receive(.viewOnly(forced))
            state.receive(try event(2, active: 1))
            state.receive(.peer(nil, nil))
            state.activateFrame(2)
            XCTAssertEqual(state.access, forced ? .restricted : .viewOnly)
            XCTAssertEqual(state.monitors?.active, 1)
            state.receive(.ended(true, nil))
            XCTAssertNil(state.monitors)
            XCTAssertFalse(state.switching)
        }
    }
}
