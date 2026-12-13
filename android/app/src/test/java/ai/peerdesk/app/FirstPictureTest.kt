package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class FirstPictureTest {
    private val peer = CoreEvent.Peer(PeerOs.Windows, "Office")
    private val pending = UiState(phase = Phase.Session)
    private val linked = pending.routeReady(Route.Relay, 7).hostRestriction(false, 1)
    private val approved = linked.acceptPeer(peer, 2)
    private val frame = CoreEvent.Presented(7, 1080, 1920)
    private val stats = parseEvent("""{"type":"quality","width":1080,"height":1920}""") as CoreEvent.Quality

    @Test fun authenticationIsNotAPicture() {
        assertTrue(approved.connected)
        assertNull(approved.input)
        assertNull(approved.acceptPresented(frame.copy(generation = 6), 3).input)
        assertNull(approved.acceptQuality(stats.copy(height = 0), 3).input)
        val ready = approved.acceptPresented(frame, 4)
        val grant = requireNotNull(ready.input)
        assertFalse(grant.acceptsKey(3))
        assertTrue(grant.acceptsKey(4))
        assertEquals(1080f / 1920, ready.aspect)
        assertNull(ready.quality)
        assertSame(grant, ready.acceptQuality(stats, 10).input)
    }

    @Test fun relinkingErasesBothSourcesOfOldDimensions() {
        val current = approved.acceptPresented(frame, 4).acceptQuality(stats, 5)
        val retry = current.retrying(CoreEvent.Reconnecting(1, "offline"))
        for (waiting in listOf(retry, current.routeReady(Route.Direct, 8))) {
            assertNull(waiting.quality)
            assertNull(waiting.firstPicture)
            assertNull(waiting.acceptQuality(stats, 6).quality)
            assertNull(waiting.input)
        }
        val next = retry.routeReady(Route.Direct, 8).hostRestriction(false, 7).acceptPeer(peer, 8)
        assertNull(next.acceptPresented(frame, 9).input)
        val ready = next.acceptPresented(frame.copy(generation = 8), 10)
        assertNotNull(ready.input)
        assertFalse(ready.acceptsInput(requireNotNull(current.input)))
    }

    @Test fun cannotZoomTheHiddenDesktop() {
        val waiting = approved.hostRestriction(true, 2).copy(containerW = 800f, containerH = 450f)
        assertSame(waiting, waiting.browse(2f, 400f, 225f, 0f, 0f))
    }

    @Test fun firstConnectionMigrationSwitchAndCancellationUseActualEvents() {
        assertEquals(SessionProgress.Connecting, pending.progress)
        assertEquals(SessionProgress.Verifying, linked.progress)
        assertEquals(SessionProgress.WaitingForPicture, approved.progress)
        val shown = approved.acceptPresented(frame, 4)
        assertNull(shown.progress)
        val offline = CoreEvent.Reconnecting(2, "offline", Reason.DeviceOffline)
        val retry = shown.retrying(offline)
        assertEquals(SessionProgress.Retrying(offline), retry.progress)
        assertEquals(SessionProgress.Verifying, retry.routeReady(Route.Direct, 8).progress)
        val switching = shown.startSwitch(7)
        assertEquals(SessionProgress.Switching, switching.progress)
        val next = switching.routeReady(Route.Direct, 8).hostRestriction(false, 5).acceptPeer(peer, 6)
        assertEquals(SessionProgress.WaitingForScreen, next.progress)
        assertNull(next.acceptPresented(frame.copy(generation = 8), 7).input) // 缺少新屏列表
        for (state in listOf(approved, shown, retry, next)) {
            val stopped = state.stoppingSession().acceptPresented(frame, 8).acceptQuality(stats, 9)
            assertEquals(SessionProgress.Stopping, stopped.progress)
            assertNull(stopped.input)
        }
    }

    @Test fun orderedLegacyStatsRequireVerifiedPeerAndValidDecodedSize() {
        val legacy = pending.routeReady(Route.Direct).hostRestriction(false, 1)
        val checked = legacy.acceptQuality(stats, 2).acceptPeer(peer, 3)
        assertNull(checked.input)
        for (bad in listOf("null", "0", "18.5", "-2", "65536", "\"18\"")) {
            val bogus = parseEvent("""{"type":"quality","width":$bad,"height":720}""") as CoreEvent.Quality
            assertNull(checked.acceptQuality(bogus, 4).input)
        }
        val shown = checked.acceptQuality(stats, 5)
        assertTrue(shown.desktopReady)
        assertNotNull(shown.input)
        assertSame(shown, shown.acceptQuality(stats.copy(width = 0), 6))
        val unknown = pending.routeReady(Route.Direct).acceptPeer(peer).acceptQuality(stats, 8)
        assertTrue(unknown.desktopReady)
        assertNull(unknown.input)
    }

    @Test fun viewOnlyAndRepeatedPicturesDoNotGrantOrRestartControl() {
        val showing = approved.acceptPresented(frame, 3)
        assertSame(showing, showing.acceptPresented(frame, 4))
        val paused = requireNotNull(showing.requestViewOnly(true, 5) { true })
        val retry = paused.routeReady(Route.Direct, 8).hostRestriction(false, 6).acceptPeer(peer, 7)
        assertNull(retry.requestViewOnly(false, 8) { error("隐藏时禁止恢复控制") })
        val viewed = retry.acceptPresented(frame.copy(generation = 8), 9)
        assertTrue(viewed.desktopReady)
        assertNull(viewed.input)
        assertNotNull(viewed.requestViewOnly(false, 10) { true }?.input)
    }
}
