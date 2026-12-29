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

    func deleteLegacy(_ target: PasswordTarget) throws { try write(nil, for: target) }

    func clear(owner: String?) throws {
        if locked { throw AccountError.storage }
        values = values.filter { $0.key.owner != owner }
    }
}

final class MobileToolsTests: XCTestCase {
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
    func testSameDeviceKeepsDraftButIgnoresLegacySecrets() async throws {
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
        XCTAssertTrue(passwords.values.isEmpty)
        XCTAssertFalse(session.remember)
        XCTAssertFalse(session.passwordNotice.isEmpty)
        let first = try XCTUnwrap(PasswordTarget(owner: nil, form: session.form))
        try passwords.write("first", for: first)
        session.form.password = "unverified draft"
        session.edit(code: "987654321")
        XCTAssertTrue(session.form.password.isEmpty)
        XCTAssertFalse(session.remember)
        session.form.password = "second"
        session.setRemember(true)
        session.rememberAuthenticatedPassword()
        XCTAssertEqual(passwords.values.count, 1)
        let second = try XCTUnwrap(PasswordTarget(owner: nil, form: session.form))
        try passwords.write("second", for: second)
        session.select(recent)
        XCTAssertTrue(session.form.password.isEmpty)
        session.edit(server: "private")
        XCTAssertTrue(session.form.password.isEmpty)
        session.select(recent)
        session.background()
        XCTAssertTrue(session.form.password.isEmpty)
        session.foreground()
        XCTAssertTrue(session.form.password.isEmpty)
        defaults.set("office", forKey: "login-server")
        defaults.set("987654321", forKey: "code")
        let reopened = Session(defaults: defaults, passwords: passwords)
        XCTAssertTrue(reopened.form.password.isEmpty)
        XCTAssertFalse(reopened.remember)
        reopened.setRemember(false)
        reopened.select(recent)
        XCTAssertTrue(reopened.form.password.isEmpty)
        reopened.edit(code: "987654321")
        XCTAssertTrue(reopened.form.password.isEmpty)
        XCTAssertNil(defaults.string(forKey: "password"))
        XCTAssertFalse(defaults.dictionaryRepresentation().keys.contains("password-sealed"))
    }

