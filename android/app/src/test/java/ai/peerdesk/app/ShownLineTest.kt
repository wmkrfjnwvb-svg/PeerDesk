package ai.peerdesk.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/** 日志里要看得出用户当时看到的是哪个面板、有没有能按的按钮；不能带设备码、密码和原文。 */
class ShownLineTest {
    @Test fun sayWhatIsOnScreenWithoutSecrets() {
        val failed = UiState(
            code = "123456789", password = "secret-pw",
            notice = EndNotice.Ended(Reason.NetworkLost, "closed by peer 203.0.113.7"),
        )
        val line = shownLine(failed)
        assertEquals("panel=connect attempt=0 notice=ended:network_lost buttons=retry,diagnostics route=Unknown", line)
        for (secret in listOf("123456789", "secret-pw", "203.0.113.7")) assertFalse(line.contains(secret))
        assertEquals("panel=connecting attempt=0 notice=none buttons=none route=Unknown", shownLine(UiState(phase = Phase.Session)))
    }
}
