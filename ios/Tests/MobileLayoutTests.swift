import Foundation
import XCTest
@testable import PeerDesk

/// Sizes are UIKit points *after* safe-area / keyboard insets. Include short
/// landscape windows and iPad split views, not only full device bounds.
final class MobileLayoutTests: XCTestCase {
    private let viewports = [
        CGSize(width: 320, height: 548), CGSize(width: 568, height: 300),
        CGSize(width: 375, height: 647), CGSize(width: 667, height: 355),
        CGSize(width: 390, height: 763), CGSize(width: 750, height: 369),
        CGSize(width: 430, height: 839), CGSize(width: 814, height: 409),
        CGSize(width: 744, height: 1089), CGSize(width: 1133, height: 700),
        CGSize(width: 820, height: 1136), CGSize(width: 1180, height: 776),
        CGSize(width: 320, height: 280), CGSize(width: 507, height: 430),
        CGSize(width: 700, height: 170), CGSize(width: 568, height: 88),
    ]

    func testHomeSidebarLeavesRoomForAPhoneAndAvoidsKeyboardFlips() {
        for window in viewports {
            for large in [true, false] {
                let compact = window.width >= 480 && window.height < 480
                let layout = SidebarLayout(width: window.width, compactHeight: compact, largeType: large)
                XCTAssertGreaterThanOrEqual(window.width - layout.sidebarWidth, 320)
                if window.width <= 430 { XCTAssertFalse(layout.leading) }
                if compact || window.width >= 740 { XCTAssertTrue(layout.leading) }
                if large || compact { XCTAssertFalse(layout.labeled) }
            }
        }
    }

    func testNarrowHomeRailDropsBrandThenCaptionsBeforeTabsScroll() {
        for height in 180...440 {
            for labeled in [true, false] {
                for large in [true, false] {
                    let rail = HomeRailLayout(height: CGFloat(height), labeled: labeled, largeType: large)
                    let margins = CGFloat(labeled ? 36 : 16)
                    let minimum = 4 * CGFloat(44) + 3 * 6 + margins
                    let used = minimum + (rail.captions ? 4 * 8 : 0) + (rail.brand ? 50 : 0)
                    if CGFloat(height) >= minimum { XCTAssertLessThanOrEqual(used, CGFloat(height)) }
                    if labeled || large { XCTAssertFalse(rail.captions) }
                    if height >= 320 { XCTAssertTrue(rail.brand) }
                    if height >= 270 && !labeled && !large { XCTAssertTrue(rail.captions) }
                }
            }
        }
    }

    func testPageColumnsRespectActualSpaceAfterSidebarsAndInsets() {
        for width in stride(from: CGFloat(320), through: 1366, by: 10) {
            for large in [true, false] {
                let page = DevicePageLayout(width: width, largeType: large)
                XCTAssertGreaterThanOrEqual(page.columnWidth, 280)
                if page.twoColumns {
                    XCTAssertFalse(large)
                    XCTAssertGreaterThanOrEqual(page.columnWidth, 450)
                    XCTAssertLessThanOrEqual(page.pageWidth, width - 2 * page.margin)
                }
                if page.inlineDeviceActions {
                    XCTAssertFalse(large)
                    XCTAssertGreaterThanOrEqual(page.columnWidth, 600)
                }
            }
        }
    }

    func testAssistantNeverScrollsPrimaryActionsOffscreen() {
        for canvas in viewports {
            for requested in [nil, true, false] as [Bool?] {
                let strip = AssistantLayout(canvas: canvas, preferredVertical: requested, collapsed: false)
                let controls = strip.controls
                XCTAssertEqual(controls.count, Set(controls).count)
                for action: AssistantLayout.Control in [.files, .terminal, .more, .collapse, .keyboard] {
                    XCTAssertTrue(controls.contains(action), "\(action) on \(canvas)")
                }
                XCTAssertEqual(strip.size.width, strip.vertical ? 50 : CGFloat(controls.count) * 44 + 6)
                XCTAssertEqual(strip.size.height, strip.vertical ? CGFloat(controls.count) * 44 + 6 : 50)
                XCTAssertLessThanOrEqual(strip.size.width, canvas.width)
                XCTAssertLessThanOrEqual(strip.size.height, canvas.height)
                if canvas.height >= 314 {
                    XCTAssertTrue(controls.contains(.rotate))
                    XCTAssertEqual(strip.vertical, requested ?? (canvas.width > canvas.height))
                }
                if canvas.height < 270 { XCTAssertFalse(strip.vertical) }
            }
        }
    }

