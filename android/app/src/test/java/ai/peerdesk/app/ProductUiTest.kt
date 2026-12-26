package ai.peerdesk.app

import android.content.Intent
import androidx.compose.ui.test.*
import androidx.lifecycle.Lifecycle
import org.junit.Assert.assertEquals
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import org.junit.Before
import org.robolectric.Shadows.shadowOf
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.unit.dp
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** 只操作隔离应用的本地设备簿。设备码为样例，不实际发起连接或账号请求。 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w375dp-h812dp-port-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ProductUiTest {
    @get:Rule val app = createAndroidComposeRule<MainActivity>()

    @Before fun isolateLocalBook() {
        // 同一 Robolectric 进程内可能保留上一个用例的模拟数据。用正式删除路径同步内存和存储。
        app.runOnIdle {
            val book = ViewModelProvider(app.activity)[AccountModel::class.java]
            book.local.forEach { book.editLocal(it, delete = true) }
        }
    }

    private fun text(id: Int) = app.onNodeWithText(app.activity.getString(id))
    private fun icon(id: Int, vararg args: Any) =
        app.onNodeWithContentDescription(app.activity.getString(id, *args))

    private fun requestPassword() = app.onNodeWithTag("request-password").performClick()
    private fun dismissPassword() = icon(R.string.mt_cancel).performClick()
    private fun verifyPassword(present: Boolean) {
        requestPassword()
        if (present) text(R.string.device_control).assertIsEnabled()
        else text(R.string.device_control).assertIsNotEnabled()
        dismissPassword()
    }

    private fun ready() {
        app.waitUntil(10_000) { app.onAllNodesWithText("PeerDesk").fetchSemanticsNodes().isNotEmpty() }
        text(R.string.connect_password).assertDoesNotExist()
        app.onNodeWithTag("target-code").assertExists()
    }

    private fun addDevice(code: String = "123 456 789", name: String = "Studio") {
        text(R.string.tab_devices).performClick()
        text(R.string.book_add).performClick()
        text(R.string.connect_code).performTextInput(code)
        text(R.string.book_name).performTextInput(name)
        text(R.string.book_save).assertIsEnabled().performClick()
        app.onNodeWithText(name).assertIsDisplayed()
    }

    @Test fun recentRemovalRequiresConfirmationAndEmptySearchCanBeReset() {
        ready()
        val peer = RecentDevice("", "261783502", "Studio", PeerOs.Windows)
        app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            @Suppress("UNCHECKED_CAST")
            val input = PeerDeskViewModel::class.java.getDeclaredField("_ui").apply {
                isAccessible = true
            }.get(vm) as kotlinx.coroutines.flow.MutableStateFlow<UiState>
            input.value = vm.ui.value.copy(recent = listOf(peer))
        }
        icon(R.string.workspace_search).performScrollTo().performClick()
        text(R.string.workspace_search).performScrollTo().performTextInput("missing")
        text(R.string.device_empty_search).performScrollTo().assertIsDisplayed()
        text(R.string.recent_clear_filters).performScrollTo().performClick()
        icon(R.string.recent_more, peer.name).performScrollTo().performClick()
        text(R.string.recent_remove).performClick()
        text(R.string.recent_remove_note).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        icon(R.string.recent_more, peer.name).performScrollTo().performClick()
        text(R.string.recent_remove).performClick()
        text(R.string.recent_remove_action).performClick()
        icon(R.string.recent_more, peer.name).assertDoesNotExist()
    }

    @Test fun deviceBookAcceptsFormattedCodesAndPromptsBeforeOpeningEachTool() {
        ready()
        addDevice()
        app.runOnIdle {
            val book = ViewModelProvider(app.activity)[AccountModel::class.java]
            book.editLocal(BookDevice("456789012", "Office PC", true), delete = false)
            book.editLocal(BookDevice("567890123", "Build server", true), delete = false)
            book.editLocal(BookDevice("678901234", "Lab workstation", false), delete = false)
        }
        icon(R.string.book_favorite, "Studio").assertHeightIsAtLeast(48.dp).performClick()
        text(R.string.device_starred).performClick()
        icon(R.string.book_unfavorite, "Studio").assertIsDisplayed()
        app.saveUiShot("devices-favorites-en")
        for (action in listOf(R.string.device_terminal, R.string.device_files, R.string.device_control)) {
            icon(R.string.recent_more, "Studio").performClick()
            app.onNode(hasText(app.activity.getString(action)) and hasAnyAncestor(isPopup())).performClick()
            text(R.string.connect_password).assertIsDisplayed()
            text(R.string.connect_button).assertIsNotEnabled()
            if (action == R.string.device_terminal) app.saveUiShot("terminal-login-en")
            app.onNodeWithText("123 456 789").assertIsDisplayed()
            text(R.string.session_cancel).performClick()
        }
        text(R.string.book_search).performTextInput("XYZ")
        text(R.string.device_empty_search).assertIsDisplayed()
        icon(R.string.device_clear_search).performClick()
        app.onNodeWithText("Studio").assertIsDisplayed()
        icon(R.string.recent_more, "Studio").performClick()
        text(R.string.book_delete).performClick()
        text(R.string.book_remove_local).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        icon(R.string.recent_more, "Studio").performClick()
        text(R.string.book_delete).performClick()
        app.onNode(hasText(app.activity.getString(R.string.book_delete)) and hasClickAction()).performClick()
        app.onNodeWithText("Studio").assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-xhdpi")
    fun preparedDeviceShowsAllToolsWithoutConnecting() {
        ready()
        app.onNodeWithTag("target-code").performTextInput("123 456 789")
        requestPassword()
        text(R.string.connect_password).performTextInput("sample-only")
        dismissPassword()
        verifyPassword(true)
        icon(R.string.device_terminal).assertIsEnabled().assertHeightIsAtLeast(48.dp)
        icon(R.string.device_files).assertIsEnabled().assertHeightIsAtLeast(48.dp)
        app.saveUiShot("home-ready-zh")
    }

    @Test fun returningToTheSameDevicePreservesInputAndSwitchingServerClearsIt() {
        ready()
        addDevice("987-654-321", "Office")
        app.onNodeWithText("Office").performClick()
        requestPassword()
        text(R.string.connect_password).performTextInput("test-only")
        dismissPassword()
        verifyPassword(true)
        text(R.string.tab_devices).performClick()
        app.onNodeWithText("Office").performClick()
        verifyPassword(true)
        icon(R.string.tab_settings).performClick()
        text(R.string.mobile_settings_network).performClick()
        text(R.string.connect_server).performTextInput("test.invalid")
        text(R.string.tab_connect).performClick()
        verifyPassword(false)
    }

    @Test fun appearanceAndAboutRemainReachableOnSmallScreens() {
        ready()
        app.saveUiShot("home-light-en")
        for (action in listOf(R.string.device_files, R.string.device_terminal)) {
            icon(action).assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        }
        icon(R.string.tab_settings).performClick()
        text(R.string.account_login).assertIsDisplayed()
        text(R.string.mobile_dark).performClick()
        text(R.string.mobile_dark).assertIsSelected()
        app.saveUiShot("settings-dark-en")
        text(R.string.mobile_settings_about).performClick()
        text(R.string.mobile_check).assertIsDisplayed()
        text(R.string.mobile_website).assertIsDisplayed()
        app.saveUiShot("about-dark-en")
    }

    @Test
    @Config(qualifiers = "zh-rCN-w360dp-h720dp-port-night-xhdpi")
    fun chineseDarkModeHandlesDoubleSizedTextAndShortcuts() {
        ready()
        RuntimeEnvironment.setFontScale(2f)
        try {
            app.onNodeWithTag("request-password").performScrollTo().assertIsDisplayed()
            app.saveUiShot("home-dark-zh-large")
            text(R.string.tab_devices).performClick()
            text(R.string.book_add).assertIsDisplayed()
            app.saveUiShot("devices-empty-dark-zh-large")
            text(R.string.device_empty_title).assertIsDisplayed()
            icon(R.string.tab_settings).performClick()
            text(R.string.mobile_settings_about).assertIsDisplayed().performClick()
            text(R.string.mobile_check).performScrollTo().assertIsDisplayed()
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test
    @Config(qualifiers = "w812dp-h375dp-land-xhdpi")
    fun landscapeHasRoomForSettingsAndNavigation() {
        ready()
        icon(R.string.tab_settings).performClick()
        text(R.string.mobile_settings_network).performClick()
        text(R.string.connect_server).performScrollTo().assertIsDisplayed()
        app.saveUiShot("settings-network-landscape")
        text(R.string.tab_devices).performClick()
        text(R.string.book_add).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun landscapeDeviceMenuOpensBothAuthenticatedTools() {
        ready()
        // Replace only the JNI peer registered for the Activity. Exercise the real device menu,
        // password page, router, shared ViewModel, and back-to-devices path.
        val peer = MobileToolsUiTest.Peer()
        app.runOnIdle {
            val factory = viewModelFactory { initializer { MobileToolModel(app.activity.application, peer) } }
            ViewModelProvider(app.activity, factory)[MobileToolModel::class.java]
            ViewModelProvider(app.activity)[AccountModel::class.java]
                .editLocal(BookDevice("123456789", "Studio", true), delete = false)
        }
        text(R.string.tab_devices).performClick()
        for (action in listOf(R.string.device_files, R.string.device_terminal)) {
            icon(R.string.recent_more, "Studio").performScrollTo().performClick()
            app.onNode(hasText(app.activity.getString(action)) and hasAnyAncestor(isPopup()))
                .performScrollTo().assertIsDisplayed().performClick()
            if (action == R.string.device_files) {
                text(R.string.connect_password).performTextInput("fixture")
                text(R.string.connect_button).performScrollTo().performClick()
                app.onNodeWithText("Documents").assertIsDisplayed()
                app.saveUiShot("tools-menu-files")
            } else {
                app.onNodeWithText("studio  ~  %").assertIsDisplayed()
                app.saveUiShot("tools-menu-terminal")
            }
            icon(R.string.mt_close).assertIsDisplayed().performClick()
        }
        app.onNodeWithText("Studio").performScrollTo().assertIsDisplayed()
    }

    @Test fun officialSiteRoundTripKeepsOnlyTheCurrentTemporaryPassword() {
        ready()
        app.onNodeWithTag("target-code").performTextInput("123 456 789")
        requestPassword()
        text(R.string.connect_password).performTextInput("sample-only")
        dismissPassword()
        icon(R.string.tab_settings).performClick()
        text(R.string.mobile_settings_about).performClick()
        text(R.string.mobile_website).performClick()
        val intent = shadowOf(app.activity).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, intent.action)
        assertEquals(PRODUCT_SITE, intent.dataString)
        val scenario = app.activityRule.scenario
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)
        text(R.string.tab_connect).performClick()
        verifyPassword(true)
        scenario.moveToState(Lifecycle.State.CREATED)
        scenario.moveToState(Lifecycle.State.RESUMED)
        verifyPassword(false)
    }

    @Test
    @Config(qualifiers = "zh-rCN-w1024dp-h768dp-land-mdpi")
    fun tabletShowsTheSameDeviceMenuWithoutOpeningADesktopSession() {
        ready()
        addDevice("321 654 987", "工作站")
        icon(R.string.recent_more, "工作站").performClick()
        for (action in DeviceAction.entries) {
            app.onNode(hasText(app.activity.getString(action.title)) and hasAnyAncestor(isPopup()))
                .assertIsDisplayed().assertHeightIsAtLeast(48.dp)
        }
        app.saveUiShot("device-menu-tablet-zh")
    }

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-hdpi")
    fun homeLayoutPhonePortrait() = homeLayout("PhonePortrait")

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun homeLayoutPhoneLandscape() = homeLayout("PhoneLandscape")

    @Test @Config(qualifiers = "zh-rCN-w820dp-h1180dp-port-hdpi")
    fun homeLayoutPadPortrait() = homeLayout("PadPortrait")

    @Test @Config(qualifiers = "zh-rCN-w1180dp-h820dp-land-hdpi")
    fun homeLayoutPadLandscape() = homeLayout("PadLandscape")

    private fun homeLayout(size: String) {
        ready()
        val fixture = listOf(
            RecentDevice("", "261783502", "办公室工作站", PeerOs.Windows),
            RecentDevice("", "392045768", "MacBook Pro", PeerOs.MacOs),
            RecentDevice("", "854613290", "开发服务器", PeerOs.Linux),
        )
        app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            // Inject only the synthetic peer metadata. No network connection or saved credentials.
            @Suppress("UNCHECKED_CAST")
            val input = PeerDeskViewModel::class.java.getDeclaredField("_ui").apply {
                isAccessible = true
            }.get(vm) as kotlinx.coroutines.flow.MutableStateFlow<UiState>
            input.value = vm.ui.value.copy(recent = fixture)
            vm.setCode(fixture.first().code)
            vm.setPassword("fixture")
            vm.launchAction(DeviceAction.Files)
            val tool = checkNotNull(vm.ui.value.tool)
            vm.completed(tool, "项目进度.xlsx", false)
            vm.completed(tool, "产品设计.pdf", true)
            vm.closeTool(tool)
            vm.setCode("")
            val book = ViewModelProvider(app.activity)[AccountModel::class.java]
            fixture.forEach { book.editLocal(BookDevice(it.code, it.name, it == fixture.first()), delete = false) }
        }
        app.mainClock.advanceTimeBy(160)
        app.saveUiShot("home-$size")
        app.onNodeWithText("MacBook Pro").assertExists()
        requestPassword()
        text(R.string.connect_bad_code).assertExists()
        app.saveUiShot("invalid-$size")
        app.onNodeWithTag("target-code").performTextInput("012 345 678")
        app.saveUiShot("entered-$size")
        requestPassword()
        text(R.string.connect_password).assertExists()
        app.saveUiShot("password-$size")
        dismissPassword()
        text(R.string.tab_devices).performClick()
        app.saveUiShot("devices-$size")
        text(R.string.workspace_transfers).performClick()
        app.saveUiShot("transfers-$size")
        icon(R.string.tab_settings).performClick()
        app.saveUiShot("settings-$size")
    }
}
