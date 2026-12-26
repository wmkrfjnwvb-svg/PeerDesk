import XCTest
@testable import PeerDesk

final class DesktopTouchTests: XCTestCase {
    private let canvas = CGSize(width: 390, height: 800)
    private let video = CGSize(width: 1920, height: 1080)
    private let top = CGPoint(x: 100, y: 30)
    private let center = CGPoint(x: 195, y: 400)

    func testOpeningAndClosingKeyboardKeepsZoomAndRemoteFocus() {
        var view = DesktopGeometry()
        view.resize(canvas: canvas, video: video)
        view.zoom(3, around: CGPoint(x: 130, y: 400))
        view.pan(-40, 0)
        let before = view.rect
        let focus = (center.x - before.minX) / before.width
        for height: CGFloat in [748, 432, 188, 432, 748, 800] {
            let area = CGSize(width: canvas.width, height: height)
            view.resize(canvas: area, video: video)
            let fit = min(area.width / video.width, area.height / video.height)
            XCTAssertEqual(view.rect.width, video.width * fit * 3, accuracy: 0.001)
            XCTAssertEqual((center.x - view.rect.minX) / view.rect.width, focus, accuracy: 0.001)
            XCTAssertEqual(view.rect.midY, height / 2, accuracy: 0.001)
            XCTAssertTrue(view.accepts(CGPoint(x: center.x, y: height / 2)))
        }
        XCTAssertEqual(view.rect.minX, before.minX, accuracy: 0.001)
        view.resize(canvas: canvas, video: CGSize(width: 1080, height: 1920))
        XCTAssertEqual(view.rect.width, canvas.width, accuracy: 0.001)
    }

    func testAssistantAvoidsPortraitPictureAndKeepsTheHandleReachable() {
        let toolbar = CGSize(width: 370, height: 50)
        let point = AssistantPlacement.center(canvas: canvas, video: video, toolbar: toolbar,
                                              vertical: false, collapsed: false, anchor: nil)
        XCTAssertEqual(point.x, canvas.width / 2)
        var view = DesktopGeometry()
        view.resize(canvas: canvas, video: video)
        XCTAssertGreaterThan(point.y - toolbar.height / 2, view.rect.maxY)
        for area in [canvas, CGSize(width: 844, height: 390), CGSize(width: 820, height: 1180),
                     CGSize(width: 1180, height: 820), CGSize(width: 320, height: 160)] {
            for edge in [CGFloat(0), CGFloat(1)] {
                let handle = AssistantPlacement.center(canvas: area, video: .zero,
                                                      toolbar: CGSize(width: 44, height: 76),
                                                      vertical: false, collapsed: true,
                                                      anchor: CGPoint(x: edge, y: edge))
                XCTAssertEqual(handle.x, edge == 0 ? 22 : area.width - 22)
                XCTAssertEqual(handle.y, edge == 0 ? 38 : area.height - 38)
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
