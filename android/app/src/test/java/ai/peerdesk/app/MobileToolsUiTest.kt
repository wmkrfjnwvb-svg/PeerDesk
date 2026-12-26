package ai.peerdesk.app

import android.app.Application
import android.graphics.Insets
import android.os.Looper
import android.view.WindowInsets
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.DpSize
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

    internal class Peer : ToolConnection {
        private val events = ArrayDeque<String>()
        var file = "Design notes.pdf"
        var noLocations = false
        var history = false
        var sessions = 0
        val sizes = mutableListOf<Pair<Int, Int>>()
        var finishDownload = false
        private val places = """{"type":"places","items":[{"label":"Documents","path":"/Documents"},{"label":"Downloads","path":"/Downloads"},{"label":"Studio","path":"/Users/studio"}]}"""
        fun end() { events.add("""{"type":"ended","message":"Session ended by the other computer"}""") }
        val actions = mutableListOf<Pair<String, String>>()
        override fun start(directory: String, server: String, code: String, password: String, terminal: Boolean): Long {
            sessions++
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
                "resize" -> sizes += a.toInt() to b.toInt()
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
    private lateinit var tools: MobileToolModel
    private val viewport = mutableStateOf<DpSize?>(null)
    private fun show(terminal: Boolean, dark: Boolean = terminal) {
        val context: Application = RuntimeEnvironment.getApplication()
        val model = MobileToolModel(context, peer, kotlinx.coroutines.Dispatchers.Main.immediate) { uri ->
            SelectedDocument(uri, requireNotNull(uri.lastPathSegment), 183_172L)
        }
        tools = model
        app.setContent {
            MaterialTheme(colorScheme = if (dark) PeerDeskDarkColors else PeerDeskLightColors) {
                androidx.compose.material3.Surface(
                    modifier = viewport.value?.let { Modifier.size(it) } ?: Modifier,
                    color = MaterialTheme.colorScheme.background,
                ) {
                    MobileToolsScreen("", "123456789", "fixture", terminal, model = model, onSwitch = {}, onClose = {})
                }
            }
        }
        receive()
    }

    private fun receive() {
        app.waitForIdle()
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(110))
        app.mainClock.advanceTimeBy(128)
        app.waitForIdle()
    }

    private fun button(label: Int) = app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(label))
    private fun text(label: Int) = app.onNodeWithText(RuntimeEnvironment.getApplication().getString(label))

    // Dispatch Android insets to the real Compose host. No system keyboard runs in Robolectric.
    private fun insets(ime: Int = 0) {
        val view = (app.onRoot().fetchSemanticsNode().root as ViewRootForTest).view
        app.runOnIdle {
            val dp = view.resources.displayMetrics.density.toInt()
            view.dispatchApplyWindowInsets(WindowInsets.Builder()
                .setInsets(WindowInsets.Type.statusBars(), Insets.of(0, 24 * dp, 0, 0))
                .setInsets(WindowInsets.Type.navigationBars(), Insets.of(0, 0, 40 * dp, 0))
                .setInsets(WindowInsets.Type.ime(), Insets.of(0, 0, 0, ime * dp))
                .setVisible(WindowInsets.Type.ime(), ime > 0)
                .build())
        }
        receive()
    }

    @Test
    @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun landscapeImeLeavesThePromptAndDraftVisible() {
        show(true)
        insets()
        val normal = peer.sizes.last()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("pwd")
        insets(176)
        app.saveUiShot("tools-terminal-ime")
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        input.assertIsDisplayed().assertIsFocused().assertTextContains("pwd")
        button(R.string.mt_send).assertHeightIsAtLeast(48.dp)
        assertTrue(peer.sizes.last().second in 2 until normal.second)
        input.performImeAction()
        assertTrue(peer.actions.contains("input" to "pwd\r"))
        insets()
        assertEquals(normal, peer.sizes.last())
        app.saveUiShot("tools-terminal-landscape")
        insets(176)
        peer.end()
        receive()
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        button(R.string.mt_close).assertIsDisplayed()
    }

    @Test
    @Config(qualifiers = "zh-rCN-w568dp-h280dp-land-xhdpi")
    fun landscapeFilesRemainBrowsableAfterCancellation() {
        show(false)
        insets()
        app.onNodeWithText("Documents").performClick()
        receive()
        app.saveUiShot("tools-files-landscape")
        app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(peer.file))
        app.onNodeWithText(peer.file).performClick()
        receive()
        app.saveUiShot("tools-transfer-landscape")
        text(R.string.mt_cancel).assertIsDisplayed().performClick()
        receive()
        app.saveUiShot("tools-cancel-landscape")
        text(R.string.mt_upload).assertIsEnabled().assertIsDisplayed()
        app.onNode(hasScrollToIndexAction()).performScrollToIndex(0)
        app.onNodeWithText("Prototypes").assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
        receive()
        text(R.string.mt_empty).assertIsDisplayed()
        button(R.string.mt_up).performClick()
        receive()
        app.onNodeWithText("Prototypes").assertIsDisplayed()
    }

    // MainActivity handles rotation without recreation. Resize the same composition in place.
    @Test
    @Config(qualifiers = "w720dp-h800dp-port-xhdpi")
    fun rotatingTerminalKeepsTheSameSessionAndMaskedDraft() {
        val portrait = DpSize(320.dp, 640.dp)
        viewport.value = portrait
        show(true)
        val initial = peer.sizes.last()
        button(R.string.mt_hide).performClick()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("unsent")
        app.runOnIdle { viewport.value = DpSize(640.dp, 320.dp) }
        receive()
        val landscape = peer.sizes.last()
        assertTrue(landscape.first > initial.first && landscape.second < initial.second)
        input.assertIsFocused()
        button(R.string.mt_unhide).assertIsDisplayed()
        app.onNodeWithText("Tab").performClick()
        app.runOnIdle { viewport.value = portrait }
        receive()
        button(R.string.mt_send).performClick()
        assertEquals(initial, peer.sizes.last())
        assertEquals(listOf("\t", "unsent\r"), peer.actions.filter { it.first == "input" }.map { it.second })
        assertEquals(1, peer.sessions)
    }

    @Test
    @Config(qualifiers = "w720dp-h800dp-port-xhdpi")
    fun rotatingAFileTransferKeepsTheFolderAndCancelAction() {
        viewport.value = DpSize(320.dp, 640.dp)
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        app.onNodeWithText(peer.file).performClick()
        receive()
        app.runOnIdle { viewport.value = DpSize(640.dp, 320.dp) }
        receive()
        app.onNodeWithText("/Documents").assertIsDisplayed()
        text(R.string.mt_cancel).assertIsDisplayed().performClick()
        receive()
        app.runOnIdle { viewport.value = DpSize(320.dp, 640.dp) }
        receive()
        text(R.string.mt_upload).assertIsEnabled()
        app.onNodeWithText(peer.file).assertIsDisplayed()
        assertEquals(1, peer.sessions)
        assertEquals(1, peer.actions.count { it.first == "download" })
    }

    @Test
    fun narrowTerminalKeepsCloseAndMenuTargetsAtLargeType() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            viewport.value = DpSize(320.dp, 300.dp)
            show(true)
            text(R.string.mt_ready).assertIsDisplayed()
            button(R.string.mt_close).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
            button(R.string.mt_larger).assertWidthIsAtLeast(48.dp)
            app.runOnIdle { viewport.value = DpSize(320.dp, 240.dp) }
            button(R.string.mt_send).assertIsDisplayed().assertHeightIsAtLeast(48.dp)
            app.onNode(hasSetTextAction()).assertIsDisplayed()
            button(R.string.workspace_menu).performClick()
            app.runOnIdle { viewport.value = DpSize(248.dp, 300.dp) }
            button(R.string.workspace_end).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
            button(R.string.workspace_back).assertWidthIsAtLeast(48.dp)
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test
    @Config(qualifiers = "w640dp-h320dp-land-xhdpi")
    fun landscapeLargeTypeLeavesRoomForTheListingAndExport() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            peer.finishDownload = true
            show(false)
            insets()
            app.onNodeWithText("Documents").performClick()
            receive()
            button(R.string.mt_upload).assertHeightIsAtLeast(48.dp).assertIsDisplayed()
            app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(peer.file))
            app.onNodeWithText(peer.file).performClick()
            receive()
            app.saveUiShot("tools-export-landscape")
            text(R.string.mt_save).assertIsEnabled().assertIsDisplayed()
            text(R.string.mt_discard).assertIsDisplayed().performClick()
            app.onNodeWithText(peer.file).assertIsDisplayed()
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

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

    @Test fun unsentCommandSurvivesCancelledCloseAndSwitch() {
        show(true)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("echo draft")
        button(R.string.mt_close).performClick()
        text(R.string.mt_discard_title).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        input.assertTextContains("echo draft")
        button(R.string.workspace_menu).performClick()
        val context = RuntimeEnvironment.getApplication()
        app.onNodeWithContentDescription(context.getString(
            R.string.workspace_switch, context.getString(R.string.device_files)
        )).performClick()
        text(R.string.mt_switch_draft).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        button(R.string.workspace_end).performClick()
        text(R.string.mt_discard_close).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        input.assertTextContains("echo draft")
        assertTrue(peer.actions.none { it.first == "input" })
        assertEquals(1, peer.sessions)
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

    @Test fun fileSelectionRejectsNonProviderUrisAndInvalidNames() {
        show(false)
        app.runOnIdle {
            tools.selectDocuments(listOf(android.net.Uri.parse("file:///a"), android.net.Uri.parse("content://fixture/..")))
        }
        app.waitUntil(5_000) { !tools.readingSelection }
        assertTrue(tools.documents.isEmpty())
        assertTrue(peer.actions.none { it.first == "upload" })
        text(R.string.workspace_revoked).assertIsDisplayed()
    }

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-hdpi")
    fun toolFilesPhonePortrait() = toolFiles("PhonePortrait")

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun toolFilesPhoneLandscape() = toolFiles("PhoneLandscape")

    @Test @Config(qualifiers = "zh-rCN-w820dp-h1180dp-port-hdpi")
    fun toolFilesPadPortrait() = toolFiles("PadPortrait")

    @Test @Config(qualifiers = "zh-rCN-w1180dp-h820dp-land-hdpi")
    fun toolFilesPadLandscape() = toolFiles("PadLandscape")

    private fun toolFiles(size: String) {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        val local = listOf("项目概览.pdf", "设计规范.zip", "会议记录.txt").map {
            android.net.Uri.parse("content://fixture/$it")
        }
        app.runOnIdle { tools.selectDocuments(local + local.first()) }
        app.waitUntil(5_000) { tools.documents.size == 3 }
        app.saveUiShot("files-$size")
        if (size == "PhonePortrait") text(R.string.workspace_local).performClick()
        app.onNodeWithText("项目概览.pdf").assertIsDisplayed()
        app.saveUiShot("files-local-$size")
        app.onNodeWithText("项目概览.pdf").performClick()
        text(R.string.mt_cancel).performClick()
        assertTrue(peer.actions.none { it.first == "upload" })
        if (size == "PhonePortrait") text(R.string.workspace_remote).performClick()
        button(R.string.mt_refresh).assertIsDisplayed()
        app.onNodeWithText(peer.file).performClick()
        receive()
        app.saveUiShot("progress-$size")
        button(R.string.workspace_menu).performClick()
        app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(
            R.string.workspace_switch, RuntimeEnvironment.getApplication().getString(R.string.device_control)
        )).assertIsNotEnabled()
        button(R.string.workspace_back).performClick()
        text(R.string.mt_cancel).performClick()
        receive()
        assertTrue(peer.actions.any { it.first == "cancel" })
        button(R.string.mt_dismiss).performClick()
        button(R.string.workspace_menu).performClick()
        button(R.string.workspace_rotate).assertIsDisplayed()
        app.saveUiShot("files-menu-$size")
        button(R.string.workspace_back).performClick()
        button(R.string.mt_refresh).assertIsDisplayed()
    }

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-hdpi")
    fun toolShellPhonePortrait() = toolShell("PhonePortrait")

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun toolShellPhoneLandscape() = toolShell("PhoneLandscape")

    @Test @Config(qualifiers = "zh-rCN-w820dp-h1180dp-port-hdpi")
    fun toolShellPadPortrait() = toolShell("PadPortrait")

    @Test @Config(qualifiers = "zh-rCN-w1180dp-h820dp-land-hdpi")
    fun toolShellPadLandscape() = toolShell("PadLandscape")

    private fun toolShell(size: String) {
        peer.history = true
        show(true, dark = false)
        app.saveUiShot("terminal-$size")
        button(R.string.mt_larger).assertIsDisplayed().performClick()
        receive()
        button(R.string.mt_smaller).assertIsDisplayed().performClick()
        button(R.string.workspace_menu).performClick()
        app.saveUiShot("terminal-menu-$size")
        app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(
            R.string.workspace_switch, RuntimeEnvironment.getApplication().getString(R.string.device_files)
        )).performClick()
        text(R.string.workspace_warn).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        button(R.string.workspace_back).performClick()
        button(R.string.mt_larger).assertIsDisplayed()
        assertEquals(1, peer.sessions)
    }
}