    func testZoomedDesktopKeepsFocusThroughKeyboardAndRotation() {
        var view = DesktopGeometry()
        let landscape = CGSize(width: 768, height: 432)
        let video = CGSize(width: 1920, height: 1080)
        view.resize(canvas: landscape, video: video)
        view.zoom(3, around: CGPoint(x: 192, y: 300))
        view.pan(36, -12)
        XCTAssertEqual(view.zoomRange, .adjustable)
        let original = view.rect

        // The keyboard temporarily makes the picture narrower than the
        // viewport. Keep the intended horizontal focus while centering it.
        let keyboard = CGSize(width: 768, height: 96)
        view.resize(canvas: keyboard, video: video)
        XCTAssertEqual(view.rect.midX, 384, accuracy: 0.001)
        XCTAssertEqual(view.rect.height, 288, accuracy: 0.001)
        XCTAssertEqual((48 - view.rect.minY) / view.rect.height,
                       (216 - original.minY) / original.height, accuracy: 0.001)

        // Rotate, then close the keyboard. Constraining one axis during the
        // transition must not erase where the user was looking.
        view.resize(canvas: CGSize(width: 390, height: 760), video: video)
        XCTAssertEqual(view.rect.width, 1170, accuracy: 0.001)
        XCTAssertEqual(view.rect.midY, 380, accuracy: 0.001)
        view.resize(canvas: landscape, video: CGSize(width: 1280, height: 720))
        XCTAssertEqual(view.rect.minX, original.minX, accuracy: 0.001)
        XCTAssertEqual(view.rect.minY, original.minY, accuracy: 0.001)
        XCTAssertEqual(view.rect.size, original.size)
    }

    func testSingleTouchZoomStepsShareThePinchBounds() {
        var view = DesktopGeometry()
        let canvas = CGSize(width: 400, height: 300)
        view.resize(canvas: canvas, video: CGSize(width: 1600, height: 1200))
        let fitted = view.rect
        XCTAssertEqual(view.zoomRange, .minimum)
        view.apply(.smaller)
        XCTAssertEqual(view.rect, fitted)
        for _ in 0..<12 { view.apply(.larger) }
        XCTAssertEqual(view.zoomRange, .maximum)
        XCTAssertEqual(view.rect.width, 5 * fitted.width)
        XCTAssertEqual(view.rect.midX, fitted.midX, accuracy: 0.001)
        XCTAssertEqual(view.rect.midY, fitted.midY, accuracy: 0.001)
        view.apply(.smaller)
        XCTAssertEqual(view.zoomRange, .adjustable)
        for _ in 0..<12 { view.apply(.smaller) }
        XCTAssertEqual(view.rect, fitted)
        view.zoom(2.7, around: CGPoint(x: 75, y: 72))
        view.apply(.fit)
        XCTAssertEqual(view.rect, fitted)
    }

    func testFitDesktopIsExplicitOrFollowsHostDisplayChange() {
        var view = DesktopGeometry()
        let window = CGSize(width: 384, height: 600)
        view.resize(canvas: window, video: CGSize(width: 1920, height: 1080))
        let fitted = view.rect
        view.zoom(4, around: .zero)
        view.fit()
        XCTAssertEqual(view.zoomRange, .minimum)
        XCTAssertEqual(view.rect, fitted)
        view.zoom(4, around: .zero)
        view.resize(canvas: window, video: CGSize(width: 1024, height: 768))
        XCTAssertEqual(view.zoomRange, .minimum)
        XCTAssertEqual(view.rect, CGRect(x: 0, y: 156, width: 384, height: 288))
    }

