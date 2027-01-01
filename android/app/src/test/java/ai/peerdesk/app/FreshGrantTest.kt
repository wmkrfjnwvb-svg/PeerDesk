package ai.peerdesk.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

/** 同账号会话断线重连：旧授权几分钟就失效，要换新的，但不能换到别的账号、别的设备上。 */
class FreshGrantTest {
    private val pin = "ab".repeat(32)
    private fun grant(slot: Int, fill: String, session: String = "s1", fingerprint: String = pin) =
        PeerAccess(session, "123456789", "p$slot." + fill.repeat(64), fingerprint)
    private val profile = Profile("id", "name", "s1", null, "", "")

    @Test fun aReconnectGetsANewTicketForTheSameDevice() {
        val fresh = grant(1, "b")
        var asked = ""
        val result = freshGrant(grant(0, "a"), profile) { _, code -> asked = code; fresh }
        assertSame(fresh, result)
        assertEquals("123456789", asked)
    }

    @Test fun anotherAccountOrDeviceOrAFailureGivesNothing() {
        val current = grant(0, "a")
        val other = Profile("id", "name", "s2", null, "", "")
        assertNull(freshGrant(current, other) { _, _ -> error("不应请求") })
        assertNull(freshGrant(null, profile) { _, _ -> error("不应请求") })
        assertNull(freshGrant(current, profile) { _, _ -> grant(1, "b", fingerprint = "cd".repeat(32)) })
        assertNull(freshGrant(current, profile) { _, _ -> throw java.io.IOException("offline") })
    }

    @Test fun theCoreAsksWithAnEvent() {
        assertEquals(CoreEvent.CredentialNeeded, parseEvent("""{"type":"credential_needed"}"""))
    }
}
