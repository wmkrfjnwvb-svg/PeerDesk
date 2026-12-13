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

    func testSessionEventsAndOlderPayloads() throws {
        guard case .connected("Relay", nil) = try event(#"{"type":"connected","route":"Relay"}"#),
              case .peer("Studio", "Mac", nil) = try event(#"{"type":"peer","name":"Studio","os":"Mac"}"#),
              case .peer(nil, nil, nil) = try event(#"{"type":"peer"}"#),
              case .quality(18, 0) = try event(#"{"type":"quality","rtt_ms":18}"#),
              case .reconnecting(1) = try event(#"{"type":"reconnecting"}"#),
              case .notice("busy") = try event(#"{"type":"notice","text":"busy"}"#),
              case .ended(false, "offline") = try event(#"{"type":"ended","text":"offline"}"#),
              case .unknown = try event(#"{"type":"future"}"#)
        else { return XCTFail("会话事件兼容性") }
    }

    func testEachDisplayOptionCanBeNegotiatedOnItsOwn() {
        for single in [
            DisplayAvailability(fps: true, picture: false, resolution: false),
            DisplayAvailability(fps: false, picture: true, resolution: false),
            DisplayAvailability(fps: false, picture: false, resolution: true)
        ] {
            var state = SessionControls()
            state.connectAndRender()
            state.receive(.display(single))
            XCTAssertEqual(state.available, single)
        }
    }

    func testAuthenticationAndPerOptionSupportAreRequired() {
        var state = SessionControls()
        state.receive(.connected("Direct", generation: 1))
        state.receive(.viewOnly(false))
        let refuse: (Int32, Int32) -> Bool = { _, _ in XCTFail("不应发送"); return true }
        state.receive(.display(.init(fps: true, picture: false, resolution: false)))
        XCTAssertEqual(state.available, .none)
        XCTAssertFalse(state.change(.frameRate(.fps60), send: refuse))
        state.receive(.peer(nil, nil))
        state.activateFrame(1)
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
        state.connectAndRender()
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
        XCTAssertEqual(FrameRate.allCases.map(\.rawValue), [0, 30, 60, 144, 240, 360])
        XCTAssertEqual(StreamResolution.allCases.map(\.rawValue), [0, 1, 720, 1080, 1440, 2160])
        XCTAssertEqual(PictureQuality.allCases, [.auto, .smooth, .hd, .ultra, .original])
        for rate in FrameRate.allCases {
            apply(.frameRate(rate), 1, rate.rawValue)
        }
        for size in StreamResolution.allCases {
            apply(.resolution(size), 3, size.rawValue)
        }
        for (value, quality) in PictureQuality.allCases.enumerated() {
            apply(.quality(quality), 2, Int32(value))
            apply(.mode(.design), 2, 16 + Int32(value))
            apply(.quality(.auto), 2, 16)
            apply(.mode(.everyday), 2, 0)
        }
        XCTAssertFalse(state.change(.frameRate(.auto)) { _, _ in false })
        XCTAssertFalse(state.change(.resolution(.auto)) { _, _ in false })
        XCTAssertEqual(state.resolution, .p2160)
        apply(.mode(.design), 2, 16)
        apply(.quality(.original), 2, 20)
        XCTAssertEqual(state.frameRate, .fps360)
        XCTAssertFalse(state.change(.quality(.smooth)) { _, _ in false })
        XCTAssertFalse(state.change(.mode(.everyday)) { _, _ in false })
        XCTAssertEqual(state.mode, .design)
        XCTAssertEqual(state.quality, .original)
    }

    func testReconnectForgetsSupportButKeepsPreferencesUntilEnd() {
        var state = SessionControls()
        state.connectAndRender()
        XCTAssertEqual(state.available, .none)
        state.receive(.display(.init(fps: true, picture: true, resolution: true)))
        XCTAssertTrue(state.change(.mode(.design)) { _, _ in true })
        XCTAssertTrue(state.change(.frameRate(.fps144)) { _, _ in true })
        state.receive(.reconnecting(1))
        XCTAssertFalse(state.ready)
        XCTAssertEqual(state.available, .none)
        state.connectAndRender(generation: 2)
        XCTAssertEqual(state.available, .none)
        state.receive(.display(.init(fps: true, picture: true, resolution: false)))
        XCTAssertEqual(state.mode, .design)
        XCTAssertEqual(state.frameRate, .fps144)
        state.receive(.connected("Direct", generation: 3))
        XCTAssertFalse(state.ready)
        state.receive(.viewOnly(false))
        state.receive(.peer(nil, nil))
        state.activateFrame(3)
        XCTAssertEqual(state.available, .none)
        state.receive(.ended(true, nil))
        XCTAssertFalse(state.ready)
        XCTAssertEqual(state.mode, .everyday)
        XCTAssertEqual(state.frameRate, .auto)
    }
}
