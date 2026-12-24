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

    @MainActor
    func testHomeLayoutAndValidation() throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch()
        XCTAssertTrue(app.textFields["home.search"].waitForExistence(timeout: 4))
        capture(app, "Home with recent devices")
        tap(app.tabBars.buttons["Transfers"])
        XCTAssertTrue(app.staticTexts["No completed transfers"].waitForExistence(timeout: 4))
        capture(app, "Transfers")
        tap(app.tabBars.buttons["Connect"])
        XCUIDevice.shared.orientation = .landscapeLeft
        capture(app, "Home with recent devices landscape")
        tap(app.buttons["Clear device code"])
        tap(app.buttons["connect"])
        XCTAssertTrue(app.staticTexts["Enter a 9-digit device code."].waitForExistence(timeout: 4))
        capture(app, "Code validation")
    }

    @MainActor
    func testAssistantAcrossRotations() throws {
        XCUIDevice.shared.orientation = .portrait
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = try launch(connected: true)
        tap(app.buttons["connect"])
        tap(app.buttons["home.authenticate"])
        let collapse = app.buttons["assistant.hide"]
        XCTAssertTrue(collapse.waitForExistence(timeout: 5))
        capture(app, "Assistant portrait")
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(collapse.isHittable)
        capture(app, "Assistant landscape")
        tap(app.buttons["assistant.rotate"])
        capture(app, "Assistant alternate axis")
        tap(collapse)
        let reveal = app.buttons["assistant.show"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 4))
        XCTAssertGreaterThanOrEqual(reveal.frame.width, 44)
        XCTAssertGreaterThanOrEqual(reveal.frame.height, 44)
        tap(reveal)
        XCTAssertTrue(collapse.waitForExistence(timeout: 4))
    }

    @MainActor
    func testToolLayoutsAcrossRotations() throws {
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
            XCUIDevice.shared.orientation = orientation
            XCTAssertEqual(command.value as? String, "echo mobile")
            XCTAssertTrue(app.buttons["terminal.send"].isHittable)
            capture(app, "Terminal draft - \(orientation.rawValue)")
        }
        tap(app.buttons["Disconnect"])
        choose("Files", in: app)
        tap(app.buttons["files.place"].firstMatch)
        for orientation in [UIDeviceOrientation.landscapeLeft, .portrait] {
            XCUIDevice.shared.orientation = orientation
            XCTAssertTrue(app.staticTexts["/fixture"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["files.download"].firstMatch.exists)
            capture(app, "Remote folder - \(orientation.rawValue)")
        }
    }
}
