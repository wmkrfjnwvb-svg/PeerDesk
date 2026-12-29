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
    @get:Rule(order = 0) val accounts = LoginFixture(false)
    @get:Rule(order = 1) val app = createAndroidComposeRule<MainActivity>()

    private fun openLocalWorkspace() {
        app.onNodeWithText("Agree and continue").performClick()
        selectOwnServer()
        signInLocally()
    }

    private fun signInLocally() {
        app.waitUntil(10_000) { app.onAllNodesWithText("HTTPS account URL").fetchSemanticsNodes().isNotEmpty() }
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.onNodeWithText("HTTPS account URL").performTextInput("https://local.example")
        app.onNodeWithText("Username").performTextInput("alex")
        app.onNodeWithText("Password").performTextInput("fixture-only")
        app.onNodeWithText(app.activity.getString(R.string.account_login)).performScrollTo().performClick()
        app.waitUntil(10_000) { app.onAllNodesWithTag("target-code").fetchSemanticsNodes().isNotEmpty() }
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
        app.onNodeWithText("Username").assertExists()
        app.onNodeWithText("Password").assertExists()
        app.onNodeWithContentDescription("Mobile number").assertDoesNotExist()
    }

    @Test fun freshAccountModelUsesTheLastLoginPageEvenWhenConnectionHistoryDisagrees() {
        app.onNodeWithText("Agree and continue").performClick()
        awaitAccount()
        val current = androidx.lifecycle.ViewModelProvider(app.activity)[AccountModel::class.java]
        val context = current.getApplication<android.app.Application>()
        fun afterRestart(endpoint: String?) {
            val label = if (endpoint == null) "Use a self-hosted server" else "Username"
            app.waitUntil(10_000) {
                app.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty() && !current.busy
            }
            app.runOnIdle {
                // Recreate the model itself. Activity recreation alone retains its ViewModel.
                val history = if (endpoint == null) "old.invalid" else "signal.peerdesk.cn"
                context.getSharedPreferences("peerdesk", 0).edit()
                    .putString("server", history).putString("configured-server", history).commit()
                val restored = AccountModel(context)
                check(restored.selfHosted == (endpoint != null))
                check(restored.server == endpoint.orEmpty() && restored.owner == null)
                if (endpoint != null) {
                    restored.discover()
                    check(!restored.busy && restored.methods == null)
                }
            }
        }
        afterRestart(null)
        selectOwnServer()
        afterRestart("")
        signInLocally()
        app.waitUntil(10_000) { !current.busy }
        app.runOnIdle { current.logout() }
        afterRestart("localhost")
        app.onNodeWithText(app.activity.getString(R.string.mobile_official_reset)).performScrollTo().performClick()
        awaitAccount()
        afterRestart(null)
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
        app.onNodeWithText(app.activity.getString(R.string.account_login)).assertIsNotEnabled()
        app.activityRule.scenario.recreate()
        app.onNodeWithText("Username").assertExists()
        app.onNodeWithContentDescription("Mobile number").assertDoesNotExist()
        app.onNodeWithText(app.activity.getString(R.string.mobile_official_reset)).performScrollTo().performClick()
        selectOwnServer()
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.activityRule.scenario.recreate()
        signInLocally()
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

class LoginFixture(private val signedIn: Boolean) : org.junit.rules.ExternalResource() {
    private val service = AccountService::class.java.getDeclaredField("instance").apply { isAccessible = true }

    class ApplicationProbe(app: android.app.Application) : androidx.lifecycle.AndroidViewModel(app)

    override fun before() {
        val context = org.robolectric.RuntimeEnvironment.getApplication()
        context.privacyChoices.edit().clear().commit()
        // Robolectric may reuse AndroidX's process-wide factory across application sandboxes.
        val modelContext = androidx.lifecycle.ViewModelProvider.AndroidViewModelFactory.getInstance(context)
            .create(ApplicationProbe::class.java).getApplication<android.app.Application>()
        for (app in setOf(context, modelContext)) {
            check(app.getSharedPreferences("peerdesk", 0).edit().clear()
                .putString("login-server", if (signedIn) "localhost" else null).commit())
            check(app.getSharedPreferences("peerdesk-devices", 0).edit().clear().commit())
        }
        val client = offlineAccountClient()
        if (signedIn) client.loginCustom("localhost", "https://local.example", "alex", "fixture")
        service.set(null, client)
    }

    override fun after() { service.set(null, null) }
}

private fun offlineAccountClient(): AccountClient {
    val api = AccountApi { _, path, _, _ ->
        check(path == "/auth/methods")
        org.json.JSONObject().put("sms", true).put("wechat", false)
    }
    val transport = AccountTransport { custom, _, url, bearer, _ ->
        check(custom && url.startsWith("https://local.example/api/"))
        val response = when {
            url.endsWith("/login") -> """{"token":"s1.${"a".repeat(64)}","expires_in":3600}"""
            url.endsWith("/logout") -> """{"ok":true}"""
            else -> {
                check(bearer.startsWith("s1."))
                """{"devices":[],"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","book":[]}"""
            }
        }
        byteArrayOf(0, 200.toByte()) + response.toByteArray()
    }
    return AccountClient(api, { null }, {}, android.os.SystemClock::elapsedRealtime, transport)
}
