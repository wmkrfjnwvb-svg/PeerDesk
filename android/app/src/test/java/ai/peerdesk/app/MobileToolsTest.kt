package ai.peerdesk.app

import java.nio.file.Files
import org.junit.Assert.*
import org.junit.Test

class MobileToolsTest {
    @Test fun neverTreatRemoteNamesAsPaths() {
        listOf("", "  ", ".", "..", "../file", "/root", "a/b", "a\\b", "foo\u0000bar",
            "line\nbreak", "a".repeat(256), "数".repeat(86)).forEach {
            assertFalse(safeMobileName(it))
            assertTrue(runCatching { remoteChild("/data", it) }.isFailure)
        }
        assertTrue(safeMobileName("数".repeat(85)))
        assertTrue(safeMobileName(".config"))
    }

    @Test fun childPathsUseTheRemotePlatform() {
        assertEquals("/中文 1", remoteChild("/", "中文 1"))
        assertEquals("/tmp/a", remoteChild("/tmp", "a"))
        assertEquals("C:\\data", remoteChild("C:\\", "data"))
        assertEquals("\\\\pc\\remote\\x", remoteChild("\\\\pc\\remote", "x"))
    }

    @Test fun saveIsLimitedToAFileFromThisTransfer() {
        val root = Files.createTempDirectory("mobile-download-").toFile()
        try {
            val stage = root.resolve("stage").apply { mkdir() }
            val next = root.resolve("elsewhere").apply { mkdir() }
            val a = stage.resolve("report.txt").apply { writeText("A") }
            val b = next.resolve(a.name).apply { writeText("B") }
            assertEquals(a, verifiedDownload(stage, a.absolutePath, a.name))
            assertTrue(runCatching { verifiedDownload(stage, b.absolutePath, b.name) }.isFailure)
            assertTrue(runCatching { verifiedDownload(stage, b.absolutePath, "../elsewhere/report.txt") }.isFailure)
            assertTrue(runCatching { verifiedDownload(root, stage.absolutePath, "stage") }.isFailure)
            assertTrue(a.delete())
            assertTrue(runCatching { verifiedDownload(stage, a.absolutePath, a.name) }.isFailure)
            // Windows developer mode may be required for symlinks.
            if (runCatching { Files.createSymbolicLink(a.toPath(), b.toPath()) }.isSuccess) {
                assertTrue(runCatching { verifiedDownload(stage, a.absolutePath, a.name) }.isFailure)
                assertTrue(a.delete())
            }
        } finally { root.deleteRecursively() }
    }

    @Test fun terminalInputLimitIncludesTheControlByteAndCountsUtf8() {
        assertTrue(fitsTerminalInput("a".repeat(65535) + "\r"))
        assertFalse(fitsTerminalInput("a".repeat(65536) + "\r"))
        assertTrue(fitsTerminalInput("文".repeat(21845) + "\t"))
        assertFalse(fitsTerminalInput("文".repeat(21845) + "A\t"))
        assertTrue(fitsTerminalInput("🙂".repeat(16384)))
        assertFalse(fitsTerminalInput("🙂".repeat(16384) + "\r"))
        assertFalse(fitsTerminalInput(""))
    }
}
