import XCTest

/// Exercise the actual app, controls, menus and presentations. Only the credential
/// store, account and remote peer are replaced, exclusively on a Debug simulator.
final class PeerDeskUITests: XCTestCase {
    @MainActor
    private func launch(chinese: Bool = false, largeText: Bool = false) throws -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment["PEERDESK_OFFLINE_UI"] = "1"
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
    private func choose(_ label: String, in app: XCUIApplication) {
        tap(app.tabBars.buttons["Devices"])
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
        XCTAssertTrue(app.secureTextFields["home.password"].exists)
        capture(app, "Connect")
        tap(app.buttons["Show password"])
        XCTAssertEqual(app.textFields["home.password"].value as? String, "fixture-only")
        tap(app.buttons["Hide password"])
        tap(app.buttons["connect"])
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        tap(app.buttons["Cancel"])
        choose("Remote control", in: app)
        XCTAssertTrue(app.staticTexts["Connecting…"].waitForExistence(timeout: 5))
        tap(app.buttons["Cancel"])
        tap(app.buttons["Show password"])
        XCTAssertEqual(app.textFields["home.password"].value as? String, "fixture-only")
    }

    @MainActor
    func testDeviceSearchAndSwitchDoNotReusePassword() async throws {
        let app = try launch()
        tap(app.tabBars.buttons["Devices"])
        capture(app, "Devices")
        tap(app.buttons["Favorites only"])
        XCTAssertEqual(app.buttons.matching(identifier: "device.more").count, 1)
        tap(app.buttons["Favorites only"])
        let search = app.textFields["device.search"]
        tap(search)
        search.typeText("000 000 002")
        XCTAssertTrue(app.buttons["device.inline.desktop"].firstMatch.waitForExistence(timeout: 4))
        XCTAssertEqual(app.buttons.matching(identifier: "device.more").count, 1)
        tap(app.buttons["device.inline.desktop"].firstMatch)
        let code = app.textFields["home.code"]
        XCTAssertTrue(code.waitForExistence(timeout: 4))
        XCTAssertEqual(code.value as? String, "000000002")
        XCTAssertFalse(app.buttons["connect"].isEnabled)
        tap(app.buttons["Show password"])
        XCTAssertNotEqual(app.textFields["home.password"].value as? String, "fixture-only")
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
    func testAccountOfflineAndLandscapeServerSave() async throws {
        let app = try launch()
        tap(app.buttons["home.account"])
        XCTAssertTrue(app.staticTexts["Sign-in unavailable."].waitForExistence(timeout: 5))
        tap(app.buttons["Refresh sign-in options"])
        XCTAssertTrue(app.staticTexts["Sign-in unavailable."].exists)
        tap(app.tabBars.buttons["Settings"])
        tap(app.buttons["Network"])
        XCUIDevice.shared.orientation = .landscapeLeft
        defer { XCUIDevice.shared.orientation = .portrait }
        tap(app.buttons["Save"])
        XCTAssertGreaterThan(app.frame.width, app.frame.height)
        XCTAssertTrue(app.staticTexts["Saved"].waitForExistence(timeout: 5))
        capture(app, "Landscape network")
    }

    @MainActor
    func testChineseLargeTypeSettingsAndUpdateChannel() async throws {
        let app = try launch(chinese: true, largeText: true)
        tap(app.tabBars.buttons["设置"])
        tap(app.buttons["深色"])
        XCTAssertTrue(app.buttons["深色"].isSelected)
        capture(app, "常规大字深色")
        tap(app.buttons["本机"])
        XCTAssertTrue(app.staticTexts["隐私"].waitForExistence(timeout: 4))
        tap(app.buttons["网络"])
        XCTAssertTrue(app.textFields["network.server"].waitForExistence(timeout: 4))
        tap(app.buttons["关于"])
        tap(app.buttons["检查更新"])
        XCTAssertTrue(app.staticTexts["此版本请通过原安装渠道更新。"].waitForExistence(timeout: 4))
        XCTAssertTrue(app.descendants(matching: .any)["about.website"].exists)
        capture(app, "关于大字深色")
        tap(app.tabBars.buttons["设备"])
        XCTAssertTrue(app.buttons["device.more"].firstMatch.waitForExistence(timeout: 4))
        capture(app, "设备大字深色")
    }
}
