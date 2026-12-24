import Foundation
import XCTest
@testable import PeerDesk

private final class MockDevicePasswords: DevicePasswords {
    var values = [PasswordTarget: String]()
    var locked = false

    func read(_ target: PasswordTarget) throws -> String? {
        if locked { throw AccountError.storage }
        return values[target]
    }

    func write(_ password: String?, for target: PasswordTarget) throws {
        if locked { throw AccountError.storage }
        values[target] = password
    }

    func clear(owner: String?) throws {
        if locked { throw AccountError.storage }
        values = values.filter { $0.key.owner != owner }
    }
}

final class MobileToolsTests: XCTestCase {
    func testTerminalShortcutsNeverFlushPrivateDrafts() {
        let draft = "synthetic-input"
        for key in ["\t", "\u{1b}[A", "\u{1b}[B", "\u{1b}[C", "\u{1b}[D", "\u{7f}", "\u{04}"] {
            let stroke = TerminalInput(draft: draft, hidden: true, shortcut: key)
            XCTAssertEqual(stroke.payload, key)
            XCTAssertFalse(stroke.clearsDraft(sent: true))
        }
        for hidden in [true, false] {
            for key in ["\u{03}", "\u{1b}"] {
                let interrupt = TerminalInput(draft: draft, hidden: hidden, shortcut: key)
                XCTAssertEqual(interrupt.payload, key)
                XCTAssertTrue(interrupt.clearsDraft(sent: true))
                XCTAssertTrue(interrupt.clearsDraft(sent: false))
            }
            let enter = TerminalInput(draft: draft, hidden: hidden)
            XCTAssertEqual(enter.payload, draft + "\r")
            XCTAssertTrue(enter.clearsDraft(sent: true))
            XCTAssertFalse(enter.clearsDraft(sent: false))
        }
        XCTAssertEqual(TerminalInput(draft: "ls", hidden: false, shortcut: "\t").payload, "ls\t")
    }

    func testDisplayedCodesCanBePastedIntoDeviceSearchWithoutChangingNames() throws {
        var book = DeviceBook()
        book.save(try XCTUnwrap(BookEntry(code: "000000001", name: "Lab Studio", favorite: true)))
        book.save(try XCTUnwrap(BookEntry(code: "000000002", name: "Lab Tablet", favorite: false)))
        XCTAssertEqual(book.matching(" 000 000 002 ").map(\.code), ["000000002"])
        XCTAssertEqual(book.matching("Lab STU").map(\.name), ["Lab Studio"])
        XCTAssertTrue(book.matching("Lab 000").isEmpty)
        XCTAssertEqual(book.matching("  ").count, 2)
    }