    func testDefaultAssistantOccupiesTheAvailableLetterbox() {
        let picture = CGSize(width: 1920, height: 1080)
        for area in [CGSize(width: 830, height: 405), CGSize(width: 390, height: 325),
                     CGSize(width: 1180, height: 776), CGSize(width: 390, height: 760),
                     CGSize(width: 1300, height: 512)] {
            var geometry = DesktopGeometry()
            geometry.resize(canvas: area, video: picture)
            let strip = AssistantLayout(canvas: area, video: picture, preferredVertical: nil, collapsed: false)
            let frame = strip.frame(anchor: nil)
            XCTAssertTrue(geometry.rect.intersection(frame).isEmpty, "Desktop \(geometry.rect), toolbar \(frame)")
            if strip.vertical {
                XCTAssertLessThanOrEqual(frame.maxX, geometry.rect.minX)
            } else {
                XCTAssertGreaterThanOrEqual(frame.minY, geometry.rect.maxY)
            }
        }
    }

    func testRotationChoiceIsOfferedOnlyWhenBothAxesFit() {
        let size = CGSize(width: 760, height: 240)
        let strip = AssistantLayout(canvas: size, preferredVertical: true, collapsed: false)
        XCTAssertFalse(strip.vertical)
        XCTAssertFalse(strip.controls.contains(.rotate))
    }

    func testAssistantAndHandleStayInsideCanvasAfterDragOrRotation() {
        let picture = CGSize(width: 1920, height: 1080)
        for area in viewports {
            for collapsed in [true, false] {
                let strip = AssistantLayout(canvas: area, video: picture, preferredVertical: nil, collapsed: collapsed)
                for anchor in [nil, .zero, CGPoint(x: -1, y: 2), CGPoint(x: 1, y: 1)] as [CGPoint?] {
                    let frame = strip.frame(anchor: anchor)
                    XCTAssertTrue(CGRect(origin: .zero, size: area).contains(frame), "\(area) \(frame)")
                    XCTAssertGreaterThanOrEqual(frame.width, 44)
                    XCTAssertGreaterThanOrEqual(frame.height, 44)
                    if collapsed { XCTAssertTrue(frame.minX == 0 || frame.maxX == area.width) }
                }
            }
        }
    }

    func testOppositeEdgeActionMovesOnlyTheRelevantAxis() {
        for area in viewports {
            for collapsed in [true, false] {
                let strip = AssistantLayout(canvas: area, preferredVertical: nil, collapsed: collapsed)
                let before = strip.frame(anchor: nil)
                let anchor = strip.oppositeAnchor(from: before)
                let after = strip.frame(anchor: anchor)
                XCTAssertTrue(CGRect(origin: .zero, size: area).contains(after))
                if strip.vertical || collapsed {
                    XCTAssertEqual(after.midY, before.midY, accuracy: 0.001)
                    XCTAssertNotEqual(after.midX < area.width / 2, before.midX < area.width / 2)
                } else {
                    XCTAssertEqual(after.midX, before.midX, accuracy: 0.001)
                    XCTAssertNotEqual(after.midY < area.height / 2, before.midY < area.height / 2)
                }
            }
        }
    }

    func testCompactToolControlsKeepRoomForTheCommandAndOutput() {
        for canvas in viewports {
            for large in [true, false] {
                let layout = ToolWorkspaceLayout(size: canvas, largeType: large)
                let content = layout.contentSize
                XCTAssertGreaterThanOrEqual(content.width, 280)
                XCTAssertGreaterThanOrEqual(content.height, min(180, canvas.height))
                if canvas.height < 230 {
                    XCTAssertTrue(layout.leading)
                    XCTAssertFalse(TerminalLayout(size: content, lineHeight: 19).separateKeys)
                }
                if layout.splitFiles {
                    XCTAssertFalse(large)
                    XCTAssertGreaterThanOrEqual(content.width, 620)
                }
                for lineHeight in [CGFloat(17), 24, 48] {
                    let display = TerminalLayout(size: content, lineHeight: lineHeight)
                    if display.separateKeys {
                        XCTAssertGreaterThanOrEqual(content.height - 52 - 52, 4 * lineHeight)
                    }
                }
            }
        }
    }

