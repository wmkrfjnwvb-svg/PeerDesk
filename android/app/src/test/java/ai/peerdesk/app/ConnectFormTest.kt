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
}
