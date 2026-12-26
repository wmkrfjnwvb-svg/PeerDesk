package ai.peerdesk.app

import android.animation.ValueAnimator
import android.view.KeyEvent
import androidx.compose.foundation.background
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
        text(R.string.view_only_host).assertIsDisplayed()
        icon(R.string.toolbar_show).performClick()
        text(R.string.view_only_host).assertIsDisplayed()
        app.onNodeWithText(label(R.string.route_direct), substring = true).assertIsDisplayed()
        app.saveUiShot("session-watch-zh")
        text(R.string.toolbar_disconnect).performClick()
        app.runOnIdle { assertTrue(ended) }
    }

    @Test
    @Config(qualifiers = "w248dp-h320dp-port-xhdpi")
    fun narrowToolbarKeepsActionsAndShowsRetryWhileCollapsed() {
        var state by mutableStateOf(session().copy(quality = quality))
        var ime by mutableStateOf(false)
        var disconnected = false
        app.setContent {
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
        icon(R.string.toolbar_hide).assertIsDisplayed()
        icon(R.string.toolbar_disconnect).assertWidthIsAtLeast(48.dp)
        app.saveUiShot("session-narrow")
        val hide = icon(R.string.toolbar_hide).getBoundsInRoot()
        assertTrue("Hide must have a 48 dp target, got $hide", hide.right - hide.left >= 48.dp)
        icon(R.string.toolbar_keyboard).assertIsOff().performClick().assertIsOn()
        icon(R.string.view_only).performClick()
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        text(R.string.view_only_active).assertIsDisplayed()
        app.saveUiShot("session-local-watch")
        icon(R.string.view_only_resume).performClick()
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
                        onViewOnly = { false }, onDisconnect = {}, shortcutBarHeight = shortcutHeight,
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
        val on = PeerBlue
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
                        onViewOnly = { false }, onDisconnect = {}, onTool = {},
                    )
                }
            }
        }
        icon(R.string.toolbar_keyboard).assertIsDisplayed()
        app.saveUiShot("assistant-$size")
        icon(R.string.toolbar_axis).performClick()
        app.saveUiShot("assistant-alt-$size")
        icon(R.string.toolbar_axis).performClick()
        icon(R.string.workspace_more).performClick()
        icon(R.string.toolbar_info).assertIsDisplayed()
        app.saveUiShot("assistant-more-$size")
        icon(R.string.toolbar_info).performClick()
        app.saveUiShot("assistant-detail-$size")
        icon(R.string.workspace_back_more).performClick()
        icon(R.string.toolbar_info).assertIsDisplayed()
        icon(R.string.workspace_back).performClick()
        icon(R.string.toolbar_hide).performClick()
        app.waitForIdle()
        shadowOf(android.os.Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(2200))
        app.mainClock.advanceTimeBy(2200)
        icon(R.string.toolbar_show).assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        app.saveUiShot("assistant-edge-$size")
        icon(R.string.toolbar_show).performClick()
        icon(R.string.toolbar_keyboard).assertIsDisplayed()
    }
}
