package ai.peerdesk.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Exercise presentation states only. No account, token, browser or network client is created. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w320dp-h640dp-port-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ProductStatesUiTest {
    @get:Rule val app = createComposeRule()
    private fun text(id: Int) = app.onNodeWithText(RuntimeEnvironment.getApplication().getString(id))
    private fun icon(id: Int) = app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(id))

    private fun render(dark: Boolean = false, content: @Composable () -> Unit) {
        app.setContent {
            MaterialTheme(colorScheme = if (dark) PeerDeskDarkColors else PeerDeskLightColors) {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp)) { content() }
                }
            }
        }
    }

    @Test fun smsSignInRequiresPhoneAndSixDigits() {
        val submissions = mutableListOf<String>()
        var prompt by mutableStateOf<SmsPrompt?>(null)
        render {
            AccountPanel(null, null, Methods(true, false), false, null,
                discover = {}, start = {}, cancel = {}, login = {}, logout = {},
                prompt = prompt, sendSms = {
                    assertEquals("13800138000", it.phone)
                    prompt = SmsChallenge(it.phone, "test", android.os.SystemClock.elapsedRealtime() + 60000)
                }, verifySms = { submissions += it })
        }
        text(R.string.account_phone).performTextInput("13800138000")
        text(R.string.account_send_sms).performClick()
        text(R.string.account_resend).assertDoesNotExist()
        app.saveUiShot("account-sms")
        text(R.string.account_sms_code).performTextInput("12345")
        text(R.string.account_login).assertIsNotEnabled()
        text(R.string.account_sms_code).performTextInput("6")
        text(R.string.account_login).performClick()
        app.runOnIdle { assertEquals(listOf("123456"), submissions) }
    }

    @Test @Config(qualifiers = "zh-rCN-w568dp-h280dp-land-xhdpi")
    fun imageChallengeCanRefreshContinueAndChangeNumberInLandscape() {
        val phone = "13800138000"
        val picture = android.graphics.Bitmap.createBitmap(190, 64, android.graphics.Bitmap.Config.ARGB_8888)
        android.graphics.Canvas(picture).apply {
            drawColor(android.graphics.Color.WHITE)
            drawText("a B 1 2 4", 18f, 46f, android.graphics.Paint().apply {
                textSize = 38f
                color = android.graphics.Color.rgb(23, 67, 146)
            })
        }
        val png = java.io.ByteArrayOutputStream().apply {
            picture.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, this)
        }.toByteArray()
        fun image(bad: Boolean) = ImageChallenge(phone, "example", png, bad, android.os.SystemClock.elapsedRealtime() + 120000)
        var prompt by mutableStateOf<SmsPrompt?>(image(false))
        render(dark = true) {
            AccountPanel(null, null, Methods(true, true), false, null, discover = {}, start = {},
                cancel = { prompt = null }, login = {}, logout = {}, prompt = prompt, sendSms = {
                    if (it.body().optBoolean("captcha_refresh")) prompt = image(false)
                    else {
                        assertEquals("aB124", it.body().getString("captcha_answer"))
                        prompt = image(true)
                    }
                })
        }
        text(R.string.account_sms_code).assertDoesNotExist()
        text(R.string.account_captcha_submit).assertIsNotEnabled()
        text(R.string.account_captcha_code).performScrollTo().performTextInput("aB124")
        text(R.string.account_captcha_submit).assertIsDisplayed()
        app.saveUiShot("account-captcha-landscape")
        text(R.string.account_captcha_submit).performScrollTo().performClick()
        text(R.string.account_captcha_invalid).performScrollTo().assertIsDisplayed()
        text(R.string.account_captcha_refresh).performScrollTo().performClick()
        text(R.string.account_captcha_invalid).assertDoesNotExist()
        text(R.string.account_captcha_submit).assertIsNotEnabled()
        text(R.string.account_change_number).performScrollTo().performClick()
        text(R.string.account_phone).performScrollTo().assertIsDisplayed()
        text(R.string.account_send_sms).assertIsNotEnabled()
        text(R.string.account_captcha_code).assertDoesNotExist()
    }

    @Test fun approvalCanBeCancelledAndNeverSubmitsAPartialCode() {
        var methods by mutableStateOf<Methods?>(null)
        var prefix by mutableStateOf<String?>(null)
        val submissions = mutableListOf<String>()
        render {
            AccountPanel(null, prefix, methods, busy = false, issue = null,
                discover = { methods = Methods(false, true) }, start = { prefix = "Pd2Kx4" },
                cancel = { prefix = null }, login = { submissions += it }, logout = {})
        }
        text(R.string.account_login).assertHeightIsAtLeast(48.dp).performClick()
        text(R.string.account_wechat).performClick()
        app.onNodeWithText("Pd2Kx4").assertIsDisplayed()
        text(R.string.account_code).performTextInput("123")
        text(R.string.account_login).assertIsNotEnabled()
        text(R.string.mt_cancel).performClick()
        text(R.string.account_code).assertDoesNotExist()
        text(R.string.account_wechat).performClick()
        text(R.string.account_code).performTextInput("1234567")
        text(R.string.account_login).assertIsNotEnabled()
        text(R.string.account_code).performTextInput("8")
        text(R.string.account_login).assertIsEnabled()
        assertTrue(submissions.isEmpty())
        app.saveUiShot("account-approval")
        text(R.string.account_code).performImeAction()
        app.runOnIdle { assertEquals(listOf("12345678"), submissions) }
    }

    @Test @Config(qualifiers = "zh-rCN-w568dp-h280dp-land-xhdpi")
    fun signInFailuresRemainActionableInLandscape() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            var methods by mutableStateOf<Methods?>(null)
            var issue by mutableStateOf<Int?>(R.string.account_unavailable)
            var busy by mutableStateOf(false)
            render(dark = true) {
                AccountPanel(null, null, methods, busy, issue,
                    discover = { busy = true }, start = { issue = R.string.account_browser_error },
                    cancel = {}, login = {}, logout = {})
            }
            text(R.string.account_unavailable).performScrollTo().assertIsDisplayed()
            app.saveUiShot("account-unavailable-large")
            text(R.string.action_retry).performScrollTo().assertIsDisplayed().performClick().assertIsNotEnabled()
            app.runOnIdle {
                methods = Methods(false, true)
                issue = null
                busy = false
            }
            text(R.string.account_wechat).performScrollTo().performClick()
            text(R.string.account_browser_error).performScrollTo().assertIsDisplayed()
            text(R.string.account_refresh).performScrollTo().assertIsDisplayed()
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test fun endpointFailureOffersSettingsWithoutLeakingDetails() {
        var canRetry by mutableStateOf(false)
        var settings = 0
        var reconnect = 0
        render {
            ConnectionNotice(EndNotice.ConnectFailed(Reason.ServerUnreachable, "test.invalid"),
                canRetry, { reconnect++ }, { settings++ })
        }
        text(R.string.action_retry).assertDoesNotExist()
        text(R.string.action_server_settings).assertIsDisplayed().performClick()
        app.onNodeWithText("test.invalid").assertDoesNotExist()
        text(R.string.details_show).performClick()
        app.onNodeWithText("test.invalid").assertIsDisplayed()
        text(R.string.details_copy).assertHeightIsAtLeast(48.dp)
        app.saveUiShot("connect-error-details")
        text(R.string.details_hide).performClick()
        app.onNodeWithText("test.invalid").assertDoesNotExist()
        app.runOnIdle { canRetry = true }
        text(R.string.action_retry).assertIsDisplayed().performClick()
        app.runOnIdle {
            assertEquals(1, settings)
            assertEquals(1, reconnect)
        }
    }

    @Test fun compactHistoryCombinesPlatformAndFormattedCodeFilters() {
        val devices = listOf(
            RecentDevice("", "123456789", "Studio", PeerOs.Windows),
            RecentDevice("", "234567891", "Office", PeerOs.Windows),
            RecentDevice("", "345678912", "Build", PeerOs.Linux),
            RecentDevice("", "456789123", "Laptop", PeerOs.MacOs),
        )
        render {
            RecentDevicesView(devices, {}, {}, { _, _ -> error("Filtering cannot connect to a peer") })
        }
        app.onNodeWithText("Laptop").assertDoesNotExist()
        text(R.string.recent_all).performScrollTo().performClick()
        app.onNodeWithText("Laptop").performScrollTo().assertIsDisplayed()
        text(R.string.recent_collapse).performScrollTo().performClick()
        icon(R.string.workspace_filter).performScrollTo().assertHeightIsAtLeast(48.dp).performClick()
        app.onNodeWithText("Windows").performClick()
        app.onNodeWithText("Build").assertDoesNotExist()
        icon(R.string.workspace_search).performClick()
        val input = app.onNode(hasSetTextAction()).assertIsFocused()
        input.performTextInput("123-456 789")
        app.onNodeWithText("Studio").assertIsDisplayed()
        app.onNodeWithText("Office").assertDoesNotExist()
        app.saveUiShot("recent-filtered")
        input.performTextReplacement("Laptop")
        text(R.string.device_empty_search).assertIsDisplayed()
        icon(R.string.device_clear_search).performClick()
        icon(R.string.workspace_close_device_search).performClick()
        icon(R.string.workspace_clear).performClick()
        app.onNodeWithText("Build").assertIsDisplayed()
    }
}
