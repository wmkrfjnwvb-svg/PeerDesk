import XCTest
import UIKit

/// Exercise the actual app, controls, menus and presentations. Only the credential
/// store, account and remote peer are replaced, exclusively on a Debug simulator.
final class PeerDeskUITests: XCTestCase {
    private enum Preview: String {
        case connected = "CONNECTED"
        case restricted = "RESTRICTED"
        case approval = "APPROVAL"
        case sms = "SMS"
        case failOnce = "FAIL_ONCE"
        case transfers = "TRANSFERS"
        case busyTransfer = "BUSY_TRANSFER"
        case opening = "OPENING"
    }

    @MainActor
    private func launch(chinese: Bool = false, largeText: Bool = false,
                        previews: Set<Preview> = []) throws -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment["PEERDESK_OFFLINE_UI"] = "1"
        for preview in previews { app.launchEnvironment["PEERDESK_PREVIEW_" + preview.rawValue] = "1" }
        app.launchArguments = ["-AppleLanguages", chinese ? "(zh-Hans)" : "(en)",
                               "-AppleLocale", chinese ? "zh_CN" : "en_US"]
        if largeText {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        }
        app.launch()
        if previews.contains(.sms) {
            XCTAssertTrue(app.textFields["account.phone"].waitForExistence(timeout: 10))
            XCTAssertFalse(app.textFields["home.code"].exists)
            return app
        }
        let code = app.textFields["home.code"]
        guard code.waitForExistence(timeout: 10), code.value as? String == "000000001" else {
            throw FixtureUnavailable.notSeeded
        }
        return app
    }

    @MainActor
    func testPrivacyCanBeReadAndDeclinedBeforeOpeningAnyAccount() {
        let app = XCUIApplication()
        app.launchEnvironment["PEERDESK_OFFLINE_UI"] = "1"
        app.launchEnvironment["PEERDESK_PREVIEW_PRIVACY"] = "1"
        app.launchArguments = ["-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        tap(app.buttons["privacy.details"])
        XCTAssertTrue(app.descendants(matching: .any).matching(identifier: "privacy.files").firstMatch.waitForExistence(timeout: 4))
        tap(app.navigationBars["Privacy and permissions"].buttons.firstMatch)
        tap(app.buttons["privacy.decline"])
        XCTAssertFalse(app.textFields["home.code"].exists)
        tap(app.buttons["privacy.review"])
        tap(app.buttons["privacy.agree"])
        XCTAssertTrue(app.textFields["home.code"].waitForExistence(timeout: 6))
        tab("Settings", in: app)
        tap(app.buttons["settings.privacy"])
        XCTAssertTrue(app.buttons["privacy.withdraw"].waitForExistence(timeout: 4))
    }

    private enum FixtureUnavailable: Error { case notSeeded }

    @MainActor
    private func capture(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    @MainActor
    private func tap(_ target: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(target.waitForExistence(timeout: 6), file: file, line: line)
        // The system scrolls an offscreen element into view on tap.
        target.tap()
    }

    @MainActor
    private func cancelDialog(_ app: XCUIApplication, title: String) {
        let heading = app.staticTexts[title]
        XCTAssertTrue(heading.waitForExistence(timeout: 4))
        let cancel = app.buttons["Cancel"].firstMatch
        if UIDevice.current.userInterfaceIdiom == .pad && !cancel.exists {
            // A regular-width iPad dismisses the popover by tapping outside.
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.15)).tap()
        } else {
            tap(cancel)
        }
        XCTAssertTrue(heading.waitForNonExistence(timeout: 4))
    }

    @MainActor
    private func sendReturn(in app: XCUIApplication) {
        let editor = app.textViews["terminal.input"]
        if !app.keyboards.firstMatch.exists { tap(editor) }
        XCTAssertFalse(app.buttons["terminal.send"].exists)
        XCTAssertTrue(app.scrollViews["terminal.viewport"].frame.intersects(editor.frame))
        editor.typeText("\n")
    }

    @MainActor
    private func tab(_ label: String, in app: XCUIApplication) {
        // Regular-width iPadOS can put the tabs in a navigation toolbar.
        let item = app.tabBars.buttons[label].firstMatch
        if item.exists {
            tap(item)
        } else {
            tap(app.buttons.matching(NSPredicate(format: "label == %@", label)).firstMatch)
        }
    }

    @MainActor
    private func rotate(_ orientation: UIDeviceOrientation, in app: XCUIApplication) async throws {
        XCUIDevice.shared.orientation = orientation
        for _ in 0..<50 {
            let frame = app.frame
            if !frame.isEmpty && (frame.width > frame.height) == orientation.isLandscape { return }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTFail("Application did not adopt the requested orientation")
    }

    @MainActor
    private func choose(_ label: String, in app: XCUIApplication) {
        tab("Devices", in: app)
        tap(app.buttons["device.more"].firstMatch)
        XCTAssertTrue(app.buttons["Rename"].firstMatch.waitForExistence(timeout: 5))
        tap(app.buttons.matching(NSPredicate(format: "label == %@", label)).firstMatch)
    }

    @MainActor
    func testRemoteControlCancelKeepsSameDevicePassword() async throws {
        let app = try launch()
        XCTAssertFalse(app.secureTextFields["home.password"].exists)
        capture(app, "Connect")
        tap(app.buttons["connect"])
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        capture(app, "Password")
        tap(app.buttons["Show password"])
        XCTAssertEqual(app.textFields["home.password"].value as? String, "fixture-only")
        tap(app.buttons["Hide password"])
        tap(app.buttons["home.authenticate"])
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        tap(app.buttons["Cancel"])
        choose("Remote control", in: app)
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        tap(app.buttons["Cancel"])
        tap(app.buttons["connect"])
        tap(app.buttons["Show password"])
        XCTAssertEqual(app.textFields["home.password"].value as? String, "fixture-only")
    }

    @MainActor
    func testDeviceSearchAndSwitchDoNotReusePassword() async throws {
        let app = try launch()
        tab("Devices", in: app)
        capture(app, "Devices")
        try await rotate(.landscapeLeft, in: app)
        capture(app, "Devices landscape")
        try await rotate(.portrait, in: app)
        tap(app.buttons["Favorites only"])
        XCTAssertEqual(app.buttons.matching(identifier: "device.more").count, 1)
        tap(app.buttons["Favorites only"])
        let search = app.textFields["device.search"]
        tap(search)
        search.typeText("000 000 002")
        XCTAssertTrue(app.buttons["device.connect.000000002"].firstMatch.waitForExistence(timeout: 4))
        XCTAssertEqual(app.buttons.matching(identifier: "device.more").count, 1)
        tap(app.buttons["device.connect.000000002"].firstMatch)
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["home.authenticate"].isEnabled)
        tap(app.buttons["Show password"])
        XCTAssertNotEqual(app.textFields["home.password"].value as? String, "fixture-only")
        tap(app.buttons["Cancel"])
        let code = app.textFields["home.code"]
        XCTAssertTrue(code.waitForExistence(timeout: 4))
        XCTAssertEqual(code.value as? String, "000000002")
    }

    @MainActor
    func testMenuTerminalInputAndDisconnect() async throws {
        let app = try launch()
        choose("Terminal", in: app)
        tap(app.buttons["Esc"])
        XCTAssertFalse(app.buttons["terminal.hideKeyboard"].exists)
        let command = app.textViews["terminal.input"]
        tap(command)
        command.typeText("echo mobile")
        XCTAssertFalse(app.buttons["terminal.history"].isEnabled)
        sendReturn(in: app)
        XCTAssertTrue(app.staticTexts["mobile"].waitForExistence(timeout: 5))
        capture(app, "Terminal")
        tap(app.buttons["Hide input"])
        let privateField = app.secureTextFields["terminal.input"]
        tap(privateField)
        privateField.typeText("synthetic")
        tap(app.buttons["Tab"])
        XCTAssertTrue(app.staticTexts["tab-only"].waitForExistence(timeout: 5))
        tap(app.buttons["Ctrl+C"])
        XCTAssertTrue(app.staticTexts["^C"].waitForExistence(timeout: 5))
        tap(app.buttons["Show input"])
        XCTAssertTrue(command.waitForExistence(timeout: 4))
        XCTAssertNotEqual(command.value as? String, "synthetic")
        tap(app.buttons["Disconnect"])
        let warning = app.alerts["End terminal session?"]
        tap(warning.buttons["Cancel"])
        XCTAssertTrue(app.staticTexts["^C"].waitForExistence(timeout: 4))
        tap(app.buttons["Disconnect"])
        tap(warning.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["home.mode.terminal"].isSelected)
    }

    @MainActor
    func testOpeningTerminalDoesNotQueueKeystrokes() async throws {
        let app = try launch(previews: [.opening])
        choose("Terminal", in: app)
        let loading = app.descendants(matching: .any)["terminal.opening"]
        XCTAssertTrue(loading.waitForExistence(timeout: 5))
        XCTAssertFalse(app.textViews["terminal.input"].exists)
        XCTAssertFalse(app.buttons["terminal.send"].exists)
        XCTAssertFalse(app.buttons["Esc"].isEnabled)
        capture(app, "Waiting for the remote shell")
        tap(app.buttons["Close"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testTerminalExitKeepsLastOutputReadOnlyUntilClosed() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        choose("Terminal", in: app)
        let input = app.textViews["terminal.input"]
        tap(input)
        input.typeText("echo mobile")
        sendReturn(in: app)
        let output = app.staticTexts["mobile"]
        XCTAssertTrue(output.waitForExistence(timeout: 4))
        tap(input)
        input.typeText("exit")
        sendReturn(in: app)
        let done = app.buttons["terminal.done"]
        XCTAssertTrue(done.waitForExistence(timeout: 4))
        try await rotate(.landscapeLeft, in: app)
        assertReachable(done, in: app)
        XCTAssertTrue(output.exists)
        XCTAssertFalse(input.exists)
        XCTAssertFalse(app.buttons["terminal.send"].exists)
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        capture(app, "Read-only final output")
        tap(done)
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
        XCTAssertFalse(output.exists)
    }

    @MainActor
    func testFilteringCurrentFolderDoesNotNavigateAway() async throws {
        let app = try launch()
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        tap(app.buttons["files.filter"])
        let filter = app.textFields["files.query"]
        tap(filter)
        filter.typeText("SAMPLE")
        XCTAssertTrue(app.buttons["files.download"].firstMatch.waitForExistence(timeout: 4))
        let filtered = expectation(for: NSPredicate(format: "exists == false"),
                                   evaluatedWith: app.buttons["files.folder"].firstMatch)
        await fulfillment(of: [filtered], timeout: 4)
        tap(app.buttons["files.closeFilter"])
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["files.folder"].firstMatch.waitForExistence(timeout: 4))
        tap(app.buttons["files.history"])
        XCTAssertTrue(app.staticTexts["No completed transfers"].waitForExistence(timeout: 4))
        tap(app.buttons["files.history"])
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testFilterSurvivesRotationAndReturningFromHistory() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        tap(app.buttons["files.filter"])
        let query = app.textFields["files.query"]
        tap(query)
        query.typeText("sample")
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertEqual(query.value as? String, "sample")
            assertReachable(app.buttons["files.closeFilter"], in: app)
            XCTAssertTrue(app.buttons["files.download"].firstMatch.isHittable)
            capture(app, "Filtered folder - \(orientation.rawValue)")
        }
        tap(app.buttons["files.history"])
        XCTAssertTrue(app.staticTexts["No completed transfers"].waitForExistence(timeout: 4))
        tap(app.buttons["files.history"])
        XCTAssertTrue(query.waitForExistence(timeout: 4))
        XCTAssertEqual(query.value as? String, "sample")
        XCTAssertFalse(app.keyboards.firstMatch.exists)
        tap(app.buttons["files.closeFilter"])
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testFailedSendPreservesDraftAndNoticeAcrossResize() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.failOnce])
        choose("Terminal", in: app)
        let field = app.textViews["terminal.input"]
        tap(field)
        field.typeText("echo mobile")
        sendReturn(in: app)
        let notice = app.buttons["tool.message"]
        XCTAssertTrue(notice.waitForExistence(timeout: 4))
        try await rotate(.landscapeRight, in: app)
        XCTAssertEqual(field.value as? String, "echo mobile")
        assertReachable(notice, in: app)
        tap(notice)
        tap(app.alerts.firstMatch.buttons["Done"])
        XCTAssertFalse(notice.exists)
        XCTAssertEqual(field.value as? String, "echo mobile")
        sendReturn(in: app)
        XCTAssertTrue(app.staticTexts["mobile"].waitForExistence(timeout: 4))
        XCTAssertFalse(notice.exists)
    }

    @MainActor
    func testFolderRetryAndAncestorNavigation() async throws {
        let app = try launch(previews: [.failOnce])
        choose("Files", in: app)
        let place = app.buttons["files.place"].firstMatch
        tap(place)
        XCTAssertTrue(app.buttons["tool.message"].waitForExistence(timeout: 4))
        tap(place)
        tap(app.buttons["files.folder"].firstMatch)
        XCTAssertTrue(app.staticTexts["Empty folder"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["tool.message"].exists)
        tap(app.buttons["files.details"])
        XCTAssertTrue(app.staticTexts["/fixture/Empty"].waitForExistence(timeout: 4))
        tap(app.buttons["files.ancestor.1"])
        XCTAssertTrue(app.buttons["files.download"].firstMatch.waitForExistence(timeout: 4))
        tap(app.buttons["files.details"])
        tap(app.buttons["files.ancestor.0"])
        XCTAssertTrue(place.waitForExistence(timeout: 4))
    }

    @MainActor
    func testFolderSortKeepsDirectoriesFirstAndPersistsOnRefresh() async throws {
        let app = try launch(previews: [.transfers])
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        let first = app.buttons["files.download"].firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertTrue(first.label.contains("archive.zip"))
        for (order, expected) in [("Newest first", "sample.txt"), ("Largest first", "video.mov")] {
            tap(app.buttons["files.details"])
            tap(app.buttons["files.sort"])
            tap(app.buttons[order])
            tap(app.buttons["Done"])
            XCTAssertTrue(first.waitForExistence(timeout: 5))
            XCTAssertTrue(first.label.contains(expected))
            XCTAssertLessThan(app.buttons["files.folder"].firstMatch.frame.minY, first.frame.minY)
        }
        tap(app.buttons["Refresh"])
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertTrue(first.label.contains("video.mov"))
        capture(app, "Remote files by size")
    }

    @MainActor
    func testActiveTransferKeepsCancellationReachableAndBlocksSwitches() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(largeText: true, previews: [.busyTransfer])
        choose("Files", in: app)
        let cancel = app.buttons["files.cancelTransfer"]
        let place = app.buttons["files.place"].firstMatch
        for orientation in [UIDeviceOrientation.landscapeRight, .portrait] {
            try await rotate(orientation, in: app)
            assertReachable(cancel, in: app)
            XCTAssertTrue(place.waitForExistence(timeout: 5))
            XCTAssertFalse(place.isEnabled)
            let selector = app.buttons["tool.switch"]
            let alternate = app.buttons["tool.open.terminal"]
            if selector.exists { XCTAssertFalse(selector.isEnabled) }
            else { XCTAssertFalse(alternate.isEnabled) }
            capture(app, "Active transfer - \(orientation.rawValue)")
        }
        tap(app.buttons["Disconnect"])
        tap(app.alerts["Stop the transfer and disconnect?"].buttons["Cancel"])
        tap(cancel)
        let confirm = NSPredicate(format: "label == %@ AND identifier != %@",
                                  "Cancel transfer", "files.cancelTransfer")
        tap(app.buttons.matching(confirm).firstMatch)
        XCTAssertTrue(app.buttons["tool.message"].waitForExistence(timeout: 5))
        XCTAssertFalse(cancel.exists)
        XCTAssertTrue(place.isEnabled)
        tap(place)
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testSelectedFileAndTransferHistoryAcrossPanes() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.transfers])
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
        let local = app.buttons["files.local"]
        if local.exists { tap(local) }
        tap(app.buttons["files.choose"])
        let prompt = app.alerts["Upload to this folder?"]
        XCTAssertTrue(prompt.waitForExistence(timeout: 4))
        let name = NSPredicate(format: "label CONTAINS 'picked.txt' AND label CONTAINS '/fixture'")
        XCTAssertTrue(prompt.staticTexts.matching(name).firstMatch.exists)
        tap(prompt.buttons["Cancel"])
        try await rotate(.landscapeRight, in: app)
        tap(app.buttons["files.uploadSelected"])
        tap(prompt.buttons["Cancel"])
        tap(app.buttons["Clear file selection"])
        XCTAssertFalse(app.buttons["files.uploadSelected"].exists)
        tap(app.buttons["files.history"])
        try await rotate(.portrait, in: app)
        capture(app, "Transfer history")
        tap(app.buttons["Clear"])
        let clear = app.alerts["Clear transfer history?"]
        tap(clear.buttons["Cancel"])
        tap(app.buttons["Clear"])
        tap(clear.buttons["Clear"])
        XCTAssertTrue(app.staticTexts["No completed transfers"].waitForExistence(timeout: 4))
        tap(app.buttons["files.history"])
        if app.buttons["files.remote"].exists { tap(app.buttons["files.remote"]) }
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testHiddenInputIsProtectedOnDisconnectAndToolSwitch() async throws {
        XCUIDevice.shared.orientation = .portrait
        let app = try launch()
        choose("Terminal", in: app)
        tap(app.buttons["Hide input"])
        let field = app.secureTextFields["terminal.input"]
        tap(field)
        field.typeText("synthetic")
        tap(app.buttons["Disconnect"])
        let confirmation = app.alerts["Discard unsent input and disconnect?"]
        XCTAssertTrue(confirmation.waitForExistence(timeout: 4))
        XCTAssertFalse(confirmation.staticTexts["synthetic"].exists)
        tap(confirmation.buttons["Cancel"])
        let openFiles = {
            if !app.buttons["tool.open.files"].exists { self.tap(app.buttons["tool.switch"]) }
            self.tap(app.buttons["tool.open.files"])
        }
        openFiles()
        let warning = app.alerts["Switch tools and end this session?"]
        XCTAssertTrue(warning.staticTexts["Unsent input will be discarded."].waitForExistence(timeout: 4))
        XCTAssertFalse(app.staticTexts["synthetic"].exists)
        tap(warning.buttons["Cancel"])
        XCTAssertTrue(field.exists)
        tap(app.buttons["Show input"])
        XCTAssertEqual(app.textFields["terminal.input"].value as? String, "synthetic")
        openFiles()
        tap(warning.buttons["Files"])
        XCTAssertTrue(app.buttons["files.place"].firstMatch.waitForExistence(timeout: 4))
    }

    @MainActor
    func testMenuFileBrowserAndDownloadConfirmation() async throws {
        let app = try launch()
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 4))
        capture(app, "Remote files")
        tap(app.buttons["files.folder"].firstMatch)
        XCTAssertTrue(app.staticTexts["Empty folder"].waitForExistence(timeout: 4))
        tap(app.buttons["Back"])
        tap(app.buttons["files.download"].firstMatch)
        let confirmation = app.alerts["Download this file?"]
        XCTAssertTrue(confirmation.waitForExistence(timeout: 4))
        XCTAssertTrue(confirmation.buttons["Download"].exists)
        let identity = NSPredicate(format: "label CONTAINS 'sample.txt' AND label CONTAINS '/fixture' AND label CONTAINS '000 000 001'")
        XCTAssertTrue(confirmation.staticTexts.matching(identity).firstMatch.exists)
        tap(confirmation.buttons["Cancel"])
        XCTAssertTrue(app.buttons["Upload"].waitForExistence(timeout: 4))
        if app.buttons["files.select"].exists {
            tap(app.buttons["files.select"])
            tap(app.buttons["files.download"].firstMatch)
            tap(app.buttons["files.downloadSelected"])
            XCTAssertTrue(confirmation.waitForExistence(timeout: 4))
            tap(confirmation.buttons["Cancel"])
        }
        tap(app.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["home.mode.files"].isSelected)
    }

    @MainActor
    func testStartupCanSelectSelfHostedAndReturnToOfficialSignIn() throws {
        let app = try launch(previews: [.sms])
        tap(app.buttons["account.selfHosted"])
        let server = app.textFields["network.server"]
        tap(server)
        server.typeText("studio.invalid")
        XCTAssertFalse(app.textFields["home.code"].exists)
        XCTAssertFalse(app.buttons["network.save"].exists)
        XCTAssertTrue(app.textFields["custom.username"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.textFields["home.code"].exists)
        XCTAssertFalse(app.textFields["account.phone"].exists)
        tap(app.buttons["custom.official"])
        XCTAssertTrue(app.textFields["account.phone"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.textFields["home.code"].exists)
    }

    @MainActor
    func testImageVerificationIsSeparateFromTheSMSAndCanBeReset() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.sms])
        let phone = app.textFields["account.phone"]
        tap(phone)
        phone.typeText("13800138000")
        let send = app.buttons["account.sms.submit"]
        tap(send)
        let answer = app.textFields["account.imageCode"]
        XCTAssertTrue(answer.waitForExistence(timeout: 5))
        XCTAssertFalse(app.secureTextFields["account.smsCode"].exists)
        XCTAssertFalse(send.isEnabled)
        tap(app.buttons["New image"])
        tap(answer)
        answer.typeText("55555")
        tap(send)
        XCTAssertTrue(app.staticTexts["account.sms.warning"].waitForExistence(timeout: 4))
        try await rotate(.landscapeRight, in: app)
        tap(answer)
        answer.typeText("12345")
        tap(send)
        XCTAssertTrue(app.secureTextFields["account.smsCode"].waitForExistence(timeout: 5))
        XCTAssertFalse(send.isEnabled)
        tap(app.buttons["Change number"])
        XCTAssertTrue(phone.waitForExistence(timeout: 5))
        XCTAssertFalse(send.isEnabled)
    }

    @MainActor
    func testApprovalNeedsEightDigitsAndSurvivesRotation() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.approval])
        tap(app.buttons["home.account"])
        let field = app.secureTextFields["account.code"]
        tap(field)
        field.typeText("123456789")
        XCTAssertFalse(app.buttons["account.approve"].isEnabled)
        XCTAssertTrue(app.staticTexts["Enter exactly 8 digits."].waitForExistence(timeout: 4))
        tap(app.buttons["account.clear"])
        field.typeText("000001")
        XCTAssertFalse(app.buttons["account.approve"].isEnabled)
        try await rotate(.landscapeRight, in: app)
        if !app.keyboards.firstMatch.exists { tap(field) }
        field.typeText("23")
        let submit = app.buttons["account.approve"]
        XCTAssertTrue(submit.isEnabled)
        assertReachable(submit, in: app)
        capture(app, "Approval with keyboard")
        tap(app.buttons["Cancel"])
        XCTAssertTrue(app.staticTexts["Sign-in unavailable."].waitForExistence(timeout: 4))
    }

    @MainActor
    func testPasswordSubmitRemainsReachableOnShortScreens() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(largeText: true)
        tap(app.buttons["home.mode.files"])
        tap(app.buttons["connect"])
        let password = app.secureTextFields["home.password"]
        tap(password)
        try await rotate(.landscapeLeft, in: app)
        let confirm = app.buttons["home.authenticate"]
        assertReachable(confirm, in: app)
        XCTAssertTrue(confirm.isEnabled)
        tap(confirm)
        XCTAssertTrue(app.buttons["files.place"].firstMatch.waitForExistence(timeout: 4))
    }

    @MainActor
    func testSeparateHistoryAndPasswordConfirmations() async throws {
        let app = try launch()
        tab("Settings", in: app)
        tap(app.buttons["This device"])
        let forget = app.buttons["settings.forgetPasswords"]
        let recent = app.buttons["settings.clearRecent"]
        tap(forget)
        cancelDialog(app, title: "Forget all passwords saved on this device while signed out?")
        XCTAssertGreaterThanOrEqual(forget.frame.height, 44)
        tap(recent)
        cancelDialog(app, title: "Clear all recent connections on this device?")
        XCTAssertGreaterThanOrEqual(recent.frame.height, 44)
        XCTAssertTrue(recent.isEnabled)
        tap(recent)
        tap(app.buttons["Clear history"])
        let disabled = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == false"), object: recent)
        await fulfillment(of: [disabled], timeout: 4)
        choose("Remote control", in: app)
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        tap(app.buttons["Cancel"])
        tab("Settings", in: app)
        tap(app.buttons["This device"])
        tap(forget)
        tap(app.buttons["Forget passwords"])
        choose("Remote control", in: app)
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["home.authenticate"].isEnabled)
    }

    @MainActor
    func testAccountOfflineAndLandscapeServerSave() async throws {
        let app = try launch()
        tap(app.buttons["home.account"])
        XCTAssertTrue(app.staticTexts["Sign-in unavailable."].waitForExistence(timeout: 5))
        tap(app.buttons["Refresh sign-in options"])
        XCTAssertTrue(app.staticTexts["Sign-in unavailable."].exists)
        tab("Settings", in: app)
        capture(app, "General settings")
        tap(app.buttons["Network"])
        try await rotate(.landscapeLeft, in: app)
        defer { XCUIDevice.shared.orientation = .portrait }
        tap(app.buttons["network.save"])
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        XCTAssertTrue(app.staticTexts["Saved"].waitForExistence(timeout: 5))
        capture(app, "Landscape network")
    }

    @MainActor
    func testNetworkDraftAndCredentialScopeAcrossTabs() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        tab("Settings", in: app)
        tap(app.buttons["Network"])
        tap(app.switches["network.custom"].firstMatch)
        let server = app.textFields["network.server"]
        tap(server)
        server.typeText("studio.invalid")
        tap(app.buttons["Network"])
        tab("Connect", in: app)
        tab("Settings", in: app)
        XCTAssertTrue(server.waitForExistence(timeout: 4))
        XCTAssertEqual(server.value as? String, "studio.invalid")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertEqual(server.value as? String, "studio.invalid")
        tap(app.buttons["network.save"])
        XCTAssertTrue(app.staticTexts["Saved"].waitForExistence(timeout: 4))
        try await rotate(.portrait, in: app)
        tab("Connect", in: app)
        tap(app.buttons["connect"])
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["home.authenticate"].isEnabled)
        XCTAssertEqual(app.staticTexts["home.endpoint"].label, "studio.invalid")
        tap(app.buttons["Cancel"])
        tab("Settings", in: app)
        tap(app.buttons["Use default"])
        tap(app.buttons["network.save"])
        tab("Connect", in: app)
        tap(app.buttons["connect"])
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["home.authenticate"].isEnabled)
    }

    @MainActor
    func testDeviceEditorPreservesDraftAndRejectsDuplicateCode() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        tab("Devices", in: app)
        tap(app.buttons["Add device"].firstMatch)
        let name = app.textFields["device.name"]
        tap(name)
        name.typeText("Lab")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertEqual(name.value as? String, "Lab")
        let code = app.textFields["device.code"]
        tap(code)
        code.typeText("000000001")
        XCTAssertFalse(app.buttons["Save"].isEnabled)
        try await rotate(.portrait, in: app)
        XCTAssertEqual(code.value as? String, "000000001")
        XCTAssertTrue(app.staticTexts["Device already saved."].waitForExistence(timeout: 4))
        tap(app.buttons["Cancel"])
        XCTAssertTrue(app.textFields["device.search"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testChineseLargeTypeSettingsAndUpdateChannel() async throws {
        let app = try launch(chinese: true, largeText: true)
        tab("设置", in: app)
        tap(app.buttons["深色"])
        XCTAssertTrue(app.buttons["深色"].isSelected)
        capture(app, "常规大字深色")
        tap(app.buttons["本机"])
        XCTAssertTrue(app.staticTexts["隐私"].waitForExistence(timeout: 4))
        tap(app.buttons["网络"])
        tap(app.switches["network.custom"].firstMatch)
        XCTAssertTrue(app.textFields["network.server"].waitForExistence(timeout: 4))
        tap(app.buttons["关于"])
        tap(app.buttons["检查更新"])
        XCTAssertTrue(app.staticTexts["此版本请通过原安装渠道更新。"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.descendants(matching: .any)["about.website"].exists)
        capture(app, "关于大字深色")
        tab("设备", in: app)
        XCTAssertTrue(app.buttons["device.more"].firstMatch.waitForExistence(timeout: 4))
        capture(app, "设备大字深色")
    }

    @MainActor
    func testHomeModesAndLeftNavigationAcrossRotations() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        for action in ["desktop", "files", "terminal"] {
            let button = app.buttons["home.mode." + action]
            assertReachable(button, in: app)
            tap(button)
            XCTAssertTrue(button.isSelected)
        }
        try await rotate(.landscapeLeft, in: app)
        for area in ["connect", "devices", "transfers", "settings"] {
            assertReachable(app.buttons["workspace." + area], in: app)
        }
        XCTAssertTrue(app.buttons["home.mode.terminal"].isSelected)
        tap(app.buttons["workspace.devices"])
        try await rotate(.portrait, in: app)
        let desktop = app.buttons["device.connect.000000001"].firstMatch
        XCTAssertTrue(desktop.waitForExistence(timeout: 5))
        XCTAssertGreaterThanOrEqual(desktop.frame.height, 44)
        for action in ["desktop", "files", "terminal"] {
            XCTAssertFalse(app.buttons["device.inline." + action].firstMatch.exists)
        }
        tap(app.buttons["device.more"].firstMatch)
        XCTAssertTrue(app.buttons["Files"].firstMatch.waitForExistence(timeout: 4))
        tap(app.buttons["Terminal"].firstMatch)
        XCTAssertTrue(app.textViews["terminal.input"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testRecentRowStartsRemoteControlEvenAfterChoosingTerminal() async throws {
        let app = try launch()
        tap(app.buttons["home.mode.terminal"])
        tap(app.buttons["recent.connect.000000001"].firstMatch)
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.textViews["terminal.input"].exists)
        tap(app.buttons["Cancel"])
        tap(app.buttons["recent.connect.000000002"].firstMatch)
        XCTAssertTrue(app.secureTextFields["home.password"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons["home.authenticate"].isEnabled)
    }

    @MainActor
    func testRecentSearchCanResetBothFiltersWithoutChangingTheTarget() async throws {
        let app = try launch()
        let filter = app.buttons["Filter devices"]
        tap(filter)
        tap(app.buttons["Linux"])
        XCTAssertEqual(filter.value as? String, "Linux")
        let search = app.textFields["home.search"]
        tap(search)
        search.typeText("Studio")
        XCTAssertTrue(app.staticTexts["No matching devices"].waitForExistence(timeout: 4))
        tap(app.buttons["Reset filters"])
        XCTAssertEqual(filter.value as? String, "All devices")
        XCTAssertEqual(app.textFields["home.code"].value as? String, "000000001")
        XCTAssertFalse(app.buttons["recent.inline.files"].firstMatch.exists)
        let more = app.buttons["recent.more"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 5))
        XCTAssertTrue((more.value as? String)?.contains("Studio") == true)
        tap(more)
        XCTAssertTrue(app.buttons["Files"].firstMatch.waitForExistence(timeout: 4))
        capture(app, "Recent device actions")
    }

    @MainActor
    func testHomeLayoutAndValidation() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        XCTAssertTrue(app.textFields["home.search"].waitForExistence(timeout: 4))
        capture(app, "Home with recent devices")
        tab("Transfers", in: app)
        XCTAssertTrue(app.staticTexts["No completed transfers"].waitForExistence(timeout: 4))
        capture(app, "Transfers")
        try await rotate(.landscapeLeft, in: app)
        capture(app, "Transfers landscape")
        try await rotate(.portrait, in: app)
        tab("Connect", in: app)
        try await rotate(.landscapeLeft, in: app)
        capture(app, "Home with recent devices landscape")
        try await rotate(.portrait, in: app)
        tap(app.buttons["Clear device code"])
        tap(app.buttons["connect"])
        XCTAssertTrue(app.staticTexts["Enter a 9-digit device code."].waitForExistence(timeout: 4))
        capture(app, "Code validation")
    }

    @MainActor
    func testRemoteKeyboardAndDisconnectCancellation() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.connected])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let keyboard = app.buttons["assistant.keyboard"]
        XCTAssertTrue(keyboard.waitForExistence(timeout: 4))
        XCTAssertTrue(keyboard.isHittable)
        tap(keyboard)
        XCTAssertTrue(app.buttons["assistant.dismissKeyboard"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["assistant.dismissKeyboard"].isHittable)
        openDisconnect(in: app)
        let confirmation = app.alerts["Disconnect from remote desktop?"]
        let message = confirmation.staticTexts["To view 000 000 001 again, you’ll need to reconnect."]
        XCTAssertTrue(message.waitForExistence(timeout: 4))
        capture(app, "Disconnect with keyboard")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertTrue(confirmation.buttons["Cancel"].isHittable)
        tap(confirmation.buttons["Cancel"])
        try await rotate(.portrait, in: app)
        tap(app.buttons["assistant.dismissKeyboard"])
        XCTAssertTrue(app.buttons["assistant.dismissKeyboard"].waitForNonExistence(timeout: 4))
        XCTAssertTrue(keyboard.waitForExistence(timeout: 4))
        tap(app.buttons["assistant.hide"])
        tap(app.buttons["assistant.show"])
        XCTAssertFalse(confirmation.exists)
        openDisconnect(in: app)
        XCTAssertTrue(message.waitForExistence(timeout: 4))
        tap(confirmation.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
    }

    // 放不下断开按钮时，它在“更多操作”菜单里。
    @MainActor
    private func openDisconnect(in app: XCUIApplication) {
        let button = app.buttons["assistant.disconnect"]
        if !button.exists || !button.isHittable { tap(app.buttons["assistant.more"]) }
        tap(app.buttons.matching(NSPredicate(format: "label == %@", "Disconnect")).firstMatch)
    }

    @MainActor
    func testDetailsStayOnscreenWithLargeText() throws {
        let app = try launch(largeText: true, previews: [.connected])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        tap(app.buttons["assistant.signal"])
        let done = app.buttons["Done"]
        assertReachable(done, in: app)
        capture(app, "Assistant details with large text")
        tap(done)
        XCTAssertTrue(app.buttons["assistant.keyboard"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testAssistantViewOnlyDisablesSwitchingUntilControlResumes() async throws {
        let app = try launch(previews: [.connected])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let only = app.buttons["View only"]
        if !only.waitForExistence(timeout: 3) { tap(app.buttons["assistant.more"]) }
        tap(only)
        let resume = app.buttons["Resume control"]
        assertReachable(resume, in: app)
        for id in ["assistant.files", "assistant.terminal"] {
            let button = app.buttons[id]
            XCTAssertTrue(button.exists)
            XCTAssertFalse(button.isEnabled)
        }
        tap(resume)
        tap(app.buttons["assistant.terminal"])
        tap(app.alerts["Switch tools and end this session?"].buttons["Terminal"])
        XCTAssertTrue(app.textViews["terminal.input"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testAssistantRemoteRestrictionCannotBeOverridden() async throws {
        let app = try launch(previews: [.connected, .restricted])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let details = app.buttons["View only · host"]
        assertReachable(details, in: app)
        XCTAssertFalse(app.buttons["assistant.keyboard"].exists)
        XCTAssertFalse(app.buttons["Resume control"].exists)
        XCTAssertFalse(app.buttons["assistant.files"].isEnabled)
        XCTAssertFalse(app.buttons["assistant.terminal"].isEnabled)
        tap(details)
        tap(app.buttons["Done"])
        XCTAssertFalse(app.buttons["assistant.files"].isEnabled)
    }

    @MainActor
    func testAssistantMovesAndResetsWithoutDragging() async throws {
        XCUIDevice.shared.orientation = .portrait
        let app = try launch(previews: [.connected])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let files = app.buttons["assistant.files"]
        assertReachable(files, in: app)
        let initial = files.frame
        tap(app.buttons["assistant.more"])
        tap(app.buttons["Move to opposite edge"])
        assertReachable(files, in: app)
        XCTAssertGreaterThan(files.frame.midY, initial.midY)
        tap(app.buttons["assistant.more"])
        tap(app.buttons["Reset toolbar position"])
        XCTAssertEqual(files.frame.midY, initial.midY, accuracy: 2)
        tap(app.buttons["assistant.signal"])
        XCTAssertTrue(app.buttons["assistant.route.Direct"].waitForExistence(timeout: 3))
        tap(app.buttons["assistant.metrics"])
        XCTAssertTrue(app.staticTexts["Latency"].waitForExistence(timeout: 4))
        capture(app, "Assistant details and touch guide")
        tap(app.buttons["Done"])
        assertReachable(files, in: app)
    }

    @MainActor
    func testAssistantAcrossRotations() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.connected])
        tab("Settings", in: app)
        tap(app.buttons["Dark"])
        tab("Connect", in: app)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let collapse = app.buttons["assistant.hide"]
        XCTAssertTrue(collapse.waitForExistence(timeout: 5))
        capture(app, "Assistant portrait")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertTrue(collapse.isHittable)
        capture(app, "Assistant landscape")
        tap(app.buttons["assistant.rotate"])
        if app.alerts["Couldn’t rotate the display"].waitForExistence(timeout: 1) {
            tap(app.alerts.firstMatch.buttons["OK"])
        }
        capture(app, "Assistant requested rotation")
        tap(collapse)
        let reveal = app.buttons["assistant.show"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 4))
        XCTAssertGreaterThanOrEqual(reveal.frame.width, 44)
        XCTAssertGreaterThanOrEqual(reveal.frame.height, 44)
        XCTAssertEqual(reveal.value as? String, "Remote control")
        XCTAssertTrue(reveal.isHittable)
        capture(app, "Assistant side handle")
        let bottom = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.92))
        reveal.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.12, thenDragTo: bottom)
        XCTAssertTrue(reveal.isHittable)
        XCTAssertFalse(collapse.exists)
        tap(reveal)
        XCTAssertTrue(collapse.waitForExistence(timeout: 4))
    }

    @MainActor
    func testAssistantToFilesToTerminalAndBackWithUnsentInput() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(previews: [.connected])
        tab("Settings", in: app)
        tap(app.buttons["Dark"])
        tab("Connect", in: app)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        assertReachable(app.buttons["assistant.files"], in: app)
        capture(app, "Assistant dark")
        tap(app.buttons["assistant.files"])
        let warning = app.alerts["Switch tools and end this session?"]
        tap(warning.buttons["Files"])
        let root = app.buttons["files.place"].firstMatch
        XCTAssertTrue(root.waitForExistence(timeout: 5))
        capture(app, "File browser dark")
        if app.buttons["tool.switch"].exists { tap(app.buttons["tool.switch"]) }
        tap(app.buttons["tool.open.terminal"])
        tap(warning.buttons["Terminal"])

        let draft = app.textViews["terminal.input"]
        tap(draft)
        draft.typeText("synthetic-unsent")
        try await rotate(.landscapeLeft, in: app)
        capture(app, "Terminal dark with input")
        for decision in ["Cancel", "Files"] {
            let files = app.buttons["tool.open.files"]
            if files.exists {
                assertReachable(files, in: app)
                tap(files)
            } else {
                tap(app.buttons["tool.switch"])
                tap(app.buttons["Files"].firstMatch)
            }
            XCTAssertTrue(warning.staticTexts["Unsent input will be discarded."].waitForExistence(timeout: 4))
            tap(warning.buttons[decision])
            if decision == "Cancel" {
                XCTAssertTrue(draft.waitForExistence(timeout: 4))
                XCTAssertEqual(draft.value as? String, "synthetic-unsent")
            }
        }
        XCTAssertTrue(root.waitForExistence(timeout: 5))
        XCTAssertFalse(draft.exists)
        XCTAssertFalse(app.keyboards.firstMatch.exists)
    }

    @MainActor
    func testToolLayoutsAcrossRotations() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        choose("Terminal", in: app)
        if !app.buttons["Larger text"].exists { tap(app.buttons["terminal.options"]) }
        tap(app.buttons["Larger text"])
        let switcher = app.buttons["tool.switch"]
        if switcher.exists { tap(switcher) }
        assertReachable(app.buttons["tool.open.files"], in: app)
        capture(app, "Terminal inline navigation")
        if switcher.exists { tap(switcher) }
        let command = app.textViews["terminal.input"]
        tap(command)
        command.typeText("echo mobile")
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertEqual(command.value as? String, "echo mobile")
            XCTAssertTrue(app.scrollViews["terminal.viewport"].frame.intersects(command.frame))
            capture(app, "Terminal draft - \(orientation.rawValue)")
        }
        tap(app.buttons["Disconnect"])
        let warning = app.alerts["Discard unsent input and disconnect?"]
        tap(warning.buttons["Cancel"])
        XCTAssertEqual(command.value as? String, "echo mobile")
        tap(app.buttons["Disconnect"])
        tap(warning.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["home.mode.terminal"].isSelected)
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["files.download"].firstMatch.exists)
            capture(app, "Remote folder - \(orientation.rawValue)")
        }
    }
    /// A control in a horizontally scrolling toolbar may exist in the
    /// accessibility tree but still be unreachable until the user swipes.
    @MainActor
    private func assertReachable(_ button: XCUIElement, in app: XCUIApplication,
                                 file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(button.waitForExistence(timeout: 5), file: file, line: line)
        let belt = app.scrollViews["assistant.strip"]
        if button.identifier.hasPrefix("assistant."), belt.exists, !button.isHittable {
            let signal = app.buttons["assistant.signal"].frame
            if button.frame.midX > belt.frame.midX { belt.swipeLeft() } else { belt.swipeRight() }
            XCTAssertEqual(app.buttons["assistant.signal"].frame, signal)
        }
        XCTAssertTrue(button.isHittable, file: file, line: line)
        XCTAssertGreaterThanOrEqual(button.frame.width, 44, file: file, line: line)
        XCTAssertGreaterThanOrEqual(button.frame.height, 44, file: file, line: line)
        XCTAssertTrue(app.frame.insetBy(dx: -1, dy: -1).contains(button.frame), file: file, line: line)
        let keyboard = app.keyboards.firstMatch
        if keyboard.exists && keyboard.frame.width >= app.frame.width * 0.9 {
            XCTAssertLessThanOrEqual(button.frame.maxY, keyboard.frame.minY + 1, file: file, line: line)
        }
    }

    @MainActor
    func testAssistantToolsStayOnscreenWhenTypingAndRotating() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(chinese: true, largeText: true, previews: [.connected])
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        for orientation in [UIDeviceOrientation.landscapeRight, .portrait] {
            try await rotate(orientation, in: app)
            for id in ["assistant.files", "assistant.terminal", "assistant.keyboard", "assistant.hide"] {
                assertReachable(app.buttons[id], in: app)
            }
            tap(app.buttons["assistant.keyboard"])
            let dismiss = app.buttons["assistant.dismissKeyboard"]
            assertReachable(dismiss, in: app)
            for id in ["assistant.files", "assistant.terminal"] {
                assertReachable(app.buttons[id], in: app)
            }
            capture(app, "大字远程输入 - \(orientation.rawValue)")
            tap(dismiss)
            tap(app.buttons["assistant.files"])
            tap(app.buttons["取消"].firstMatch)
            XCTAssertTrue(app.buttons["assistant.files"].waitForExistence(timeout: 4))
            XCTAssertFalse(app.buttons["files.place"].firstMatch.exists)
        }
    }

    @MainActor
    func testLargeTypeTerminalAndFilesKeepWorkVisible() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(largeText: true)
        choose("Terminal", in: app)
        let field = app.textViews["terminal.input"]
        tap(field)
        field.typeText("echo mobile")
        for orientation in [UIDeviceOrientation.landscapeRight, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertFalse(app.buttons["terminal.send"].exists)
            let output = app.scrollViews["terminal.viewport"]
            XCTAssertTrue(output.waitForExistence(timeout: 5))
            XCTAssertGreaterThan(output.frame.height, 24)
            XCTAssertTrue(output.frame.intersects(field.frame))
            XCTAssertEqual(field.value as? String, "echo mobile")
            capture(app, "Terminal large text - \(orientation.rawValue)")
        }
        sendReturn(in: app)
        XCTAssertTrue(app.staticTexts["mobile"].waitForExistence(timeout: 5))
        tap(app.buttons["Disconnect"])
        tap(app.alerts["End terminal session?"].buttons["Disconnect"])
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 5))
            assertReachable(app.buttons["Back"], in: app)
            assertReachable(app.buttons["Refresh"], in: app)
            tap(app.buttons["files.download"].firstMatch)
            tap(app.alerts["Download this file?"].buttons["Cancel"])
            capture(app, "Files large text - \(orientation.rawValue)")
        }
    }
}
