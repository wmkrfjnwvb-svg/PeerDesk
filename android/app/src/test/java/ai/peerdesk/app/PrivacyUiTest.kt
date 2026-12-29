package ai.peerdesk.app

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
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
        app.onNodeWithTag("target-code").assertExists()
        app.activityRule.scenario.recreate()
        app.onNodeWithTag("target-code").assertExists()
        app.onNodeWithText("Agree and continue").assertDoesNotExist()
    }

    @Test fun accessibilityIsSeparateAndViewOnlyRemainsAvailable() {
        app.onNodeWithText("Agree and continue").performClick()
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
        app.onNodeWithText("Agree and continue").performClick()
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
