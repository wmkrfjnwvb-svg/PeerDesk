import XCTest
import UIKit

/// Exercise the actual app, controls, menus and presentations. Only the credential
/// store, account and remote peer are replaced, exclusively on a Debug simulator.
final class PeerDeskUITests: XCTestCase {
    @MainActor
    private func launch(chinese: Bool = false, largeText: Bool = false, connected: Bool = false) throws -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment["PEERDESK_OFFLINE_UI"] = "1"
        if connected { app.launchEnvironment["PEERDESK_PREVIEW_CONNECTED"] = "1" }
        app.launchArguments = ["-AppleLanguages", chinese ? "(zh-Hans)" : "(en)",
                               "-AppleLocale", chinese ? "zh_CN" : "en_US"]
        if largeText {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityM"]
        }
        app.launch()
        let code = app.textFields["home.code"]
        guard code.waitForExistence(timeout: 10), code.value as? String == "000000001" else {
            throw FixtureUnavailable.notSeeded
        }
        return app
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
        XCTAssertTrue(app.buttons["Edit"].firstMatch.waitForExistence(timeout: 5))
        // A UIKit menu may carry only the item label. Exclude the three inline
        // buttons by identifier so they cannot make a broken menu test pass.
        let option = NSPredicate(format: "label == %@ AND NOT (identifier BEGINSWITH 'device.inline.')", label)
        tap(app.buttons.matching(option).firstMatch)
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
        XCTAssertTrue(app.buttons["device.inline.desktop"].firstMatch.waitForExistence(timeout: 4))
        XCTAssertEqual(app.buttons.matching(identifier: "device.more").count, 1)
        tap(app.buttons["device.inline.desktop"].firstMatch)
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
        let command = app.textFields["terminal.input"]
        tap(command)
        command.typeText("echo mobile")
        tap(app.buttons["terminal.send"])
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
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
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
        tap(app.buttons["Switch tools"])
        tap(app.buttons["Files"])
        XCTAssertTrue(app.buttons["Discard and open Files"].waitForExistence(timeout: 4))
        XCTAssertFalse(app.staticTexts["synthetic"].exists)
        cancelDialog(app, title: "End this session and discard unsent input?")
        XCTAssertTrue(field.exists)
        tap(app.buttons["Show input"])
        XCTAssertEqual(app.textFields["terminal.input"].value as? String, "synthetic")
        tap(app.buttons["Files"])
        tap(app.buttons["Discard and open Files"])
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
        tap(confirmation.buttons["Cancel"])
        XCTAssertTrue(app.buttons["Upload"].waitForExistence(timeout: 4))
        tap(app.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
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
        tap(app.buttons["Save"])
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        XCTAssertTrue(app.staticTexts["Saved"].waitForExistence(timeout: 5))
        capture(app, "Landscape network")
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
        let app = try launch(connected: true)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let keyboard = app.buttons["assistant.keyboard"]
        XCTAssertTrue(keyboard.waitForExistence(timeout: 4))
        XCTAssertTrue(keyboard.isHittable)
        tap(keyboard)
        XCTAssertTrue(app.buttons["remote.hideKeyboard"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.buttons["remote.hideKeyboard"].isHittable)
        XCTAssertTrue(app.buttons["assistant.disconnect"].isHittable)
        XCTAssertEqual(keyboard.label, "Hide keyboard")
        tap(app.buttons["assistant.disconnect"])
        let confirmation = app.alerts["Disconnect from remote desktop?"]
        let message = confirmation.staticTexts["To view 000 000 001 again, you’ll need to reconnect."]
        XCTAssertTrue(message.waitForExistence(timeout: 4))
        capture(app, "Disconnect with keyboard")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertTrue(confirmation.buttons["Cancel"].isHittable)
        tap(confirmation.buttons["Cancel"])
        try await rotate(.portrait, in: app)
        tap(app.buttons["remote.hideKeyboard"])
        XCTAssertTrue(app.buttons["remote.hideKeyboard"].waitForNonExistence(timeout: 4))
        XCTAssertEqual(keyboard.label, "Keyboard")
        tap(app.buttons["assistant.hide"])
        tap(app.buttons["assistant.show"])
        XCTAssertFalse(confirmation.exists)
        tap(app.buttons["assistant.disconnect"])
        XCTAssertTrue(message.waitForExistence(timeout: 4))
        tap(confirmation.buttons["Disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
    }

    @MainActor
    func testDetailsFitBetweenButtonsWithLargeText() throws {
        let app = try launch(largeText: true, connected: true)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        tap(app.buttons["Connection details"])
        let back = app.buttons["assistant.back"]
        let name = app.staticTexts["assistant.peer"]
        let hide = app.buttons["assistant.hide"]
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        XCTAssertTrue(back.isHittable && hide.isHittable && app.buttons["assistant.disconnect"].isHittable)
        XCTAssertGreaterThanOrEqual(name.frame.minX, back.frame.maxX)
        XCTAssertLessThanOrEqual(name.frame.maxX, hide.frame.minX)
        capture(app, "Assistant details with large text")
        tap(back)
        XCTAssertTrue(app.buttons["assistant.keyboard"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testAssistantAcrossRotations() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(connected: true)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let collapse = app.buttons["assistant.hide"]
        XCTAssertTrue(collapse.waitForExistence(timeout: 5))
        capture(app, "Assistant portrait")
        try await rotate(.landscapeLeft, in: app)
        XCTAssertTrue(collapse.isHittable)
        capture(app, "Assistant landscape")
        tap(app.buttons["assistant.rotate"])
        capture(app, "Assistant alternate axis")
        tap(collapse)
        let reveal = app.buttons["assistant.show"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 4))
        XCTAssertGreaterThanOrEqual(reveal.frame.width, 44)
        XCTAssertGreaterThanOrEqual(reveal.frame.height, 44)
        XCTAssertEqual(reveal.value as? String, "Remote control")
        XCTAssertTrue(reveal.isHittable)
        capture(app, "Assistant side handle")
        tap(reveal)
        XCTAssertTrue(collapse.waitForExistence(timeout: 4))
    }

    @MainActor
    func testToolLayoutsAcrossRotations() async throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        choose("Terminal", in: app)
        tap(app.buttons["Larger text"])
        tap(app.buttons["Switch tools"])
        XCTAssertTrue(app.buttons["Files"].waitForExistence(timeout: 4))
        capture(app, "Terminal inline navigation")
        tap(app.buttons["Switch tools"])
        let command = app.textFields["terminal.input"]
        tap(command)
        command.typeText("echo mobile")
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertEqual(command.value as? String, "echo mobile")
            XCTAssertTrue(app.buttons["terminal.send"].isHittable)
            capture(app, "Terminal draft - \(orientation.rawValue)")
        }
        tap(app.buttons["Disconnect"])
        let confirmation = app.alerts["Discard unsent input and disconnect?"]
        tap(confirmation.buttons["Cancel"])
        XCTAssertEqual(command.value as? String, "echo mobile")
        tap(app.buttons["Disconnect"])
        tap(confirmation.buttons["Discard and disconnect"])
        XCTAssertTrue(app.buttons["connect"].waitForExistence(timeout: 4))
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            try await rotate(orientation, in: app)
            XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["files.download"].firstMatch.exists)
            capture(app, "Remote folder - \(orientation.rawValue)")
        }
    }
}
