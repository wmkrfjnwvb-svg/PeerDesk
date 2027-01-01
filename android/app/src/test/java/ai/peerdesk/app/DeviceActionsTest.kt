package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class DeviceActionsTest {
    private val one = "123456789"
    private val two = "987654321"

    @Test fun selectingTheSameTargetPreservesThePasswordIncludingUnsavedEdits() {
        val form = UiState(code = one, server = "relay:9000", password = " revised ")
        val selected = form.editTarget("123-456-789", " relay:9000 ")
        assertEquals(form.password, selected.password)
        assertFalse(selected.rememberPassword)
    }

    @Test fun switchingTargetsClearsCredentialsAndNeverRestoresLegacyValues() {
        val first = UiState(code=one, password="draft", passwordPin="pin", rememberPassword=true)
        val second = first.editTarget(two)
        for (target in listOf(second, second.editTarget(one), first.editTarget(one, "other:9000"))) {
            assertEquals("", target.password)
            assertEquals("", target.passwordPin)
            assertFalse(target.rememberPassword)
        }
        assertNull(passwordSlot("", "1234"))
        assertNull(passwordSlot("", "12345678z"))
        assertFalse(passwordSlot("relay:9000", one)!!.contains(one))
    }

    @Test fun disconnectAndAuthFailureKeepInputWhileTheActivityIsForeground() {
        val form = UiState(phase = Phase.Session, code = one, password = "temporary")
        val failed = form.returnToForm(EndNotice.ConnectFailed(Reason.WrongPassword, ""), false)
        assertEquals(Phase.Connect, failed.phase)
        assertEquals(form.password, failed.password)
        val connected = form.acceptPeer(CoreEvent.Peer(PeerOs.Linux, "PC"))
        assertEquals(form.password, connected.returnToForm(null, false).password)
        assertEquals("", connected.returnToForm(EndNotice.Background, true).password)
        assertEquals(form.password, connected.copy(rememberPassword = true)
            .returnToForm(EndNotice.Background, true).password)
    }

    @Test fun savedPasswordsAreIsolatedAcrossAccountsAndLocalMode() {
        val owner = profileKey("owner")
        val other = profileKey("another")
        assertNotEquals(passwordSlot("", one, owner), passwordSlot("", one, other))
        for (profile in listOf(owner, other, profileKey(null))) {
            assertEquals("", UiState(profile = profile).editTarget(one).password)
        }
    }

    @Test fun browserTripOnlyKeepsTheSameOwnerServerAndDevice() {
        val form = UiState(profile = profileKey("owner"), code = one, password = "temporary")
        val trip = form.browserContext()
        assertEquals("temporary", form.backgroundForm(trip).password)
        assertEquals("", form.backgroundForm(null).password)
        assertEquals("", form.copy(profile = profileKey(null)).backgroundForm(trip).password)
        assertEquals("", form.copy(code = two).backgroundForm(trip).password)
        assertEquals("", form.copy(server = "other").backgroundForm(trip).password)
        assertEquals("temporary", form.copy(rememberPassword = true).backgroundForm(null).password)
        assertEquals("temporary", form.copy(tool = ToolSession(DeviceAction.Files)).backgroundForm(null).password)
    }

    @Test fun deviceFilterRecognizesFormattedCodesAndKeepsFavoritesFirst() {
        val normal = BookDevice(one, "Studio", false)
        val pin = BookDevice(two, "Office", true)
        val list = listOf(normal, pin)
        assertEquals(listOf(pin, normal), list.visibleDevices("", false))
        assertEquals(listOf(pin), list.visibleDevices("", true))
        assertEquals(listOf(normal), list.visibleDevices("123-456 789", false))
        assertEquals(emptyList<BookDevice>(), list.visibleDevices("studio", true))
        assertEquals(listOf(normal), list.visibleDevices("studio", false))
    }
}
