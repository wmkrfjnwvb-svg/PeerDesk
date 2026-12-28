package ai.peerdesk.app

import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class TransferSharingTest {
    @Test fun equalNamesKeepDistinctBytesAndExpiredCopiesNeverDeleteOriginals() = runBlocking {
        val app = RuntimeEnvironment.getApplication()
        val provider = Robolectric.setupContentProvider(TransferTestProvider::class.java, "peerdesk.fixture")
        val original = Uri.parse("content://peerdesk.fixture/document/983427")
        val name = "项目 #1 预算 (2) + 费用 100%.xlsx"
        provider.file(original).writeText("one")
        val first = app.namedShare(original, name)
        provider.file(original).writeText("two")
        val second = app.namedShare(original, name)
        assertNotEquals(first, second)
        for ((uri, value) in listOf(first to "one", second to "two")) {
            assertEquals(name, uri.lastPathSegment)
            assertEquals(value, app.contentResolver.openInputStream(uri)?.bufferedReader()?.use { it.readText() })
            app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)!!.use {
                assertTrue(it.moveToFirst())
                assertEquals(name, it.getString(0))
            }
        }
        val expired = File(app.cacheDir, "outgoing/" + first.pathSegments[1])
        assertTrue(expired.setLastModified(System.currentTimeMillis() - 25 * 60 * 60 * 1000L))
        app.expireShares()
        assertFalse(expired.exists())
        assertEquals("two", provider.file(original).readText())
        assertEquals("two", app.contentResolver.openInputStream(second)?.bufferedReader()?.use { it.readText() })
    }

    @Test fun invalidNamesAndUnreadableSourcesLeaveNoCopy() = runBlocking {
        val app = RuntimeEnvironment.getApplication()
        val folder = File(app.cacheDir, "outgoing")
        val before = folder.list()?.toSet().orEmpty()
        val uri = Uri.parse("content://peerdesk.fixture/document/never-written")
        Robolectric.setupContentProvider(TransferTestProvider::class.java, "peerdesk.fixture")
        for (name in listOf("", "../escape", "bad/name", "missing.txt")) {
            assertTrue(runCatching { app.namedShare(uri, name) }.isFailure)
        }
        assertEquals(before, folder.list()?.toSet().orEmpty())
    }
}
