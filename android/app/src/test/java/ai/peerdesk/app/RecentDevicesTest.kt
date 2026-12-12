package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class RecentDevicesTest {
    private val login = UiState(server = " local:4321 ", code = "123456789", password = "private-secret")
    private val peer = CoreEvent.Peer(PeerOs.MacOs, " Mac \nmini ")
    private val devices = RecentDevices.record(emptyList(), login, peer)

    @Test fun privateHistoryContainsOnlyDeviceMetadata() {
        val json = RecentDevices.encode(devices)
        assertFalse(json.contains(login.password))
        assertEquals("Mac mini", devices.single().name)
        assertEquals("local:4321", devices.single().server)
        assertEquals(devices, RecentDevices.decode(json))
        assertEquals(devices, RecentDevices.record(devices, login.copy(code = "1234"), peer))
    }

    @Test fun sameCodeOnAnotherServerIsAnotherDevice() {
        val both = RecentDevices.record(devices, login.copy(server = ""), peer)
        assertEquals(2, both.size)
        val again = RecentDevices.record(both, login, peer.copy(name = "Office"))
        assertEquals("Office", again.first().name)
        assertEquals("", again.last().server)
        assertEquals(2, again.size)
        assertEquals("", login.editTarget(server = again.last().server, code = again.last().code).password)
    }

    @Test fun capAndRecoverFromBadEntries() {
        var items = devices
        repeat(15) { items = RecentDevices.record(items, login.copy(code = "1234567%02d".format(java.util.Locale.ROOT, it)), peer) }
        assertEquals(RecentDevices.LIMIT, items.size)
        assertEquals("123456714", items.first().code)
        assertEquals(items, RecentDevices.decode(RecentDevices.encode(items)))
        assertTrue(RecentDevices.decode("garbage").isEmpty())
        val mixed = """[null,{},{"server":"","code":"123"},{"server":"","code":"123456789","os":"Future"},{"server":"","code":"123456789"}]"""
        assertEquals(PeerOs.Unknown, RecentDevices.decode(mixed).single().os)
    }
}
