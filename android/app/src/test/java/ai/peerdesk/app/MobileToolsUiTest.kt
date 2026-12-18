package ai.peerdesk.app

import android.app.Application
import android.os.Looper
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.time.Duration

/** Only replace the native network peer. The screen, modal, event pump and file model are real. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w375dp-h812dp-port-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class MobileToolsUiTest {
    @get:Rule val app = createComposeRule()

    private class Peer : ToolConnection {
        private val events = ArrayDeque<String>()
        val actions = mutableListOf<Pair<String, String>>()
        override fun start(directory: String, server: String, code: String, password: String, terminal: Boolean): Long {
            events.add("""{"type":"ready"}""")
            events.add(if (terminal) """{"type":"screen","text":"studio  ~  %","cursorRow":0,"cursorCol":13,"cursorVisible":true}"""
                else """{"type":"places","items":[{"label":"Documents","path":"/Documents"}]}""")
            return 1L
        }
        override fun send(handle: Long, op: String, a: String, b: String, c: String): Boolean {
            actions += op to a
            when (op) {
                "list" -> events.add("""{"type":"list","path":"/Documents","items":[{"name":"Prototypes","dir":true,"size":0,"modified":0},{"name":"Design notes.pdf","dir":false,"size":5242880,"modified":0}]}""")
                "download" -> events.add("""{"type":"progress","done":1048576,"total":5242880}""")
                "cancel" -> events.add("""{"type":"error","message":"Transfer cancelled"}""")
            }
            return true
        }
        override fun poll(handle: Long): String? = events.removeFirstOrNull()
        override fun stop(handle: Long) { events.clear() }
    }

    private val peer = Peer()
    private fun show(terminal: Boolean) {
        val context: Application = RuntimeEnvironment.getApplication()
        val model = MobileToolModel(context, peer)
        app.setContent {
            MaterialTheme(colorScheme = if (terminal) PeerDeskDarkColors else PeerDeskLightColors) {
                androidx.compose.material3.Surface(color = MaterialTheme.colorScheme.background) {
                    MobileToolsScreen("", "123456789", "fixture", terminal, model = model, onClose = {})
                }
            }
        }
        receive()
    }

    private fun receive() {
        app.waitForIdle()
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(110))
        app.waitForIdle()
    }

    private fun button(label: Int) = app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(label))
    private fun text(label: Int) = app.onNodeWithText(RuntimeEnvironment.getApplication().getString(label))

    @Test fun fileBrowserCancelReturnsToTheSameListing() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        assertTrue(peer.actions.contains("list" to "/Documents"))
        text(R.string.mt_upload).assertIsEnabled()
        app.saveUiShot("tools-files")
        app.onNodeWithText("Design notes.pdf").performClick()
        receive()
        text(R.string.mt_upload).assertDoesNotExist()
        button(R.string.mt_close).performClick()
        text(R.string.mt_stop_title).assertIsDisplayed()
        text(R.string.mt_continue).performClick()
        text(R.string.mt_cancel).performClick()
        receive()
        app.onNodeWithText("Transfer cancelled").assertIsDisplayed()
        button(R.string.mt_up).performClick()
        app.onNodeWithText("Documents").assertIsDisplayed()
        text(R.string.mt_upload).assertDoesNotExist()
    }

    @Test fun interruptNeverSendsAnUnsubmittedPrivateDraft() {
        show(true)
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("pwd")
        button(R.string.mt_send).performClick()
        assertTrue(peer.actions.contains("input" to "pwd\r"))
        button(R.string.mt_hide).performClick()
        input.performTextInput("unsent-draft")
        app.onNodeWithText("Tab").performClick()
        app.onNodeWithText("Ctrl+C").performClick()
        assertEquals(listOf("pwd\r", "\t", "\u0003"), peer.actions.filter { it.first == "input" }.map { it.second })
        app.onNodeWithText("Tab").assertWidthIsAtLeast(48.dp)
        app.saveUiShot("tools-terminal")
    }
}
