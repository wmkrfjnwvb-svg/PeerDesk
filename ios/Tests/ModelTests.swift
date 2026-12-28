import Foundation
import XCTest
@testable import PeerDesk

final class ModelTests: XCTestCase {
    func testBookSuggestionsFollowActiveServerAndNeverSaveAutomatically() throws {
        var form = ConnectionForm()
        form.code = "123456789"
        let peer = RecentDevice(form: form, name: "Office", os: "Windows")
        form.server = "studio.invalid"
        let alternate = RecentDevice(form: form, name: "Home", os: "macOS")
        var book = DeviceBook()
        let items = [peer, alternate]
        XCTAssertEqual(book.suggestions(in: items, endpoint: ""), [peer])
        XCTAssertEqual(book.suggestions(in: items, endpoint: form.endpoint), [alternate])
        XCTAssertTrue(book.devices.isEmpty)
        book.save(try XCTUnwrap(BookEntry(code: peer.code, name: "My desk", favorite: false)))
        XCTAssertTrue(book.suggestions(in: items, endpoint: form.endpoint).isEmpty)
    }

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

    func testShortcutsReleaseModifiersEvenWhenAKeyFails() {
        for mac in [true, false] {
            for shortcut in RemoteShortcut.allCases {
                let modifier = mac ? 0xE3 : 0xE0
                let key = shortcut == .copy ? 0x06 : 0x19
                XCTAssertEqual(shortcut.label(mac: mac), (mac ? "⌘" : "Ctrl+") + shortcut.rawValue)
                for failure in 0...4 {
                    var sent = [Int]()
                    let ok = shortcut.send(mac: mac) { code, down in
                        sent.append(down ? Int(code) : -Int(code))
                        return sent.count != failure
                    }
                    XCTAssertEqual(ok, failure == 0)
                    switch failure {
                    case 1: XCTAssertEqual(sent, [modifier])
                    case 2: XCTAssertEqual(sent, [modifier, key, -modifier])
                    default: XCTAssertEqual(sent, [modifier, key, -key, -modifier])
                    }
                }
            }
        }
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

    func testRecentDevicesAreScopedAndExcludePasswords() throws {
        var form = ConnectionForm()
        form.code = "123456789"
        form.password = "never-persist"
        let one = RecentDevice(form: form, name: " Work\nMac ", os: "Mac")
        XCTAssertEqual(one.formattedCode, "123 456 789")
        XCTAssertEqual(one.os, "macOS")
        XCTAssertEqual(one.name, "WorkMac")
        var history = DeviceHistory()
        history.record(one)
        form.server = "local:4433"
        let two = RecentDevice(form: form, name: "PC", os: "Windows")
        history.record(two)
        history.record(one)
        XCTAssertEqual(history.devices, [one, two])
        let data = try XCTUnwrap(history.data)
        XCTAssertFalse(String(decoding: data, as: UTF8.self).contains("never-persist"))
        XCTAssertEqual(DeviceHistory(data: data).devices, history.devices)
        history.remove(two)
        XCTAssertEqual(history.devices, [one])
        form.code = "987"
        history.record(RecentDevice(form: form, name: nil, os: nil))
        XCTAssertEqual(history.devices, [one])
        for n in 100000000...100000015 {
            form.code = String(n)
            history.record(RecentDevice(form: form, name: nil, os: nil))
        }
        XCTAssertEqual(history.devices.count, 8)
        XCTAssertEqual(history.devices.last?.code, "100000008")
        XCTAssertTrue(DeviceHistory(data: Data("bad".utf8)).devices.isEmpty)
    }

    func testStoreReleaseMustBeNewerAndMatchBothIdentifiers() {
        func lookup(_ version: String, installed: String = "1.9.9", id: UInt64 = 45, bundle: String = "app") -> StoreRelease? {
            let body = #"{"results":[{"trackId":45,"bundleId":"app","version":"\#(version)","trackViewUrl":"https://example.org/untrusted"}]}"#
            return StoreRelease.available(Data(body.utf8), appID: id, bundle: bundle, installed: installed)
        }
        XCTAssertEqual(lookup("1.10.0")?.url?.absoluteString, "https://apps.apple.com/app/id45")
        XCTAssertNotNil(lookup("1.9.10"))
        XCTAssertNotNil(lookup("2"))
        XCTAssertNil(lookup("1.9", installed: "1.9.0"))
        XCTAssertNil(lookup("1.9.9"))
        XCTAssertNil(lookup("1.8.99"))
        XCTAssertNil(lookup("1.10", id: 89))
        XCTAssertNil(lookup("1.10", bundle: "another"))
        XCTAssertNil(lookup("1.10", installed: "draft"))
        for value in ["1.", "", ".10", "-2", "2..0", "2.1.0.0", "2.0beta", String(repeating: "9", count: 50)] {
            XCTAssertNil(lookup(value))
        }
        XCTAssertNil(StoreRelease.available(Data(), appID: 45, bundle: "app", installed: "1"))
    }
}
