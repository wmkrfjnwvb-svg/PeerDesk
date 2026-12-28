import XCTest
@testable import PeerDesk

final class DesktopTouchTests: XCTestCase {
    private let canvas = CGSize(width: 390, height: 800)
    private let video = CGSize(width: 1920, height: 1080)
    private let top = CGPoint(x: 100, y: 30)
    private let center = CGPoint(x: 195, y: 400)

    func testAssistantAvoidsPortraitPictureAndKeepsTheHandleReachable() {
        let toolbar = AssistantLayout(canvas: canvas, collapsed: false)
        let expanded = toolbar.frame(anchor: nil)
        XCTAssertEqual(expanded.midX, canvas.width / 2)
        var view = DesktopGeometry()
        view.resize(canvas: canvas, video: video)
        XCTAssertLessThan(expanded.maxY, view.rect.minY)
        for area in [canvas, CGSize(width: 844, height: 390), CGSize(width: 820, height: 1180),
                     CGSize(width: 1180, height: 820), CGSize(width: 320, height: 160)] {
            let strip = AssistantLayout(canvas: area, collapsed: true)
            let top = strip.frame(anchor: nil)
            XCTAssertEqual(top.midX, area.width / 2)
            XCTAssertEqual(top.minY, 0)
            XCTAssertEqual(top.height, 48)
            for x: CGFloat in [0, 1] {
                let side = strip.frame(anchor: CGPoint(x: x, y: 0.5))
                let end = strip.frame(anchor: CGPoint(x: 0.5, y: x))
                XCTAssertEqual(side.midX, x == 0 ? 24 : area.width - 24)
                XCTAssertEqual(end.midY, x == 0 ? 24 : area.height - 24)
            }
        }
    }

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
