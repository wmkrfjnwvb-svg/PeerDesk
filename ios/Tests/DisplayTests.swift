import Foundation
import XCTest
@testable import PeerDesk

final class DisplayTests: XCTestCase {
    private func event(_ json: String) throws -> SessionEvent {
        try JSONDecoder().decode(SessionEvent.self, from: Data(json.utf8))
    }

    func testFPSIsABooleanOnlyInCapabilityReports() throws {
        let stats = try event(#"{"type":"quality","rtt_ms":34,"fps":57}"#)
        guard case .quality(34, 57) = stats else { return XCTFail("quality") }
        let report = try event(#"{"type":"display","fps":true,"picture":false,"resolution":true}"#)
        guard case .display(let options) = report else { return XCTFail("display") }
        XCTAssertEqual(options, DisplayAvailability(fps: true, picture: false, resolution: true))
        XCTAssertThrowsError(try event(#"{"type":"display","fps":60,"picture":true,"resolution":true}"#))
        XCTAssertThrowsError(try event(#"{"type":"display","fps":true}"#))
    }

    func testAuthenticationAndPerOptionSupportAreRequired() {
        var state = SessionControls()
        let refuse: (Int32, Int32) -> Bool = { _, _ in XCTFail("不应发送"); return true }
        state.receive(.display(.init(fps: true, picture: false, resolution: false)))
        XCTAssertFalse(state.available.any)
        XCTAssertFalse(state.change(.frameRate(.fps60), send: refuse))
        state.receive(.peer(nil, nil))
        XCTAssertTrue(state.available.fps)
        XCTAssertFalse(state.change(.mode(.design), send: refuse))
        XCTAssertFalse(state.change(.quality(.hd), send: refuse))
        XCTAssertFalse(state.change(.resolution(.native), send: refuse))
        state.receive(.display(.init(fps: true, picture: false, resolution: true)))
        XCTAssertTrue(state.change(.resolution(.native)) { $0 == 3 && $1 == 1 })
        XCTAssertTrue(state.available.fps)
    }

    func testWireValuesAndRejectedChanges() {
        var state = SessionControls()
        state.receive(.peer(nil, nil))
        state.receive(.display(.init(fps: true, picture: true, resolution: true)))
        func apply(_ change: DisplayChange, _ kind: Int32, _ value: Int32) {
            var sent = false
            XCTAssertTrue(state.change(change) {
                XCTAssertEqual($0, kind)
                XCTAssertEqual($1, value)
                sent = true
                return true
            })
            XCTAssertTrue(sent)
        }
        for (rate, value) in zip(FrameRate.allCases, [0, 30, 60, 144, 240, 360]) {
            apply(.frameRate(rate), 1, Int32(value))
        }
        for (size, value) in zip(StreamResolution.allCases, [0, 1, 720, 1080, 1440, 2160]) {
            apply(.resolution(size), 3, Int32(value))
        }
        for (value, quality) in PictureQuality.allCases.enumerated() {
            apply(.quality(quality), 2, Int32(value))
            apply(.mode(.design), 2, 16 + Int32(value))
            apply(.quality(.auto), 2, 16)
            apply(.mode(.everyday), 2, 0)
        }
        apply(.mode(.design), 2, 16)
        apply(.quality(.original), 2, 20)
        XCTAssertEqual(state.frameRate, .fps360)
        XCTAssertFalse(state.change(.mode(.everyday)) { _, _ in false })
        XCTAssertEqual(state.mode, .design)
        XCTAssertEqual(state.quality, .original)
    }

    func testReconnectForgetsSupportButKeepsPreferencesUntilEnd() {
        var state = SessionControls()
        state.receive(.peer(nil, nil))
        XCTAssertFalse(state.available.any)
        state.receive(.display(.init(fps: true, picture: true, resolution: true)))
        XCTAssertTrue(state.change(.mode(.design)) { _, _ in true })
        XCTAssertTrue(state.change(.frameRate(.fps144)) { _, _ in true })
        state.receive(.reconnecting(1))
        XCTAssertFalse(state.authenticated)
        XCTAssertFalse(state.available.any)
        state.receive(.peer(nil, nil))
        XCTAssertFalse(state.available.any)
        state.receive(.display(.init(fps: true, picture: true, resolution: false)))
        XCTAssertEqual(state.mode, .design)
        XCTAssertEqual(state.frameRate, .fps144)
        state.receive(.connected("Direct"))
        XCTAssertFalse(state.authenticated)
        state.receive(.peer(nil, nil))
        XCTAssertFalse(state.available.any)
        state.receive(.ended(true, nil))
        XCTAssertFalse(state.authenticated)
        XCTAssertEqual(state.mode, .everyday)
        XCTAssertEqual(state.frameRate, .auto)
    }
}
