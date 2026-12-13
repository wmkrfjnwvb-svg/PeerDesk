package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class DisplayMemoryTest {
    private val a = "a0".repeat(32)
    private val b = "b1".repeat(32)
    private fun peer(key: String, name: String = "Desk") = parseEvent(
        """{"type":"peer","os":"Windows","name":"$name","display_key":"$key"}""",
    ) as CoreEvent.Peer

    @Test fun sameNameDoesNotMergeAuthenticatedDevicesOrExposeStorageKeys() {
        assertNotEquals(peer(a), peer(b))
        assertFalse(peer(a).toString().contains(a))
    }

    private val all = CoreEvent.Display(fps = true, picture = true, resolution = true)
    private val files = mutableMapOf<String, String>()
    private val memory get() = DisplayMemory(
        read = { files[it] },
        write = { key, value -> if (value == null) files.remove(key) else files[key] = value },
    )
    private val commands = mutableListOf<Pair<Int, Int>>()
    private fun send(kind: Int, value: Int) = commands.add(kind to value)
    private fun open(device: CoreEvent.Peer) = UiState(phase = Phase.Session)
        .routeReady(Route.Direct, 1).acceptPeer(device, saved = memory.load(device))

    private fun UiState.change(choice: DisplayChoice) =
        requireNotNull(chooseDisplay(requireNotNull(peer), choice, ::send)).also(memory::save)

    private fun chooseAll() = open(peer(a)).restoreDisplay(all, ::send)
        .change(FpsLimit.F144).change(PictureMode.Design).change(PictureQuality.Hd).change(ResolutionLimit.P1080)

    @Test fun reopenSamePeerAfterVisitingAnotherRestoresOneCompletePair() {
        val first = chooseAll()
        val second = open(peer(b)).restoreDisplay(all, ::send)
        assertEquals(DisplayPreferences(), second.display)
        assertNull(second.chooseDisplay(first.peer!!, FpsLimit.F30) { _, _ -> error("旧助手") })
        second.change(FpsLimit.F60)
        commands.clear()
        val reopened = open(peer(a, "Renamed")).restoreDisplay(all, ::send)
        assertEquals(first.display, reopened.display)
        assertEquals(listOf(1 to 144, 2 to 18, 3 to 1080), commands)
        assertEquals(FpsLimit.F60, open(peer(b)).restoreDisplay(all, ::send).display.fps)
        assertEquals(setOf(a, b), files.keys)
        assertEquals("144,2,16,1080", files[a])
    }

    @Test fun noIdentityOrBrokenKeyStaysInSession() {
        val old = CoreEvent.Peer(PeerOs.Windows, "Desk")
        for (bad in listOf("", a.drop(1), a.uppercase(), a + "0", "Ａ".repeat(64), "example.org")) {
            assertEquals(old, peer(bad))
        }
        val unkeyed = open(old).restoreDisplay(all, ::send).change(FpsLimit.F60)
        assertEquals(FpsLimit.F60, unkeyed.display.fps)
        assertNull(unkeyed.savedDisplay)
        assertTrue(files.isEmpty())
        assertEquals(DisplayPreferences(), open(old).display)
    }

    @Test fun lateCapabilitiesAndUnsupportedGroupsNeverOverwriteSavedPreferences() {
        chooseAll()
        commands.clear()
        val pending = UiState(phase = Phase.Session).routeReady(Route.Direct)
        assertSame(pending, pending.restoreDisplay(all) { _, _ -> error("未验证") })
        val limited = CoreEvent.Display(fps = true)
        val edited = open(peer(a)).restoreDisplay(limited, ::send).change(FpsLimit.F30)
        assertNull(edited.chooseDisplay(edited.peer!!, PictureQuality.Ultra) { _, _ -> error("旧端") })
        val restored = edited.restoreDisplay(all, ::send).restoreDisplay(all, ::send)
        assertEquals(listOf(1 to 144, 1 to 30, 2 to 18, 3 to 1080), commands)
        assertEquals("30,2,16,1080", files[a])
        commands.clear()
        val migrated = restored.routeReady(Route.Relay, 2)
        assertNull(migrated.chooseDisplay(edited.peer, FpsLimit.F144, ::send))
        migrated.acceptPeer(peer(a), saved = memory.load(peer(a))).restoreDisplay(all, ::send)
        assertTrue(commands.isEmpty())
    }

    @Test fun restoreFailureKeepsLastGoodPreferenceAndDoesNotClaimSuccess() {
        chooseAll()
        val restored = open(peer(a)).restoreDisplay(all) { kind, _ -> kind != 2 }
        assertTrue(restored.restoreIncomplete)
        assertEquals(PictureMode.Everyday, restored.display.mode)
        assertEquals(PictureQuality.Auto, restored.display.quality)
        assertNull(restored.chooseDisplay(restored.peer!!, PictureQuality.Smooth) { _, _ -> false })
        val changed = restored.change(FpsLimit.Auto)
        assertEquals("0,2,16,1080", files[a])
        assertFalse(changed.change(PictureQuality.Ultra).restoreIncomplete)
        assertEquals("0,3,0,1080", files[a])
    }

    @Test fun resetOnlyAffectsThisDeviceAndCanRetryRejectedGroups() {
        val first = chooseAll()
        open(peer(b)).restoreDisplay(all, ::send).change(FpsLimit.F30)
        val partial = requireNotNull(first.resetDisplay(first.peer!!) { kind, _ -> kind != 3 }).also(memory::save)
        assertTrue(partial.hasDisplayChanges)
        assertEquals("0,0,0,1080", files[a])
        commands.clear()
        val reset = requireNotNull(partial.resetDisplay(partial.peer!!, ::send)).also(memory::save)
        assertFalse(reset.hasDisplayChanges)
        assertEquals(listOf(3 to 0), commands)
        assertEquals(mapOf(b to "30,0,0,0"), files)
        assertEquals(DisplayPreferences(), open(peer(a)).restoreDisplay(all, ::send).display)
    }

    @Test fun invalidStoredValuesFailClosedAndNeverGenerateCommands() {
        for (invalid in listOf("", "30,4,0", "120,4,0,0", "0,1,17,0", "0,1,0,123", "30,4,0,1,0")) {
            files[a] = invalid
            assertEquals(DisplayPreferences(), open(peer(a)).restoreDisplay(all, ::send).display)
        }
        assertTrue(commands.isEmpty())
    }

    @Test fun clearUnsupportedMemoryWithoutSendingOrLosingTheActiveDeviceBoundary() {
        val first = chooseAll()
        val pending = first.routeReady(Route.Relay, 2)
        memory.save(pending.copy(savedDisplay = DisplayPreferences()))
        assertEquals("144,2,16,1080", files[a])
        val second = pending.acceptPeer(peer(b), saved = memory.load(peer(b)))
        assertEquals(DisplayPreferences(), second.display)
        assertNull(second.resetDisplay(first.peer!!, ::send))
        val old = open(peer(a)).restoreDisplay(CoreEvent.Display(), ::send)
        commands.clear()
        val reset = requireNotNull(old.resetDisplay(old.peer!!, ::send)).also(memory::save)
        assertFalse(reset.hasDisplayChanges)
        assertTrue(commands.isEmpty())
        assertTrue(files.isEmpty())
    }
}
