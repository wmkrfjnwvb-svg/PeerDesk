package ai.peerdesk.app

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import org.junit.Before
import org.junit.After
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w375dp-h812dp-port-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class PrivacyUiTest {
    @get:Rule val app = createAndroidComposeRule<MainActivity>()
    private val service = AccountService::class.java.getDeclaredField("instance").apply { isAccessible = true }

    @Before fun useOfflineLogin() {
        val api = AccountApi { _, path, _, _ ->
            check(path == "/auth/methods")
            org.json.JSONObject().put("sms", true).put("wechat", false)
        }
        service.set(null, AccountClient(api, { null }, {}, { 0L }))
    }
    @After fun clearLogin() { service.set(null, null) }

    private fun openLocalWorkspace() {
        app.onNodeWithText("Agree and continue").performClick()
        app.runOnIdle {
            androidx.lifecycle.ViewModelProvider(app.activity)[PeerDeskViewModel::class.java].setServer("localhost")
        }
        app.onNodeWithTag("target-code").assertExists()
    }

    private fun awaitAccount() {
        app.waitUntil(10_000) {
            app.onAllNodesWithText("Use a self-hosted server").fetchSemanticsNodes().isNotEmpty() ||
                app.onAllNodesWithTag("target-code").fetchSemanticsNodes().isNotEmpty()
        }
        app.onNodeWithTag("target-code").assertDoesNotExist()
    }

    private fun selectOwnServer() {
        awaitAccount()
        app.onNodeWithText("Use a self-hosted server").performScrollTo().performClick()
        app.onNodeWithText("Server address").performTextInput("localhost")
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.onNodeWithText("Save").performScrollTo().performClick()
    }

    @Test fun canReadAndDeclineBeforeOpeningTheWorkspace() {
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.saveUiShot("privacy-choice")
        app.onNodeWithText("Privacy policy").performClick()
        app.onNodeWithText("Account and devices").assertIsDisplayed()
        app.onNodeWithText("Back").performClick()
        app.onNodeWithText("Not now").performClick()
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.onNodeWithText("Review privacy choices").performClick()
        app.onNodeWithText("Agree and continue").performClick()
        awaitAccount()
        app.waitUntil(10_000) { app.onAllNodesWithContentDescription("Mobile number").fetchSemanticsNodes().isNotEmpty() }
        app.saveUiShot("startup-account")
        app.activityRule.scenario.recreate()
        awaitAccount()
        app.onNodeWithText("Agree and continue").assertDoesNotExist()
        app.onNodeWithText("Use a self-hosted server").performClick()
        app.onNodeWithText("Server address").performTextInput("signal.peerdesk.cn:443")
        app.onNodeWithText("Save").assertIsNotEnabled()
        app.onNodeWithText("Cancel").performClick()
        selectOwnServer()
        app.onNodeWithTag("target-code").assertExists()
        app.activityRule.scenario.recreate()
        app.onNodeWithTag("target-code").assertExists()
        app.onNodeWithContentDescription(app.activity.getString(R.string.tab_settings)).performClick()
        app.onNodeWithText(app.activity.getString(R.string.mobile_settings_network)).performClick()
        app.onNodeWithText(app.activity.getString(R.string.mobile_official_reset)).performScrollTo().performClick()
        awaitAccount()
    }

    @Test fun accessibilityIsSeparateAndViewOnlyRemainsAvailable() {
        openLocalWorkspace()
        app.onNodeWithText("Get help").performScrollTo().performClick()
        val choice = app.onNodeWithText("Allow remote control for this session")
        choice.assertIsOff().performClick()
        app.onNodeWithText("Open Accessibility").performClick()
        app.onNodeWithText("Allow remote input?").assertIsDisplayed()
        app.saveUiShot("privacy-input")
        app.onNodeWithText("View only").performClick()
        choice.assertIsOff()
        app.onNodeWithText("Cancel").performClick()
        app.onNodeWithTag("target-code").assertExists()
    }

    @Test fun withdrawalRequiresConfirmationFromAbout() {
        openLocalWorkspace()
        app.onNodeWithContentDescription(app.activity.getString(R.string.tab_settings)).performClick()
        app.onNodeWithText("About").performClick()
        app.onNodeWithText("Privacy policy").performClick()
        app.onNodeWithText("Withdraw consent").performClick()
        app.onNodeWithText("Cancel").performClick()
        app.runOnIdle { check(app.activity.hasConsent) }
        app.onNodeWithText("Withdraw consent").performClick()
        val ctx = app.activity.applicationContext
        app.onNodeWithText("Withdraw and exit").performClick()
        app.runOnIdle { check(!ctx.hasConsent) }
    }
}
