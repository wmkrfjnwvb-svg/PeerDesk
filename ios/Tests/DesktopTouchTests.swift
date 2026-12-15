import XCTest
@testable import PeerDesk

final class DesktopTouchTests: XCTestCase {
    private let canvas = CGSize(width: 390, height: 800)
    private let video = CGSize(width: 1920, height: 1080)
    private let top = CGPoint(x: 100, y: 30)
    private let center = CGPoint(x: 195, y: 400)

    func testZoomedLetterboxAndClippedPicture() {
        var view = DesktopGeometry()
        view.resize(canvas: canvas, video: video)
        view.zoom(2, around: center)
        view.pan(500, 100)
        XCTAssertFalse(view.accepts(top))
        XCTAssertTrue(view.accepts(center))
        XCTAssertFalse(view.accepts(CGPoint(x: 391, y: 400)))
        XCTAssertFalse(view.accepts(CGPoint(x: 1, y: view.rect.maxY)))
        view.zoom(2, around: center)
        XCTAssertTrue(view.accepts(top))
        XCTAssertFalse(view.accepts(top, excluding: CGRect(x: 80, y: 0, width: 60, height: 60)))
        XCTAssertFalse(view.accepts(CGPoint(x: 100, y: -1)))
    }

    func testOutsideStartCannotReenterOrBecomeATap() {
        var touches = DesktopTouches<Int>()
        XCTAssertEqual(touches.route([1], phase: 0, inside: false), .ignore)
        XCTAssertEqual(touches.route([1], phase: 1, inside: true), .ignore)
        XCTAssertEqual(touches.route([1], phase: 2, inside: true), .ignore)
        XCTAssertFalse(touches.active)
    }

    func testExitCancelsDragOrTapExactlyOnceAndPinchStillWorks() {
        for exit: Int32 in [1, 2, 3] {
            var touches = DesktopTouches<Int>()
            XCTAssertEqual(touches.route([1], phase: 0, inside: true), .send)
            XCTAssertEqual(touches.route([1], phase: exit, inside: false), .cancel)
            XCTAssertFalse(touches.active)
            XCTAssertEqual(touches.route([1], phase: 2, inside: true), .ignore)
            XCTAssertEqual(touches.route([2, 3], phase: 0, inside: true), .send)
            XCTAssertEqual(touches.route([2, 3], phase: 1, inside: true), .send)
            XCTAssertEqual(touches.route([2, 3], phase: 2, inside: true), .send)
            XCTAssertFalse(touches.active)
        }
    }
}