    @MainActor
    func testSameDeviceSelectionKeepsDraftAndOnlyAuthenticatedSecretsSurviveRestart() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let passwords = MockDevicePasswords()
        let session = Session(defaults: defaults, passwords: passwords)
        session.edit(code: "123456789", server: "office")
        session.form.password = "first"
        let recent = RecentDevice(form: session.form, name: nil, os: nil)
        session.select(recent)
        session.edit(code: "123 456 789", server: " office ")
        XCTAssertEqual(session.form.password, "first")
        session.background()
        session.foreground()
        XCTAssertEqual(session.form.password, "first")
        session.background()
        session.deviceLocked()
        session.foreground()
        XCTAssertTrue(session.form.password.isEmpty)
        session.form.password = "first"
        session.setRemember(true)
        XCTAssertTrue(passwords.values.isEmpty)
        session.rememberAuthenticatedPassword()
        session.form.password = "unverified draft"
        session.edit(code: "987654321")
        XCTAssertTrue(session.form.password.isEmpty)
        XCTAssertFalse(session.remember)
        session.form.password = "second"
        session.setRemember(true)
        session.rememberAuthenticatedPassword()
        session.select(recent)
        XCTAssertEqual(session.form.password, "first")
        session.edit(server: "private")
        XCTAssertTrue(session.form.password.isEmpty)
        session.select(recent)
        session.background()
        XCTAssertTrue(session.form.password.isEmpty)
        session.foreground()
        XCTAssertEqual(session.form.password, "first")
        defaults.set("office", forKey: "server")
        defaults.set("987654321", forKey: "code")
        let reopened = Session(defaults: defaults, passwords: passwords)
        XCTAssertEqual(reopened.form.password, "second")
        XCTAssertTrue(reopened.remember)
        reopened.setRemember(false)
        reopened.select(recent)
        XCTAssertEqual(reopened.form.password, "first")
        reopened.edit(code: "987654321")
        XCTAssertTrue(reopened.form.password.isEmpty)
        XCTAssertNil(defaults.string(forKey: "password"))
        XCTAssertFalse(defaults.dictionaryRepresentation().keys.contains("password-sealed"))
    }

    @MainActor
    func testSelectingToolBeforeEnteringCodeKeepsModeAndResetsSecret() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let session = Session(defaults: defaults, passwords: MockDevicePasswords())
        session.selectTool(.files)
        session.edit(code: "123456789")
        session.form.password = "temporary"
        session.edit(code: "123456780")
        XCTAssertEqual(session.action, .files)
        XCTAssertTrue(session.idle)
        XCTAssertTrue(session.form.password.isEmpty)
        session.selectTool(.terminal)
        XCTAssertTrue(session.idle)
        XCTAssertEqual(session.action, .terminal)
    }

    @MainActor
    func testFailedDeleteAndAccountSwitchDoNotLeakCredentials() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let passwords = MockDevicePasswords()
        let session = Session(defaults: defaults, passwords: passwords)
        session.choose(.terminal, code: "123456789")
        XCTAssertEqual(session.action, .terminal)
        XCTAssertTrue(session.idle)
        session.form.password = "local"
        session.setRemember(true)
        session.rememberAuthenticatedPassword()
        passwords.locked = true
        session.setRemember(false)
        XCTAssertTrue(session.remember)
        XCTAssertFalse(session.passwordNotice.isEmpty)
        passwords.locked = false
        session.setOwner("one")
        XCTAssertTrue(session.form.password.isEmpty)
        session.form.password = "account"
        session.setRemember(true)
        session.rememberAuthenticatedPassword()
        session.setOwner("two")
        XCTAssertTrue(session.form.password.isEmpty)
        session.setOwner("one")
        XCTAssertEqual(session.form.password, "account")
        session.forgetPasswords()
        XCTAssertTrue(session.form.password.isEmpty)
        session.setOwner(nil)
        XCTAssertEqual(session.form.password, "local")
        XCTAssertEqual(passwords.values.count, 1)
    }

    func testStoreResponseCannotReportCurrentWhenIdentityIsMissing() {
        let data = Data(#"{"results":[{"trackId":76,"bundleId":"app","version":"1.0"}]}"#.utf8)
        XCTAssertEqual(StoreRelease.check(data, appID: 76, bundle: "app", installed: "1"), .current)
        XCTAssertEqual(StoreRelease.check(data, appID: 42, bundle: "app", installed: "1"), .unavailable)
        XCTAssertEqual(StoreRelease.check(Data(), appID: 76, bundle: "app", installed: "1"), .unavailable)
    }

    func testToolEventsAndRemotePaths() throws {
        let parser = JSONDecoder()
        func read(_ text: String) throws -> ToolEvent {
            try parser.decode(ToolEvent.self, from: Data(text.utf8))
        }
        guard case .listing(let path, let items, let truncated) = try read(
            #"{"type":"list","path":"C:\\Files","items":[{"name":"报告.txt","dir":false,"size":51,"modified":1}],"truncated":true}"#
        ) else { return XCTFail("expected list") }
        XCTAssertTrue(truncated)
        XCTAssertEqual(items.first?.size, 51)
        XCTAssertEqual(ToolFiles.child("folder", in: path), "C:\\Files\\folder")
        XCTAssertEqual(ToolFiles.child("folder", in: "/"), "/folder")
        XCTAssertEqual(ToolFiles.child("证据", in: "/home"), "/home/证据")
        for name in ["", "..", ".", "a/b", "a\\b", "a\0b"] {
            XCTAssertNil(ToolFiles.child(name, in: "/tmp"))
        }
        guard case .screen(let frame) = try read(
            #"{"type":"screen","text":"hello\r\nworld","cols":80,"rows":24,"cursorRow":1,"cursorCol":5,"cursorVisible":true}"#
        ) else { return XCTFail("expected screen") }
        XCTAssertEqual(frame.cursorCol, 5)
        XCTAssertEqual(frame.text, "hello\r\nworld")
        guard case .progress(let done, let total) = try read(
            #"{"type":"progress","done":5000000000,"total":9000000000}"#
        ) else { return XCTFail("expected progress") }
        XCTAssertEqual(done, 5_000_000_000)
        XCTAssertEqual(total, 9_000_000_000)
        XCTAssertThrowsError(try read(#"{"type":"downloaded","name":"noPath"}"#))
    }

    func testOnlyTheRequestedRegularFileCanLeavePrivateStaging() throws {
        let folder = try ToolFiles.temporaryDirectory()
        let other = try ToolFiles.temporaryDirectory()
        defer {
            try? FileManager.default.removeItem(at: folder)
            try? FileManager.default.removeItem(at: other)
        }
        let source = other.appendingPathComponent("report.txt")
        try Data("test".utf8).write(to: source)
        let staged = try ToolFiles.stage(source, in: folder, name: "report.txt")
        let verified = try ToolFiles.exportURL(staged.path, name: "report.txt", in: folder)
        XCTAssertEqual(try Data(contentsOf: verified), Data("test".utf8))
        XCTAssertThrowsError(try ToolFiles.exportURL(source.path, name: "report.txt", in: folder))
        XCTAssertThrowsError(try ToolFiles.exportURL(staged.path, name: "other.txt", in: folder))
        let alias = folder.appendingPathComponent("alias")
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: source)
        XCTAssertThrowsError(try ToolFiles.exportURL(alias.path, name: "alias", in: folder))
        XCTAssertThrowsError(try ToolFiles.stage(source, in: folder, name: "../outside"))
        let linked = folder.appendingPathComponent("linked")
        try FileManager.default.linkItem(at: source, to: linked)
        XCTAssertThrowsError(try ToolFiles.exportURL(linked.path, name: "linked", in: folder))
    }

    func testCleanupCannotDeleteUnrelatedDirectories() throws {
        let manager = FileManager.default
        let root = try ToolFiles.temporaryDirectory()
        defer { try? manager.removeItem(at: root) }
        let stale = root.appendingPathComponent("peerdesk-transfer-" + UUID().uuidString)
        let other = root.appendingPathComponent("peerdesk-transfer-other")
        let alias = root.appendingPathComponent("peerdesk-transfer-" + UUID().uuidString)
        try manager.createDirectory(at: stale, withIntermediateDirectories: false)
        try manager.createDirectory(at: other, withIntermediateDirectories: false)
        try manager.createSymbolicLink(at: alias, withDestinationURL: other)
        ToolFiles.discardStaleTransfers(in: root)
        XCTAssertFalse(manager.fileExists(atPath: stale.path))
        XCTAssertTrue(manager.fileExists(atPath: other.path))
        XCTAssertTrue(manager.fileExists(atPath: alias.path))
    }
}
