package ai.peerdesk.app

import org.junit.Assert.assertEquals
import org.junit.Test

class BackPressTest {
    private var now = 10_000L
    private val t = BackPressTracker(2000) { now }

    @Test fun disconnectPromptKeepsPeerNamesShortAndSingleLine() {
        assertEquals(null, disconnectPeerLabel(null))
        assertEquals(null, disconnectPeerLabel("  \r\n\u202e"))
        assertEquals("Studio Mac", disconnectPeerLabel("  Studio\n\tMac  "))
        assertEquals("桌面 电脑", disconnectPeerLabel("桌面\u2028电脑"))
        assertEquals("💻".repeat(17) + "…", disconnectPeerLabel("💻".repeat(50)))
    }

    @Test fun firstBackShowsHintSecondWithinWindowDisconnects() {
        assertEquals(BackAction.ShowHint, t.onBack())
        now += 1500
        assertEquals(BackAction.Disconnect, t.onBack())
    }

    @Test fun secondBackAfterWindowIsAHintAgain() {
        assertEquals(BackAction.ShowHint, t.onBack())
        now += 2001
        assertEquals(BackAction.ShowHint, t.onBack())
        now += 100
        assertEquals(BackAction.Disconnect, t.onBack())
    }

    @Test fun exactlyAtTheWindowEdgeStillDisconnects() {
        t.onBack()
        now += 2000
        assertEquals(BackAction.Disconnect, t.onBack())
    }

    @Test fun afterDisconnectTheCycleStartsOver() {
        t.onBack()
        t.onBack()
        now += 10
        assertEquals(BackAction.ShowHint, t.onBack())
    }

    @Test fun resetForgetsTheFirstPress() {
        t.onBack()
        t.reset()
        now += 100
        assertEquals(BackAction.ShowHint, t.onBack())
    }
}
