import SwiftUI
import UIKit
import XCTest
@testable import PeerDesk

final class MobileStyleTests: XCTestCase {
    @MainActor
    func testTextAndInputContrastInBothAppearances() async {
        for style in [UIUserInterfaceStyle.light, .dark] {
            let traits = UITraitCollection(userInterfaceStyle: style)
            let surfaces: [Color] = [.peerPage, .peerSurface, .peerField, .peerInset, .peerSoft]
            for background in surfaces {
                for text in [Color.peerAction, .peerMuted, .peerWarning, .peerDanger, .peerSuccess] {
                    check(text, on: background, minimum: 4.5, traits: traits)
                }
            }
            for background in [Color.peerField, .peerInset] {
                check(.peerFieldStroke, on: background, minimum: 3, traits: traits)
            }
            check(.peerOnPrimary, on: .peerPrimary, minimum: 4.5, traits: traits)
            check(.terminalInk, on: .terminalBackground, minimum: 4.5, traits: traits)
            check(.terminalCursor, on: .terminalBackground, minimum: 3, traits: traits)
        }
    }

    @MainActor
    private func check(_ foreground: Color, on background: Color, minimum: Double,
                       traits: UITraitCollection, file: StaticString = #filePath, line: UInt = #line) {
        func luminance(_ color: Color) -> Double {
            let value = UIColor(color).resolvedColor(with: traits)
            var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
            XCTAssertTrue(value.getRed(&r, green: &g, blue: &b, alpha: &a), file: file, line: line)
            XCTAssertEqual(a, 1, accuracy: 0.001, file: file, line: line)
            func linear(_ channel: CGFloat) -> Double {
                let c = Double(channel)
                return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
        }
        let a = luminance(foreground), b = luminance(background)
        let ratio = (max(a, b) + 0.05) / (min(a, b) + 0.05)
        XCTAssertGreaterThanOrEqual(ratio, minimum, "\(foreground) on \(background) for \(traits)",
                                    file: file, line: line)
    }
}