    @MainActor
    func testPasswordConfirmationStaysBoundToTheChosenAccountServerDeviceAndTool() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let session = Session(defaults: defaults, passwords: MockDevicePasswords())
        session.edit(code: "123456789", server: "studio")
        let selection = try XCTUnwrap(session.selectedConnection)
        session.form.password = "draft"
        XCTAssertEqual(session.selectedConnection, selection)
        session.selectTool(.terminal)
        XCTAssertNotEqual(session.selectedConnection, selection)
        session.selectTool(.desktop)
        session.edit(code: "123456780")
        XCTAssertNotEqual(session.selectedConnection, selection)
        session.edit(code: "123456789", server: "another")
        XCTAssertNotEqual(session.selectedConnection, selection)
        session.edit(server: " studio ")
        XCTAssertEqual(session.selectedConnection, selection)
        session.setOwner("account")
        XCTAssertNotEqual(session.selectedConnection, selection)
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
    func testSignOutClearsHistoryAndRestoresOnlyTheReturningOwner() throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        var form = ConnectionForm()
        form.code = "123456789"
        let device = RecentDevice(form: form, name: "Studio", os: "Mac")
        var history = DeviceHistory()
        history.record(device)
        defaults.set(history.data, forKey: "recent.first")
        defaults.set(form.code, forKey: "code.first")
        let session = Session(defaults: defaults, passwords: MockDevicePasswords())
        session.setOwner("first")
        XCTAssertEqual(session.history.devices, [device])
        session.setOwner(nil)
        XCTAssertTrue(session.history.devices.isEmpty && session.form.code.isEmpty)
        session.setOwner("second")
        XCTAssertTrue(session.history.devices.isEmpty && session.form.code.isEmpty)
        session.setOwner("first")
        XCTAssertEqual(session.form.code, form.code)
        XCTAssertEqual(session.history.devices, [device])
        session.remove(device)
        session.setOwner(nil)
        session.setOwner("first")
        XCTAssertTrue(session.history.devices.isEmpty && session.form.code.isEmpty)
    }

    @MainActor
    func testRemoveRecentOnlyClearsSavedCodeForMatchingEndpointAndOwner() throws {
        for stored in [nil, "", "private", "  private ", "second"] {
            for endpoint in ["", "private", "second"] {
                let suite = "PeerDeskTest." + UUID().uuidString
                let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
                defer { defaults.removePersistentDomain(forName: suite) }
                var form = ConnectionForm()
                form.code = "123456789"
                form.server = endpoint
                let device = RecentDevice(form: form, name: "Studio", os: "Mac")
                var history = DeviceHistory()
                history.record(device)
                if let stored { defaults.set(stored, forKey: "login-server") }
                for owner in ["one", "two"] {
                    defaults.set(history.data, forKey: "recent." + owner)
                    defaults.set(form.code, forKey: "code." + owner)
                }
                let session = Session(defaults: defaults, passwords: MockDevicePasswords())
                session.setOwner("one")
                session.remove(device)
                session.setOwner(nil)
                session.setOwner("two")
                XCTAssertEqual(session.form.code, form.code)
                XCTAssertEqual(session.history.devices, [device])
                session.setOwner("one")
                XCTAssertTrue(session.history.devices.isEmpty)
                XCTAssertEqual(session.form.code, session.form.endpoint == endpoint ? "" : form.code)
            }
        }
    }

    @MainActor
    func testLockedLegacyStoreAndAccountSwitchDoNotLeakCredentials() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let passwords = MockDevicePasswords()
        let session = Session(defaults: defaults, passwords: passwords)
        session.choose(.terminal, code: "123456789")
        XCTAssertEqual(session.action, .terminal)
        XCTAssertTrue(session.idle)
        let local = try XCTUnwrap(PasswordTarget(owner: nil, form: session.form))
        try passwords.write("local", for: local)
        session.edit(code: "")
        session.edit(code: local.code)
        XCTAssertFalse(session.remember)
        passwords.locked = true
        session.setRemember(false)
        XCTAssertFalse(session.remember)
        XCTAssertTrue(session.passwordNotice.isEmpty)
        passwords.locked = false
        session.setOwner("one")
        XCTAssertTrue(session.form.password.isEmpty)
        XCTAssertTrue(session.form.code.isEmpty)
        session.edit(code: local.code)
        defaults.set(local.code, forKey: "code.one")
        let first = try XCTUnwrap(PasswordTarget(owner: "one", form: session.form))
        try passwords.write("account", for: first)
        session.setOwner("two")
        XCTAssertTrue(session.form.password.isEmpty)
        session.setOwner("one")
        XCTAssertTrue(session.form.password.isEmpty)
        session.forgetPasswords()
        XCTAssertTrue(session.form.password.isEmpty)
        session.setOwner(nil)
        XCTAssertTrue(session.form.password.isEmpty && session.form.code.isEmpty)
        XCTAssertTrue(session.history.devices.isEmpty)
        XCTAssertEqual(passwords.values.count, 1)
    }

    func testStoreResponseCannotReportCurrentWhenIdentityIsMissing() {
        let data = Data(#"{"results":[{"trackId":76,"bundleId":"app","version":"1.0"}]}"#.utf8)
        XCTAssertEqual(StoreRelease.check(data, appID: 76, bundle: "app", installed: "1"), .current)
        XCTAssertEqual(StoreRelease.check(data, appID: 42, bundle: "app", installed: "1"), .unavailable)
        XCTAssertEqual(StoreRelease.check(Data(), appID: 76, bundle: "app", installed: "1"), .unavailable)
    }

    @MainActor
    func testTransferRemovalUsesIdentityAndNeverDeletesOrPersistsTheDocument() async throws {
        let suite = "PeerDeskTest." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let session = Session(defaults: defaults, passwords: MockDevicePasswords())
        session.clearTransfers()
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        let content = Data("sample".utf8)
        try content.write(to: file)
        let first = TransferRecord(name: "Report.pdf", device: "123 456 789", upload: false, document: file)
        let next = TransferRecord(name: first.name, device: first.device, upload: false, document: file)
        XCTAssertTrue(first.matches(file))
        XCTAssertFalse(first.matches(file.deletingLastPathComponent().appendingPathComponent("other")
            .appendingPathComponent(file.lastPathComponent)))
        session.recordTransfer(first)
        session.recordTransfer(next)
        session.removeTransfer(first)
        XCTAssertEqual(session.transfers.map(\.id), [next.id])
        XCTAssertEqual(session.transfers.first?.document, file)
        XCTAssertFalse(defaults.dictionaryRepresentation().values.contains { String(describing: $0).contains(file.path) })
        session.deviceLocked()
        XCTAssertTrue(session.transfers.isEmpty)
        XCTAssertEqual(try Data(contentsOf: file), content)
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
