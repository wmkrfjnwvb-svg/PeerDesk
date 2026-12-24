package ai.peerdesk.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ConnectFormTest {
    @Test fun connectionRequiresACompleteCodeAndPassword() {
        assertFalse(canStartConnection("123456789", ""))
        assertFalse(canStartConnection("12345678", "temporary"))
        assertFalse(canStartConnection("12345678x", "temporary"))
        assertTrue(canStartConnection("123456789", "temporary"))
    }

    @Test fun passwordIsNotTrimmedBecauseSpacesCanBePartOfIt() {
        assertTrue(canStartConnection("123456789", " "))
    }

    @Test fun switchingDeviceOrServerClearsThePreviousPassword() {
        val saved = UiState(code = "123456789", server = "local:9000", password = "secret", rememberPassword = true)
        assertFalse(saved.editTarget(code = "123 456 780").rememberPassword)
        assertFalse(saved.editTarget(server = "").rememberPassword)
        assertTrue(saved.editTarget(code = "123 456 789").rememberPassword)
        assertEquals("", saved.editTarget(code = "123 456 780").password)
        assertEquals("", saved.editTarget(server = "").password)
        assertEquals("", saved.editTarget(code = "").password)
        assertEquals("secret", saved.editTarget(code = "123-456-789").password)
        assertEquals("secret", saved.editTarget(server = " local:9000 ").password)
    }

    @Test fun confirmedToolSwitchIsOneShotAndNeverBypassesViewOnlyOrBackground() {
        val active = UiState(phase = Phase.Session, code = "123456789", password = "fixture",
            hostViewOnly = false, nextTool = DeviceAction.Files).acceptPeer(CoreEvent.Peer(PeerOs.MacOs, "Mac"))
        val next = active.returnToForm(null, false)
        assertEquals(DeviceAction.Files, next.tool?.action)
        assertEquals(null, next.nextTool)
        assertEquals(null, active.hostRestriction(true, 2L).returnToForm(null, false).tool)
        assertEquals(null, active.returnToForm(null, true).tool)
        assertEquals(null, active.returnToForm(EndNotice.NoSurface, false).tool)
        assertEquals(null, active.copy(password = "").returnToForm(null, false).tool)
    }
}
