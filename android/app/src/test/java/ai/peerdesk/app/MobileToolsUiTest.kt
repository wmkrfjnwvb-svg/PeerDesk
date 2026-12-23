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
        var file = "Design notes.pdf"
        var noLocations = false
        var history = false
        var finishDownload = false
        private val places = """{"type":"places","items":[{"label":"Documents","path":"/Documents"},{"label":"Downloads","path":"/Downloads"},{"label":"Studio","path":"/Users/studio"}]}"""
        fun end() { events.add("""{"type":"ended","message":"Session ended by the other computer"}""") }
        val actions = mutableListOf<Pair<String, String>>()
        override fun start(directory: String, server: String, code: String, password: String, terminal: Boolean): Long {
            events.add("""{"type":"ready"}""")
            events.add(if (terminal && history) {
                """{"type":"screen","text":"studio  ~  % pwd\n/Users/studio\n\nstudio  ~  % ls -1 Documents\nAssets\nDesign notes.pdf\nPrototypes\nRoadmap.md\n\nstudio  ~  % ","cursorRow":9,"cursorCol":13,"cursorVisible":true}"""
            } else if (terminal) """{"type":"screen","text":"studio  ~  %","cursorRow":0,"cursorCol":13,"cursorVisible":true}"""
                else if (noLocations) """{"type":"places","items":[]}""" else places)
            return 1L
        }
        override fun send(handle: Long, op: String, a: String, b: String, c: String): Boolean {
            actions += op to a
            when (op) {
                "list" -> if (a.endsWith("/Prototypes")) {
                    events.add("""{"type":"list","path":"/Documents/Prototypes","items":[]}""")
                } else events.add("""{"type":"list","path":"/Documents","items":[{"name":"Prototypes","dir":true,"size":0,"modified":0},{"name":"Assets","dir":true,"size":0,"modified":1782478800},{"name":"$file","dir":false,"size":5242880,"modified":1782420400},{"name":"Roadmap.md","dir":false,"size":32768,"modified":1782110000},{"name":"Studio assets.zip","dir":false,"size":31457280,"modified":1781859600},{"name":"Wireframes.png","dir":false,"size":240192,"modified":1781763200}]}""")
                "places" -> events.add(places)
                "download" -> if (finishDownload) {
                    val copy = java.io.File(c, b).apply { writeText("test") }
                    events.add("""{"type":"downloaded","path":"${copy.absolutePath}","name":"$b"}""")
                } else events.add("""{"type":"progress","done":1048576,"total":5242880}""")
                "cancel" -> events.add("""{"type":"error","message":"Transfer cancelled"}""")
            }
            return true
        }
        override fun poll(handle: Long): String? = events.removeFirstOrNull()
        override fun stop(handle: Long) { events.clear() }
    }

    private val peer = Peer()
    private fun show(terminal: Boolean, dark: Boolean = terminal) {
        val context: Application = RuntimeEnvironment.getApplication()
        val model = MobileToolModel(context, peer)
        app.setContent {
            MaterialTheme(colorScheme = if (dark) PeerDeskDarkColors else PeerDeskLightColors) {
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
        app.saveUiShot("tools-places")
        app.onNodeWithText("Documents").performClick()
        receive()
        assertTrue(peer.actions.contains("list" to "/Documents"))
        text(R.string.mt_upload).assertIsEnabled()
        app.saveUiShot("tools-files")
        app.onNodeWithText("Design notes.pdf").performClick()
        receive()
        text(R.string.mt_upload).assertDoesNotExist()
        app.saveUiShot("tools-progress")
        button(R.string.mt_close).performClick()
        text(R.string.mt_stop_title).assertIsDisplayed()
        app.saveUiShot("tools-stop")
        text(R.string.mt_continue).performClick()
        text(R.string.mt_cancel).performClick()
        receive()
        app.onNodeWithText("Transfer cancelled").assertIsDisplayed()
        app.saveUiShot("tools-cancelled")
        button(R.string.mt_dismiss).performClick()
        app.onNodeWithText("Transfer cancelled").assertDoesNotExist()
        button(R.string.mt_up).performClick()
        app.onNodeWithText("Documents").assertIsDisplayed()
        text(R.string.mt_upload).assertDoesNotExist()
    }

    @Test fun refreshingLocationsAndDiscardingADownloadRestoresTheListing() {
        peer.noLocations = true
        peer.finishDownload = true
        show(false)
        text(R.string.mt_no_locations).assertIsDisplayed()
        app.saveUiShot("tools-no-locations")
        text(R.string.mt_refresh).performClick()
        receive()
        app.onNodeWithText("Documents").performClick()
        receive()
        app.onNodeWithText(peer.file).performClick()
        receive()
        text(R.string.mt_save).assertIsEnabled()
        app.saveUiShot("tools-staged")
        text(R.string.mt_discard).performClick()
        text(R.string.mt_save).assertDoesNotExist()
        text(R.string.mt_upload).assertIsEnabled()
    }

    @Test fun refreshAndReturnFromAnEmptyDirectory() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        app.onNodeWithText("Prototypes").performClick()
        receive()
        text(R.string.mt_empty).assertIsDisplayed()
        text(R.string.mt_upload).assertIsEnabled()
        app.saveUiShot("tools-empty")
        button(R.string.mt_refresh).performClick()
        receive()
        assertEquals(2, peer.actions.count { it == ("list" to "/Documents/Prototypes") })
        button(R.string.mt_up).performClick()
        receive()
        app.onNodeWithText("Design notes.pdf").assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "zh-rCN-w320dp-h640dp-port-xhdpi")
    fun narrowFileListCanStartAndCancelALongName() {
        peer.file = "Quarterly review and budget — product research — 2026-12-18.xlsx"
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        app.saveUiShot("tools-narrow-zh")
        app.onNodeWithText(peer.file).performClick()
        receive()
        app.saveUiShot("tools-progress-zh")
        text(R.string.mt_cancel).performClick()
        receive()
        assertTrue(peer.actions.any { it.first == "cancel" })
        text(R.string.mt_upload).assertIsEnabled()
    }

    @Test
    @Config(qualifiers = "w812dp-h375dp-land-xhdpi")
    fun terminatedShellDisablesInputButKeepsTheLastPage() {
        show(true)
        app.saveUiShot("tools-keys-landscape")
        button(R.string.mt_send).assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
        app.onNodeWithText("Esc").performScrollTo().performClick()
        for (arrow in listOf(R.string.session_key_up, R.string.session_key_down,
            R.string.session_key_left, R.string.session_key_right)) {
            button(arrow).performScrollTo().assertWidthIsAtLeast(48.dp).performClick()
        }
        app.onNodeWithText("Ctrl+D").performScrollTo().performClick()
        button(R.string.mt_backspace).performScrollTo().performClick()
        assertEquals(
            listOf("\u001b", "\u001b[A", "\u001b[B", "\u001b[D", "\u001b[C", "\u0004", "\u007f"),
            peer.actions.filter { it.first == "input" }.map { it.second },
        )
        peer.end()
        receive()
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        app.onNodeWithText("Tab").assertIsNotEnabled()
        button(R.string.mt_send).assertIsNotEnabled()
        text(R.string.mt_ended).assertIsDisplayed()
        app.saveUiShot("tools-ended")
    }

    @Test
    @Config(qualifiers = "zh-rCN-w360dp-h720dp-port-xhdpi")
    fun lightTerminalCanUseImeToSubmit() {
        peer.history = true
        show(true, dark = false)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("ls")
        app.saveUiShot("tools-terminal-zh")
        input.performImeAction()
        assertTrue(peer.actions.contains("input" to "ls\r"))
    }

    @Test fun darkListingExposesFullNamesAndDownload() {
        show(false, dark = true)
        app.onNodeWithText("Documents").performClick()
        receive()
        button(R.string.mt_refresh).assertHeightIsAtLeast(48.dp).assertWidthIsAtLeast(48.dp)
        button(R.string.mt_up).assertHeightIsAtLeast(48.dp)
        button(R.string.mt_close).assertHeightIsAtLeast(48.dp)
        app.onNodeWithText(peer.file).assertHeightIsAtLeast(48.dp).assertHasClickAction()
        app.saveUiShot("tools-files-dark")
    }

    @Test fun interruptNeverSendsAnUnsubmittedPrivateDraft() {
        peer.history = true
        show(true)
        app.onNodeWithText("studio  ~  %", substring = true).assertIsDisplayed()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("cd Documents")
        app.saveUiShot("tools-terminal")
        button(R.string.mt_send).performClick()
        assertTrue(peer.actions.contains("input" to "cd Documents\r"))
        button(R.string.mt_hide).performClick()
        text(R.string.mt_hidden).assertIsDisplayed()
        app.saveUiShot("tools-hidden")
        input.performTextInput("unsent-draft")
        app.saveUiShot("tools-masked")
        app.onNodeWithText("Tab").performClick()
        app.onNodeWithText("Ctrl+C").performClick()
        assertEquals(listOf("cd Documents\r", "\t", "\u0003"), peer.actions.filter { it.first == "input" }.map { it.second })
        app.onNodeWithText("Tab").assertWidthIsAtLeast(48.dp)
        button(R.string.mt_unhide).performClick()
        input.performTextInput("dir")
        app.onNodeWithText("Tab").performClick()
        assertEquals("dir\t", peer.actions.last { it.first == "input" }.second)
    }
}
