import Foundation
import XCTest
@testable import PeerDesk

final class ModelTests: XCTestCase {
    func testDirectoryJoinsByCodeWithoutAddingHistory() throws {
        let json = #"{"code":"000000001","name":"Alias","favorite":true,"group":["Office","Lab"]}"#
        let entry = try JSONDecoder().decode(BookEntry.self, from: Data(json.utf8))
        let book = try DeviceBook(entries: [entry])
        let peer = try XCTUnwrap(BookEntry(code: "000000002", name: "Alias", favorite: false))
        let list = book.including([entry, peer, peer])
        XCTAssertEqual(list.devices.map(\.code), ["000000001", "000000002"])
        var layout = DeviceOrganization()
        layout.applyPaths(book)
        XCTAssertEqual(layout.pathNames(entry.code), ["Office", "Lab"])
        XCTAssertTrue(layout.visible(list.devices, selected: nil, filter: .recent, recent: []).isEmpty)
        layout.applyPaths(DeviceBook())
        XCTAssertTrue(layout.members.isEmpty)
    }

    func testFoldersSurviveRestartAndRemovalPreservesChildren() throws {
        var layout = DeviceOrganization()
        let work = try XCTUnwrap(layout.save("Work"))
        let lab = try XCTUnwrap(layout.save("Lab", parent: work))
        let design = try XCTUnwrap(layout.save("Design", parent: lab))
        let nested = try XCTUnwrap(layout.save("Studio", parent: design))
        XCTAssertNil(layout.save("Too deep", parent: nested))
        XCTAssertNil(layout.save(" work "))
        XCTAssertNil(layout.save("  "))
        XCTAssertNil(layout.save(String(repeating: "X", count: 41)))
        XCTAssertNil(layout.save("Broken", parent: "nonexistent"))
        XCTAssertNotNil(layout.save("Lab"))
        XCTAssertEqual(layout.save("Office", updating: work), work)
        layout.move("123456789", to: work)
        layout.move("987654321", to: nested)
        XCTAssertEqual(layout.fullName(nested), "Office / Lab / Design / Studio")
        XCTAssertEqual(layout.ordered.count, 5)
        let data = try JSONEncoder().encode(layout)
        XCTAssertEqual(try JSONDecoder().decode(DeviceOrganization.self, from: data), layout)
        layout.remove(work)
        XCTAssertNil(layout.members["123456789"])
        XCTAssertEqual(layout.members["987654321"], nested)
        XCTAssertEqual(layout.fullName(nested), "Lab (2) / Design / Studio")
        layout.retain(DeviceBook())
        XCTAssertTrue(layout.members.isEmpty)
    }

    func testGroupFiltersAndSortingRespectDeviceIdentity() throws {
        var layout = DeviceOrganization()
        let work = try XCTUnwrap(layout.save("Work"))
        let lab = try XCTUnwrap(layout.save("Lab", parent: work))
        let pc = try XCTUnwrap(BookEntry(code: "123456789", name: "Office", favorite: false))
        let mac = try XCTUnwrap(BookEntry(code: "987654321", name: "Mac", favorite: true))
        var form = ConnectionForm()
        form.code = pc.code
        let recent = [RecentDevice(form: form, name: "Office", os: "Windows")]
        layout.move(pc.code, to: lab)
        func show(_ group: String? = nil, _ filter: DeviceOrganization.Filter = .all) -> [BookEntry] {
            layout.visible([pc, mac], selected: group, filter: filter, recent: recent)
        }
        XCTAssertEqual(show(), [mac, pc])
        XCTAssertEqual(show(""), [mac])
        XCTAssertEqual(show(work, .windows), [pc])
        XCTAssertTrue(show(lab, .mac).isEmpty)
        XCTAssertEqual(show(nil, .unknown), [mac])
        XCTAssertEqual(show(nil, .recent), [pc])
        layout.order = .code
        XCTAssertEqual(show(), [pc, mac])
        layout.descending = true
        XCTAssertEqual(show(), [mac, pc])
        layout.order = .name
        XCTAssertEqual(show(), [pc, mac])
        layout.order = .recent
        XCTAssertEqual(show(), [pc, mac])
        layout.move(pc.code, to: nil)
        XCTAssertTrue(show(work).isEmpty)
    }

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
