package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class MonitorTest {
    private val peer = CoreEvent.Peer(PeerOs.Windows, "Office")
    private val screen = """{"x":-1280,"y":0,"width":1280,"height":720}"""
    private fun message(count: Int = 2, active: Int = 0, generation: Long = 1) =
        """{"type":"monitors","generation":$generation,"active":$active,"screens":[${List(count) { screen }.joinToString()}]}"""
    private val offer = parseEvent(message()) as CoreEvent.Monitors
    private val pending = UiState(phase = Phase.Session).routeReady(Route.Direct, 1)
        .hostRestriction(false, 1).acceptMonitors(offer)
    private val normal = pending.acceptPeer(peer, 2).acceptPresented(CoreEvent.Presented(1, 1280, 720), 2)
    private val frame = parseEvent("""{"type":"quality","width":1280,"height":720}""") as CoreEvent.Quality

    @Test fun strictSnapshotKeepsSignedPositionsAndLongGenerations() {
        val info = parseEvent(message(16, 15, Long.MAX_VALUE)) as CoreEvent.Monitors
        assertEquals(Long.MAX_VALUE, info.generation)
        assertEquals(15, info.active)
        assertEquals(16, info.screens.size)
        assertEquals(-1280, info.screens.first().x)
        val old = parseEvent("""{"type":"connected","route":"Direct"}""") as CoreEvent.Connected
        val current = parseEvent("""{"type":"connected","generation":9223372036854775807}""") as CoreEvent.Connected
        assertNull(old.generation)
        assertEquals(Long.MAX_VALUE, current.generation)
    }

    @Test fun invalidSnapshotsNeverShiftIndexesOrEnableTheMenu() {
        for (bad in listOf(
            message(1), message(17), message(active = -1), message(active = 2), message(generation = 0),
            message().replaceFirst(screen, "null"), message().replaceFirst("-1280", "2147483648"),
            message().replaceFirst("720", "0"), message().replaceFirst("720", "-1"),
            message().replaceFirst("720", "4294967296"), message().replaceFirst("720", "1.5"),
            message().replaceFirst("720", "\"720\""), message().replaceFirst("1,", "9223372036854775808,"),
        )) assertNull(bad, parseEvent(bad))
    }

    @Test fun noSelectionBeforeAuthenticationOrOnOldAndStaleConnections() {
        val old = pending.routeReady(Route.Direct).acceptMonitors(offer).acceptPeer(peer)
        val next = normal.routeReady(Route.Direct, 2).acceptMonitors(offer).acceptPeer(peer)
        val retry = normal.retrying(CoreEvent.Reconnecting(1, "offline"))
        for (state in listOf(old, next, retry)) assertNull(state.monitors)
        for (state in listOf(old, next, retry, pending)) {
            assertFalse(state.requestMonitor(1, 1) { _, _ -> error("不能发送") })
        }
        for (index in listOf(-1, 0, 2)) assertFalse(normal.requestMonitor(1, index) { _, _ -> error("无效序号") })
        assertFalse(normal.requestMonitor(2, 1) { _, _ -> error("过期列表") })
        assertFalse(normal.requestMonitor(1, 1) { _, _ -> false })
        assertEquals(0, normal.monitors?.active)
        assertNotNull(normal.input)
    }

    @Test fun switchingDiscardsInputAndRequiresNewAuthorizationAndPicture() {
        val grant = requireNotNull(normal.input)
        val current = normal.copy(
            quality = frame, locked = setOf(ModKey.Ctrl), buttonsDown = setOf(0),
            view = ViewState(3f), display = DisplayPreferences(fps = FpsLimit.F60),
        )
        assertTrue(current.requestMonitor(1, 1) { g, index -> g == 1L && index == 1 })
        val switching = current.startSwitch(1)
        assertNull(switching.quality)
        assertTrue(switching.locked.isEmpty() && switching.buttonsDown.isEmpty())
        assertEquals(ViewState(), switching.view)
        assertEquals(current.display, switching.display)
        val linked = switching.routeReady(Route.Direct, 2).hostRestriction(false, 3)
            .acceptMonitors(offer.copy(generation = 2, active = 1))
        val verified = linked.acceptPeer(peer, 4)
        for (state in listOf(
            switching, switching.acceptQuality(frame, 3), linked.acceptQuality(frame, 3), verified,
            verified.acceptQuality(frame.copy(width = 0), 5),
            switching.routeReady(Route.Direct, 1).acceptMonitors(offer).acceptPeer(peer).acceptQuality(frame, 5),
        )) {
            assertNotNull(state.switchingFrom)
            assertNull(state.input)
            assertFalse(state.requestMonitor(2, 0) { _, _ -> error("切换中") })
        }
        val ready = verified.acceptQuality(frame, 5)
        assertNull(ready.switchingFrom)
        assertEquals(1, ready.monitors?.active)
        assertNotNull(ready.input)
        assertFalse(ready.acceptsInput(grant))
        assertTrue(ready.requestMonitor(2, 0) { _, _ -> true })
    }

    @Test fun onlyAFreshPresentedFrameCanRevealTheDesktopEarly() {
        val first = parseEvent("""{"type":"presented","generation":2,"width":1280,"height":1024}""") as CoreEvent.Presented
        assertNull(parseEvent("""{"type":"presented","generation":2,"width":0,"height":720}"""))
        val waiting = normal.startSwitch(1).routeReady(Route.Direct, 2)
            .acceptMonitors(offer.copy(generation = 2))
        val approved = waiting.hostRestriction(false, 3).acceptPeer(peer, 4)
        assertSame(waiting, waiting.acceptPresented(first, 3))
        assertNotNull(waiting.acceptPeer(peer).acceptPresented(first, 4).switchingFrom)
        assertSame(approved, approved.acceptPresented(first.copy(generation = 1), 4))
        val shown = approved.acceptPresented(first, 5)
        assertNotNull(shown.input)
        assertNull(shown.switchingFrom)
        assertNull(shown.quality)
        assertEquals(1.25f, shown.aspect)
    }

    @Test fun bothFormsOfViewOnlyCanSwitchWithoutEnablingControl() {
        val paused = requireNotNull(normal.requestViewOnly(true, 3) { true })
        for (before in listOf(paused, normal.hostRestriction(true, 3))) {
            assertTrue(before.requestMonitor(1, 1) { _, _ -> true })
            val after = before.startSwitch(1).routeReady(Route.Relay, 2)
                .hostRestriction(before.hostViewOnly, 4).acceptMonitors(offer.copy(generation = 2))
                .acceptPeer(peer, 5).acceptQuality(frame, 6)
            assertNull(after.switchingFrom)
            assertNull(after.input)
            assertEquals(before.localViewOnly, after.localViewOnly)
        }
    }
}
