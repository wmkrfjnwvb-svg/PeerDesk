package ai.peerdesk.app

import android.app.Application
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.runtime.*
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import org.json.JSONObject
import java.io.File
import java.util.UUID

/** Tools never run a local shell. Only the authenticated connection carries commands. */
internal interface ToolConnection {
    fun start(directory: String, server: String, code: String, password: String, relay: String, pin: String, terminal: Boolean): Long
    fun send(handle: Long, op: String, a: String, b: String, c: String): Boolean
    fun poll(handle: Long): String?
    /** 交回 `credential_needed` 要的同账号新授权；空串表示没取到。 */
    fun credential(handle: Long, ticket: String)
    fun stop(handle: Long)
}

internal object ToolNative : ToolConnection {
    init { System.loadLibrary("peerdesk_mobile") }
    external override fun start(directory: String, server: String, code: String, password: String, relay: String, pin: String, terminal: Boolean): Long
    external override fun send(handle: Long, op: String, a: String, b: String, c: String): Boolean
    external override fun poll(handle: Long): String?
    external override fun credential(handle: Long, ticket: String)
    external override fun stop(handle: Long)
}

internal data class MobileEntry(val name: String, val folder: Boolean, val size: Long, val modified: Long)
internal data class SelectedDocument(val uri: Uri, val name: String, val size: Long?)
internal data class MobilePlace(val label: String, val path: String)
internal data class TerminalPage(val text: String, val row: Int, val col: Int, val cursor: Boolean)
internal data class TransferStatus(val name: String, val done: Long = 0L, val total: Long = 0L)
internal data class ToolNotice(
    val text: String,
    val error: Boolean = false,
    val failedOperation: String? = null,
)

// Match the native mobile input limit. The supplied payload already includes Enter or Tab.
private const val INPUT_BYTES = 65_536
internal fun fitsTerminalInput(payload: String): Boolean =
    payload.length in 1..INPUT_BYTES && (payload.length <= INPUT_BYTES / 3 ||
        payload.toByteArray(Charsets.UTF_8).size <= INPUT_BYTES)

internal fun safeMobileName(name: String): Boolean = name.isNotBlank() && name != "." && name != ".." &&
    name.toByteArray().size <= 255 && name.none { it == '/' || it == '\\' || it.isISOControl() }

internal fun remoteChild(parent: String, name: String): String {
    require(safeMobileName(name) && parent.isNotEmpty())
    val sep = if ('\\' in parent && '/' !in parent) '\\' else '/'
    return parent.trimEnd(sep) + sep + name
}

internal fun verifiedDownload(directory: File, path: String, name: String): File {
    require(safeMobileName(name))
    val item = File(directory, name)
    require(directory.isDirectory && !java.nio.file.Files.isSymbolicLink(directory.toPath()))
    require(item.absolutePath == path && item.canonicalFile == File(directory.canonicalFile, name) && item.isFile)
    return item
}

