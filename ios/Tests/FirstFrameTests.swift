import Foundation
import XCTest
@testable import PeerDesk

extension SessionControls {
    mutating func connectAndRender(generation: Int64 = 1) {
        receive(.connected("Direct", generation: generation))
        receive(.viewOnly(false))
        receive(.peer(nil, nil))
        activateFrame(generation)
    }
}

final class FirstFrameTests: XCTestCase {
    func testStagesFollowActualEventsAndCancelInvalidatesTheFrame() {
        var state = SessionControls()
        XCTAssertEqual(state.phase, .connecting)
        state.receive(.connected("Relay", generation: 9))
        XCTAssertEqual(state.phase, .verifying)
        state.activateFrame(9)
        state.receive(.peer(nil, nil))
        XCTAssertEqual(state.phase, .verifying)
        state.receive(.viewOnly(true))
        XCTAssertEqual(state.phase, .waitingForFrame)
        let waiting = state.inputID
        state.activateFrame(9)
        XCTAssertEqual(state.phase, .ready)
        XCTAssertEqual(state.access, .restricted)
        XCTAssertFalse(state.acceptsTouch(from: waiting))
        XCTAssertTrue(state.canPresent(9))
        XCTAssertFalse(state.canPresent(10))
        XCTAssertFalse(state.canPresent(nil))
        state.receive(.reconnecting(3))
        XCTAssertEqual(state.phase, .reconnecting(3))
        state.receive(.ended(true, nil))
        state.activateFrame(9)
        XCTAssertEqual(state.phase, .connecting)
        XCTAssertFalse(state.canPresent(9))
    }

    func testMissingAndRepeatedGenerationCannotRestoreInput() {
        for generation: Int64? in [nil, 0, -1, 1] {
            var state = SessionControls()
            state.connectAndRender()
            state.receive(.connected("Relay", generation: generation))
            state.receive(.viewOnly(false))
            state.receive(.peer(nil, nil))
            state.activateFrame(1)
            XCTAssertEqual(state.access, .pending)
        }
    }

    func testPeerAndLinkStatisticsAloneNeverEnableBlindInput() {
        var state = SessionControls()
        state.receive(.connected("Relay", generation: 1))
        state.receive(.viewOnly(false))
        state.receive(.peer("Computer", nil))
        state.receive(.quality(12, 60))
        state.setTyping(true)
        XCTAssertFalse(state.acceptsKey(from: state.inputID))
        XCTAssertFalse(state.acceptsTouch(from: state.inputID))
        XCTAssertEqual(state.access, .pending)
        state.activateFrame(1)
        XCTAssertEqual(state.access, .control)
        XCTAssertFalse(state.typing)
    }

    func testReconnectAndSilentRouteUpgradeRejectStaleFrames() {
        var state = SessionControls()
        for generation: Int64 in 1...3 {
            if generation == 2 { state.receive(.reconnecting(1)) }
            let staleInput = state.inputID
            state.receive(.connected("Direct", generation: generation))
            state.receive(.viewOnly(false))
            state.receive(.peer(nil, nil))
            state.activateFrame(generation - 1)
            state.activateFrame(generation + 1)
            XCTAssertFalse(state.acceptsTouch(from: state.inputID))
            state.activateFrame(generation)
            XCTAssertTrue(state.acceptsTouch(from: state.inputID))
            XCTAssertFalse(state.acceptsTouch(from: staleInput))
        }
    }
}
