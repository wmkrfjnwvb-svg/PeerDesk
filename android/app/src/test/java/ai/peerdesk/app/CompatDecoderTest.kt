package ai.peerdesk.app

import java.io.File
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class CompatDecoderTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun offUntilChosenAndKeptInTheMarkerFile() {
        val dir = folder.root
        assertFalse(CompatDecoder.enabled(dir))
        assertTrue(CompatDecoder.set(dir, true))
        assertTrue(CompatDecoder.set(dir, true))
        assertTrue(File(dir, "decoder-compat").exists() && CompatDecoder.enabled(dir))
        assertFalse(CompatDecoder.set(dir, false))
        assertFalse(CompatDecoder.set(dir, false))
        // 写不进去时不能显示成已经打开
        assertFalse(CompatDecoder.set(File(dir, "missing"), true))
    }

    /** 核心那边改了文件名，这里要跟着改：直接读它的源码核对。 */
    @Test fun theNameMatchesTheRustCore() {
        val source = generateSequence(File("").absoluteFile) { it.parentFile }
            .map { File(it, "crates/mobile/src/backend.rs") }.first { it.exists() }
        assertTrue(source.readText().contains("COMPAT_FILE: &str = \"${CompatDecoder.FILE}\""))
    }
}