/** The Activity-scoped state survives rotation and the document picker, never process death. */
internal class MobileToolModel(
    private val application: Application, private val connection: ToolConnection,
    private val metadataDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val documentInfo: (Uri) -> SelectedDocument? = { uri ->
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        application.contentResolver.query(uri, columns, null, null, null)?.use { cursor ->
            if (!cursor.moveToFirst()) null else {
                val name = cursor.getString(cursor.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME))
                val index = cursor.getColumnIndex(OpenableColumns.SIZE)
                val size = if (index >= 0 && !cursor.isNull(index)) cursor.getLong(index) else null
                SelectedDocument(uri, name, size)
            }
        }
    },
) : AndroidViewModel(application) {
    constructor(application: Application) : this(application, ToolNative)

    private var handle = 0L
    private var session = 0L
    private var polling: Job? = null
    private var localCopy: Job? = null
    private var selection: Job? = null
    var documents by mutableStateOf(emptyList<SelectedDocument>()); private set
    var readingSelection by mutableStateOf(false); private set
    private var staging: File? = null
    private var stack = listOf<String>()
    private var nextStack = listOf<String>()
    var fingerprint = ""; private set
    var ready by mutableStateOf(false); private set
    var ended by mutableStateOf(false); private set
    var notice by mutableStateOf<ToolNotice?>(null); private set
    var page by mutableStateOf(TerminalPage("", 0, 0, false)); private set
    var places by mutableStateOf(emptyList<MobilePlace>()); private set
    var entries by mutableStateOf(emptyList<MobileEntry>()); private set
    var path by mutableStateOf(""); private set
    var loading by mutableStateOf(false); private set
    var truncated by mutableStateOf(false); private set
    private var uploadSource: Uri? = null
    /** 再取一张同账号授权，取到（或取不到，给空串）后回话。 */
    var onCredential: (((String) -> Unit) -> Unit)? = null
    var onCompleted: ((String, Boolean, Uri?) -> Unit)? = null
    var transfer by mutableStateOf<TransferStatus?>(null); private set
    var toSave by mutableStateOf<File?>(null); private set
    var promptSave by mutableStateOf(false); private set
    private var localBusy by mutableStateOf(false)
    val idle get() = ready && !loading && transfer == null && !localBusy && toSave == null
    val canGoBack get() = path.isNotEmpty() && idle
    val ancestors: List<String> get() = stack
    private fun message(id: Int, vararg args: Any) = application.getString(id, *args)

    fun open(server: String, code: String, password: String, terminal: Boolean, relay: String = "", pin: String = "") {
        if (handle != 0L || ended) return
        val h = connection.start(application.filesDir.absolutePath, server, code, password, relay, pin, terminal)
        if (h == 0L) {
            ended = true
            notice = ToolNotice(message(R.string.mt_start_failed), true)
            return
        }
        handle = h
        polling = viewModelScope.launch {
            while (isActive && handle == h && !ended) {
                var n = 0
                while (n++ < 16 && !ended) {
                    val raw = connection.poll(h) ?: break
                    try { receive(JSONObject(raw), terminal) } catch (_: Exception) {
                        notice = ToolNotice(message(R.string.mt_failed), true)
                        ready = false
                        ended = true
                    }
                }
                delay(if (terminal) 24L else 65L)
            }
        }
    }

    private fun receive(event: JSONObject, terminal: Boolean) {
        when (event.getString("type")) {
            // The link is authenticated before the host starts its shell. Sending
            // resize now would generate a local blank frame in the Rust worker.
            "ready" -> { fingerprint = event.optString("fingerprint"); ready = !terminal; notice = null }
            "credential_needed" -> {
                val h = handle
                val reply = { ticket: String -> if (handle == h && h != 0L) connection.credential(h, ticket) }
                onCredential?.invoke(reply) ?: reply("")
            }
            "places" -> {
                val items = event.getJSONArray("items")
                places = List(items.length()) {
                    val p = items.getJSONObject(it)
                    MobilePlace(p.getString("label"), p.getString("path"))
                }
                loading = false
            }
            "list" -> {
                val items = event.getJSONArray("items")
                val rows = List(items.length()) {
                    val e = items.getJSONObject(it)
                    MobileEntry(e.getString("name"), e.getBoolean("dir"), e.getLong("size"), e.getLong("modified"))
                }
                path = event.getString("path")
                stack = nextStack
                entries = rows
                truncated = event.optBoolean("truncated")
                loading = false
            }
            "progress" -> transfer = transfer?.copy(done = event.optLong("done"), total = event.optLong("total"))
            "created" -> {
                loading = false
                notice = ToolNotice(message(R.string.cloud_created, event.getString("name")))
                list(path, stack)
            }
            "uploaded" -> {
                val sourceName = transfer?.name ?: event.getString("name")
                transfer = null
                val source = uploadSource
                cleanStage()
                onCompleted?.invoke(sourceName, true, source)
                notice = ToolNotice(message(R.string.mt_uploaded, event.getString("name")))
                list(path, stack)
            }
            "downloaded" -> {
                val file = verifiedDownload(requireNotNull(staging), event.getString("path"), event.getString("name"))
                transfer = null
                toSave = file
                promptSave = true
            }
            "screen" -> {
                page = TerminalPage(event.getString("text"), event.optInt("cursorRow") + event.optInt("historyRows"),
                    event.optInt("cursorCol"), event.optBoolean("cursorVisible"))
                ready = true
            }
            "error", "ended" -> {
                ended = event.getString("type") == "ended"
                if (ended) ready = false
                loading = false
                transfer = null
                if (toSave == null) cleanStage()
                val reason = event.optString("message").ifBlank { message(if (ended) R.string.mt_ended else R.string.mt_failed) }
                notice = ToolNotice(reason, true)
            }
        }
    }

    fun send(op: String, a: String = "", b: String = "", c: String = ""): Boolean {
        if (op == "input" && !fitsTerminalInput(a)) {
            notice = ToolNotice(message(R.string.workspace_input_limit), error = true, failedOperation = op)
            return false
        }
        if (ready && handle != 0L && connection.send(handle, op, a, b, c)) {
            // A resize can arrive while the keyboard opens. Only acknowledge the
            // same operation that failed; never retain its command or payload.
            if (notice?.failedOperation == op) notice = null
            return true
        }
        val failure = if (op == "input") R.string.workspace_send_failed else R.string.mt_failed
        notice = ToolNotice(message(failure), error = true, failedOperation = op)
        return false
    }
    fun dismiss() { if (!ended) notice = null }
    private fun list(target: String, trail: List<String>) {
        if (!idle || target.isEmpty()) return
        nextStack = trail
        loading = send("list", target)
    }
    fun select(target: String) { notice = null; list(target, emptyList()) }
    fun refresh() {
        if (!idle) return
        notice = null
        if (path.isEmpty()) loading = send("places") else list(path, stack)
    }
    fun createFolder(parent: String, name: String) {
        if (!idle || path.isEmpty() || path != parent || !safeMobileName(name) || entries.any { it.name == name }) return
        notice = null
        loading = send("mkdir", path, name)
    }
    fun back() {
        if (stack.isNotEmpty()) backTo(stack.lastIndex) else locations()
    }
    fun backTo(index: Int) {
        // Never construct a parent by splitting a remote path. A server can expose
        // multiple roots, different separators, or canonicalise the selected folder.
        if (!canGoBack || index !in stack.indices) return
        notice = null
        list(stack[index], stack.take(index))
    }
    fun locations() {
        if (!canGoBack) return
        notice = null
        stack = emptyList()
        nextStack = emptyList()
        path = ""
        entries = emptyList()
        truncated = false
    }
    private fun newStage(): File {
        val dir = File(application.cacheDir, "tool-" + UUID.randomUUID())
        check(dir.mkdir())
        staging = dir
        return dir
    }
    private fun cleanStage() {
        uploadSource = null
        val dir = staging ?: return
        staging = null
        viewModelScope.launch(Dispatchers.IO + NonCancellable) { dir.deleteRecursively() }
    }
    fun pick(entry: MobileEntry) {
        if (!idle) return
        if (!safeMobileName(entry.name)) {
            notice = ToolNotice(message(R.string.mt_name), true)
            return
        }
        notice = null
        if (entry.folder) { list(remoteChild(path, entry.name), stack + path); return }
        val stage = runCatching { newStage() }.getOrNull()
        if (stage == null) { notice = ToolNotice(message(R.string.mt_storage), true); return }
        if (send("download", path, entry.name, stage.absolutePath)) transfer = TransferStatus(entry.name, total = entry.size)
        else cleanStage()
    }

    // Only keep metadata for explicitly granted content URIs, for this session.
    // Never scan storage or take persistent grants. Reading a selection sends nothing.
    fun selectDocuments(uris: List<Uri>) {
        if (uris.isEmpty() || !idle) return
        if (uris.size > 50) {
            notice = ToolNotice(message(R.string.workspace_limit), true)
            return
        }
        selection?.cancel()
        readingSelection = true
        val stamp = session
        selection = viewModelScope.launch(start = CoroutineStart.LAZY) {
            try {
                val requested = uris.distinct()
                val items = withContext(metadataDispatcher) {
                    requested.mapNotNull { uri ->
                        ensureActive()
                        if (uri.scheme != "content") return@mapNotNull null
                        try {
                            documentInfo(uri)?.takeIf { it.uri == uri && safeMobileName(it.name) }
                        } catch (e: CancellationException) { throw e }
                        catch (_: Exception) { null }
                    }
                }
                if (session == stamp) {
                    documents = items
                    if (items.size < requested.size) notice = ToolNotice(message(R.string.workspace_revoked), true)
                }
            } finally {
                if (selection == coroutineContext[Job]) readingSelection = false
            }
        }
        selection?.start()
    }

    fun clearDocuments() {
        selection?.cancel()
        readingSelection = false
        documents = emptyList()
    }

    /** Only copy the URI explicitly returned by the system picker. Never request global storage access. */
    fun upload(uri: Uri?) = upload(uri, null)

    fun uploadSelected(document: SelectedDocument) {
        if (document in documents) upload(document.uri, document.name)
    }

    private fun upload(uri: Uri?, expectedName: String?) {
        if (uri == null || !idle || path.isEmpty()) return
        val selected = path
        val resolver = application.contentResolver
        val stamp = session
        localBusy = true
        transfer = TransferStatus(message(R.string.mt_preparing))
        localCopy = viewModelScope.launch {
            try {
                val dir = newStage()
                val file = withContext(Dispatchers.IO) {
                    val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                        if (it.moveToFirst()) it.getString(0) else null
                    }.orEmpty()
                    require(safeMobileName(name) && (expectedName == null || name == expectedName))
                    val file = File(dir, name)
                    val input = requireNotNull(resolver.openInputStream(uri))
                    input.use { source -> file.outputStream().use { output -> copyDocument(source, output) } }
                    file
                }
                ensureActive()
                if (session == stamp && send("upload", file.absolutePath, selected, file.name)) {
                    uploadSource = uri
                    transfer = TransferStatus(file.name, total = file.length())
                } else if (session == stamp) { transfer = null; cleanStage() }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                if (session == stamp) {
                    notice = ToolNotice(message(R.string.mt_storage), true)
                    transfer = null
                    cleanStage()
                }
            } finally { if (stamp == session) localBusy = false }
        }
    }
    fun cancel() {
        if (localBusy) {
            session++
            localCopy?.cancel()
            localBusy = false
            transfer = null
            if (toSave == null) cleanStage()
        } else if (transfer != null) send("cancel")
    }
    fun didPrompt() { promptSave = false }
    fun discard() { toSave = null; promptSave = false; cleanStage() }
    fun save(uri: Uri?) {
        val source = toSave ?: return
        if (uri == null || localBusy) return
        val stamp = session
        localBusy = true
        transfer = TransferStatus(source.name)
        localCopy = viewModelScope.launch {
            try {
                val savedName = withContext(Dispatchers.IO) {
                    val output = requireNotNull(application.contentResolver.openOutputStream(uri, "wt"))
                    output.use { out -> source.inputStream().use { input -> copyDocument(input, out) } }
                    // The system picker may rename a file to avoid a collision.
                    try {
                        documentInfo(uri)?.name?.takeIf(::safeMobileName)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) { null } ?: source.name
                }
                if (stamp == session) {
                    onCompleted?.invoke(savedName, false, uri)
                    notice = ToolNotice(message(R.string.mt_saved, savedName))
                    discard()
                }
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { if (stamp == session) notice = ToolNotice(message(R.string.mt_storage), true) }
            finally { if (stamp == session) { transfer = null; localBusy = false } }
        }
    }
    fun close() {
        clearDocuments()
        session++
        polling?.cancel()
        localCopy?.cancel()
        if (handle != 0L) connection.stop(handle)
        handle = 0
        discard()
        ready = false; ended = false; loading = false; localBusy = false
        page = TerminalPage("", 0, 0, false)
        notice = null; path = ""; places = emptyList(); entries = emptyList()
        transfer = null; stack = emptyList(); nextStack = emptyList(); truncated = false
    }
    override fun onCleared() { close() }
}

internal suspend fun copyDocument(input: java.io.InputStream, output: java.io.OutputStream) {
    val buffer = ByteArray(128 * 1024)
    while (true) {
        currentCoroutineContext().ensureActive()
        val size = input.read(buffer)
        if (size < 0) return
        if (size > 0) output.write(buffer, 0, size)
    }
}
