package ai.peerdesk.app

import org.junit.Assert.*
import org.junit.Test

class HostPolicyTest {
    @Test fun viewingNeverRequiresInputAndControlNeverSkipsLocalConsent() {
        assertEquals(HostConsent.ScreenCapture, consentStep(false, false, false, true))
        assertEquals(HostConsent.InputSettings, consentStep(true, false, false, true))
        assertEquals(HostConsent.InputSettings, consentStep(true, false, true, false))
        assertEquals(HostConsent.NotifyPermission, consentStep(true, true, true, false))
        assertEquals(HostConsent.NotifySettings, consentStep(true, true, false, false))
        assertEquals(HostConsent.ScreenCapture, consentStep(true, true, false, true))
        assertEquals(HostConsent.ScreenCapture, consentStep(false, true, false, true))
    }

    @Test fun denialOrALateCallbackCannotSkipTheProjectionPrompt() {
        val first = ShareRequest("host", true, HostConsent.NotifyPermission)
        assertFalse(first.acceptsCapture(true, true))
        assertNull(first.withNotification(false))
        val capture = requireNotNull(first.withNotification(true))
        assertEquals("host", capture.server)
        assertTrue(capture.control)
        assertNull(capture.withNotification(true))
        assertFalse(capture.acceptsCapture(false, true))
        assertFalse(capture.acceptsCapture(true, false))
        assertTrue(capture.acceptsCapture(true, true))
        val viewed = ShareRequest("new", false, HostConsent.ScreenCapture)
        assertFalse(viewed.control)
        assertNull(viewed.withNotification(true))
        assertTrue(viewed.acceptsCapture(true, true))
    }

    @Test fun aFreshShareCannotReuseCredentialsOrEnableLateInput() {
        val idle = HostStatus()
        assertFalse(idle.active)
        assertEquals(idle, idle.connected())
        assertEquals(idle, idle.ready("device", "private"))
        for (control in listOf(false, true)) {
            val starting = HostStatus(HostPhase.Starting, controls = control)
            assertFalse(starting.acceptsInput)
            assertEquals(starting, starting.connected())
            assertEquals(starting, starting.ready("device", ""))
            assertEquals(starting, starting.ready("", "private"))
            val waiting = starting.ready("device", "private")
            assertFalse(waiting.acceptsInput)
            assertFalse(waiting.toString().contains("private"))
            assertEquals(waiting, waiting.ready("other", "other"))
            val connected = waiting.connected()
            assertEquals(control, connected.acceptsInput)
            assertEquals("", connected.code)
            assertEquals("", connected.password)
            assertEquals(connected, connected.ready("other", "other"))
        }
        val stopped = HostStatus(notice = 1)
        assertFalse(stopped.acceptsInput)
        assertFalse(stopped.connected().active)
        assertEquals("", stopped.ready("device", "private").password)
    }

    @Test fun mediaProjectionUsesBoundedEvenDimensionsAndInputTargetsDisplayPixels() {
        assertEquals(HostSize(576, 1280), HostSize(1080, 2400).encoded())
        assertEquals(HostSize(1280, 720), HostSize(2560, 1440).encoded())
        assertEquals(HostSize(480, 800), HostSize(480, 800).encoded())
        val display = HostSize(1440, 3121)
        val frame = display.encoded()
        assertEquals(0, frame.width % 2)
        assertEquals(1280, frame.height)
        assertEquals(HostPoint(0, 0), display.point(0, 0))
        assertEquals(HostPoint(1439, 3120), display.point(65535, 65535))
        assertEquals(HostPoint(1439, 0), display.point(100000, -1))
        assertThrows(IllegalArgumentException::class.java) { HostSize(0, 800).encoded() }
    }

    @Test fun aWindowChangeOrSessionEndDiscardsTheWholeGesture() {
        val pointer = HostPointer()
        val location = HostPoint(30, 40)
        assertNull(pointer.button(true, 1))
        pointer.move(location)
        assertNull(pointer.button(false, 2))
        pointer.button(true, 3)
        pointer.move(HostPoint(80, 90))
        pointer.release()
        assertNull(pointer.button(false, 100))
        assertNull(pointer.scroll(0, 120, HostSize(100, 200)))
        pointer.move(location)
        pointer.button(true, 111)
        assertEquals(HostSwipe(listOf(location), 40L), pointer.button(false, 112))
        assertNull(pointer.button(false, 113))
    }

    @Test fun dragAndScrollAreBoundedAndPreserveTheFirstAndLastPoint() {
        val pointer = HostPointer()
        val first = HostPoint(250, 250)
        pointer.move(first)
        pointer.button(true, 0)
        assertNull(pointer.scroll(0, 120, HostSize(500, 500)))
        repeat(300) { pointer.move(HostPoint(250, 250 + it)) }
        val stroke = requireNotNull(pointer.button(false, 2000))
        assertEquals(first, stroke.points.first())
        assertEquals(HostPoint(250, 549), stroke.points.last())
        assertEquals(128, stroke.points.size)
        assertEquals(1500L, stroke.duration)
        pointer.move(first)
        val screen = HostSize(500, 500)
        assertNull(pointer.scroll(0, 0, screen))
        assertEquals(HostPoint(250, 300), pointer.scroll(0, 120, screen)?.points?.last())
        assertEquals(HostPoint(50, 250), pointer.scroll(32767, 0, screen)?.points?.last())
    }

    @Test fun editingReplacesTheSelectionAndBackspaceNeverSplitsAnEmoji() {
        assertEquals(HostEdit("a中b", 2), editHostText("aXXb", 3, 1, "中", false))
        assertEquals(HostEdit("ab", 1), editHostText("a💡b", 3, 3, null, true))
        assertEquals(HostEdit("b", 0), editHostText("a💡b", 3, 0, null, true))
        assertNull(editHostText("a", -1, -1, "X", false))
        assertNull(editHostText("", 0, 0, null, true))
        assertNull(editHostText("", 0, 0, "x".repeat(129), false))
        assertNull(editHostText("x".repeat(32769), 1, 1, "X", false))
        assertEquals("!", hostKey(30, true))
        assertEquals("a", hostKey(4, false))
        assertEquals("Z", hostKey(29, true))
        assertNull(hostKey(89, false))
    }

    @Test fun systemPermissionPromptsAndLocalSharingControlsAreOffLimits() {
        val own = "ai.peerdesk.app"
        for (pkg in listOf("", "android", own, "com.android.settings", "com.android.systemui",
            "com.android.packageinstaller", "com.google.android.permissioncontroller", "com.miui.securitycenter")) {
            assertTrue(pkg, protectedHostPackage(pkg, own))
        }
        assertFalse(protectedHostPackage("org.example.notes", own))
    }
}
