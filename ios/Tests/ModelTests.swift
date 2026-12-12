import Foundation
import XCTest
@testable import PeerDesk

final class ModelTests: XCTestCase {
    func testIdentityIsScopedToServerAndCode() {
        var form = ConnectionForm()
        form.code = "123-456 789"
        form.password = "secret"
        XCTAssertTrue(form.ready)
        form.code = "123456789"
        XCTAssertEqual(form.password, "secret")
        form.code = "123456780"
        XCTAssertFalse(form.ready)
        form.password = "another"
        form.server = "private:4433"
        XCTAssertTrue(form.password.isEmpty)
        form.password = "new"
        form.server = " private:4433 "
        XCTAssertTrue(form.ready)
        form.code = "broken"
        XCTAssertFalse(form.ready)
        XCTAssertEqual(form.code, "")
    }

    func testZoomKeepsTheAnchorAndPanStopsAtTheDesktopEdge() {
        var view = DesktopGeometry()
        view.resize(canvas: CGSize(width: 390, height: 800), video: CGSize(width: 1920, height: 1080))
        XCTAssertEqual(view.rect.width, 390, accuracy: 0.001)
        XCTAssertEqual(view.rect.midY, 400, accuracy: 0.001)
        view.zoom(2, around: CGPoint(x: 100, y: 400))
        XCTAssertEqual(view.rect.origin.x, -100, accuracy: 0.001)
        let zoomed = view.rect
        view.resize(canvas: CGSize(width: 390, height: 800), video: CGSize(width: 1280, height: 720))
        XCTAssertEqual(view.rect, zoomed)
        view.pan(-2_000, 2_000)
        XCTAssertEqual(view.rect.maxX, 390, accuracy: 0.001)
        XCTAssertEqual(view.rect.midY, 400, accuracy: 0.001)
        view.zoom(0.01, around: .zero)
        XCTAssertEqual(view.rect.minX, 0, accuracy: 0.001)
        view.resize(canvas: .zero, video: .zero)
        XCTAssertEqual(view.rect, .zero)
    }

    func testKeyInputDoesNotSplitAMultibyteCharacter() {
        let text = String(repeating: "远程🖥️", count: 50)
        let pieces = text.inputPackets
        XCTAssertTrue(pieces.allSatisfy { $0.utf8.count <= 128 })
        XCTAssertEqual(pieces.joined(), text)
        XCTAssertEqual("".inputPackets, [])
    }
}
