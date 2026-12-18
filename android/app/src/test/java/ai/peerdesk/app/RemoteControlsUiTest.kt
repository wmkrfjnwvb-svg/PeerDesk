package ai.peerdesk.app

import android.view.KeyEvent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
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
    @Config(qualifiers = "zh-rCN-w360dp-h720dp-port-xhdpi")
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
    @Config(qualifiers = "zh-rCN-w360dp-h720dp-port-xhdpi")
    fun hostRestrictionRemovesInputAndSurvivesToolbarRoundTrip() {
        val quality = CoreEvent.Quality(
            rttMs = 42, lossPermille = 0, queueMs = 2, fps = 30, recvKbps = 3500, decodeMs = 1,
            width = 1280, height = 720, routerMs = 1, decoder = "test", fec = "",
        )
        var state by mutableStateOf(session().copy(quality = quality).hostRestriction(true, 2L))
        var ended = false
        app.setContent {
            SessionToolbar(
                state, false, onBottom = {}, onKeyboard = { error("Input not granted") },
                onToggle = { state = state.copy(toolbarVisible = !state.toolbarVisible) },
                onViewOnly = { error("Host locked") }, onDisconnect = { ended = true },
            )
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

    @Test fun narrowToolbarKeepsActionsAndShowsRetryWhileCollapsed() {
        var state by mutableStateOf(session())
        var ime by mutableStateOf(false)
        var disconnected = false
        app.setContent {
            CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, 1.5f)) {
                Box(Modifier.width(248.dp)) {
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
        app.saveUiShot("session-narrow")
        val hide = icon(R.string.toolbar_hide).getBoundsInRoot()
        assertTrue("Hide must have a 48 dp target, got $hide", hide.right - hide.left >= 48.dp)
        icon(R.string.toolbar_keyboard).assertIsOff().performClick().assertIsOn()
        icon(R.string.view_only).performClick()
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        text(R.string.view_only_active).assertIsDisplayed()
        icon(R.string.view_only_resume).performClick()
        icon(R.string.toolbar_hide).performClick()
        icon(R.string.toolbar_show).assertIsDisplayed()
        app.runOnIdle { state = state.retrying(CoreEvent.Reconnecting(2, "")) }
        val retry = RuntimeEnvironment.getApplication().getString(R.string.session_reconnecting, 2)
        app.onNodeWithText(retry).assertIsDisplayed()
        icon(R.string.toolbar_keyboard).assertDoesNotExist()
        app.saveUiShot("session-retry")
        text(R.string.toolbar_disconnect).assertIsDisplayed().performClick()
        app.runOnIdle { assertTrue(disconnected) }
    }

    @Test fun shortcutKeySendsChordAndReleasesModifier() {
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
        icon(R.string.session_key_left).performScrollTo().assertWidthIsAtLeast(48.dp).performClick()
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

    @Test fun connectionCanBeCancelledInShortLandscapeWindow() {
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
}