    func testTabletToolRailKeepsWidthWhenKeyboardAppears() {
        for width: CGFloat in [700, 744, 820, 900, 940, 1024, 1180] {
            for large in [true, false] {
                let home = SidebarLayout(width: width, compactHeight: false, largeType: large)
                let full = ToolWorkspaceLayout(size: CGSize(width: width, height: 780), largeType: large)
                let editing = ToolWorkspaceLayout(size: CGSize(width: width, height: 360), largeType: large)
                XCTAssertTrue(full.leading)
                XCTAssertEqual(full.barWidth, home.sidebarWidth)
                XCTAssertEqual(full.barWidth, editing.barWidth)
                XCTAssertEqual(full.splitFiles, !large)
                XCTAssertEqual(full.splitFiles, editing.splitFiles)
            }
        }
    }

    func testToolRailFoldsControlsBeforeHitTargetsOverlap() {
        for height in 80...560 {
            let size = CGSize(width: 1024, height: CGFloat(height))
            let layout = ToolWorkspaceLayout(size: size, largeType: false)
            let minimum: Int
            switch layout.navigation {
            case .menu:
                let buttons = layout.directAlternate ? 3 : layout.separateDisconnect ? 2 : 1
                // Account for both sides of the spacer above Disconnect.
                minimum = buttons * 44 + buttons * 2 + 8
            case .compactRail: minimum = 4 * 44 + 4 * 2 + 8
            case .fullRail:
                minimum = 6 * 44 + 7 * 2 + 8 + 9 + (layout.labeled ? 46 : 0) + (layout.captions ? 24 : 0)
            case .header: return XCTFail("Expected a side rail at width 1024")
            }
            XCTAssertLessThanOrEqual(minimum, height)
            XCTAssertEqual(layout.separateDisconnect, height >= 100)
            XCTAssertEqual(layout.directAlternate, (146..<200).contains(height))
            XCTAssertEqual(layout.captions, (328..<360).contains(height))
            if height >= 304 { XCTAssertEqual(layout.navigation, .fullRail) }
        }
    }

    func testTerminalCombinesRowsOnlyWithSpaceForTheCommand() {
        for width in stride(from: CGFloat(320), through: 1280, by: 12) {
            for height: CGFloat in [88, 180, 318, 410, 740] {
                let size = CGSize(width: width, height: height)
                let layout = TerminalLayout(size: size, lineHeight: 17)
                if let shortcuts = layout.inlineKeys {
                    XCTAssertFalse(layout.separateKeys)
                    XCTAssertGreaterThanOrEqual(shortcuts, 190)
                    XCTAssertGreaterThanOrEqual(width - shortcuts, height < 180 ? 388 : 344)
                }
                if width >= 600 && height < 420 { XCTAssertNotNil(layout.inlineKeys) }
                if width < 500 { XCTAssertNil(layout.inlineKeys) }
                let large = TerminalLayout(size: size, lineHeight: 43, largeType: true)
                XCTAssertNil(large.inlineKeys)
            }
        }
    }

    func testTerminalGridMatchesVisibleSpaceAndWireLimits() {
        let cell = CGSize(width: 8, height: 18)
        XCTAssertEqual(TerminalGrid(available: CGSize(width: 639.9, height: 179.9), cell: cell),
                       TerminalGrid(columns: 79, rows: 9))
        XCTAssertEqual(TerminalGrid(available: CGSize(width: 640, height: 180), cell: cell),
                       TerminalGrid(columns: 80, rows: 10))
        XCTAssertEqual(TerminalGrid(available: .zero, cell: cell), TerminalGrid(columns: 8, rows: 2))
        XCTAssertEqual(TerminalGrid(available: CGSize(width: 4000, height: 4000), cell: cell),
                       TerminalGrid(columns: 256, rows: 128))
    }
}
