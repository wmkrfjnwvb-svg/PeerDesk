package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class ViewOnlyTest {
    private val peer = CoreEvent.Peer(PeerOs.MacOs, "Desk")
    private val pending = UiState(phase = Phase.Session).routeReady(Route.Relay)
    private val frame = parseEvent("""{"type":"quality","width":1280,"height":720}""") as CoreEvent.Quality
    private val normal = pending.hostRestriction(false, 10).acceptPeer(peer, 20).acceptQuality(frame, 20)
    private val forced = pending.hostRestriction(true, 10).acceptPeer(peer, 20).acceptQuality(frame, 20)

    @Test fun onlyAnExplicitBooleanCanAllowInput() {
        assertEquals(CoreEvent.ViewOnly(true), parseEvent("""{"type":"view_only","restricted":true}"""))
        assertEquals(CoreEvent.ViewOnly(false), parseEvent("""{"type":"view_only","restricted":false}"""))
        assertEquals(CoreEvent.ViewOnly(null), parseEvent("""{"type":"view_only","restricted":"false"}"""))
        assertEquals(CoreEvent.ViewOnly(null), parseEvent("""{"type":"view_only"}"""))
        assertNull(pending.input)
        assertNull(pending.hostRestriction(false, 10).input)
        assertNull(pending.acceptPeer(peer).input)
        assertNull(normal.hostRestriction(null, 30).input)
        assertNotNull(normal.input)
    }

    @Test fun hostRestrictionCannotBeOverriddenOrBlockDisplayControls() {
        val restricted = forced.acceptDisplay(CoreEvent.Display(picture = true))
        assertTrue(restricted.hostViewOnly == true)
        assertNull(restricted.input)
        assertFalse(restricted.localViewOnly)
        assertNull(restricted.requestViewOnly(false, 40) { error("禁止远端限制下切换") })
        assertNull(pending.requestViewOnly(true, 40) { error("未认证") })
        assertEquals(DisplayPreferences(mode = PictureMode.Design), restricted.requestDisplay(PictureMode.Design) { k, v ->
            k == 2 && v == 16
        })
    }

    @Test fun failedChangeKeepsCurrentPermissionAndAllowsRetry() {
        assertNull(normal.requestViewOnly(true, 25) { false })
        val watching = requireNotNull(normal.requestViewOnly(true, 30) { it })
        assertTrue(watching.localViewOnly)
        assertNull(watching.input)
        assertNull(watching.requestViewOnly(false, 35) { false })
        assertNotNull(watching.requestViewOnly(false, 40) { !it }?.input)
    }

    @Test fun reconnectAndPauseInvalidateHeldKeysDelayedGesturesAndIme() {
        val old = requireNotNull(normal.input)
        old.shortcuts.toggle(ModKey.Ctrl)
        val held = normal.copy(
            locked = setOf(ModKey.Ctrl), buttonsDown = setOf(0), inputPoint = 0.2f to 0.4f,
            imeVisibleBottom = 410f, imeShift = 90f, ripples = listOf(Ripple(0, 3f, 2f, 0, 5)),
        )
        val retry = held.retrying(CoreEvent.Reconnecting(1, "offline"))
        val paused = requireNotNull(held.requestViewOnly(true, 30) { true })
        for (blocked in listOf(retry, paused, held.routeReady(Route.Direct), held.hostRestriction(true, 30))) {
            assertNull(blocked.input)
            assertTrue(blocked.buttonsDown.isEmpty())
            assertTrue(blocked.locked.isEmpty())
            assertTrue(blocked.ripples.isEmpty())
            assertNull(blocked.inputPoint)
            assertNull(blocked.imeVisibleBottom)
            assertEquals(0f, blocked.imeShift)
        }
        val reconnect = retry.routeReady(Route.Direct).hostRestriction(false, 35)
        assertTrue(reconnect.connected)
        assertNull(reconnect.input)
        for (resumed in listOf(reconnect.acceptPeer(peer, 40).acceptQuality(frame, 40), paused.requestViewOnly(false, 40) { true }!!)) {
            val fresh = requireNotNull(resumed.input)
            assertFalse(resumed.acceptsInput(old))
            assertTrue(resumed.acceptsInput(fresh))
            assertFalse(fresh.shortcuts.isLocked(ModKey.Ctrl))
            assertFalse(fresh.acceptsKey(39))
            assertTrue(fresh.acceptsKey(41))
        }
    }

    @Test fun localChoiceSurvivesMigrationWithoutInheritingHostPermissions() {
        val paused = requireNotNull(normal.requestViewOnly(true, 30) { true })
        val restricted = paused.routeReady(Route.Direct).hostRestriction(true, 40).acceptPeer(peer, 50)
        val next = restricted.routeReady(Route.Relay)
        assertTrue(next.localViewOnly)
        assertNull(next.hostViewOnly)
        val reconnected = next.hostRestriction(false, 60).acceptPeer(peer, 70).acceptQuality(frame, 70)
        assertNull(reconnected.input)
        assertTrue(reconnected.localViewOnly)
        assertNotNull(reconnected.requestViewOnly(false, 80) { true }?.input)
        assertFalse(reconnected.endInput().localViewOnly)
        assertNull(reconnected.endInput().input)
    }

    @Test fun localZoomAndPanStillWorkButNeverProduceClicks() {
        val watching = forced.copy(containerW = 800f, containerH = 450f)
        val zoomed = watching.browse(2f, 400f, 225f, -60f, 20f)
        assertEquals(ViewState(2f, -60f, 20f), zoomed.view)
        assertTrue(zoomed.ripples.isEmpty())
        assertNull(zoomed.inputPoint)
        assertSame(normal, normal.browse(2f, 400f, 225f, -60f, 20f))
    }
}
