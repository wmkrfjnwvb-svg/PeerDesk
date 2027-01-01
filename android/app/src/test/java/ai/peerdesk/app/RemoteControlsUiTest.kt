package ai.peerdesk.app

import android.animation.ValueAnimator
import android.graphics.Insets
import android.view.WindowInsets
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.Alignment
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.ViewRootForTest
import android.view.KeyEvent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Drive the real permission and session composables. No projection token or network peer is created. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w375dp-h812dp-port-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class RemoteControlsUiTest {
    @get:Rule val app = createComposeRule()

    @Test fun hardwareKeyboardPreservesSystemKeysAndUnhandledInput() {
        val local = mutableListOf<Int>()
        val forwarded = mutableListOf<Triple<Int, Boolean, Long>>()
        val activity = object : android.app.Activity() {
            override fun dispatchKeyEvent(event: KeyEvent): Boolean {
                local += event.keyCode
                return true
            }
        }
        val callback = RemoteKeyCallback(activity) { key, down, start ->
            forwarded += Triple(key, down, start)
            key == KeyEvent.KEYCODE_A
        }
        fun key(code: Int, action: Int = KeyEvent.ACTION_DOWN) {
            assertTrue(callback.dispatchKeyEvent(KeyEvent(123L, 150L, action, code, 0)))
        }
        key(KeyEvent.KEYCODE_A)
        key(KeyEvent.KEYCODE_A, KeyEvent.ACTION_UP)
        key(KeyEvent.KEYCODE_BACK)
        key(KeyEvent.KEYCODE_VOLUME_UP)
        key(KeyEvent.KEYCODE_UNKNOWN)
        assertEquals(listOf(KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_UNKNOWN), local)
        assertEquals(listOf(Triple(KeyEvent.KEYCODE_A, true, 123L), Triple(KeyEvent.KEYCODE_A, false, 123L),
            Triple(KeyEvent.KEYCODE_UNKNOWN, true, 123L)), forwarded)
    }

    private fun label(id: Int) = RuntimeEnvironment.getApplication().getString(id)
    private fun text(id: Int) = app.onNodeWithText(label(id))
    private fun icon(id: Int) = app.onNodeWithContentDescription(label(id))
    private fun session() = UiState(hostViewOnly = false, route = Route.Direct)
        .acceptPeer(CoreEvent.Peer(PeerOs.MacOs, "Studio MacBook Pro"))
    private val quality = CoreEvent.Quality(
        rttMs = 42, lossPermille = 0, queueMs = 2, fps = 30, recvKbps = 3500, decodeMs = 1,
        width = 1280, height = 720, routerMs = 1, decoder = "test", fec = "",
    )

    // Synthetic wallpaper only in the fixture. It makes transparent overlays and collapsed
    // controls testable without acquiring a real remote frame.
    @Composable
    private fun SampleDesktop(controls: @Composable () -> Unit) {
        Box(Modifier.fillMaxSize().drawBehind {
            val w = size.width
            val h = size.height
            drawRect(Brush.verticalGradient(listOf(Color(0xFF669ABA), Color(0xFFD7E9E6))))
            fun ridge(start: Float, bend: Float, end: Float, tint: Color) {
                drawPath(Path().apply {
                    moveTo(0f, start * h)
                    cubicTo(.33f * w, (start - .12f) * h, .56f * w, bend * h, w, end * h)
                    lineTo(w, h)
                    lineTo(0f, h)
                    close()
                }, tint)
            }
            ridge(.51f, .82f, .44f, Color(0xFF6593A5))
            ridge(.72f, .72f, .57f, Color(0xFF40768F))
            ridge(.81f, .95f, .66f, Color(0xFF245672))
            ridge(.98f, .72f, .93f, Color(0xFF163C5D))
        }) { controls() }
    }

    @Test fun disconnectCanBeCancelledAndOnlyConfirmsOnce() {
        var visible by mutableStateOf(true)
        var confirmed = 0
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                if (visible) SessionDisconnectDialog("Studio\nMac", { visible = false }, { confirmed++ })
            }
        }
        text(R.string.toolbar_confirm).assertIsDisplayed()
        app.onNodeWithText(RuntimeEnvironment.getApplication().getString(
            R.string.toolbar_disconnect_peer, "Studio Mac"
        )).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        text(R.string.toolbar_confirm).assertDoesNotExist()
        app.runOnIdle {
            assertEquals(0, confirmed)
            visible = true
        }
        text(R.string.toolbar_disconnect).performClick()
        text(R.string.toolbar_disconnecting).assertIsNotEnabled()
        text(R.string.mt_cancel).assertIsNotEnabled()
        app.runOnIdle { assertEquals(1, confirmed) }
    }

    @Test fun handleChoosesNearestPhysicalEdgeOnEveryAspectRatio() {
        val cases = listOf(Offset(.3f, 0f) to Dock.Top, Offset(.9f, .4f) to Dock.Right,
            Offset(.65f, 1f) to Dock.Bottom, Offset(.1f, .7f) to Dock.Left)
        for ((point, edge) in cases) {
            assertEquals(edge, nearestDock(point, 375, 812))
            assertEquals(edge, nearestDock(point, 812, 375))
            assertEquals(edge, nearestDock(edge.snap(point), 320, 320))
        }
        assertEquals(0, signalBars(null))
        assertEquals(4, signalBars(quality))
        assertEquals(2, signalBars(quality.copy(rttMs = 180)))
        assertEquals(1, signalBars(quality.copy(lossPermille = 80)))
    }

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-xhdpi")
    fun collapsedGripDragsWithoutOpeningAndSwitchWaitsForConfirmation() {
        var current by mutableStateOf(session().copy(quality = quality))
        var requested: Route? = null
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                SampleDesktop {
                    SessionToolbar(current, false, onBottom = {}, onKeyboard = {}, onViewOnly = { false },
                        onToggle = { current = current.copy(toolbarVisible = !current.toolbarVisible) },
                        onDisconnect = {}, onTool = {}, onMouse = {}, onRoute = { path ->
                            requested = path
                            current = current.copy(switchingRoute = path)
                        })
                }
            }
        }
        app.saveUiShot("assistant-real-actions")
        icon(R.string.toolbar_hide).performClick()
        val grip = icon(R.string.toolbar_show)
        grip.performTouchInput { swipe(center, center + Offset(455f, 706f)) }
        grip.assertIsDisplayed()
        assertTrue(grip.getBoundsInRoot().left > 310.dp)
        app.saveUiShot("assistant-grip-right")
        grip.performClick()
        icon(R.string.toolbar_info).performClick()
        text(R.string.route_relay).performClick()
        assertEquals(Route.Relay, requested)
        text(R.string.route_direct).assertIsSelected()
        text(R.string.route_relay).assertIsNotSelected().assertIsNotEnabled()
        app.runOnIdle { current = current.copy(switchingRoute = null, switchFailure = Reason.NoRoute) }
        text(R.string.route_direct).assertIsSelected()
        app.saveUiShot("assistant-switch-failed")
        text(R.string.route_relay).performClick()
        app.runOnIdle { current = current.routeReady(Route.Relay).acceptPeer(current.peer!!) }
        text(R.string.route_relay).assertIsSelected()
        app.saveUiShot("assistant-switched")
    }

    @Test fun sharingRequiresConsentAndNeverRetainsControlAfterCancel() {
        app.setContent { MaterialTheme(colorScheme = PeerDeskLightColors) { HostCard("test.invalid") } }
        text(R.string.share_confirm).assertDoesNotExist()
        text(R.string.share_start).performClick()
        text(R.string.share_allow).assertIsOff().assertHeightIsAtLeast(48.dp).performClick()
        text(R.string.share_access_settings).assertIsDisplayed()
        text(R.string.share_access_notice).performScrollTo().assertIsDisplayed()
        app.saveUiShot("share-control-consent")
        text(R.string.share_cancel).performClick()
        text(R.string.share_confirm).assertDoesNotExist()
        text(R.string.share_start).performClick()
        text(R.string.share_allow).assertIsOff()
        text(R.string.share_access_notice).assertDoesNotExist()
        app.saveUiShot("share-view-consent")
        text(R.string.share_cancel).performClick()
        app.runOnIdle { assertEquals(HostPhase.Idle, ShareService.status.value.phase) }
    }

    @Test
    @Config(qualifiers = "zh-rCN-w360dp-h280dp-land-xhdpi")
    fun activeShareCanAlwaysBeStoppedAndAnErrorOffersSettings() {
        var status by mutableStateOf(HostStatus(HostPhase.Waiting))
        var show = false
        var settings = false
        var denied by mutableStateOf(false)
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                HostPanel(
                    status, start = {}, showCode = { show = true },
                    stop = { status = HostStatus(notice = R.string.share_ended) },
                    failure = if (denied) R.string.share_notify_needed else null,
                    onNotifications = { settings = true },
                )
            }
        }
        text(R.string.share_credentials).performClick()
        app.runOnIdle {
            assertTrue(show)
            status = HostStatus(HostPhase.Connected, controls = true)
        }
        text(R.string.share_credentials).assertDoesNotExist()
        text(R.string.share_controlled).assertIsDisplayed()
        app.saveUiShot("share-connected-zh")
        text(R.string.share_stop).assertHeightIsAtLeast(48.dp).performClick()
        text(R.string.share_ended).assertIsDisplayed()
        text(R.string.share_start).assertIsDisplayed()
        app.runOnIdle { denied = true }
        text(R.string.share_ended).assertDoesNotExist()
        text(R.string.share_notify_settings).performClick()
        app.runOnIdle { assertTrue(settings) }
    }

    @Test
    @Config(qualifiers = "zh-rCN-w360dp-h160dp-land-xhdpi")
    fun hostRestrictionRemovesInputAndSurvivesToolbarRoundTrip() {
        var state by mutableStateOf(session().copy(quality = quality).hostRestriction(true, 2L))
        var ended = false
        app.setContent {
            SampleDesktop {
                SessionToolbar(
                    state, false, onBottom = {}, onKeyboard = { error("Input not granted") },
                    onToggle = { state = state.copy(toolbarVisible = !state.toolbarVisible) },
                    onViewOnly = { error("Host locked") }, onDisconnect = { ended = true },
                )
            }
        }
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        icon(R.string.view_only_resume).assertDoesNotExist()
        icon(R.string.toolbar_hide).performClick()
        icon(R.string.toolbar_show).assertIsDisplayed()
        icon(R.string.toolbar_show).performClick()
        text(R.string.view_only_host).assertIsDisplayed()
        app.onNodeWithText(label(R.string.route_direct), substring = true).assertIsDisplayed()
        app.saveUiShot("session-watch-zh")
        icon(R.string.toolbar_disconnect).performScrollTo().performClick()
        app.runOnIdle { assertTrue(ended) }
    }

    @Test
    @Config(qualifiers = "w248dp-h320dp-port-xhdpi")
    fun narrowToolbarKeepsActionsAndShowsRetryWhileCollapsed() {
        var state by mutableStateOf(session().copy(quality = quality))
        var ime by mutableStateOf(false)
        var disconnected = false
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 1.5f)) {
                    SampleDesktop {
                        SessionToolbar(
                            state, ime && state.input != null, onBottom = {}, onKeyboard = { ime = !ime },
                            onToggle = { state = state.copy(toolbarVisible = !state.toolbarVisible) },
                            onViewOnly = {
                                state = checkNotNull(state.requestViewOnly(it, 1L) { true })
                                true
                            },
                            onDisconnect = { disconnected = true },
                        )
                    }
                }
            }
        }
        icon(R.string.toolbar_hide).assertIsDisplayed()
        icon(R.string.toolbar_disconnect).performScrollTo().assertWidthIsAtLeast(48.dp)
        app.saveUiShot("session-narrow")
        val hide = icon(R.string.toolbar_hide).getBoundsInRoot()
        assertTrue("Hide must have a 48 dp target, got $hide", hide.right - hide.left >= 48.dp)
        icon(R.string.toolbar_keyboard).performScrollTo().assertIsOff().performClick().assertIsOn()
        icon(R.string.view_only).performScrollTo().performClick()
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        text(R.string.view_only_active).assertIsDisplayed()
        app.saveUiShot("session-local-watch")
        icon(R.string.view_only_resume).performScrollTo().performClick()
        icon(R.string.toolbar_hide).performClick()
        icon(R.string.toolbar_show).assertIsDisplayed()
        app.saveUiShot("session-collapsed")
        app.runOnIdle { state = state.retrying(CoreEvent.Reconnecting(2, "")) }
        val retry = RuntimeEnvironment.getApplication().getString(R.string.session_reconnecting, 2)
        app.onNodeWithText(retry).assertIsDisplayed()
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        app.saveUiShot("session-retry")
        text(R.string.toolbar_disconnect).assertIsDisplayed().performClick()
        app.runOnIdle { assertTrue(disconnected) }
    }

    @Test
    fun toolbarReservesTheMeasuredShortcutHeightForLargeText() {
        val state = session()
        val shortcutHeight = 92.dp
        app.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                Box(Modifier.width(320.dp).height(182.dp)) {
                    SessionToolbar(
                        state, true, onBottom = {}, onKeyboard = {}, onToggle = {},
                        onViewOnly = { false }, onDisconnect = {}, shortcutHeight = shortcutHeight,
                    )
                }
            }
        }
        val keyboard = icon(R.string.toolbar_keyboard).assertIsDisplayed().assertHeightIsAtLeast(48.dp)
        assertTrue(keyboard.getUnclippedBoundsInRoot().bottom <= 182.dp - shortcutHeight)
    }

    @Test
    @Config(qualifiers = "w375dp-h56dp-land-xhdpi")
    fun shortcutKeySendsChordAndReleasesModifier() {
        var state by mutableStateOf(session())
        val keys = checkNotNull(state.input).shortcuts
        var emitted = emptyList<KeyAction>()
        var hidden = false
        fun sync() { state = state.copy(locked = ModKey.entries.filter(keys::isLocked).toSet()) }
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                SessionShortcutBar(
                    state, Modifier,
                    onKey = { emitted = keys.press(it); sync() },
                    onModifier = { keys.toggle(it); sync() },
                    onShortcut = { emitted = ShortcutBarState.shortcut(state.peerOs, it) },
                    onHide = { hidden = true },
                )
            }
        }
        text(R.string.key_ctrl).assertIsNotSelected().performClick().assertIsSelected()
        app.saveUiShot("session-shortcuts")
        text(R.string.key_tab).assertWidthIsAtLeast(48.dp).performClick()
        text(R.string.key_ctrl).assertIsNotSelected()
        app.runOnIdle {
            assertEquals(
                listOf(
                    KeyAction(KeyEvent.KEYCODE_CTRL_LEFT, true), KeyAction(KeyEvent.KEYCODE_TAB, true),
                    KeyAction(KeyEvent.KEYCODE_TAB, false), KeyAction(KeyEvent.KEYCODE_CTRL_LEFT, false),
                ),
                emitted,
            )
        }
        icon(R.string.session_key_left).performScrollTo().assertWidthIsAtLeast(48.dp)
            .assertHeightIsAtLeast(48.dp).performClick()
        app.runOnIdle {
            assertEquals(
                listOf(KeyAction(KeyEvent.KEYCODE_DPAD_LEFT, true), KeyAction(KeyEvent.KEYCODE_DPAD_LEFT, false)),
                emitted,
            )
        }
        app.onNodeWithText("⌘+V").performScrollTo().performClick()
        app.runOnIdle { assertEquals(ShortcutBarState.shortcut(PeerOs.MacOs, KeyEvent.KEYCODE_V), emitted) }
        icon(R.string.session_hide_keyboard).assertIsDisplayed().performClick()
        app.runOnIdle { assertTrue(hidden) }
        app.runOnIdle { state = state.hostRestriction(true, 2L) }
        text(R.string.key_tab).assertDoesNotExist()
    }

    @Test
    @Config(qualifiers = "w375dp-h176dp-land-xhdpi")
    fun connectionCanBeCancelledInShortLandscapeWindow() {
        var cancelled = false
        app.setContent {
            Box(Modifier.width(375.dp).height(176.dp)) {
                ConnectionProgress(UiState(code = "123456789")) { cancelled = true }
            }
        }
        app.saveUiShot("session-connecting-short")
        text(R.string.session_cancel).assertIsDisplayed().performClick()
        app.runOnIdle { assertTrue(cancelled) }
    }

    @Test
    fun selectedColorInterpolatesAndPowerSavingAppliesImmediately() {
        val power = checkNotNull(RuntimeEnvironment.getApplication().getSystemService(android.os.PowerManager::class.java))
        val manager = shadowOf(power)
        val before = power.isPowerSaveMode
        // Robolectric can start with system animators disabled. Set the scale in this
        // isolated Android 34 sandbox only, then restore it even if a check fails.
        val durationScale = ValueAnimator.getDurationScale()
        fun scale(value: Float) {
            ValueAnimator::class.java.getDeclaredMethod("setDurationScale", Float::class.javaPrimitiveType)
                .invoke(null, value)
        }
        var active by mutableStateOf(false)
        val samples = mutableListOf<Color>()
        val off = PeerDeskLightColors.surfaceVariant
        val on = PeerDeskLightColors.primary
        try {
            manager.setIsPowerSaveMode(false)
            scale(1f)
            assertTrue(ValueAnimator.areAnimatorsEnabled())
            app.setContent {
                val color = feedbackColor(if (active) on else off)
                SideEffect { samples += color }
                Box(Modifier.width(64.dp).height(48.dp).background(color))
            }
            // Observe committed recompositions. Sampling an external variable between
            // clock ticks can race Android's delivery of snapshot notifications.
            fun toggle(value: Boolean): List<Color> {
                app.runOnIdle {
                    samples.clear()
                    active = value
                }
                return app.runOnIdle { samples.toList() }
            }
            val frames = toggle(true)
            println("Animated state samples: $frames")
            assertTrue("No intermediate state in $frames", frames.any { it != off && it != on })
            assertEquals(on, frames.last())
            manager.setIsPowerSaveMode(true)
            val saving = toggle(false)
            assertEquals(listOf(off), saving.distinct())
            manager.setIsPowerSaveMode(false)
            scale(0f)
            val reduced = toggle(true)
            assertEquals(listOf(on), reduced.distinct())
        } finally {
            scale(durationScale)
            manager.setIsPowerSaveMode(before)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-hdpi")
    fun floatingToolsPhonePortrait() = floatingTools("PhonePortrait")

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun floatingToolsPhoneLandscape() = floatingTools("PhoneLandscape")

    @Test @Config(qualifiers = "zh-rCN-w820dp-h1180dp-port-hdpi")
    fun floatingToolsPadPortrait() = floatingTools("PadPortrait")

    @Test @Config(qualifiers = "zh-rCN-w1180dp-h820dp-land-hdpi")
    fun floatingToolsPadLandscape() = floatingTools("PadLandscape")

    private fun floatingTools(size: String) {
        var state by mutableStateOf(session().copy(quality = quality))
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                SampleDesktop {
                    SessionToolbar(
                        state, false, onBottom = { assertEquals(0f, it) }, onKeyboard = {},
                        onToggle = { state = state.copy(toolbarVisible = !state.toolbarVisible) },
                        onViewOnly = { false }, onDisconnect = {}, onTool = {}, onMouse = {}, onRoute = {},
                    )
                }
            }
        }
        icon(R.string.toolbar_keyboard).assertIsDisplayed()
        val start = icon(R.string.cloud_touch).assertIsDisplayed().getBoundsInRoot()
        app.saveUiShot("assistant-$size")
        if (size == "PhonePortrait") {
            icon(R.string.cloud_swipe).performClick()
            icon(R.string.device_terminal).assertIsDisplayed()
        }
        val handle = icon(R.string.cloud_move)
        assertTrue("Toolbar should open at the top", handle.getBoundsInRoot().top < 28.dp)
        icon(R.string.workspace_rotate).performScrollTo().assertIsDisplayed()
        icon(R.string.workspace_more).performScrollTo().performClick()
        icon(R.string.toolbar_info).assertDoesNotExist()
        app.saveUiShot("assistant-more-$size")
        icon(R.string.workspace_back).performClick()
        assertEquals(start, icon(R.string.cloud_touch).assertIsDisplayed().getBoundsInRoot())
        icon(R.string.toolbar_info).assertIsDisplayed().performClick()
        text(R.string.route_direct).assertIsSelected()
        text(R.string.route_relay).assertIsNotSelected()
        val detailBack = icon(R.string.workspace_back).getBoundsInRoot()
        val grip = handle.getBoundsInRoot()
        assertEquals("Details should share the leading edge of the toolbar", grip.left, detailBack.left)
        assertTrue("The routes cannot cover the toolbar", detailBack.top >= grip.bottom)
        app.saveUiShot("assistant-detail-$size")
        text(R.string.cloud_stats).performClick()
        text(R.string.cloud_paths).assertIsDisplayed().performClick()
        text(R.string.route_relay).assertIsDisplayed()
        icon(R.string.workspace_back).performClick()
        icon(R.string.toolbar_hide).performClick()
        app.waitForIdle()
        shadowOf(android.os.Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(2200))
        app.mainClock.advanceTimeBy(2200)
        icon(R.string.toolbar_show).assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        app.saveUiShot("assistant-edge-$size")
        icon(R.string.toolbar_show).performClick()
        icon(R.string.toolbar_keyboard).performScrollTo().assertIsDisplayed()
    }

    @Test @Config(qualifiers = "zh-rCN-w320dp-h640dp-port-xhdpi")
    fun phoneAssistantKeepsBothToolsDirectlyReachable() {
        val actions = mutableListOf<DeviceAction>()
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                SampleDesktop {
                    SessionToolbar(
                        session().copy(quality = quality), false, onBottom = {}, onKeyboard = {},
                        onToggle = {}, onViewOnly = { false }, onDisconnect = {}, onTool = { actions += it }, onMouse = {},
                    )
                }
            }
        }
        app.saveUiShot("assistant-320")
        for (label in listOf(R.string.device_files, R.string.device_terminal)) {
            icon(label).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp).performClick()
        }
        assertEquals(listOf(DeviceAction.Files, DeviceAction.Terminal), actions)
        icon(R.string.workspace_rotate).performScrollTo().assertIsDisplayed()
        icon(R.string.workspace_more).performScrollTo().performClick()
        icon(R.string.toolbar_disconnect).performScrollTo().assertIsDisplayed()
        app.saveUiShot("assistant-320-vertical")
    }

    @Test @Config(qualifiers = "w640dp-h320dp-land-xhdpi")
    fun consentIsReadableAtDoubleSizeInLandscape() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            app.setContent {
                MaterialTheme(colorScheme = PeerDeskLightColors) {
                    Column(Modifier.verticalScroll(rememberScrollState())) { HostCard("test.invalid") }
                }
            }
            text(R.string.share_start).performScrollTo().performClick()
            text(R.string.share_disclosure).performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(56.dp)
            text(R.string.share_allow).performScrollTo().assertIsDisplayed().assertIsOff().performClick()
            text(R.string.share_access_notice).performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(56.dp)
            app.saveUiShot("share-landscape-large")
            text(R.string.share_access_settings).assertIsDisplayed()
            text(R.string.share_cancel).assertIsDisplayed().performClick()
            text(R.string.share_confirm).assertDoesNotExist()
            app.runOnIdle { assertEquals(HostPhase.Idle, ShareService.status.value.phase) }
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun assistantDragAndImeStayInsideTheSafeArea() {
        var state by mutableStateOf(session().copy(quality = quality))
        var chosen by mutableStateOf<DeviceAction?>(null)
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                val density = LocalDensity.current
                var keyHeight by remember { mutableStateOf(56.dp) }
                SampleDesktop {
                    Box(Modifier.fillMaxSize()) {
                        SessionToolbar(
                            state, true, onBottom = {}, onKeyboard = {},
                            onToggle = { state = state.copy(toolbarVisible = !state.toolbarVisible) },
                            onViewOnly = { false }, onDisconnect = {}, onTool = { chosen = it },
                            shortcutHeight = keyHeight, keyboardTray = { expand ->
                                SessionShortcutBar(state,
                                    Modifier.align(Alignment.BottomCenter).imePadding().onSizeChanged {
                                        keyHeight = with(density) { it.height.toDp() }
                                    }, onKey = {}, onModifier = {}, onShortcut = {}, onHide = {},
                                    onTool = { chosen = it }, onExpand = expand)
                            },
                        )
                    }
                }
            }
        }
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        app.runOnIdle {
            view.dispatchApplyWindowInsets(WindowInsets.Builder()
                .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 48, 0, 0))
                .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 80, 0))
                .setInsets(WindowInsets.Type.ime(), Insets.of(0, 0, 0, 340))
                .setVisible(WindowInsets.Type.ime(), true).build())
        }
        val shortcut = icon(R.string.session_hide_keyboard).assertIsDisplayed().getBoundsInRoot()
        assertTrue("Keyboard control must clear the navigation bar", shortcut.right <= 600.dp)
        assertTrue("Keyboard control must clear the IME", shortcut.bottom <= 150.dp)
        icon(R.string.toolbar_hide).assertDoesNotExist()
        icon(R.string.device_files).assertIsDisplayed().performClick()
        app.runOnIdle { assertEquals(DeviceAction.Files, chosen) }
        val terminal = icon(R.string.device_terminal).assertIsDisplayed().getBoundsInRoot()
        assertEquals(shortcut.top, terminal.top)
        text(R.string.key_tab).assertIsDisplayed()
        app.saveUiShot("assistant-compact-ime")
        icon(R.string.workspace_more).performClick()
        val handle = icon(R.string.cloud_move)
        val before = handle.getBoundsInRoot()
        handle.performTouchInput { swipe(center, center + Offset(-130f, -6f)) }
        val after = handle.getBoundsInRoot()
        assertTrue("Assistant must follow the drag", after.left < before.left)
        assertTrue("Assistant must clear status bar", after.top >= 24.dp)
        assertTrue("Assistant must stay above shortcuts", after.bottom <= shortcut.top)
        icon(R.string.device_terminal).assertIsDisplayed().performClick()
        app.runOnIdle { assertEquals(DeviceAction.Terminal, chosen) }
        app.saveUiShot("assistant-expanded-ime")
        icon(R.string.toolbar_hide).performClick()
        handle.assertDoesNotExist()
        icon(R.string.device_files).assertIsDisplayed()
        icon(R.string.workspace_more).performClick()
        assertEquals(after.left, handle.getBoundsInRoot().left)
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun recentActionsDisambiguateDevicesWithTheSameName() {
        val peers = listOf(
            RecentDevice("", "123456789", "Studio", PeerOs.Windows),
            RecentDevice("", "987654321", "Studio", PeerOs.MacOs),
        )
        val calls = mutableListOf<Pair<String, DeviceAction>>()
        var selected = ""
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                androidx.compose.material3.Surface(Modifier.fillMaxSize()) {
                    Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp)) {
                        RecentDevicesView(peers, { selected = it.code }, {}, { peer, action -> calls += peer.code to action })
                    }
                }
            }
        }
        app.saveUiShot("recent-same-name")
        app.onNodeWithText("123 456 789", substring = true).performClick()
        assertEquals("123456789", selected)
        fun more(code: String) {
            val description = RuntimeEnvironment.getApplication().getString(R.string.recent_more, "Studio · $code")
            app.onNodeWithContentDescription(description).performScrollTo()
                .assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
        }
        app.onNodeWithContentDescription("Files · Studio · 987 654 321").assertDoesNotExist()
        more("987 654 321")
        text(R.string.device_files).assertIsDisplayed().performClick()
        more("123 456 789")
        text(R.string.device_terminal).assertIsDisplayed().performClick()
        app.runOnIdle {
            assertEquals(listOf("987654321" to DeviceAction.Files, "123456789" to DeviceAction.Terminal), calls)
        }
    }

    @Test @Config(qualifiers = "w208dp-h384dp-port-xhdpi")
    fun splitAssistantScrollsInsteadOfClippingTheActionMenu() {
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                SampleDesktop {
                    SessionToolbar(session().copy(quality = quality), false, onBottom = {}, onKeyboard = {},
                        onToggle = {}, onViewOnly = { false }, onDisconnect = {}, onTool = {})
                }
            }
        }
        app.saveUiShot("assistant-split")
        icon(R.string.toolbar_hide).assertIsDisplayed()
        for (label in listOf(R.string.toolbar_keyboard, R.string.device_files,
            R.string.device_terminal, R.string.workspace_more)) {
            icon(label).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        }
        icon(R.string.workspace_more).performClick()
        icon(R.string.toolbar_disconnect).performScrollTo().assertIsDisplayed()
        icon(R.string.workspace_back).performClick()
        icon(R.string.toolbar_info).assertIsDisplayed().performClick()
        app.onNodeWithText("Studio MacBook Pro").assertIsDisplayed()
    }

    @Test @Config(qualifiers = "w208dp-h156dp-land-xhdpi")
    fun splitKeyboardKeepsToolsShortcutsAndDismissalAvailable() {
        val events = mutableListOf<Int>()
        var expanded = false
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                SampleDesktop {
                    Box(Modifier.fillMaxSize()) {
                        SessionShortcutBar(session(), Modifier.align(Alignment.BottomCenter),
                            onKey = { events += it }, onModifier = {}, onShortcut = {},
                            onHide = {}, onTool = {}, onExpand = { expanded = true })
                    }
                }
            }
        }
        app.saveUiShot("assistant-split-typing")
        for (label in listOf(R.string.device_files, R.string.device_terminal,
            R.string.workspace_shortcuts, R.string.session_hide_keyboard)) {
            icon(label).assertIsDisplayed().assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        }
        icon(R.string.workspace_shortcuts).performClick()
        text(R.string.key_tab).performScrollTo().assertIsDisplayed().performClick()
        assertEquals(listOf(KeyEvent.KEYCODE_TAB), events)
        icon(R.string.workspace_more).assertIsDisplayed().performClick()
        assertTrue(expanded)
    }

    @Test @Config(qualifiers = "w320dp-h240dp-land-xhdpi")
    fun veryShortConsentKeepsDisclosureChoiceAndCancelReachableAtDoubleSize() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            app.setContent {
                MaterialTheme(colorScheme = PeerDeskDarkColors) {
                    Column(Modifier.verticalScroll(rememberScrollState())) { HostCard("test.invalid") }
                }
            }
            text(R.string.share_start).performScrollTo().performClick()
            app.saveUiShot("share-split-large")
            text(R.string.share_disclosure).performScrollTo().assertIsDisplayed()
            text(R.string.share_allow).performScrollTo().assertIsDisplayed().assertIsOff().performClick()
            text(R.string.share_access_notice).performScrollTo().assertIsDisplayed()
            text(R.string.share_access_settings).performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(48.dp)
            app.saveUiShot("share-split-actions")
            text(R.string.share_cancel).performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
            text(R.string.share_confirm).assertDoesNotExist()
            app.runOnIdle { assertEquals(HostPhase.Idle, ShareService.status.value.phase) }
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "zh-rCN-w320dp-h640dp-port-xhdpi")
    fun zoomedAssistantCanRestoreTheDesktopWithoutAConnectionOrInputChange() {
        var current by mutableStateOf(session().copy(quality = quality, view = ViewState(3f, 80f, 0f)))
        val grant = current.input
        var fits = 0
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                SampleDesktop {
                    SessionToolbar(current, false, onBottom = {}, onKeyboard = {}, onToggle = {},
                        onTool = { error("fit should not launch a tool") }, onViewOnly = { false },
                        onDisconnect = { error("fit should not disconnect") }, onFit = {
                            fits++
                            current = current.copy(view = ViewState())
                        })
                }
            }
        }
        icon(R.string.workspace_more).performScrollTo().performClick()
        app.saveUiShot("assistant-zoom-menu")
        icon(R.string.toolbar_disconnect).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        icon(R.string.workspace_fit_desktop).assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
        assertEquals(1, fits)
        assertEquals(grant, current.input)
        icon(R.string.device_files).assertIsDisplayed()
        icon(R.string.workspace_more).performScrollTo().performClick()
        icon(R.string.workspace_fit_desktop).assertDoesNotExist()
        icon(R.string.workspace_back).performClick()
        app.runOnIdle { current = current.hostRestriction(true, 2L).copy(view = ViewState(2f, 22f, 0f)) }
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        icon(R.string.workspace_fit_desktop).assertIsDisplayed().performClick()
        assertEquals(2, fits)
        assertEquals(null, current.input)
    }

    @Test @Config(qualifiers = "w156dp-h208dp-port-xhdpi")
    fun extremelyNarrowKeyboardOffersAFullSizeMenuWithDismissal() {
        var hidden = false
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                SampleDesktop {
                    Box(Modifier.fillMaxSize()) {
                        SessionShortcutBar(session(), Modifier.align(Alignment.BottomCenter),
                            onKey = {}, onModifier = {}, onShortcut = {}, onHide = { hidden = true },
                            onTool = {}, onExpand = {})
                    }
                }
            }
        }
        app.saveUiShot("assistant-tiny-typing")
        icon(R.string.device_files).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        icon(R.string.device_terminal).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        icon(R.string.workspace_shortcuts).assertIsDisplayed().assertWidthIsAtLeast(48.dp).performClick()
        icon(R.string.workspace_more).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        icon(R.string.session_hide_keyboard).assertIsDisplayed().assertWidthIsAtLeast(48.dp).performClick()
        assertTrue(hidden)
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun singleTapZoomSupportsRepeatedAdjustmentsAndFitWithoutSendingInput() {
        var current by mutableStateOf(session().copy(quality = quality, containerW = 320f, containerH = 640f))
        val grant = current.input
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                SampleDesktop {
                    SessionToolbar(current, false, onBottom = {}, onKeyboard = {}, onToggle = {},
                        onTool = { error("Zoom must not switch tools") }, onViewOnly = { false },
                        onDisconnect = { error("Zoom must not disconnect") },
                        onFit = { current = current.copy(view = ViewState()) },
                        onZoom = { current = current.zoomStep(it) })
                }
            }
        }
        icon(R.string.workspace_more).performScrollTo().performClick()
        icon(R.string.workspace_zoom_desktop).assertIsDisplayed().assertWidthIsAtLeast(48.dp).performClick()
        icon(R.string.workspace_zoom_out).assertIsNotEnabled()
        repeat(2) { icon(R.string.workspace_zoom_in).assertHeightIsAtLeast(48.dp).performClick() }
        app.onNodeWithText("150%").assertIsDisplayed()
        icon(R.string.workspace_zoom_out).performClick()
        app.onNodeWithText("125%").assertIsDisplayed()
        app.saveUiShot("assistant-zoom-controls")
        text(R.string.workspace_fit_desktop).assertIsDisplayed().performClick()
        assertEquals(ViewState(), current.view)
        assertEquals(grant, current.input)
        icon(R.string.device_terminal).assertIsDisplayed()
    }

    @Test @Config(qualifiers = "w320dp-h112dp-land-xhdpi")
    fun shortReconnectPrioritizesTheReasonAndOffersImmediateCancellation() {
        val current = session().retrying(CoreEvent.Reconnecting(2, ""))
        var closed = false
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskDarkColors) {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 2f)) {
                    SampleDesktop {
                        SessionToolbar(current, false, onBottom = {}, onKeyboard = {}, onToggle = {},
                            onViewOnly = { false }, onDisconnect = { closed = true })
                    }
                }
            }
        }
        val retry = RuntimeEnvironment.getApplication().getString(R.string.session_reconnecting, 2)
        app.onNodeWithText(retry).assertIsDisplayed()
        app.saveUiShot("session-retry-short")
        icon(R.string.toolbar_disconnect).assertHeightIsAtLeast(48.dp).assertIsDisplayed().performClick()
        assertTrue(closed)
    }
}
