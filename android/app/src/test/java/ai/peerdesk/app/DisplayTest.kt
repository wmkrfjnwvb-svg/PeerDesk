package ai.peerdesk.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DisplayTest {
    private val pending = UiState(phase = Phase.Session)
    private val peer = CoreEvent.Peer(PeerOs.Windows, "Office")
    private val all = CoreEvent.Display(fps = true, picture = true, resolution = true)
    private val verified = pending.acceptPeer(peer)
    private val supported = verified.acceptDisplay(all)
    private val requests = mutableListOf<Pair<Int, Int>>()
    private fun send(kind: Int, value: Int) = requests.add(kind to value)

    @Test fun onlyBooleanTrueEnablesAnOption() {
        assertEquals(all, parseEvent("""{"type":"display","fps":true,"picture":true,"resolution":true}"""))
        assertEquals(CoreEvent.Display(), parseEvent("""{"type":"display","fps":"true","picture":1}"""))
        assertEquals(CoreEvent.Display(fps = true), parseEvent("""{"type":"display","fps":true,"resolution":false}"""))
    }

    @Test fun onlyTheCurrentVerifiedConnectionCanOfferControls() {
        val retry = supported.retrying(CoreEvent.Reconnecting(1, "wifi"))
        assertTrue(retry.connected)
        for (waiting in listOf(pending, retry, supported.routeReady(Route.Direct))) {
            val stale = waiting.acceptDisplay(all)
            assertNull(stale.displaySupport)
            assertNull(stale.requestDisplay(FpsLimit.F60, ::send))
        }
        assertFalse(verified.displaySupport!!.available)
        assertNull(verified.requestDisplay(PictureQuality.Hd, ::send))
        assertTrue(requests.isEmpty())
    }

    @Test fun recheckSupportWithoutLosingSessionChoices() {
        val chosen = supported.copy(display = DisplayPreferences(mode = PictureMode.Design, fps = FpsLimit.F144))
        val next = chosen.routeReady(Route.Direct).acceptPeer(peer)
            .acceptDisplay(CoreEvent.Display(resolution = true))
        assertEquals(chosen.display, next.display)
        assertNull(next.requestDisplay(FpsLimit.F30, ::send))
        assertNull(next.requestDisplay(PictureMode.Everyday, ::send))
        assertNull(next.requestDisplay(PictureQuality.Hd, ::send))
        assertEquals(emptyList<Pair<Int, Int>>(), requests)
        val updated = next.acceptDisplay(all).requestDisplay(PictureQuality.Hd, ::send)
        assertEquals(chosen.display.copy(quality = PictureQuality.Hd), updated)
        assertEquals(listOf(2 to 18), requests)
    }

    @Test fun capsUseActualLimitsAndCanReturnToAuto() {
        var state = supported
        for (choice in FpsLimit.entries.drop(1) + FpsLimit.Auto + ResolutionLimit.entries.drop(1) + ResolutionLimit.Auto) {
            state = state.copy(display = requireNotNull(state.requestDisplay(choice, ::send)))
        }
        assertEquals(
            listOf(30, 60, 144, 240, 360, 0).map { 1 to it } +
                listOf(1, 720, 1080, 1440, 2160, 0).map { 3 to it },
            requests,
        )
        assertEquals(DisplayPreferences(), state.display)
    }

    @Test fun qualityAndModeAlwaysSendBothChoices() {
        var state = supported
        for (choice in PictureQuality.entries.drop(1) + PictureMode.Design + PictureQuality.entries.reversed().drop(1) + PictureMode.Everyday) {
            state = state.copy(display = requireNotNull(state.requestDisplay(choice, ::send)))
        }
        assertEquals(listOf(1, 2, 3, 4, 20, 19, 18, 17, 16, 0).map { 2 to it }, requests)
        assertEquals(DisplayPreferences(), state.display)
    }

    @Test fun aRejectedRequestDoesNotSelectTheChoice() {
        assertNull(supported.requestDisplay(PictureMode.Design) { _, _ -> false })
        assertEquals(DisplayPreferences(quality = PictureQuality.Hd), supported.requestDisplay(PictureQuality.Hd, ::send))
        assertEquals(listOf(2 to 2), requests)
    }
}
