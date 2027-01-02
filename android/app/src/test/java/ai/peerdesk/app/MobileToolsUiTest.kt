package ai.peerdesk.app

import android.app.Application
import android.graphics.Insets
import android.os.Looper
import android.view.WindowInsets
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.text.TextLayoutResult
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
        var waitingForShell = false
        fun output(lines: Int) {
            val buffer = (1..lines).joinToString("\n") { "line $it   processing" } + "\n$ "
            events.add(org.json.JSONObject().put("type", "screen").put("text", buffer)
                .put("historyRows", lines - 7).put("cursorRow", 7).put("cursorCol", 2)
                .put("cursorVisible", true).toString())
        }
        fun firstFrame() { events.add("""{"type":"screen","text":"$ ","cursorVisible":true}""") }
        var sessions = 0
        val sizes = mutableListOf<Pair<Int, Int>>()
        var finishDownload = false
        var deepFolders = false
        var rejectNextInput = false
        private val places = """{"type":"places","items":[{"label":"Documents","path":"/Documents"},{"label":"Downloads","path":"/Downloads"},{"label":"Studio","path":"/Users/studio"}]}"""
        fun end() { events.add("""{"type":"ended","message":"Session ended by the other computer"}""") }
        val actions = mutableListOf<Pair<String, String>>()
        override fun start(directory: String, server: String, code: String, password: String, relay: String, pin: String, terminal: Boolean): Long {
            sessions++
            events.add("""{"type":"ready"}""")
            if (terminal && waitingForShell) return 1L
            events.add(if (terminal && history) {
                """{"type":"screen","text":"studio  ~  % pwd\n/Users/studio\n\nstudio  ~  % ls -1 Documents\nAssets\nDesign notes.pdf\nPrototypes\nRoadmap.md\n\nstudio  ~  % ","cursorRow":9,"cursorCol":13,"cursorVisible":true}"""
            } else if (terminal) """{"type":"screen","text":"studio  ~  %","cursorRow":0,"cursorCol":13,"cursorVisible":true}"""
                else if (noLocations) """{"type":"places","items":[]}""" else places)
            return 1L
        }
        val tickets = mutableListOf<String>()
        fun askCredential() { events.add("""{"type":"credential_needed"}""") }
        override fun credential(handle: Long, ticket: String) { tickets += ticket }
        override fun send(handle: Long, op: String, a: String, b: String, c: String): Boolean {
            if (op == "input" && rejectNextInput) {
                rejectNextInput = false
                return false
            }
            actions += op to a
            when (op) {
                "resize" -> sizes += a.toInt() to b.toInt()
                "list" -> if (deepFolders && a == "/Documents/Assets") {
                    events.add("""{"type":"list","path":"/Documents/Assets","items":[{"name":"Textures","dir":true,"size":0,"modified":0}]}""")
                } else if (deepFolders && a == "/Documents/Assets/Textures") {
                    events.add("""{"type":"list","path":"/Documents/Assets/Textures","items":[]}""")
                } else if (a.endsWith("/Prototypes")) {
                    events.add("""{"type":"list","path":"/Documents/Prototypes","items":[]}""")
                } else events.add("""{"type":"list","path":"/Documents","items":[{"name":"Prototypes","dir":true,"size":0,"modified":0},{"name":"Assets","dir":true,"size":0,"modified":1782478800},{"name":"$file","dir":false,"size":5242880,"modified":1782420400},{"name":"Roadmap.md","dir":false,"size":32768,"modified":1782110000},{"name":"Studio assets.zip","dir":false,"size":31457280,"modified":1781859600},{"name":"Wireframes.png","dir":false,"size":240192,"modified":1781763200}]}""")
                "places" -> events.add(places)
                "download" -> if (finishDownload) {
                    val copy = java.io.File(c, b).apply { writeText("test") }
                    events.add("""{"type":"downloaded","path":"${copy.absolutePath}","name":"$b"}""")
                } else events.add("""{"type":"progress","done":1048576,"total":5242880}""")
                "upload" -> events.add("""{"type":"uploaded","name":"$c"}""")
                "mkdir" -> events.add("""{"type":"created","name":"$b"}""")
                "cancel" -> events.add("""{"type":"error","message":"Transfer cancelled"}""")
            }
            return true
        }
        override fun poll(handle: Long): String? = events.removeFirstOrNull()
        override fun stop(handle: Long) { events.clear() }
    }

    private val peer = Peer()
    private var closed = 0
    private var switched: DeviceAction? = null
    private lateinit var tools: MobileToolModel
    private val viewport = mutableStateOf<DpSize?>(null)

    /** 会话开久了再切到文件、终端：旧授权被拒绝，核心来要新的，必须回话，不能让它干等。 */
    @Test fun anExpiredGrantIsRenewedForToolsAndAlwaysAnswered() {
        for (fresh in listOf("p1." + "c".repeat(64), null)) {
            val host = Peer()
            val model = MobileToolModel(RuntimeEnvironment.getApplication(), host)
            if (fresh != null) model.onCredential = { reply -> reply(fresh) }
            app.runOnIdle { model.open("server", "123456789", "p0." + "a".repeat(64), false) }
            host.askCredential()
            app.waitUntil(5_000) {
                org.robolectric.shadows.ShadowLooper.idleMainLooper(100, java.util.concurrent.TimeUnit.MILLISECONDS)
                host.tickets.isNotEmpty()
            }
            assertEquals(listOf(fresh.orEmpty()), host.tickets)
            app.runOnIdle { model.close() }
        }
    }

    @Test fun fileNoticeOnlyOpensThePickerForTheConfirmedUseAndCurrentPath() {
        val model = MobileToolModel(RuntimeEnvironment.getApplication(), peer)
        var path by mutableStateOf("/first")
        var opens = 0
        lateinit var request: (DocumentUse, () -> Unit) -> Unit
        app.setContent {
            MaterialTheme(colorScheme = PeerDeskLightColors) {
                request = rememberDocumentNotice(model, path, null)
            }
        }
        for (use in DocumentUse.entries) {
            fun choose() = app.runOnIdle { request(use) { opens++ } }
            val previous = opens
            choose()
            text(use.message).assertIsDisplayed()
            text(R.string.mt_cancel).performClick()
            choose()
            app.runOnIdle { path += "/changed" }
            text(use.message).assertDoesNotExist()
            app.runOnIdle { assertEquals(previous, opens) }
            choose()
            text(R.string.privacy_continue).performClick()
            app.runOnIdle { assertEquals(previous + 1, opens) }
            choose()
            text(use.message).assertDoesNotExist()
            app.runOnIdle { assertEquals(previous + 2, opens) }
        }
    }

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
                    MobileToolsScreen("", "123456789", "fixture", terminal, model = model, onSwitch = { switched = it }, onClose = { closed++ })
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
    fun scrollbackRetainsTheReadingPositionUntilReturningToThePrompt() {
        show(true)
        insets()
        peer.output(90)
        receive()
        val viewport = app.onNodeWithTag("terminal-viewport")
        fun position() = viewport.fetchSemanticsNode().config[SemanticsProperties.VerticalScrollAxisRange].value()
        app.onNodeWithTag("terminal-scrollbar").assertIsDisplayed()
        app.onNodeWithTag("terminal-cursor").assertIsDisplayed()
        val live = position()
        viewport.performTouchInput { swipeDown() }
        button(R.string.mt_follow_output).assertIsDisplayed()
        val older = position()
        assertTrue(older < live)
        peer.output(98)
        receive()
        assertEquals(older, position(), 1f)
        app.saveUiShot("terminal-scrollback")
        button(R.string.mt_follow_output).performClick()
        app.onNodeWithTag("terminal-cursor").assertIsDisplayed()
        assertTrue(position() > live)
        app.onNodeWithTag("terminal-scrollbar").performTouchInput { swipeUp() }
        button(R.string.mt_follow_output).assertIsDisplayed()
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
        button(R.string.mt_send).performScrollTo().assertHeightIsAtLeast(48.dp)
        app.onNodeWithTag("terminal-screen").assertHeightIsAtLeast(116.dp)
        assertTrue(peer.sizes.last().second in 6 until normal.second)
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

    @Test @Config(qualifiers = "zh-rCN-w568dp-h320dp-land-xhdpi")
    fun smallLandscapeTerminalUsesTheHeightAboveTheKeyboardAndSearchIncludesHistory() {
        show(true)
        insets()
        peer.output(100)
        receive()
        app.onNodeWithTag("terminal-screen").assertHeightIsAtLeast(244.dp)
        button(R.string.mt_terminal_tools).performClick()
        button(R.string.cloud_find).performClick()
        app.onNode(isFocused() and hasSetTextAction()).performTextInput("line 14 ")
        receive()
        app.onNodeWithTag("terminal-cursor").assertIsNotDisplayed()
        app.saveUiShot("terminal-find-history")
        button(R.string.pocket_end_find).performClick()
        insets(192)
        app.onNodeWithTag("terminal-screen").assertHeightIsAtLeast(100.dp)
        app.onNodeWithTag("terminal-cursor").assertIsDisplayed()
        button(R.string.mt_send).performScrollTo().assertIsDisplayed()
        assertTrue(peer.actions.none { it.first == "input" })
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
        button(R.string.mt_hide).performScrollTo().performClick()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("unsent")
        app.runOnIdle { viewport.value = DpSize(640.dp, 320.dp) }
        receive()
        val landscape = peer.sizes.last()
        assertTrue(landscape.first > initial.first && landscape.second < initial.second)
        input.assertIsFocused()
        button(R.string.mt_unhide).performScrollTo().assertIsDisplayed()
        app.onNodeWithText("Tab").performScrollTo().performClick()
        app.runOnIdle { viewport.value = portrait }
        receive()
        app.onNode(hasSetTextAction()).performImeAction()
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
            button(R.string.mt_close).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
            app.runOnIdle { viewport.value = DpSize(320.dp, 240.dp) }
            button(R.string.mt_send).performScrollTo().assertIsDisplayed().assertHeightIsAtLeast(48.dp)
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

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-xhdpi")
    fun createFolderRequiresConfirmationAndRefreshesOnlyTheCurrentListing() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        text(R.string.cloud_folder).assertHeightIsAtLeast(48.dp).performClick()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("../illegal")
        text(R.string.cloud_create).assertIsNotEnabled()
        input.performTextReplacement("Assets")
        text(R.string.cloud_create).assertIsNotEnabled()
        input.performTextReplacement("资料")
        text(R.string.cloud_create).assertIsEnabled()
        app.saveUiShot("files-new-folder")
        assertTrue(peer.actions.none { it.first == "mkdir" })
        text(R.string.cloud_create).performClick()
        receive()
        assertEquals(listOf("mkdir" to "/Documents", "list" to "/Documents"), peer.actions.takeLast(2))
        app.onNodeWithText("已新建 资料").assertIsDisplayed()
        app.runOnIdle { tools.createFolder("/Other", "wrong") }
        assertEquals(1, peer.actions.count { it.first == "mkdir" })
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

    @Test fun historyTracksPickedDocumentsInsteadOfDeletedStagingFiles() {
        val provider = org.robolectric.Robolectric.setupContentProvider(
            TransferTestProvider::class.java, "peerdesk.fixture")
        val original = android.net.Uri.parse("content://peerdesk.fixture/document/Original.txt")
        val destination = android.net.Uri.parse("content://peerdesk.fixture/document/Renamed.txt")
        provider.file(original).writeText("sample")
        peer.finishDownload = true
        show(false)
        val results = mutableListOf<Triple<String, Boolean, android.net.Uri?>>()
        app.onNodeWithText("Documents").performClick()
        receive()
        app.runOnIdle {
            tools.onCompleted = { name, upload, uri -> results.add(Triple(name, upload, uri)) }
            tools.upload(original)
        }
        app.waitUntil(5000) {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(75))
            results.size == 1 || tools.notice?.error == true
        }
        assertEquals(1, results.size)
        receive()
        app.onNodeWithText(peer.file).performClick()
        receive()
        app.runOnIdle {
            tools.save(null)
            assertEquals(1, results.size)
            tools.save(destination)
        }
        app.waitUntil(5000) {
            shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(75))
            results.size == 2 || tools.notice?.error == true
        }
        assertEquals(Triple("Original.txt", true, original), results.first())
        assertEquals(Triple("Renamed.txt", false, destination), results.last())
        assertEquals("sample", provider.file(original).readText())
        assertEquals("test", provider.file(destination).readText())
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

    @Test fun shellWaitsForFirstFrameBeforeAcceptingCommandsAndChangingSize() {
        peer.waitingForShell = true
        show(true)
        receive()
        text(R.string.mt_wait).assertIsDisplayed()
        button(R.string.mt_send).assertIsNotEnabled()
        app.onNodeWithText("Tab").assertIsNotEnabled()
        assertTrue(peer.actions.isEmpty())
        app.saveUiShot("terminal-awaiting-host")
        peer.firstFrame()
        receive()
        app.onNodeWithText("123 456 789").assertIsDisplayed()
        button(R.string.mt_send).assertIsEnabled()
        assertTrue(peer.sizes.isNotEmpty())
    }

    @Test
    @Config(qualifiers = "w812dp-h375dp-land-xhdpi")
    fun terminatedShellDisablesInputButKeepsTheLastPage() {
        show(true)
        app.saveUiShot("tools-keys-landscape")
        button(R.string.mt_send).performScrollTo().assertWidthIsAtLeast(48.dp).assertHeightIsAtLeast(48.dp)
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
        button(R.string.mt_hide).performScrollTo().performClick()
        app.onNode(hasSetTextAction()).performTextInput("discard pending private draft")
        peer.end()
        receive()
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        app.onNodeWithText("discard pending private draft").assertDoesNotExist()
        app.onNodeWithTag("terminal-cursor").assertDoesNotExist()
        app.onNode(hasSetTextAction()).assertDoesNotExist()
        app.onNodeWithText("Tab").assertDoesNotExist()
        button(R.string.mt_send).assertDoesNotExist()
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

    @Test @Config(qualifiers = "zh-rCN-w390dp-h844dp-port-xhdpi")
    fun inlineCommandWrapsBehindPromptAndRequiresReturnAfterMultilinePaste() {
        peer.history = true
        show(true, dark = false)
        val editor = app.onNode(hasSetTextAction())
        editor.assert(hasAnyAncestor(hasTestTag("terminal-screen")))
        val command = "echo " + "中文".repeat(28)
        editor.performTextInput(command)
        editor.assertHeightIsAtLeast(36.dp)
        val bottom = app.onNodeWithTag("terminal-screen").getBoundsInRoot().bottom
        assertTrue(editor.getBoundsInRoot().bottom <= bottom)
        app.saveUiShot("terminal-inline-wrap")
        editor.performTextInput("\n\u0003pwd")
        text(R.string.cloud_paste_title).assertIsDisplayed()
        text(R.string.cloud_paste).performClick()
        assertTrue(peer.actions.none { it.first == "input" })
        editor.assertTextContains("$command pwd")
        editor.performImeAction()
        assertEquals(listOf("$command pwd\r"), peer.actions.filter { it.first == "input" }.map { it.second })
    }

    @Test @Config(qualifiers = "zh-rCN-w360dp-h800dp-port-xhdpi")
    fun terminalSearchCyclesVisibleOutputWithoutSendingOrChangingTheDraft() {
        peer.history = true
        show(true, dark = false)
        app.onNode(hasSetTextAction()).performTextInput("draft")
        button(R.string.cloud_find).performClick()
        val find = app.onNode(hasSetTextAction() and isFocused())
        find.performTextInput("STUDIO")
        app.onNodeWithText("1 / 4").assertIsDisplayed()
        button(R.string.pocket_prev_match).assertHeightIsAtLeast(48.dp).performClick()
        app.onNodeWithText("4 / 4").assertIsDisplayed()
        button(R.string.pocket_next_match).performClick()
        app.onNodeWithText("1 / 4").assertIsDisplayed()
        app.onNodeWithText("Ctrl+C").assertDoesNotExist()
        app.saveUiShot("mobile-terminal-find")
        find.performTextReplacement("missing")
        app.onNodeWithText("0 / 0").assertIsDisplayed()
        button(R.string.pocket_next_match).assertDoesNotExist()
        button(R.string.pocket_end_find).performClick()
        app.onNode(hasSetTextAction()).assertTextContains("draft")
        assertTrue(peer.actions.none { it.first == "input" })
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
        app.onNode(hasSetTextAction()).performImeAction()
        assertTrue(peer.actions.contains("input" to "cd Documents\r"))
        button(R.string.mt_hide).performScrollTo().performClick()
        app.onNode(hasSetTextAction()).assertContentDescriptionEquals(RuntimeEnvironment.getApplication().getString(R.string.mt_hidden))
        app.saveUiShot("tools-hidden")
        input.performTextInput("unsent-draft")
        app.saveUiShot("tools-masked")
        app.onNodeWithText("Tab").performScrollTo().performClick()
        app.onNodeWithText("Ctrl+C").performScrollTo().performClick()
        assertEquals(listOf("cd Documents\r", "\t", "\u0003"), peer.actions.filter { it.first == "input" }.map { it.second })
        app.onNodeWithText("Tab").performScrollTo().assertWidthIsAtLeast(48.dp)
        button(R.string.mt_unhide).performScrollTo().performClick()
        input.performTextInput("dir")
        app.onNodeWithText("Tab").performScrollTo().performClick()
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
        if (size == "PhonePortrait") button(R.string.workspace_menu).performClick()
        app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(
            R.string.workspace_switch, RuntimeEnvironment.getApplication().getString(R.string.device_control)
        )).assertIsNotEnabled()
        if (size == "PhonePortrait") button(R.string.workspace_back).performClick()
        text(R.string.mt_cancel).performClick()
        receive()
        assertTrue(peer.actions.any { it.first == "cancel" })
        button(R.string.mt_dismiss).performClick()
        if (size == "PhonePortrait") button(R.string.workspace_menu).performClick()
        button(R.string.workspace_rotate).assertIsDisplayed()
        app.saveUiShot("files-menu-$size")
        if (size == "PhonePortrait") button(R.string.workspace_back).performClick()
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

    @OptIn(ExperimentalTestApi::class)
    private fun toolShell(size: String) {
        peer.history = true
        show(true, dark = false)
        app.saveUiShot("terminal-$size")
        if (size == "PhoneLandscape") button(R.string.mt_terminal_tools).performClick()
        button(R.string.mt_larger).assertIsDisplayed().performClick()
        receive()
        button(R.string.mt_smaller).assertIsDisplayed().performClick()
        if (size == "PhonePortrait") button(R.string.workspace_menu).performClick()
        app.saveUiShot("terminal-menu-$size")
        if (size == "PhoneLandscape") app.onNode(isPopup()).performKeyInput { pressKey(androidx.compose.ui.input.key.Key.Escape) }
        app.onNodeWithContentDescription(RuntimeEnvironment.getApplication().getString(
            R.string.workspace_switch, RuntimeEnvironment.getApplication().getString(R.string.device_files)
        )).performClick()
        text(R.string.workspace_warn).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        if (size == "PhonePortrait") button(R.string.workspace_back).performClick()
        if (size == "PhoneLandscape") button(R.string.mt_terminal_tools).performClick()
        button(R.string.mt_larger).assertIsDisplayed()
        assertEquals(1, peer.sessions)
    }

    @Test @Config(qualifiers = "zh-rCN-w568dp-h280dp-land-xhdpi")
    fun compactLandscapePreservesBothSidesOfTheFileBrowser() {
        show(false)
        insets()
        app.onNodeWithText("Documents").performClick()
        receive()
        text(R.string.workspace_local).assertIsDisplayed().performClick()
        text(R.string.workspace_choose).assertIsDisplayed().assertIsEnabled()
        val doc = android.net.Uri.parse("content://fixture/Notes.txt")
        app.runOnIdle { tools.selectDocuments(listOf(doc)) }
        app.waitUntil(5_000) { tools.documents.size == 1 }
        app.onNodeWithText("Notes.txt").performScrollTo().performClick()
        text(R.string.mt_cancel).performClick()
        text(R.string.workspace_remote).assertIsDisplayed().performClick()
        app.onNodeWithText("/Documents").assertIsDisplayed()
        button(R.string.mt_refresh).assertIsDisplayed()
        app.saveUiShot("compact-browser-switch")
        assertEquals(1, peer.sessions)
        assertTrue(peer.actions.none { it.first == "upload" })
    }

    @Test @Config(qualifiers = "w320dp-h480dp-port-xhdpi")
    fun narrowSplitWithImeRetainsAUsableEditorAndPrompt() {
        show(true)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("draft-command")
        insets(310)
        app.saveUiShot("compact-editor")
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        input.assertIsDisplayed().assertIsFocused().assertWidthIsAtLeast(132.dp)
        button(R.string.mt_hide).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.mt_send).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.mt_close).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        assertTrue(peer.actions.none { it.first == "input" })
        button(R.string.mt_hide).performScrollTo().performClick()
        app.onNodeWithText("Tab").performScrollTo().assertIsDisplayed().performClick()
        assertEquals(listOf("\t"), peer.actions.filter { it.first == "input" }.map { it.second })
        insets()
        button(R.string.mt_unhide).performScrollTo().performClick()
        input.assertTextContains("draft-command")
    }

    @Test @Config(qualifiers = "zh-rCN-w844dp-h390dp-land-hdpi")
    fun transferControlsStayVisibleWhileBrowsingALongLocalSelection() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        val documents = (1..25).map { android.net.Uri.parse("content://fixture/entry-$it.txt") }
        app.runOnIdle { tools.selectDocuments(documents) }
        app.waitUntil(5_000) { tools.documents.size == documents.size }
        app.onNodeWithText("entry-25.txt").performScrollTo().assertIsDisplayed()
        app.onNodeWithText(peer.file).performClick()
        receive()
        text(R.string.mt_cancel).assertIsDisplayed().assertHeightIsAtLeast(48.dp)
        text(R.string.workspace_local).assertIsDisplayed()
        app.saveUiShot("transfer-scrolled")
        text(R.string.mt_cancel).performClick()
        receive()
        assertTrue(peer.actions.any { it.first == "cancel" })
        assertTrue(peer.actions.none { it.first == "upload" })
    }

    @Test @Config(qualifiers = "w390dp-h844dp-port-hdpi")
    fun cursorTracksLastPromptAfterChangingFontSize() {
        peer.history = true
        show(true)
        repeat(4) {
            val output = app.onNodeWithText("Roadmap.md", substring = true)
            val results = mutableListOf<TextLayoutResult>()
            output.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(results) }
            val layout = results.single()
            val cursor = app.onNodeWithTag("terminal-cursor").fetchSemanticsNode().boundsInRoot
            val origin = output.fetchSemanticsNode().boundsInRoot.top
            val row = layout.lineCount - 1
            assertTrue("Cursor must stay on the final row", cursor.center.y - origin >= layout.getLineTop(row))
            assertTrue("Cursor should underline prompt", cursor.center.y - origin <= layout.getLineBottom(row) + 2f)
            button(R.string.mt_larger).performClick()
            receive()
        }
    }

    @Test @Config(qualifiers = "w568dp-h280dp-land-xhdpi")
    fun changingSidesPreservesTheRemoteScrollPosition() {
        show(false)
        insets()
        app.onNodeWithText("Documents").performClick()
        receive()
        app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText("Wireframes.png"))
        app.onNodeWithText("Wireframes.png").assertIsDisplayed()
        text(R.string.workspace_local).performClick()
        text(R.string.workspace_choose).assertIsDisplayed()
        text(R.string.workspace_remote).performClick()
        app.onNodeWithText("Wireframes.png").assertIsDisplayed()
        assertEquals(1, peer.actions.count { it.first == "list" })
    }

    @Test @Config(qualifiers = "zh-rCN-w320dp-h480dp-port-xhdpi")
    fun largeTypeKeyboardKeepsCommandAndPromptReadable() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            show(true)
            val input = app.onNode(hasSetTextAction())
            input.performTextInput("pwd")
            insets(310)
            app.saveUiShot("terminal-large-compact-ime")
            app.onNodeWithText("studio  ~  %").assertIsDisplayed().assertHeightIsAtLeast(32.dp)
            input.assertIsDisplayed().assertIsFocused().assertWidthIsAtLeast(132.dp)
            button(R.string.mt_hide).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
            button(R.string.mt_send).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
            insets(0)
            input.assertIsFocused().assertTextContains("pwd")
            assertTrue(peer.actions.none { it.first == "input" })
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "w248dp-h320dp-port-xhdpi")
    fun smallestSplitWindowCanStillEditCommands() {
        show(true)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("date")
        insets(154)
        app.saveUiShot("terminal-smallest-split")
        app.onNodeWithText("studio  ~  %").assertIsDisplayed()
        input.assertIsDisplayed().assertIsFocused().assertWidthIsAtLeast(120.dp)
        button(R.string.mt_hide).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.mt_send).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.mt_close).assertIsDisplayed()
        app.onNodeWithText("Esc").performScrollTo().performClick()
        input.performImeAction()
        assertEquals(listOf("\u001b", "date\r"), peer.actions.filter { it.first == "input" }.map { it.second })
    }

    @Test @Config(qualifiers = "w320dp-h640dp-port-xhdpi")
    fun searchFiltersListedFilesLocallyWithoutNavigatingOrSending() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        val before = peer.actions.toList()
        button(R.string.workspace_find_files).assertIsDisplayed().assertHeightIsAtLeast(48.dp).performClick()
        val input = app.onNode(hasSetTextAction()).assertIsFocused()
        input.performTextInput("PDF")
        app.onNodeWithText(peer.file).assertIsDisplayed()
        app.onNodeWithText("Assets").assertDoesNotExist()
        app.saveUiShot("file-search")
        input.performTextReplacement("../")
        text(R.string.workspace_no_file_match).assertIsDisplayed()
        button(R.string.device_clear_search).performClick()
        app.onNodeWithText("Assets").assertIsDisplayed()
        button(R.string.workspace_close_file_search).performClick()
        button(R.string.mt_refresh).assertIsDisplayed()
        assertEquals(before, peer.actions)
    }

    @Test @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun folderPathCanJumpOnlyToPreviouslyOpenedParents() {
        peer.deepFolders = true
        show(false)
        insets()
        for (folder in listOf("Documents", "Assets", "Textures")) {
            app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(folder))
            app.onNodeWithText(folder).performClick()
            receive()
        }
        button(R.string.workspace_path).performClick()
        text(R.string.workspace_current_folder).assertIsDisplayed()
        app.saveUiShot("file-ancestors")
        app.onNodeWithText("/Documents").performScrollTo().assertIsDisplayed().performClick()
        receive()
        assertEquals(listOf("/Documents", "/Documents/Assets", "/Documents/Assets/Textures", "/Documents"),
            peer.actions.filter { it.first == "list" }.map { it.second })
        button(R.string.workspace_path).performClick()
        text(R.string.mt_locations).performScrollTo().performClick()
        receive()
        app.onNodeWithText("Downloads").assertIsDisplayed()
        assertEquals(0, peer.actions.count { it.first == "download" })
    }

    @Test @Config(qualifiers = "w320dp-h480dp-port-xhdpi")
    fun restrictedHeightStillShowsSearchResultsAndRetainsTheSameQuery() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        button(R.string.workspace_find_files).performClick()
        val query = app.onNode(hasSetTextAction())
        query.performTextInput("PDF")
        insets(334)
        app.saveUiShot("files-narrow-search-ime")
        query.assertIsFocused().assertTextContains("PDF")
        app.onNodeWithText(peer.file).assertIsDisplayed()
        app.onNode(hasScrollToIndexAction()).assertHeightIsAtLeast(48.dp)
        app.onNode(hasClickAction() and hasText(peer.file)).assertHeightIsAtLeast(48.dp)
        insets()
        query.assertIsFocused().assertTextContains("PDF")
        button(R.string.workspace_close_file_search).performClick()
        text(R.string.workspace_local).assertIsDisplayed()
        app.onNodeWithText("Assets").assertIsDisplayed()
    }

    @Test @Config(qualifiers = "w640dp-h320dp-land-xhdpi")
    fun retryingAMaskedCommandRetainsTheDraftAndClearsOnlyTheLocalSendFailure() {
        show(true)
        button(R.string.mt_hide).performScrollTo().performClick()
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("hidden fixture")
        insets(176)
        peer.rejectNextInput = true
        input.performImeAction()
        app.saveUiShot("terminal-failed-ime")
        input.assertIsFocused().assertIsDisplayed()
        button(R.string.mt_unhide).performScrollTo().assertIsDisplayed()
        input.assert(SemanticsMatcher.keyIsDefined(SemanticsProperties.Password))
        val display = input.fetchSemanticsNode().config[SemanticsProperties.EditableText].text
        assertEquals("•".repeat("hidden fixture".length), display)
        text(R.string.workspace_send_failed).assertIsDisplayed()
        assertTrue(peer.actions.none { it.first == "input" })
        app.onNodeWithText("studio  ~  %").assertIsDisplayed().assertHeightIsAtLeast(16.dp)
        app.onNode(hasSetTextAction()).performImeAction()
        assertEquals(listOf("hidden fixture\r"), peer.actions.filter { it.first == "input" }.map { it.second })
        text(R.string.workspace_send_failed).assertDoesNotExist()
        app.onNode(hasSetTextAction()).assertContentDescriptionEquals(RuntimeEnvironment.getApplication().getString(R.string.mt_hidden))
    }

    @Test @Config(qualifiers = "w248dp-h384dp-port-xhdpi")
    fun narrowToolMenuKeepsBothSwitchesAndExitAtUsableSize() {
        show(true)
        insets()
        button(R.string.workspace_menu).performClick()
        app.saveUiShot("terminal-narrow-actions")
        button(R.string.workspace_end).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.workspace_back).assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        val context = RuntimeEnvironment.getApplication()
        for (label in listOf(R.string.device_control, R.string.device_files)) {
            app.onNodeWithContentDescription(context.getString(R.string.workspace_switch, context.getString(label)))
                .performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        }
        button(R.string.workspace_rotate).performScrollTo().assertIsDisplayed().assertWidthIsAtLeast(48.dp)
        button(R.string.workspace_end).performClick()
        text(R.string.workspace_end_title).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        assertEquals(0, closed)
    }

    @Test @Config(qualifiers = "zh-rCN-w640dp-h320dp-land-xhdpi")
    fun activeShellConfirmsExitAndCancelRestoresTheSameEditor() {
        show(true)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("pwd")
        insets(176)
        button(R.string.workspace_menu).performClick()
        button(R.string.workspace_end).performScrollTo().performClick()
        text(R.string.mt_discard_title).assertIsDisplayed()
        app.saveUiShot("terminal-confirm-exit")
        text(R.string.mt_cancel).assertHeightIsAtLeast(48.dp).performClick()
        input.assertTextContains("pwd")
        assertEquals(0, closed)
        assertEquals(1, peer.sessions)
        insets()
        button(R.string.workspace_end).performClick()
        text(R.string.mt_discard_close).assertHeightIsAtLeast(48.dp).performClick()
        assertEquals(1, closed)
        assertTrue(peer.actions.none { it.first == "input" })
    }

    @Test @Config(qualifiers = "w320dp-h240dp-land-xhdpi")
    fun largeTextSplitWindowRetainsTheListingAndExportActions() {
        RuntimeEnvironment.setFontScale(2f)
        try {
            peer.finishDownload = true
            show(false)
            app.onNodeWithText("Documents").performClick()
            receive()
            app.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(peer.file))
            app.onNodeWithText(peer.file).performClick()
            receive()
            app.saveUiShot("files-split-export")
            app.onNode(hasScrollToIndexAction()).assertHeightIsAtLeast(48.dp)
            app.onNode(hasText(RuntimeEnvironment.getApplication().getString(R.string.mt_save)) or
                hasContentDescription(RuntimeEnvironment.getApplication().getString(R.string.mt_save)))
                .assertHeightIsAtLeast(48.dp).assertIsDisplayed()
            app.onNode(hasText(RuntimeEnvironment.getApplication().getString(R.string.mt_discard)) or
                hasContentDescription(RuntimeEnvironment.getApplication().getString(R.string.mt_discard)))
                .assertHeightIsAtLeast(48.dp).assertIsDisplayed().performClick()
            app.onNodeWithText(peer.file).assertIsDisplayed()
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test @Config(qualifiers = "w900dp-h820dp-land-xhdpi")
    fun wideToolRailPrecedesTheCanvasAndConfirmsSwitchWithoutDroppingTheDraft() {
        viewport.value = DpSize(844.dp, 390.dp)
        show(true)
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("pwd")
        val terminal = button(R.string.device_terminal)
        terminal.assertIsSelected().assertIsDisplayed().assertHeightIsAtLeast(48.dp)
        val bounds = terminal.getBoundsInRoot()
        assertTrue(bounds.right <= app.onNodeWithText("studio  ~  %").getBoundsInRoot().left)
        app.runOnIdle { viewport.value = DpSize(320.dp, 640.dp) }
        receive()
        button(R.string.workspace_menu).assertIsDisplayed()
        input.assertTextContains("pwd").assertIsFocused()
        app.runOnIdle { viewport.value = DpSize(844.dp, 390.dp) }
        receive()
        terminal.assertIsSelected().assertIsDisplayed()
        input.assertTextContains("pwd").assertIsFocused()
        val context = RuntimeEnvironment.getApplication()
        val files = app.onNodeWithContentDescription(context.getString(R.string.workspace_switch,
            context.getString(R.string.device_files)))
        files.assertIsDisplayed().assertWidthIsAtLeast(48.dp).performClick()
        text(R.string.mt_switch_draft).assertIsDisplayed()
        app.saveUiShot("terminal-switch-wide")
        text(R.string.mt_cancel).performClick()
        assertEquals(null, switched)
        input.assertTextContains("pwd")
        files.performClick()
        app.onNode(hasClickAction() and hasAnyAncestor(isDialog()) and
            hasText(context.getString(R.string.workspace_switch, context.getString(R.string.device_files))))
            .performClick()
        assertEquals(DeviceAction.Files, switched)
        assertEquals(1, peer.sessions)
        assertTrue(peer.actions.none { it.first == "input" })
    }

    @Test fun naturalOrderingKeepsFoldersFirstAndIgnoresMissingMetadata() {
        val entries = listOf(
            MobileEntry("Report 10.txt", false, 0L, 0L),
            MobileEntry("Report 2.txt", false, 100L, 64L),
            MobileEntry("Report 1.txt", false, 90L, 101L),
            MobileEntry("folder", true, 0L, 0L),
            MobileEntry("Unknown", false, -1L, Long.MAX_VALUE),
        )
        fun by(order: FolderOrder) = entries.orderedBy(order, java.util.Locale.US).map { it.name }
        assertEquals(listOf("folder", "Report 1.txt", "Report 2.txt", "Report 10.txt", "Unknown"),
            by(FolderOrder.Name))
        assertEquals(listOf("folder", "Report 1.txt", "Report 2.txt", "Report 10.txt", "Unknown"),
            by(FolderOrder.Modified))
        assertEquals(listOf("folder", "Report 2.txt", "Report 1.txt", "Report 10.txt", "Unknown"),
            by(FolderOrder.Size))
        assertEquals("Report 10.txt", entries.first().name)
    }

    @Test @Config(qualifiers = "w390dp-h844dp-port-xhdpi")
    fun sortingIsLocalAndStaysSelectedAfterRefreshAndFolderChanges() {
        show(false)
        app.onNodeWithText("Documents").performClick()
        receive()
        val before = peer.actions.toList()
        fun y(file: String) = app.onNodeWithText(file).getBoundsInRoot().top
        assertTrue(y("Design notes.pdf") < y("Studio assets.zip"))
        button(R.string.workspace_path).performClick()
        text(R.string.workspace_order_name).assertIsSelected()
        text(R.string.workspace_order_size).performScrollTo().assertHeightIsAtLeast(48.dp).performClick()
        assertTrue(y("Studio assets.zip") < y("Design notes.pdf"))
        assertEquals(before, peer.actions)
        app.saveUiShot("files-by-size")
        button(R.string.mt_refresh).performClick()
        receive()
        assertTrue(y("Studio assets.zip") < y("Design notes.pdf"))
        app.onNodeWithText("Prototypes").performClick()
        receive()
        button(R.string.mt_up).performClick()
        receive()
        button(R.string.workspace_path).performClick()
        text(R.string.workspace_order_size).performScrollTo().assertIsSelected()
        app.saveUiShot("files-order-menu")
        text(R.string.workspace_order_modified).performClick()
        assertTrue(y("Design notes.pdf") < y("Studio assets.zip"))
        assertTrue(peer.actions.none { it.first == "download" || it.first == "upload" })
    }

    @Test @Config(qualifiers = "w640dp-h320dp-land-xhdpi")
    fun shallowRailCanSwitchBetweenFilesAndTerminalWithoutHidingInput() {
        show(true)
        val context = RuntimeEnvironment.getApplication()
        val files = app.onNodeWithContentDescription(context.getString(R.string.workspace_switch,
            context.getString(R.string.device_files)))
        val desktop = app.onNodeWithContentDescription(context.getString(R.string.workspace_switch,
            context.getString(R.string.device_control)))
        val input = app.onNode(hasSetTextAction())
        input.performTextInput("date")
        insets(96)
        files.assertHeightIsAtLeast(48.dp).assertIsDisplayed()
        desktop.assertHeightIsAtLeast(48.dp).assertIsDisplayed()
        button(R.string.device_terminal).assertIsSelected().assertHeightIsAtLeast(48.dp)
        app.saveUiShot("terminal-200dp")
        insets(176)
        files.assertIsDisplayed().assertWidthIsAtLeast(48.dp).performClick()
        text(R.string.mt_switch_draft).assertIsDisplayed()
        text(R.string.mt_cancel).performClick()
        input.assertTextContains("date").assertIsDisplayed()
        button(R.string.workspace_menu).performClick()
        desktop.performScrollTo().assertIsDisplayed()
        assertEquals(null, switched)
        assertTrue(peer.actions.none { it.first == "input" })
    }

    @Test @Config(qualifiers = "w812dp-h412dp-land-xhdpi")
    fun largeTypeKeepsTheAlternateToolFullyVisibleWithoutScrolling() {
        RuntimeEnvironment.setFontScale(1.5f)
        try {
            show(false)
            val context = RuntimeEnvironment.getApplication()
            val terminal = app.onNodeWithContentDescription(context.getString(
                R.string.workspace_switch, context.getString(R.string.device_terminal)))
            for (height in listOf(304, 310, 320, 336, 359, 360, 384, 394, 412)) {
                viewport.value = DpSize(812.dp, height.dp)
                receive()
                if (height == 412) app.saveUiShot("files-rail-large-type")
                val node = terminal.fetchSemanticsNode()
                val visible = node.boundsInRoot.height / app.density.density
                assertTrue("Terminal visible for only ${visible}dp in a ${height}dp window", visible >= 48f)
                assertEquals("Part of the tab is clipped at ${height}dp",
                    node.size.height.toFloat(), node.boundsInRoot.height, 1f)
            }
            terminal.performClick()
            text(R.string.workspace_warn).assertIsDisplayed()
            text(R.string.mt_cancel).performClick()
            assertNull(switched)
        } finally {
            RuntimeEnvironment.setFontScale(1f)
        }
    }

    @Test fun oversizedInputExplainsTheLimitWithoutSendingOrDroppingTheDraft() {
        show(true)
        val editor = app.onNode(hasSetTextAction())
        editor.performTextInput("pending")
        app.runOnIdle {
            assertFalse(tools.send("input", "文".repeat(21846) + "\r"))
        }
        text(R.string.workspace_input_limit).assertIsDisplayed()
        editor.assertTextContains("pending")
        assertTrue(peer.actions.none { it.first == "input" })
        app.saveUiShot("terminal-input-limit")
        app.onNode(hasSetTextAction()).performImeAction()
        text(R.string.workspace_input_limit).assertDoesNotExist()
        assertEquals(listOf("pending\r"), peer.actions.filter { it.first == "input" }.map { it.second })
    }
}
