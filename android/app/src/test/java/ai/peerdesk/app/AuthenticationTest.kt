package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class AuthenticationTest {
    private val pending = UiState(phase = Phase.Session, code = "123456789")
    private val peer = CoreEvent.Peer(PeerOs.Windows, "Office")

    @Test fun transportAloneDoesNotAuthenticateOrEndASession() {
        for (route in Route.entries) {
            val linked = pending.routeReady(route)
            assertFalse(linked.connected)
            assertEquals(route, linked.route)
            assertTrue(linked.recent.isEmpty())
            assertEquals(
                EndNotice.ConnectFailed(Reason.WrongPassword, "denied"),
                linked.failure(Reason.WrongPassword, "denied"),
            )
        }
    }

    @Test fun migrationPreservesAnAuthenticatedDesktop() {
        val retry = CoreEvent.Reconnecting(1, "wifi")
        val current = pending.acceptPeer(peer).copy(reconnecting = retry)
        val direct = current.routeReady(Route.Direct)
        assertTrue(direct.connected)
        assertEquals(peer, direct.peer)
        assertEquals(retry, direct.reconnecting)
        val verified = direct.acceptPeer(peer)
        assertNull(verified.reconnecting)
        assertEquals("123456789", verified.recent.single().code)
        assertEquals(EndNotice.Ended(Reason.NetworkLost, "lost"), direct.failure(Reason.NetworkLost, "lost"))
    }
}
