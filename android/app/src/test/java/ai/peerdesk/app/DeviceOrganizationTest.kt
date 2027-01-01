package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class DeviceOrganizationTest {
    private val lab = BookDevice("333333333", "Lab", false)
    private val office = BookDevice("222222222", "Office", false)
    private val studio = BookDevice("111111111", "Studio", true)
    private val devices = listOf(lab, studio, office)
    private val recent = listOf(RecentDevice("", office.code, office.name, PeerOs.Windows),
        RecentDevice("", lab.code, lab.name, PeerOs.MacOs))
    private val tree = DeviceOrganization().create(" Work ", id = "a").create("Lab", "a", "b")
        .create("Design", "b", "c").create("Team", "c", "d").create("Lab", id = "e")
        .move(office.code, "a").move(lab.code, "d")

    @Test fun hierarchyAndMembershipSurviveRestart() {
        assertEquals(tree, DeviceOrganization.decode(tree.encode()))
        assertEquals("Work / Lab / Design / Team", tree.fullName("d"))
        assertEquals("Work / Lab / Desktop / Team", tree.rename("c", "Desktop").fullName("d"))
        assertFalse(tree.validName("Another", "d"))
        assertFalse(tree.validName(" wOrK ", null))
        assertFalse(tree.validName("   ", "c"))
        assertFalse(tree.validName("X".repeat(41), null))
        assertFalse(tree.validName("X", "missing"))
        assertTrue(tree.validName("😀".repeat(40), null))
        assertEquals(DeviceOrganization(), DeviceOrganization.decode("{"))
        val cyclical = DeviceOrganization(listOf(DeviceGroup("a", "Office", "a")))
        assertEquals(DeviceOrganization(), DeviceOrganization.decode(cyclical.encode()))
        assertEquals(5, tree.ordered().size)
    }

    @Test fun deletionPreservesDevicesAndDisambiguatesPromotedChildren() {
        val result = tree.remove("a")
        assertEquals("Lab (2) / Design / Team", result.fullName("d"))
        assertEquals("d", result.members[lab.code])
        assertNull(result.members[office.code])
        assertEquals(mapOf(lab.code to "d"), tree.retain(listOf(lab)).members)
        assertEquals("e", result.move(lab.code, "e").members[lab.code])
        assertTrue(result.move(lab.code, null).members.isEmpty())
    }

    @Test fun filtersAndSortComposeWithGroupsAndFavorites() {
        fun visible(id: String? = null, filter: BookFilter = BookFilter.All,
                    order: BookOrder = BookOrder.Favorites, reverse: Boolean = false) =
            tree.copy(order = order, descending = reverse).visible(devices, id, filter, recent)
        assertEquals(listOf(studio, lab, office), visible())
        assertEquals(listOf(lab, office), visible("a"))
        assertEquals(listOf(studio), visible(""))
        assertEquals(listOf(lab), visible("a", BookFilter.Mac))
        assertEquals(listOf(office), visible("a", BookFilter.Windows))
        assertEquals(listOf(studio), visible(filter = BookFilter.Unknown))
        assertTrue(visible("e", BookFilter.Recent).isEmpty())
        assertEquals(listOf(lab, office, studio), visible(order = BookOrder.Name))
        assertEquals(listOf(studio, office, lab), visible(order = BookOrder.Code))
        assertEquals(listOf(lab, office, studio), visible(order = BookOrder.Code, reverse = true))
        assertEquals(listOf(office, lab, studio), visible(order = BookOrder.Recent))
        assertEquals(listOf(lab, office, studio), visible(order = BookOrder.Recent, reverse = true))
        assertEquals(listOf(studio), tree.visible(devices.visibleDevices("111-111", true), "", BookFilter.All, recent))
    }
}
