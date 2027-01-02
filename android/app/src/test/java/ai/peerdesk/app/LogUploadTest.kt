package ai.peerdesk.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class LogUploadTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun theMarkerFileIsTheOneTheCoreChecks() {
        val dir = folder.root
        assertTrue(LogUpload.enabled(dir))
        assertFalse(LogUpload.set(dir, false))
        assertTrue(File(dir, "log-upload-off").exists())
        assertFalse(LogUpload.set(dir, false))
        assertTrue(LogUpload.set(dir, true))
        assertFalse(File(dir, "log-upload-off").exists())
        // 关掉再打开可以重复，没有标记时打开也成立
        assertTrue(LogUpload.set(dir, true))
    }

    @Test fun aChangeThatCannotBeSavedIsNotShownAsSaved() {
        assertTrue(LogUpload.set(File(folder.root, "missing"), false))
    }

    /** 核心那边改了文件名，这里要跟着改：直接读它的源码核对。 */
    @Test fun theNameMatchesTheRustCore() {
        val source = generateSequence(File("").absoluteFile) { it.parentFile }
            .map { File(it, "crates/net/src/sessionlog.rs") }.first { it.exists() }
        assertTrue(source.readText().contains("\"${LogUpload.OFF_FILE}\""))
    }

    @Test fun networkIsOnlyAKind() {
        assertEquals("none", networkKind(wifi = true, cellular = false, connected = false))
        assertEquals("wifi", networkKind(wifi = true, cellular = true, connected = true))
        assertEquals("cellular", networkKind(wifi = false, cellular = true, connected = true))
        assertEquals("other", networkKind(wifi = false, cellular = false, connected = true))
    }
}
