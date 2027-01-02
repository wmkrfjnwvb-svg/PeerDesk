package ai.peerdesk.app

import android.content.Intent
import android.graphics.Insets
import android.view.WindowInsets
import androidx.compose.ui.platform.ViewRootForTest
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
    @get:Rule(order = 0) val accounts = LoginFixture(true)
    @get:Rule(order = 1) val app = createAndroidComposeRule<MainActivity>()

    @Before fun isolateLocalBook() {
        val agree = app.activity.getString(R.string.privacy_accept)
        if (app.onAllNodesWithText(agree).fetchSemanticsNodes().isNotEmpty()) app.onNodeWithText(agree).performClick()
        // 同一 Robolectric 进程内可能保留上一个用例的模拟数据。用正式删除路径同步内存和存储。
        app.runOnIdle {
            val book = ViewModelProvider(app.activity)[AccountModel::class.java]
            book.local.forEach { book.editLocal(it, delete = true) }
            book.organize(false, DeviceOrganization())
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

    @Test fun logoutDropsAllDeviceRowsAndLocalBooksAreIsolated() {
        ready()
        val model = ViewModelProvider(app.activity)[AccountModel::class.java]
        val saved = BookDevice("456789012", "Office PC", true)
        app.runOnIdle {
            model.editLocal(saved, delete = false)
            check(model.local == listOf(saved))
            model.logout()
            check(model.owner == null && model.remote == null && model.peers.isEmpty() && model.local.isEmpty())
        }
        fun signIn(name: String) {
            val username = app.activity.getString(R.string.account_custom_user)
            app.waitUntil(10_000) {
                app.onAllNodesWithText(username).fetchSemanticsNodes().isNotEmpty() && !model.busy
            }
            app.onNodeWithTag("target-code").assertDoesNotExist()
            text(R.string.account_custom_url).performTextInput("https://local.example")
            text(R.string.account_custom_user).performTextInput(name)
            text(R.string.account_custom_password).performTextInput("fixture")
            text(R.string.account_login).performScrollTo().performClick()
            app.waitUntil(10_000) {
                app.onAllNodesWithTag("target-code").fetchSemanticsNodes().isNotEmpty() && !model.busy
            }
            check(model.owner?.name == name)
        }
        signIn("another")
        app.runOnIdle {
            check(model.local.isEmpty())
            model.logout()
        }
        signIn("alex")
        app.runOnIdle { check(model.local == listOf(saved)) }
    }

    // 登录默认显示服务器设备。使用 editLocal 和本机历史的用例显式切换到本机列表。
    private fun openLocalBook() {
        text(R.string.tab_devices).performClick()
        text(R.string.device_local_list).performScrollTo().performClick()
    }

    private fun addDevice(code: String = "123 456 789", name: String = "Studio") {
        openLocalBook()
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
            if (action == R.string.device_terminal) {
                icon(R.string.connect_show_password).assertIsDisplayed().performClick()
                icon(R.string.connect_hide_password).performClick()
                app.saveUiShot("terminal-login-en")
            }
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
        text(R.string.connect_password).performTextInput("test-only")
        text(R.string.session_cancel).performClick()
        text(R.string.tab_connect).performClick()
        verifyPassword(true)
        app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            vm.chooseBookDevice("987654321")
        }
        verifyPassword(true)
        icon(R.string.tab_settings).performClick()
        text(R.string.mobile_settings_network).performClick()
        text(R.string.connect_server).performTextReplacement("test.invalid")
        text(R.string.book_save).performScrollTo().performClick()
        app.waitUntil(10_000) { app.onAllNodesWithText(app.activity.getString(R.string.account_custom_user)).fetchSemanticsNodes().isNotEmpty() }
        app.onNodeWithTag("target-code").assertDoesNotExist()
        app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            check(vm.ui.value.password.isEmpty() && vm.ui.value.peerAccess == null)
            val model = ViewModelProvider(app.activity)[AccountModel::class.java]
            check(model.owner == null && model.remote == null && model.peers.isEmpty() && model.local.isEmpty())
        }
    }

    @Test fun appearanceAndAboutRemainReachableOnSmallScreens() {
        ready()
        app.saveUiShot("home-light-en")
        for (action in listOf(R.string.device_files, R.string.device_terminal)) {
            icon(action).assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        }
        icon(R.string.tab_settings).performClick()
        text(R.string.account_logout).assertIsDisplayed()
        text(R.string.mobile_dark).performClick()
        text(R.string.mobile_dark).assertIsSelected()
        text(R.string.cloud_reduce_motion).assertIsOff().performClick().assertIsOn()
        text(R.string.cloud_reduce_motion).performClick().assertIsOff()
        app.saveUiShot("settings-dark-en")
        text(R.string.mobile_settings_about).performClick()
        text(R.string.mobile_check).assertIsDisplayed()
        text(R.string.mobile_website).assertIsDisplayed()
        app.saveUiShot("about-dark-en")
        // Robolectric 可能让 ViewModel 拿着另一个 Application（见 LoginFixture），按它的数据目录找
        val files = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java].getApplication<android.app.Application>().filesDir
        val marker = java.io.File(files, "log-upload-off")
        text(R.string.privacy_diagnostics).performScrollTo().assertIsOn().performClick().assertIsOff()
        check(marker.exists())
        text(R.string.privacy_diagnostics).performClick().assertIsOn()
        check(!marker.exists())
        val compat = java.io.File(files, "decoder-compat")
        text(R.string.compat_decoder).performScrollTo().assertIsOff().performClick().assertIsOn()
        check(compat.exists())
        text(R.string.compat_decoder).performClick().assertIsOff()
        check(!compat.exists())
        text(R.string.privacy_policy).performScrollTo().performClick()
        text(R.string.privacy_diagnostics_text).performScrollTo().assertIsDisplayed()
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
        openLocalBook()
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
            val end = if (action == R.string.device_terminal) R.string.workspace_end else R.string.mt_close
            icon(end).assertIsDisplayed().performClick()
            if (action == R.string.device_terminal) {
                text(R.string.workspace_end_title).assertIsDisplayed()
                text(R.string.workspace_end).performClick()
            }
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
        app.onNodeWithText("peerdesk.cn").assertExists()
        text(R.string.mobile_website).performClick()
        val intent = shadowOf(app.activity).nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, intent.action)
        assertEquals("https://peerdesk.cn", intent.dataString)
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

    @Test @Config(qualifiers = "zh-rCN-w360dp-h800dp-port-xhdpi")
    fun phoneRecentSuggestionIsLocalEditableAndRequiresConfirmation() {
        ready()
        val server = "localhost"
        val mac = RecentDevice(server, "123456789", "工作室 MacBook Pro", PeerOs.MacOs)
        val desktop = RecentDevice(server, "768542319", "DESKTOP-8GCTKR2", PeerOs.Windows)
        val other = RecentDevice("", "267391468", "开发服务器", PeerOs.Linux)
        val book = ViewModelProvider(app.activity)[AccountModel::class.java]
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        app.runOnIdle {
            view.dispatchApplyWindowInsets(WindowInsets.Builder()
                .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 80, 0, 0))
                .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 0, 40)).build())
        }
        fun recents(vararg devices: RecentDevice) = app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            @Suppress("UNCHECKED_CAST")
            val input = PeerDeskViewModel::class.java.getDeclaredField("_ui").apply {
                isAccessible = true
            }.get(vm) as kotlinx.coroutines.flow.MutableStateFlow<UiState>
            input.value = vm.ui.value.copy(recent = devices.toList(), server = server)
            vm.setCode(mac.code)
        }
        recents(mac, desktop)
        app.mainClock.advanceTimeBy(320)
        app.onNodeWithText(desktop.name).assertIsDisplayed()
        val label = app.activity.getString(R.string.device_terminal) + " · " + desktop.name + " · " + formatCode(desktop.code)
        app.onNodeWithContentDescription(label).assertDoesNotExist()
        val more = icon(R.string.recent_more, desktop.name).assertHeightIsAtLeast(48.dp)
        val lastAction = more.getBoundsInRoot()
        val destination = SemanticsMatcher.expectValue(
            androidx.compose.ui.semantics.SemanticsProperties.Role, androidx.compose.ui.semantics.Role.Tab)
        val home = app.onNode(hasText(app.activity.getString(R.string.tab_connect)) and destination)
        org.junit.Assert.assertTrue("The second device must fit above navigation",
            lastAction.bottom <= home.getBoundsInRoot().top)
        app.saveUiShot("mobile-home-360")
        more.performClick()
        text(R.string.device_control).assertIsDisplayed()
        text(R.string.device_terminal).assertIsDisplayed()
        text(R.string.device_files).assertIsDisplayed()
        app.saveUiShot("mobile-recent-more")
        text(R.string.device_files).performClick()
        text(R.string.connect_password).assertIsDisplayed()
        app.runOnIdle { assertEquals(desktop.code, ViewModelProvider(app.activity)[PeerDeskViewModel::class.java].ui.value.code) }
        text(R.string.session_cancel).performClick()
        app.onNodeWithText(mac.name).performClick()
        text(R.string.connect_password).assertIsDisplayed()
        app.onNodeWithText(formatCode(mac.code)).assertIsDisplayed()
        text(R.string.session_cancel).performClick()
        icon(R.string.workspace_search).performClick()
        text(R.string.workspace_search).performTextInput("MacBook")
        app.onNodeWithText(desktop.name).assertDoesNotExist()
        app.saveUiShot("mobile-search")
        icon(R.string.workspace_close_device_search).performClick()
        requestPassword()
        app.saveUiShot("mobile-auth")
        dismissPassword()
        recents(mac, desktop, other)
        openLocalBook()
        app.onNodeWithTag("add-recent-" + other.code).assertDoesNotExist()
        app.saveUiShot("mobile-devices-recent")
        app.onNodeWithText(mac.name).performClick()
        text(R.string.connect_password).assertIsDisplayed()
        text(R.string.session_cancel).performClick()
        val add = app.onNodeWithTag("add-recent-" + mac.code)
        add.assertHeightIsAtLeast(48.dp).performClick()
        app.onNodeWithText(mac.name).assertIsDisplayed()
        app.saveUiShot("mobile-device-editor")
        text(R.string.mt_cancel).performClick()
        app.runOnIdle { assertEquals(emptyList<BookDevice>(), book.local) }
        add.performClick()
        text(R.string.book_name).performTextReplacement("设计用机")
        text(R.string.book_save).performClick()
        app.runOnIdle { assertEquals(listOf(BookDevice(mac.code, "设计用机", false)), book.local) }
        add.assertDoesNotExist()
        app.saveUiShot("mobile-device-saved")
        app.onNodeWithText("设计用机").performClick()
        text(R.string.connect_password).assertIsDisplayed()
        text(R.string.session_cancel).performClick()
        text(R.string.workspace_transfers).performClick()
        text(R.string.workspace_new_transfer).assertIsDisplayed()
        app.saveUiShot("mobile-transfers")
        icon(R.string.tab_settings).performClick()
        app.saveUiShot("mobile-setup-general")
        text(R.string.mobile_settings_device).performClick()
        app.saveUiShot("mobile-setup-phone")
        text(R.string.mobile_settings_network).performClick()
        app.saveUiShot("mobile-setup-network")
        text(R.string.mobile_settings_about).performClick()
        app.saveUiShot("mobile-setup-about")
    }

    @Test @Config(qualifiers = "zh-rCN-w412dp-h915dp-port-xhdpi")
    fun phoneEmptyStatesAndDarkAppearanceKeepTheCurrentTarget() {
        ready()
        val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
        val previous = vm.ui.value.appearance
        try {
            app.runOnIdle { vm.theme(Appearance.Light) }
            text(R.string.tab_devices).performClick()
            text(R.string.book_add).assertIsDisplayed().assertHeightIsAtLeast(48.dp)
            app.saveUiShot("mobile-empty-book")
            icon(R.string.tab_settings).performClick()
            text(R.string.mobile_dark).performClick()
            app.mainClock.advanceTimeBy(360)
            app.saveUiShot("mobile-dark-settings")
            text(R.string.workspace_transfers).performClick()
            text(R.string.workspace_new_transfer).performClick()
            icon(R.string.device_files).assertIsSelected()
            val code = app.onNodeWithTag("target-code")
            code.performTextReplacement("123456789")
            app.saveUiShot("mobile-dark-connect")
            icon(R.string.device_terminal).performClick()
            requestPassword()
            app.saveUiShot("mobile-dark-auth")
            dismissPassword()
            icon(R.string.device_terminal).assertIsSelected()
            app.runOnIdle { assertEquals("123456789", vm.ui.value.code) }
        } finally {
            app.runOnIdle { vm.theme(previous) }
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w360dp-h800dp-port-xhdpi")
    fun connectionModesAndCodeStayUsableAbovePortraitKeyboard() {
        ready()
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        val code = app.onNodeWithTag("target-code")
        code.performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.RequestFocus)
        code.performTextReplacement("987654321")
        app.runOnIdle {
            view.dispatchApplyWindowInsets(WindowInsets.Builder()
                .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 80, 0, 0))
                .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 0, 40))
                .setInsets(WindowInsets.Type.ime(), Insets.of(0, 0, 0, 724))
                .setVisible(WindowInsets.Type.ime(), true).build())
        }
        app.mainClock.advanceTimeBy(320)
        for (label in listOf(R.string.device_files, R.string.device_terminal, R.string.device_control)) {
            icon(label).performClick().assertIsSelected()
            val button = app.onNodeWithTag("request-password").assertIsDisplayed().getBoundsInRoot()
            org.junit.Assert.assertTrue(button.top >= 40.dp && button.bottom <= 438.dp)
            code.assertIsDisplayed().assertIsFocused()
        }
        app.saveUiShot("mobile-home-keyboard")
    }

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
        if (size == "PhonePortrait") {
            text(R.string.pocket_uploads).performClick()
            app.onNodeWithText("产品设计.pdf").assertIsDisplayed()
            app.onNodeWithText("项目进度.xlsx").assertDoesNotExist()
            text(R.string.pocket_downloads).performClick()
            app.onNodeWithText("产品设计.pdf").assertDoesNotExist()
            app.onNodeWithText("项目进度.xlsx").assertIsDisplayed()
            app.saveUiShot("mobile-just-downloads")
        }
        icon(R.string.tab_settings).performClick()
        app.saveUiShot("settings-$size")
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun narrowHomeAtDoubleTextSizeExposesAllConnectionModes() {
        ready()
        RuntimeEnvironment.setFontScale(2f)
        try {
            app.saveUiShot("home-320-large")
            for (tab in listOf(R.string.tab_connect, R.string.tab_devices, R.string.workspace_transfers)) {
                val labels = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
                val destination = SemanticsMatcher.expectValue(
                    androidx.compose.ui.semantics.SemanticsProperties.Role, androidx.compose.ui.semantics.Role.Tab)
                app.onNode(hasText(app.activity.getString(tab)) and hasAnyAncestor(destination),
                    useUnmergedTree = true).assertIsDisplayed()
                    .performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.GetTextLayoutResult) { it(labels) }
                assertEquals(1, labels.single().lineCount)
                org.junit.Assert.assertFalse(labels.single().isLineEllipsized(0))
            }
            for (action in listOf(R.string.device_control, R.string.device_files, R.string.device_terminal)) {
                icon(action).assertIsDisplayed().assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
                    .performClick().assertIsSelected()
            }
            app.onNodeWithTag("request-password").performScrollTo().assertTextContains(
                app.activity.getString(R.string.workspace_open_terminal))
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun landscapeDestinationsAreInTheLeftRail() {
        ready()
        val input = app.onNodeWithTag("target-code").getBoundsInRoot()
        val devices = text(R.string.tab_devices).getBoundsInRoot()
        val transfers = text(R.string.workspace_transfers).getBoundsInRoot()
        org.junit.Assert.assertTrue("Device navigation must precede content", devices.right <= input.left)
        org.junit.Assert.assertTrue("Tabs must stack", transfers.top >= devices.bottom)
        text(R.string.tab_devices).performClick()
        text(R.string.book_add).assertIsDisplayed()
        icon(R.string.tab_settings).performClick()
        text(R.string.mobile_settings_about).assertIsDisplayed()
    }

    @Test @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun terminalAuthenticationFitsAboveTheKeyboard() {
        ready()
        icon(R.string.device_terminal).performClick()
        app.onNodeWithTag("target-code").performTextInput("123 456 789")
        requestPassword()
        val field = text(R.string.connect_password).assertIsFocused()
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        fun keyboard(height: Int) {
            app.runOnIdle {
                view.dispatchApplyWindowInsets(WindowInsets.Builder()
                    .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 48, 0, 0))
                    .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 80, 0))
                    .setInsets(WindowInsets.Type.ime(), Insets.of(0, 0, 0, height * 2))
                    .setVisible(WindowInsets.Type.ime(), height > 0).build())
            }
            app.waitForIdle()
        }
        keyboard(146)
        field.assertIsDisplayed().assertIsFocused()
        field.performTextInput("fixture")
        icon(R.string.connect_show_password).assertIsDisplayed()
        text(R.string.device_terminal).assertIsDisplayed().assertIsEnabled()
        app.saveUiShot("password-landscape-ime")
        val caption = text(R.string.connect_password_note).assertIsDisplayed().getBoundsInRoot()
        org.junit.Assert.assertTrue("Leave space above the keyboard", caption.bottom <= 166.dp)
        text(R.string.remember_password).assertIsDisplayed()
        keyboard(182)
        text(R.string.connect_password_note).performScrollTo().assertIsDisplayed()
        field.performScrollTo().assertIsFocused()
        text(R.string.device_terminal).assertIsDisplayed()
        app.onNodeWithText("123 456 789").assertIsDisplayed()
        text(R.string.remember_password).assertIsDisplayed()
        val top = text(R.string.connect_password_note).getUnclippedBoundsInRoot().top
        org.junit.Assert.assertTrue("Header must remain within the status bar inset", top >= 24.dp)
        app.saveUiShot("password-landscape-tall-ime")
        keyboard(0)
        field.assertIsDisplayed().assertIsFocused()
        text(R.string.remember_password).assertIsDisplayed()
        text(R.string.device_terminal).assertIsEnabled()
        keyboard(146)
        field.assertIsDisplayed().assertIsFocused()
        icon(R.string.connect_show_password).performClick()
        icon(R.string.connect_hide_password).assertIsDisplayed()
        app.activityRule.scenario.moveToState(Lifecycle.State.STARTED)
        app.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        icon(R.string.connect_show_password).assertExists()
        dismissPassword()
    }

    @Test @Config(qualifiers = "w844dp-h390dp-land-xhdpi")
    fun splitScreenKeepsSelectedToolAndFocus() {
        ready()
        icon(R.string.device_terminal).performClick()
        val code = app.onNodeWithTag("target-code")
        code.performTextInput("123 456")
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        for (right in listOf(480, 0)) {
            app.runOnIdle {
                view.dispatchApplyWindowInsets(WindowInsets.Builder()
                    .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, right, 0)).build())
            }
            code.assertIsFocused()
            icon(R.string.device_terminal).assertIsSelected()
            app.onNodeWithTag("request-password").assertTextContains(app.activity.getString(R.string.workspace_open_terminal))
        }
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun compactDeviceRowStartsRemoteControlAndKeepsToolsInMore() {
        ready()
        addDevice(name = "Studio")
        val identity = app.onNodeWithText("Studio")
        identity.assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        app.saveUiShot("devices-320")
        identity.performClick()
        text(R.string.connect_password).assertIsDisplayed()
        app.onNodeWithText("123 456 789").assertIsDisplayed()
        text(R.string.session_cancel).performClick()
        for (label in listOf(R.string.device_files, R.string.device_terminal, R.string.device_control)) {
            app.onNodeWithContentDescription(app.activity.getString(label) + " · Studio · 123 456 789").assertDoesNotExist()
            text(label).assertDoesNotExist()
            icon(R.string.recent_more, "Studio").assertHeightIsAtLeast(48.dp).performClick()
            text(label).assertIsDisplayed().performClick()
            text(R.string.connect_password).assertIsDisplayed()
            text(R.string.connect_button).assertIsNotEnabled()
            text(R.string.session_cancel).performClick()
        }
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun largeEnglishDeviceEditorPreservesValidationAndNavigation() {
        ready()
        RuntimeEnvironment.setFontScale(2f)
        try {
            openLocalBook()
            app.saveUiShot("devices-empty-large-en")
            val heading = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
            text(R.string.workspace_my_devices)
                .performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.GetTextLayoutResult) { it(heading) }
            assertEquals(1, heading.single().lineCount)
            text(R.string.book_add).assertIsDisplayed().performClick()
            text(R.string.connect_code).performScrollTo().performTextInput("123-456-789")
            text(R.string.book_name).performScrollTo().performTextInput("Studio")
            text(R.string.book_save).performScrollTo().assertIsEnabled()
            app.saveUiShot("device-editor-large-en")
            text(R.string.book_save).performClick()
            app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("Studio"))
            app.onNodeWithText("Studio").assertIsDisplayed()
            app.saveUiShot("devices-one-large-en")
            app.onNode(hasScrollToIndexAction()).performScrollToIndex(0)
            text(R.string.book_add).performClick()
            text(R.string.connect_code).performScrollTo().performTextInput("123456789")
            text(R.string.book_duplicate).performScrollTo().assertIsDisplayed()
            text(R.string.book_save).assertIsNotEnabled()
            text(R.string.mt_cancel).performScrollTo().performClick()
            icon(R.string.tab_settings).performClick()
            text(R.string.account_logout).performScrollTo().assertIsDisplayed()
            app.saveUiShot("settings-large-en")
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w360dp-h640dp-port-xhdpi")
    fun transfersOffersFileSetupWithoutStartingAConnection() {
        ready()
        text(R.string.workspace_transfers).performClick()
        text(R.string.workspace_history).assertIsDisplayed()
        app.saveUiShot("transfers-empty")
        text(R.string.workspace_new_transfer).assertHeightIsAtLeast(48.dp).performClick()
        icon(R.string.device_files).assertIsSelected()
        text(R.string.connect_password).assertDoesNotExist()
        app.onNodeWithTag("request-password").assertTextContains(app.activity.getString(R.string.workspace_open_files))
        val sample = listOf(
            CompletedTransfer("会议记录.pdf", "123456789", false),
            CompletedTransfer("Design review – 04 – prototype frames and visual reference.zip", "987654321", true),
        )
        app.runOnIdle {
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            assertEquals(null, vm.ui.value.tool)
            for (transfer in sample.reversed()) {
                vm.setCode(transfer.code)
                vm.setPassword("fixture")
                vm.launchAction(DeviceAction.Files)
                val tool = checkNotNull(vm.ui.value.tool)
                vm.completed(tool, transfer.name, transfer.upload)
                vm.closeTool(tool)
            }
            vm.setCode("")
        }
        text(R.string.workspace_transfers).performClick()
        sample.forEach { transfer -> app.onNodeWithText(transfer.name).assertIsDisplayed() }
        app.onNodeWithText("123 456 789", substring = true).assertIsDisplayed()
        app.onNodeWithText("987 654 321", substring = true).assertIsDisplayed()
        app.saveUiShot("transfers-complete")
    }

    @Test fun sharingUsesTheSystemChooserAndRejectsMissingDocuments() {
        ready()
        val provider = org.robolectric.Robolectric.setupContentProvider(
            TransferTestProvider::class.java, "peerdesk.fixture")
        val uri = android.net.Uri.parse("content://peerdesk.fixture/document/87123")
        provider.file(uri).writeText("fixture")
        app.runOnIdle {
            val model = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            model.setCode("123456789")
            model.setPassword("fixture")
            model.launchAction(DeviceAction.Files)
            val tool = checkNotNull(model.ui.value.tool)
            model.completed(tool, "项目报告 (1).txt", false, uri)
            model.closeTool(tool)
        }
        text(R.string.workspace_transfers).performClick()
        val name = "项目报告 (1).txt"
        val menu = icon(R.string.transfer_actions, name)
        val host = shadowOf(app.activity)
        app.onNodeWithText(name).performClick()
        app.waitUntil(5000) { host.peekNextStartedActivity() != null }
        val view = host.nextStartedActivity
        assertEquals(Intent.ACTION_VIEW, view.action)
        assertEquals(uri, view.data)
        assertEquals("text/plain", view.type)
        menu.performClick()
        text(R.string.transfer_open_with).performClick()
        app.waitUntil(5000) { host.peekNextStartedActivity() != null }
        val openWith = host.nextStartedActivity
        assertEquals(Intent.ACTION_CHOOSER, openWith.action)
        val target = checkNotNull(openWith.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java))
        assertEquals(Intent.ACTION_VIEW, target.action)
        assertEquals(uri, target.data)
        menu.performClick()
        text(R.string.transfer_share).performClick()
        app.waitUntil(5000) { host.peekNextStartedActivity() != null }
        val chooser = host.nextStartedActivity
        assertEquals(Intent.ACTION_CHOOSER, chooser.action)
        val intent = checkNotNull(chooser.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java))
        assertEquals("text/plain", intent.type)
        val shared = checkNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM, android.net.Uri::class.java))
        assertEquals(name, shared.lastPathSegment)
        assertEquals(name, intent.getStringExtra(Intent.EXTRA_TITLE))
        assertEquals(shared, intent.clipData!!.getItemAt(0).uri)
        val resolver = app.activity.contentResolver
        checkNotNull(resolver.query(shared, null, null, null, null)).use {
            check(it.moveToFirst())
            assertEquals(name, it.getString(it.getColumnIndexOrThrow(android.provider.OpenableColumns.DISPLAY_NAME)))
        }
        assertEquals("fixture", resolver.openInputStream(shared)?.bufferedReader()?.use { it.readText() })
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, intent.flags)
        menu.performClick()
        text(R.string.transfer_folder).performClick()
        app.waitUntil(5000) { host.peekNextStartedActivity() != null }
        val browser = host.nextStartedActivity
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, browser.action)
        assertEquals(uri, browser.getParcelableExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, android.net.Uri::class.java))
        provider.file(uri).delete()
        menu.performClick()
        text(R.string.transfer_share).performClick()
        app.waitUntil(5000) {
            app.onAllNodesWithText(app.activity.getString(R.string.transfer_unavailable)).fetchSemanticsNodes().isNotEmpty()
        }
        text(R.string.mt_close).performClick()
        assertEquals(null, host.nextStartedActivity)
        menu.assertIsEnabled()
    }

    @Test @Config(qualifiers = "zh-rCN-w360dp-h800dp-port-xhdpi")
    fun transferActionsKeepFilesAndRemoveOnlyTheChosenRecord() {
        ready()
        val uri = android.provider.DocumentsContract.buildDocumentUri("com.android.externalstorage.documents",
            "primary:Download/会议记录.pdf")
        val name = "会议记录.pdf"
        val vm = app.runOnIdle {
            val model = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            model.setCode("123456789")
            model.setPassword("fixture")
            model.launchAction(DeviceAction.Files)
            val tool = checkNotNull(model.ui.value.tool)
            model.completed(tool, name, true, uri)
            model.completed(tool, name, false, uri)
            model.completed(tool, name, false, uri)
            model.closeTool(tool)
            model
        }
        val records = vm.ui.value.transfers
        text(R.string.workspace_transfers).performClick()
        text(R.string.pocket_downloads).performClick()
        fun menu() = app.onAllNodesWithContentDescription(app.activity.getString(R.string.transfer_actions, name))[0]
        menu().assertHeightIsAtLeast(48.dp).performClick()
        text(R.string.transfer_folder).assertIsEnabled()
        text(R.string.transfer_share).assertIsEnabled()
        app.saveUiShot("transfer-actions")
        text(R.string.transfer_remove).performClick()
        text(R.string.transfer_remove_note).assertIsDisplayed()
        app.saveUiShot("transfer-remove")
        text(R.string.mt_cancel).performClick()
        assertEquals(records, vm.ui.value.transfers)
        menu().performClick()
        text(R.string.transfer_remove).performClick()
        text(R.string.transfer_remove).performClick()
        app.onNodeWithText(name).assertIsDisplayed()
        assertEquals(records.drop(1), vm.ui.value.transfers)
        assertEquals(uri, vm.ui.value.transfers.first().document)
        val share = fileIntent(uri, "application/pdf", true)
        assertEquals(Intent.ACTION_SEND, share.action)
        assertEquals("application/pdf", share.type)
        assertEquals(uri, share.getParcelableExtra(Intent.EXTRA_STREAM, android.net.Uri::class.java))
        assertEquals(uri, share.clipData!!.getItemAt(0).uri)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, share.flags)
        val folder = locateTransfer(uri)
        assertEquals(Intent.ACTION_OPEN_DOCUMENT, folder.action)
        assertEquals(uri, folder.getParcelableExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, android.net.Uri::class.java))
    }

    @Test @Config(qualifiers = "w320dp-h480dp-port-xhdpi")
    fun compactDeviceEditorMovesFocusAndKeepsSaveAboveTheKeyboard() {
        ready()
        openLocalBook()
        text(R.string.book_add).performClick()
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        fun keyboard(height: Int) {
            app.runOnIdle {
                view.dispatchApplyWindowInsets(WindowInsets.Builder()
                    .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 48, 0, 0))
                    .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 0, 40))
                    .setInsets(WindowInsets.Type.ime(), Insets.of(0, 0, 0, height * 2))
                    .setVisible(WindowInsets.Type.ime(), height > 0).build())
            }
            app.mainClock.advanceTimeBy(300)
            app.waitForIdle()
        }
        val code = text(R.string.connect_code)
        val name = text(R.string.book_name)
        code.performScrollTo().performTextInput("123456789")
        keyboard(292)
        text(R.string.tab_devices).assertDoesNotExist()
        code.assertIsFocused().assertIsDisplayed()
        code.performImeAction()
        name.assertIsFocused().assertIsDisplayed().performTextInput("Studio")
        app.saveUiShot("device-editor-ime")
        val save = text(R.string.book_save).performScrollTo().assertIsDisplayed().assertIsEnabled()
        val bounds = save.getBoundsInRoot()
        org.junit.Assert.assertTrue("Save must fit between the system bars and keyboard",
            bounds.top >= 24.dp && bounds.bottom <= 188.dp && bounds.bottom - bounds.top >= 48.dp)
        app.saveUiShot("device-editor-save-ime")
        keyboard(0)
        text(R.string.tab_devices).assertIsDisplayed()
        name.assertTextContains("Studio")
        save.performScrollTo().performClick()
        app.onNodeWithText("Studio").assertExists()
    }

    @Test @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun leavingAToolRestoresTheOriginalOrientationRequest() {
        ready()
        val original = app.activity.requestedOrientation
        app.runOnIdle {
            val peer = MobileToolsUiTest.Peer()
            val factory = viewModelFactory { initializer { MobileToolModel(app.activity.application, peer) } }
            ViewModelProvider(app.activity, factory)[MobileToolModel::class.java]
            val vm = ViewModelProvider(app.activity)[PeerDeskViewModel::class.java]
            vm.setCode("123456789")
            vm.setPassword("fixture")
            vm.launchAction(DeviceAction.Files)
        }
        app.onNodeWithText("Documents").assertIsDisplayed()
        icon(R.string.workspace_rotate).assertIsEnabled().performClick()
        app.runOnIdle {
            assertEquals(android.content.pm.ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT,
                app.activity.requestedOrientation)
        }
        icon(R.string.mt_close).performClick()
        app.waitForIdle()
        app.runOnIdle { assertEquals(original, app.activity.requestedOrientation) }
    }

    @Test @Config(qualifiers = "zh-rCN-w360dp-h760dp-port-xhdpi")
    fun organizeDevicesAndMoveFromMore() {
        ready()
        addDevice(name = "工作站")
        val book = app.runOnIdle {
            ViewModelProvider(app.activity)[AccountModel::class.java].also {
                it.editLocal(BookDevice("987654321", "测试机", true), false)
            }
        }
        icon(R.string.recent_more, "工作站").performClick()
        text(R.string.book_edit).assertIsDisplayed()
        text(R.string.book_delete).assertIsDisplayed()
        app.saveUiShot("devices-org-more")
        text(R.string.org_move).performClick()
        text(R.string.org_create).performClick()
        app.onNodeWithTag("group-name").performTextInput("工作室")
        text(R.string.book_save).performClick()
        app.runOnIdle { assertEquals("工作室", book.localLayout.fullName(book.localLayout.members["123456789"])) }
        text(R.string.org_groups).performClick()
        app.saveUiShot("devices-org-groups")
        app.onNodeWithText("工作室").performClick()
        text(R.string.org_apply).performClick()
        app.onNodeWithText("测试机").assertDoesNotExist()
        app.onNodeWithText("工作站").assertIsDisplayed()
        app.saveUiShot("devices-org-selected")
        icon(R.string.org_sort).performClick()
        text(R.string.org_code).performClick()
        text(R.string.org_descending).performScrollTo().performClick()
        app.saveUiShot("devices-org-sort")
        text(R.string.org_apply).performClick()
        app.runOnIdle {
            assertEquals(BookOrder.Code, book.localLayout.order)
            assertEquals(true, book.localLayout.descending)
        }
        app.onNodeWithText("工作站").performClick()
        text(R.string.connect_password).assertIsDisplayed()
        text(R.string.session_cancel).performClick()
        app.onNodeWithText("测试机").assertDoesNotExist()
        app.onNodeWithText("工作室").performClick()
        icon(R.string.org_manage, "工作室").performClick()
        text(R.string.org_rename).performClick()
        app.onNodeWithTag("group-name").performTextReplacement("设计部")
        text(R.string.book_save).performClick()
        app.onNodeWithText("设计部").performClick()
        icon(R.string.org_manage, "设计部").performClick()
        text(R.string.org_remove).performClick()
        app.onNode(hasText(app.activity.getString(R.string.org_remove)) and hasClickAction()).performClick()
        app.onNodeWithText("测试机").assertIsDisplayed()
        app.onNodeWithText("工作站").assertIsDisplayed()
        app.runOnIdle {
            assertEquals(emptyList<DeviceGroup>(), book.localLayout.groups)
            assertEquals(emptyMap<String, String>(), book.localLayout.members)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w740dp-h320dp-land-xhdpi")
    fun groupFiltersStayReachableInShortWindows() {
        ready()
        val title = "项目资料归档与管理工作站分组"
        app.runOnIdle {
            val model = ViewModelProvider(app.activity)[AccountModel::class.java]
            model.editLocal(BookDevice("123456789", "测试设备", false), false)
            model.organize(false, DeviceOrganization().create(title, id = "studio").move("123456789", "studio"))
        }
        openLocalBook()
        text(R.string.org_groups).performScrollTo().performClick()
        app.onNodeWithText(title).performScrollTo().performClick()
        text(R.string.org_apply).assertIsDisplayed().performClick()
        app.saveUiShot("devices-org-wide")
        icon(R.string.org_sort).performScrollTo().performClick()
        text(R.string.org_windows).performScrollTo().performClick()
        text(R.string.org_apply).assertIsDisplayed().performClick()
        app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(app.activity.getString(R.string.org_no_match)))
        text(R.string.org_no_match).assertExists()
        app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(app.activity.getString(R.string.pocket_clear_filter)))
        text(R.string.pocket_clear_filter).performClick()
        app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("测试设备"))
        app.onNodeWithText("测试设备").assertIsDisplayed()
    }
}
