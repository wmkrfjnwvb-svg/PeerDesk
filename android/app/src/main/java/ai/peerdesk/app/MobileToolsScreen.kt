package ai.peerdesk.app

import androidx.activity.compose.LocalActivity
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.password
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import android.view.WindowManager.LayoutParams.FLAG_SECURE
import java.text.DateFormat
import java.util.Date

@Composable
internal fun MobileToolsScreen(
    server: String, code: String, password: String, terminal: Boolean,
    onAuthenticated: () -> Unit = {}, model: MobileToolModel = viewModel(),
    onSwitch: ((DeviceAction) -> Unit)? = null, peerName: String = "", relay: String = "", pin: String = "", onClose: () -> Unit,
) {
    val activity = LocalActivity.current
    val auth by rememberUpdatedState(onAuthenticated)
    LaunchedEffect(model, server, code, terminal) { model.open(server, code, password, terminal, relay, pin) }
    LaunchedEffect(model.ready) { if (model.ready) auth() }
    val closeCurrent by rememberUpdatedState(onClose)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(model, activity, lifecycle, terminal) {
        val originalOrientation = activity?.requestedOrientation
        val window = activity?.window
        val protect = window != null && (window.attributes.flags and FLAG_SECURE) == 0
        if (protect) window.addFlags(FLAG_SECURE)
        val observer = LifecycleEventObserver { _, event ->
            // File pickers legitimately stop the Activity. A shell has no such reason to stay open.
            if (terminal && event == Lifecycle.Event.ON_STOP && activity?.isChangingConfigurations != true) {
                model.close()
                closeCurrent()
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            if (protect) window.clearFlags(FLAG_SECURE)
            if (activity != null && originalOrientation != null && !activity.isChangingConfigurations &&
                activity.requestedOrientation != originalOrientation) activity.requestedOrientation = originalOrientation
            if (activity?.isChangingConfigurations != true) model.close()
        }
    }
    // 草稿可能含口令，仅随当前工具保存在内存中，不写入系统保存状态。
    val prompt = remember(model, model.ended) { PromptState(model) }
    val hasDraft = terminal && (prompt.draft.text.isNotEmpty() || prompt.review != null)
    var confirm by remember(model, terminal) { mutableStateOf(false) }
    val transfer = model.transfer != null || model.toSave != null
    fun close() {
        if (transfer || hasDraft || terminal && model.ready) confirm = true else onClose()
    }
    BackHandler { if (!terminal && model.canGoBack) model.back() else close() }
    if (confirm) {
        val focus = LocalFocusManager.current
        LaunchedEffect(Unit) { focus.clearFocus() }
        val title = if (transfer) R.string.mt_stop_title else if (hasDraft) R.string.mt_discard_title else R.string.workspace_end_title
        val end = if (transfer) R.string.mt_stop else if (hasDraft) R.string.mt_discard_close else R.string.workspace_end
        val cancel = if (transfer) R.string.mt_continue else R.string.mt_cancel
        WorkspaceDialog(
            title = stringResource(title),
            confirmLabel = stringResource(end),
            dismissLabel = stringResource(cancel),
            onDismiss = { confirm = false },
            onConfirm = { confirm = false; onClose() },
            destructive = true,
        ) {
            if (transfer) Text(stringResource(R.string.mt_stop_body))
            else if (hasDraft) Text(stringResource(R.string.mt_discard_body))
            else if (terminal) Text(stringResource(R.string.workspace_close_terminal, formatCode(code)))
        }
    }
    val colors = MaterialTheme.colorScheme
    // Measure after system bars, cutouts and IME. Orientation alone misses split-screen
    // and the much shorter window left above a landscape keyboard.
    BoxWithConstraints(Modifier.fillMaxSize().background(colors.surface).safeDrawingPadding()) {
        val compact = maxHeight < 430.dp
        val scale = LocalDensity.current.fontScale
        val smallShell = terminal && maxHeight < 480.dp && maxWidth >= 464.dp
        val rail = onSwitch != null && maxHeight >= 96.dp &&
            (smallShell || maxWidth >= 600.dp || compact && maxWidth >= 560.dp)
        val height = maxHeight
        val wideTerminal = smallShell && model.ready && rail
        val expandedRail = rail && maxHeight >= 304.dp && maxWidth >= 1100.dp && scale <= 1.25f
        val railWidth = when {
            !rail -> 0.dp
            wideTerminal -> 48.dp
            expandedRail -> 164.dp
            maxHeight < 304.dp || maxWidth < 724.dp -> 48.dp
            else -> toolCaptionWidth(maxHeight)
        }
        val iconRail = railWidth == 48.dp
        val width = if (rail) maxWidth - railWidth - 1.dp else maxWidth
        val fileRail = compact && width >= 432.dp * LocalDensity.current.fontScale.coerceAtMost(1.2f)
        val short = maxHeight < if (!terminal && !fileRail) 292.dp else 220.dp
        var typeSize by remember { mutableIntStateOf(13) }
        var menu by remember(model, short, terminal, rail) { mutableStateOf(false) }
        var switching by remember(model, terminal) { mutableStateOf<DeviceAction?>(null) }
        val switch: ((DeviceAction) -> Unit)? = if (onSwitch == null) null else ({ switching = it })
        fun end() { if (model.ended) close() else confirm = true }
        switching?.let { destination ->
            if (onSwitch != null) WorkspaceDialog(
                title = stringResource(destination.title),
                confirmLabel = stringResource(R.string.workspace_switch, stringResource(destination.title)),
                onDismiss = { switching = null },
                onConfirm = { switching = null; onSwitch(destination) },
                confirmEnabled = !transfer,
            ) { Text(stringResource(if (hasDraft) R.string.mt_switch_draft else R.string.workspace_warn)) }
        }
        // The editor stays in the same subtree as the rail appears or disappears.
        Row(Modifier.fillMaxSize()) {
            if (rail && switch != null) {
                ToolRail(if (terminal) DeviceAction.Terminal else DeviceAction.Files, expandedRail,
                    iconsOnly = iconRail, canSwitch = !transfer, select = switch, end = ::end,
                    modifier = Modifier.width(railWidth))
                VerticalDivider(color = colors.outlineVariant)
            }
            Column(Modifier.weight(1f).fillMaxHeight()) {
                if (!short && !wideTerminal) ToolHeader(model, terminal, peerName.ifBlank { formatCode(code) }, compact, ::close, ::end, typeSize, switch, rail, width,
                    menu, { menu = it }, { typeSize = it }, prompt)
                if ((!model.ready && !model.ended) || model.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (!(terminal && short && model.ready && !wideTerminal)) model.notice?.let { notice ->
                    val ending = short && terminal && model.ended
                    ToolBanner(notice, compact,
                        Modifier.padding(horizontal = 16.dp, vertical = if (compact) 0.dp else 8.dp),
                        close = ending, dismiss = when {
                            ending -> ::close
                            model.ended -> null
                            else -> model::dismiss
                        })
                }
                val inlineClose: (() -> Unit)? = if (short && !wideTerminal) ::close else null
                if (terminal) {
                    TerminalPanel(model, compact || wideTerminal, inlineClose, typeSize, prompt,
                        sideKeys = wideTerminal && height < 224.dp,
                        tools = if (wideTerminal) { {
                            CompactTerminalTools(model, prompt, peerName.ifBlank { formatCode(code) }, typeSize) {
                                typeSize = it
                            }
                        } } else null)
                } else {
                    FilePanel(model, compact, inlineClose, narrow = width < 340.dp, peerLabel = peerName.ifBlank { formatCode(code) }, allowBack = !menu,
                        paired = width >= 690.dp * scale.coerceIn(1f, 1.35f) && !short && scale <= 1.4f,
                        sideRail = fileRail)
                }
            }
        }
    }
}

@Composable
internal fun ToolBanner(
    notice: ToolNotice, compact: Boolean, modifier: Modifier = Modifier,
    close: Boolean = false, dismiss: (() -> Unit)?,
) {
    val colors = MaterialTheme.colorScheme
    Surface(color = if (notice.error) colors.errorContainer else colors.primaryContainer,
        shape = ControlShape, modifier = modifier) {
        Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(notice.text, Modifier.weight(1f).heightIn(max = if (compact) 48.dp else 88.dp)
                .verticalScroll(rememberScrollState()).padding(vertical = if (compact) 2.dp else 10.dp)
                .semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyMedium)
            if (dismiss != null) IconButton(dismiss, Modifier.size(48.dp)) {
                Icon(Icons.Default.Close, stringResource(if (close) R.string.mt_close else R.string.mt_dismiss))
            }
        }
    }
}

@Composable
internal fun CloseTool(close: () -> Unit) {
    IconButton(onClick = close, modifier = Modifier.size(48.dp)) {
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, stringResource(R.string.mt_close), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

@Composable
private fun TerminalZoom(typeSize: Int, resize: (Int) -> Unit) {
    val colors = MaterialTheme.colorScheme
    @Composable fun step(delta: Int) {
        val description = stringResource(if (delta < 0) R.string.mt_smaller else R.string.mt_larger)
        TextButton(onClick = { resize(typeSize + delta) }, enabled = typeSize + delta in 11..22,
            modifier = Modifier.size(48.dp).semantics { contentDescription = description },
            contentPadding = PaddingValues(0.dp)) {
            Text(if (delta < 0) "−" else "+", maxLines = 1, fontSize = 20.sp)
        }
    }
    step(-1)
    val reset = stringResource(R.string.cloud_reset)
    TextButton({ resize(13) }, Modifier.size(48.dp).semantics { contentDescription = reset },
        contentPadding = PaddingValues(0.dp)) {
        Text("$typeSize px", style = MaterialTheme.typography.labelMedium,
            color = colors.onSurface, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    step(1)
}

@Composable
private fun TerminalActions(model: MobileToolModel, prompt: PromptState) {
    val colors = MaterialTheme.colorScheme
    if (model.ended) return
    IconButton({ prompt.query = if (prompt.query == null) "" else null }, Modifier.size(48.dp)) {
        Icon(Icons.Default.Search, stringResource(R.string.cloud_find), Modifier.size(21.dp),
            if (prompt.query == null) colors.onSurfaceVariant else colors.primary)
    }
    Box {
        var open by remember { mutableStateOf(false) }
        IconButton({ open = true }, Modifier.size(48.dp), enabled = model.ready) {
            Icon(painterResource(R.drawable.ic_shell_history), stringResource(R.string.cloud_history),
                Modifier.size(20.dp), tint = colors.onSurfaceVariant)
        }
        DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
            // Navigate the remote shell's own history. Never record command values locally.
            for (prev in listOf(true, false)) {
                DropdownMenuItem(text = { Text(stringResource(if (prev) R.string.cloud_prev else R.string.cloud_next)) },
                    leadingIcon = { Icon(if (prev) Icons.Default.KeyboardArrowUp else Icons.Default.KeyboardArrowDown, null) },
                    enabled = !prompt.hidden && prompt.draft.text.isEmpty(),
                    onClick = {
                        open = false
                        prompt.key(if (prev) "\u001b[A" else "\u001b[B")
                    })
            }
        }
    }
}

/** In landscape, put infrequent actions in the key strip instead of an entire header. */
@Composable
private fun CompactTerminalTools(
    model: MobileToolModel, prompt: PromptState, peer: String, typeSize: Int, resize: (Int) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton({ open = true }, Modifier.size(48.dp)) {
            Icon(painterResource(R.drawable.ic_settings_outline), stringResource(R.string.mt_terminal_tools),
                Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
            Text(peer, Modifier.widthIn(max = 248.dp).padding(horizontal = 14.dp, vertical = 4.dp),
                maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            Row(verticalAlignment = Alignment.CenterVertically) {
                TerminalZoom(typeSize, resize)
                TerminalActions(model, prompt)
            }
        }
    }
}

@Composable
private fun ToolHeader(
    model: MobileToolModel, terminal: Boolean, peerLabel: String, compact: Boolean, close: () -> Unit,
    end: () -> Unit, typeSize: Int, onSwitch: ((DeviceAction) -> Unit)?, rail: Boolean, width: Dp, menu: Boolean,
    changeMenu: (Boolean) -> Unit, resize: (Int) -> Unit, prompt: PromptState,
) {
    val colors = MaterialTheme.colorScheme
    val label = stringResource(when { model.ended -> R.string.mt_ended; model.ready -> R.string.mt_ready; else -> R.string.mt_wait })
    val color = when {
        model.ended -> colors.error
        model.ready -> colors.connected
        else -> colors.tertiary
    }
    val scale = LocalDensity.current.fontScale
    val title = stringResource(if (terminal) R.string.mt_terminal else R.string.mt_files)
    val small = width < 336.dp * scale.coerceIn(1f, 1.5f)
    val portrait = !rail && !compact
    val typing = WindowInsets.ime.getBottom(LocalDensity.current) > 0
    val tightMenu = menu && width < 261.dp // 五个触控目标加分隔线和边距。
    // 矮而窄的终端标题行放不下状态文字，连接中或已断开时另起一行。
    val statusBelow = compact && terminal && small && !model.ready
    @Composable fun identity() {
        Spacer(Modifier.size(7.dp).background(color, androidx.compose.foundation.shape.CircleShape))
        Text(peerLabel, Modifier.padding(start = 8.dp), maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
            style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
    }
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp).padding(
        top = if (compact) 0.dp else 2.dp, bottom = if (compact) 0.dp else 2.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (rail) Spacer(Modifier.width(8.dp))
        else if (onSwitch != null) {
            if (menu) {
                BackHandler { changeMenu(false) }
                val wide = width >= 640.dp * LocalDensity.current.fontScale
                IconButton({ changeMenu(false) }, Modifier.size(48.dp)) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back))
                }
                if (!tightMenu) VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
                val menuButton = if (wide) Modifier.heightIn(min = 48.dp) else Modifier.size(48.dp)
                val other = if (terminal) DeviceAction.Files else DeviceAction.Terminal
                if (!compact && width >= 316.dp * scale.coerceAtLeast(1f)) {
                    // Label all four actions on phones, sharing the remote toolbar's visual language.
                    for (action in listOf(DeviceAction.Control, other)) {
                        AssistantAction(action.icon, action.title,
                            caption = if (action == DeviceAction.Control) R.string.workspace_desktop else action.title,
                            enabled = model.transfer == null && model.toSave == null,
                            modifier = Modifier.weight(1f),
                            actionLabel = stringResource(R.string.workspace_switch, stringResource(action.title))) {
                            onSwitch(action)
                        }
                    }
                    RotateTool(assistant = true, modifier = Modifier.weight(1f))
                    VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
                    AssistantAction(R.drawable.ic_power_session, R.string.workspace_end, caption = R.string.cloud_end,
                        danger = true, modifier = Modifier.weight(1f), action = end)
                    return@Row
                }
                // Keep Back and End fixed even at the smallest split-window widths.
                Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically) {
                    for (action in listOf(DeviceAction.Control, other)) {
                        val caption = stringResource(action.title)
                        val description = stringResource(R.string.workspace_switch, caption)
                        TextButton(
                            onClick = { onSwitch(action) }, enabled = model.transfer == null && model.toSave == null,
                            modifier = menuButton,
                            colors = ButtonDefaults.textButtonColors(contentColor = colors.onSurface),
                            contentPadding = PaddingValues(horizontal = if (wide) 16.dp else 8.dp),
                        ) {
                            Icon(painterResource(action.icon), description)
                            if (wide) Text(caption, Modifier.padding(start = 8.dp).clearAndSetSemantics {})
                        }
                    }
                    RotateTool()
                }
                TextButton(end, colors = ButtonDefaults.textButtonColors(contentColor = colors.error),
                    modifier = menuButton,
                    contentPadding = PaddingValues(horizontal = 8.dp)) {
                    Icon(painterResource(R.drawable.ic_power_session), stringResource(R.string.workspace_end))
                    if (wide) Text(stringResource(R.string.workspace_end), Modifier.padding(start = 8.dp).clearAndSetSemantics {})
                }
            }
            if (menu) return@Row
            CloseTool(close)
        } else CloseTool(close)
        Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
            if (rail) identity()
            else Text(title, Modifier.semantics { heading() }, maxLines = 1, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        }
        if (rail && width >= 624.dp * scale || !model.ready && !portrait && !small) ConnectionLabel(label, color)
        if (terminal) {
            if (!portrait && width > 404.dp) TerminalZoom(typeSize, resize)
            if (!small || portrait) TerminalActions(model, prompt)
        }
        if (onSwitch != null && !rail) IconButton({ changeMenu(true) }, Modifier.size(48.dp)) {
            Icon(Icons.Default.MoreVert, stringResource(R.string.workspace_menu),
                Modifier.size(20.dp).rotate(90f), colors.onSurfaceVariant)
        }
        if (rail) IconButton(close, Modifier.size(48.dp)) {
            Icon(Icons.Default.Close, stringResource(R.string.mt_close), Modifier.size(20.dp), colors.onSurfaceVariant)
        }
    }
    if (portrait && !typing && !menu && terminal) {
        Row(Modifier.fillMaxWidth().background(colors.surfaceContainerLow).padding(start = 16.dp, end = 4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                if (model.ready) identity() else ConnectionLabel(label, color)
            }
            if (model.ready) TerminalZoom(typeSize, resize)
        }
    }
    if (statusBelow && !menu) {
        Box(Modifier.padding(start = 12.dp, end = 12.dp, bottom = 4.dp)) { ConnectionLabel(label, color) }
    }
    HorizontalDivider(color = colors.outlineVariant)
}

@Composable
private fun ColumnScope.FilePanel(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?,
    allowBack: Boolean, paired: Boolean, sideRail: Boolean, narrow: Boolean, peerLabel: String,
) {
    val context = LocalContext.current
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(), model::upload)
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream"), model::save)
    val chooseDocuments = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments(), model::selectDocuments)
    var selected by remember(model, model.path) { mutableStateOf<SelectedDocument?>(null) }
    selected?.let { document ->
        WorkspaceDialog(
            title = stringResource(R.string.workspace_upload),
            confirmLabel = stringResource(R.string.workspace_upload),
            dismissLabel = stringResource(R.string.mt_cancel),
            onDismiss = { selected = null },
            onConfirm = { selected = null; model.uploadSelected(document) },
            confirmEnabled = model.idle && document in model.documents,
        ) { Text(stringResource(R.string.workspace_upload_confirm, document.name, model.path)) }
    }
    val staged = model.toSave
    val explain = rememberDocumentNotice(model, model.path, staged)
    LaunchedEffect(model.promptSave, staged) {
        if (model.promptSave && staged != null) {
            model.didPrompt()
            explain(DocumentUse.Save) { export.launch(staged.name) }
        }
    }
    val colors = MaterialTheme.colorScheme
    val path = model.path
    var local by remember(model) { mutableStateOf(false) }
    val localScroll = rememberScrollState()
    val locale = LocalConfiguration.current.locales[0]
    var order by remember(model) { mutableStateOf(FolderOrder.Name) }
    val ordered = remember(model.entries, order, locale) { model.entries.orderedBy(order, locale) }
    val remoteScroll = remember(model, path, order) { LazyListState() }
    val focus = LocalFocusManager.current
    var query by remember(model, path) { mutableStateOf<String?>(null) }
    val filtered = remember(query, ordered) {
        val match = query.orEmpty().trim()
        if (match.isEmpty()) ordered else ordered.filter { it.name.contains(match, ignoreCase = true) }
    }
    val searchScroll = remember(model, path, query) { LazyListState() }
    BackHandler(enabled = allowBack && local && !paired && selected == null && model.transfer == null && staged == null) {
        local = false
    }
    val upload = { explain(DocumentUse.Upload) { picker.launch(arrayOf("*/*")) } }
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    val dates = remember(locale) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT, locale) }
    val idle = model.idle
    var creating by remember(model, path) { mutableStateOf(false) }
    if (creating) {
        var name by remember { mutableStateOf("") }
        val request = remember { FocusRequester() }
        val valid = safeMobileName(name)
        val exists = model.entries.any { it.name == name }
        val allowed = valid && !exists && model.idle && path.isNotEmpty()
        fun create() {
            if (allowed) {
                creating = false
                model.createFolder(path, name)
            }
        }
        WorkspaceDialog(stringResource(R.string.cloud_folder), stringResource(R.string.cloud_create),
            onDismiss = { creating = false }, onConfirm = ::create, confirmEnabled = allowed) {
            Text(path, color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
            OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth().focusRequester(request),
                isError = name.isNotEmpty() && (!valid || exists), shape = ControlShape, singleLine = true,
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { create() }),
                label = { Text(stringResource(R.string.cloud_directory_name)) })
            if (name.isNotEmpty() && (!valid || exists)) Text(
                stringResource(if (exists) R.string.cloud_exists else R.string.mt_name),
                color = colors.error, style = MaterialTheme.typography.bodySmall)
            LaunchedEffect(request) { request.requestFocus() }
        }
    }
    @Composable fun ColumnScope.folderList() {
        FolderNavigation(model, compact, paired, order, { order = it }, query, { query = it }, allowBack, upload, { creating = true })
        HorizontalDivider(color = colors.outlineVariant)
        val listing = if (query == null) remoteScroll else searchScroll
        // The save footer replaces part of a short listing. Keep its source in view.
        LaunchedEffect(staged, compact) {
            if (compact && staged != null) {
                val index = filtered.indexOfFirst { it.name == staged.name }
                if (index >= 0) listing.scrollToItem(index)
            }
        }
        key(path) {
            LazyColumn(Modifier.weight(1f).fillMaxWidth(), state = listing,
                contentPadding = PaddingValues(vertical = 4.dp)) {
                if (path.isBlank()) {
                    if (model.places.isEmpty() && idle && model.notice == null) item {
                        FileEmpty(R.string.mt_no_locations, compact, retry = model::refresh)
                    }
                    items(model.places) { place ->
                        FileRow(place.label, place.path, true, idle, compact) { model.select(place.path) }
                    }
                    if (model.places.isNotEmpty()) item {
                        Text(stringResource(R.string.mt_location_hint), Modifier.padding(horizontal = 20.dp, vertical = 16.dp),
                            style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                    }
                } else {
                    if (filtered.isEmpty() && idle) item {
                        FileEmpty(if (query.isNullOrBlank()) R.string.mt_empty else R.string.workspace_no_file_match, compact)
                    }
                    items(filtered) { entry ->
                        val subtitle = remember(entry, dates) {
                            buildList {
                                if (!entry.folder) add(size(entry.size))
                                if (entry.modified in 1..253402300799L) add(dates.format(Date(entry.modified * 1000)))
                            }.joinToString("   ")
                        }
                        FileRow(entry.name, subtitle, entry.folder, idle, compact) {
                            focus.clearFocus()
                            model.pick(entry)
                        }
                    }
                    if (model.truncated) item { Text(stringResource(R.string.mt_truncated), Modifier.padding(16.dp)) }
                }
            }
        }
        if (!compact && !paired && path.isNotEmpty() && query == null && model.transfer == null && staged == null) {
            HorizontalDivider(color = colors.outlineVariant)
            Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 3.dp),
                horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
                val large = LocalDensity.current.fontScale > 1.3f || narrow
                if (large) PhoneButton({ creating = true }, Modifier.size(48.dp), enabled = idle,
                    tone = PhoneButtonTone.Outline) {
                    Icon(painterResource(R.drawable.ic_new_folder), stringResource(R.string.cloud_folder))
                } else PhoneButton({ creating = true }, enabled = idle, tone = PhoneButtonTone.Outline) {
                    Icon(painterResource(R.drawable.ic_new_folder), null, Modifier.size(18.dp))
                    Spacer(Modifier.width(7.dp))
                    Text(stringResource(R.string.cloud_folder), style = MaterialTheme.typography.labelLarge)
                }
                PhoneButton(upload, enabled = idle) {
                    Icon(painterResource(R.drawable.ic_tool_upload), null, Modifier.size(18.dp))
                    Spacer(Modifier.width(7.dp))
                    Text(stringResource(R.string.mt_upload), style = MaterialTheme.typography.labelLarge)
                }
            }
        }
    }

    @Composable fun transferStatus() {
        val task = model.transfer
        if (task == null && staged == null) return
        HorizontalDivider(color = colors.outlineVariant)
        val tight = compact
        val tiny = !sideRail && inlineClose != null
        Column(Modifier.fillMaxWidth().padding(horizontal = if (tight) 8.dp else 16.dp,
            vertical = if (tight) 2.dp else 12.dp)) {
            if (task != null) {
                val fraction = if (task.total > 0) (task.done.toDouble() / task.total).coerceIn(0.0, 1.0) else null
                val percent = remember(locale) {
                    java.text.NumberFormat.getPercentInstance(locale).apply { roundingMode = java.math.RoundingMode.DOWN }
                }
                val counts = "${size(task.done)} / ${size(task.total)}"
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Column(Modifier.weight(1f)) {
                        Text(task.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                            style = MaterialTheme.typography.titleSmall)
                        if (tight && fraction != null) Text(counts, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                            style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                    }
                    if (fraction != null) Text(percent.format(fraction), style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold)
                    if (tiny) IconButton(model::cancel, Modifier.size(48.dp)) {
                        Icon(Icons.Default.Close, stringResource(R.string.mt_cancel), tint = colors.error)
                    } else TextButton(onClick = model::cancel, modifier = Modifier.heightIn(min = 48.dp),
                        colors = ButtonDefaults.textButtonColors(contentColor = colors.error)) {
                        Text(stringResource(R.string.mt_cancel))
                    }
                }
                if (fraction != null) {
                    LinearProgressIndicator(progress = { fraction.toFloat() },
                        modifier = Modifier.fillMaxWidth().height(6.dp),
                        trackColor = colors.surfaceVariant, gapSize = 0.dp, drawStopIndicator = {})
                    if (!tight) Text(counts, Modifier.padding(top = 6.dp), style = MaterialTheme.typography.labelLarge)
                } else LinearProgressIndicator(Modifier.fillMaxWidth())
            } else if (staged != null) {
                @Composable fun actions() {
                    TextButton(onClick = model::discard, modifier = Modifier.heightIn(min = 48.dp)) {
                        Text(stringResource(R.string.mt_discard))
                    }
                    PhoneButton(onClick = { explain(DocumentUse.Save) { export.launch(staged.name) } }) {
                        Text(stringResource(R.string.mt_save))
                    }
                }
                @Composable fun name(modifier: Modifier) {
                    Text(staged.name, modifier, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                        style = MaterialTheme.typography.titleSmall)
                }
                if (tiny || tight && sideRail) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        name(Modifier.weight(1f))
                        if (tiny) {
                            IconButton(model::discard, Modifier.size(48.dp)) {
                                Icon(Icons.Default.Delete, stringResource(R.string.mt_discard), tint = colors.error)
                            }
                            PhoneButton({ explain(DocumentUse.Save) { export.launch(staged.name) } }, Modifier.size(48.dp)) {
                                Icon(painterResource(R.drawable.ic_tool_download), stringResource(R.string.mt_save))
                            }
                        } else actions()
                    }
                } else {
                    name(Modifier)
                    FlowRow(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.End) {
                        actions()
                    }
                }
            }
        }
    }

    // The document provider, not a guessed path, grants access to each local file.
    @Composable fun ColumnScope.localBrowser() {
        val busy = model.transfer != null || staged != null
        val documents = model.documents
        @Composable fun choose() {
            PhoneButton({ explain(DocumentUse.Select) { chooseDocuments.launch(arrayOf("*/*")) } }, enabled = idle && !model.readingSelection,
                tone = PhoneButtonTone.Outline) {
                Text(stringResource(R.string.workspace_choose))
            }
        }
        @Composable fun headingRow() {
            BoxWithConstraints(Modifier.fillMaxWidth().background(colors.background)
                .padding(start = 16.dp, end = 8.dp, top = if (compact) 3.dp else 6.dp,
                    bottom = if (compact) 3.dp else 6.dp)) {
                val inline = maxWidth >= 286.dp * LocalDensity.current.fontScale
                Column(Modifier.fillMaxWidth()) {
                    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(painterResource(R.drawable.ic_devices_outline), null, Modifier.size(20.dp))
                        Text(stringResource(if (paired) R.string.workspace_local else R.string.workspace_selected),
                            Modifier.weight(1f).padding(horizontal = 8.dp).semantics { heading() },
                            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        if (inline && !busy) choose()
                        if (documents.isNotEmpty()) IconButton(model::clearDocuments, enabled = !busy) {
                            Icon(Icons.Default.Close, stringResource(R.string.workspace_deselect))
                        }
                    }
                    if (!inline && !busy) choose()
                }
            }
        }
        if (paired) headingRow()
        if (model.readingSelection) LinearProgressIndicator(Modifier.fillMaxWidth())
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(localScroll)) {
            if (!paired) headingRow()
            if (!busy) {
                if (documents.isEmpty()) Text(stringResource(R.string.workspace_select_note),
                    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                if (path.isEmpty()) Text(stringResource(R.string.workspace_destination),
                    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
            }
            documents.forEach { doc ->
                FileRow(doc.name, doc.size?.takeIf { it >= 0 }?.let { size(it) }.orEmpty(),
                    false, idle && path.isNotEmpty(), compact, local = true) { selected = doc }
            }
            if (!paired && path.isNotEmpty() && !busy) {
                TextButton({ local = false }, Modifier.padding(horizontal = 12.dp)) {
                    Text(stringResource(R.string.workspace_remote) + "  ·  " + path, maxLines = 2,
                        overflow = TextOverflow.MiddleEllipsis)
                }
            }
        }
    }
    @Composable fun Side(isLocal: Boolean, modifier: Modifier) {
        val active = isLocal == local
        val title = stringResource(if (isLocal) R.string.workspace_local else R.string.workspace_remote)
        val tint = if (active) colors.primary else colors.onSurfaceVariant
        val plate = if (active) colors.surface else Color.Transparent
        Column(modifier.clip(ControlShape)
            .selectable(selected = active, onClick = { focus.clearFocus(); local = isLocal }, role = Role.Tab)
            .background(feedbackColor(plate), ControlShape)
            .border(1.dp, if (active) colors.outlineVariant else Color.Transparent, ControlShape)
            .heightIn(min = 48.dp).padding(4.dp),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            if (sideRail) Icon(painterResource(if (isLocal) R.drawable.ic_devices_outline else R.drawable.ic_desktop),
                null, Modifier.size(20.dp), tint = tint)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.Center) {
                Text(title, color = tint, fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                    style = MaterialTheme.typography.labelLarge, maxLines = if (sideRail || LocalDensity.current.fontScale > 1.35f) 2 else 1,
                    overflow = TextOverflow.Ellipsis, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
                if (!isLocal && !sideRail && !compact && peerLabel.isNotBlank() && LocalDensity.current.fontScale < 1.4f) {
                    Text(" · $peerLabel", color = tint, style = MaterialTheme.typography.labelMedium,
                        maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                }
            }
        }
    }
    @Composable fun ColumnScope.browser() {
        if (local) localBrowser() else folderList()
        transferStatus()
    }
    when {
        paired -> Row(Modifier.weight(1f).fillMaxWidth()) {
            Column(Modifier.fillMaxWidth(.46f).fillMaxHeight()) {
                localBrowser()
                // Keep cancellation and export reachable even after scrolling to the
                // last selected file. The two panes have independent scroll positions.
                transferStatus()
            }
            VerticalDivider(color = colors.outlineVariant)
            Column(Modifier.weight(1f).fillMaxHeight()) { folderList() }
        }
        sideRail -> Row(Modifier.weight(1f).fillMaxWidth()) {
            // Reserve vertical space for actual files when a phone is on its side.
            val railWidth = 88.dp * LocalDensity.current.fontScale.coerceIn(1f, 1.5f)
            Column(Modifier.width(railWidth).fillMaxHeight().selectableGroup().verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally) {
                if (inlineClose != null) CloseTool(inlineClose)
                Side(true, Modifier.fillMaxWidth())
                Side(false, Modifier.fillMaxWidth())
            }
            VerticalDivider(color = colors.outlineVariant)
            Column(Modifier.weight(1f).fillMaxHeight()) { browser() }
        }
        else -> {
            // With a tall keyboard, a second navigation row would leave no
            // visible result. Search Back restores both tabs without losing the folder.
            if (inlineClose == null || local || query == null) {
                Row(Modifier.fillMaxWidth().padding(horizontal = if (compact) 2.dp else 14.dp,
                    vertical = if (compact) 0.dp else 4.dp)
                    .background(colors.surfaceContainerLow, RoundedCornerShape(10.dp))
                    .padding(if (compact) 0.dp else 3.dp).selectableGroup(), verticalAlignment = Alignment.CenterVertically) {
                    if (inlineClose != null) CloseTool(inlineClose)
                    Side(true, Modifier.weight(1f))
                    Side(false, Modifier.weight(1f))
                }
            }
            browser()
        }
    }
}

@Composable
private fun FileEmpty(message: Int, compact: Boolean, retry: (() -> Unit)? = null) {
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = if (compact) 12.dp else 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (!compact) FileGlyph(true, R.drawable.ic_folder_outline, colors.primary, false)
        Text(stringResource(message), color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyLarge)
        if (retry != null) PhoneButton(onClick = retry, tone = PhoneButtonTone.Soft) {
            Text(stringResource(R.string.mt_refresh))
        }
    }
}

@Composable
private fun FileRow(name: String, sub: String, folder: Boolean, enabled: Boolean, compact: Boolean, local: Boolean = false, choose: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val large = compact && LocalDensity.current.fontScale > 1.35f
    val download = stringResource(if (local) R.string.workspace_upload else R.string.mt_download)
    val context = LocalContext.current
    var menu by remember(name) { mutableStateOf(false) }
    val ext = name.substringAfterLast('.', "").lowercase()
    val icon = when {
        folder -> R.drawable.ic_folder_outline
        ext in listOf("png", "jpg", "gif", "webp", "jpeg", "avif", "heic") -> R.drawable.ic_image_file
        ext in listOf("mov", "mp4", "avi", "mkv") -> R.drawable.ic_video_file
        ext in listOf("zip", "tar", "gz", "7z", "rar", "xz") -> R.drawable.ic_archive_file
        else -> R.drawable.ic_tool_document
    }
    val tint = when {
        folder -> colors.primary
        icon == R.drawable.ic_image_file || icon == R.drawable.ic_video_file -> Color(0xFF8658D9)
        ext == "pdf" -> colors.error
        ext in listOf("xls", "xlsx", "csv", "ods") -> colors.connected
        ext in listOf("doc", "docx", "odt") -> colors.primary
        icon == R.drawable.ic_archive_file -> colors.tertiary
        else -> colors.onSurfaceVariant
    }
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button,
        onClickLabel = if (folder) null else download, onClick = choose)
        .heightIn(min = if (compact) 48.dp else 64.dp)
        .padding(start = if (compact) 12.dp else 16.dp, end = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(11.dp), verticalAlignment = Alignment.CenterVertically) {
        if (!large) FileGlyph(folder, icon, tint, compact)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                style = if (compact) MaterialTheme.typography.bodyMedium else MaterialTheme.typography.bodyLarge,
                fontSize = if (compact) 14.sp else 15.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.sp)
            if (sub.isNotBlank()) Text(sub, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall, letterSpacing = 0.sp)
        }
        Box {
            IconButton({ menu = true }, Modifier.size(48.dp)) {
                Icon(Icons.Default.MoreVert, stringResource(R.string.cloud_more_file, name),
                    Modifier.size(19.dp).rotate(90f), tint = colors.onSurfaceVariant)
            }
            DropdownMenu(menu, onDismissRequest = { menu = false }, shape = ControlShape, containerColor = colors.surface) {
                DropdownMenuItem(text = { Text(if (folder) stringResource(R.string.cloud_open) else download) },
                    leadingIcon = { Icon(painterResource(when {
                        folder -> R.drawable.ic_folder_outline
                        local -> R.drawable.ic_tool_upload
                        else -> R.drawable.ic_tool_download
                    }), null, Modifier.size(19.dp)) },
                    enabled = enabled, onClick = { menu = false; choose() })
                DropdownMenuItem(text = { Text(stringResource(R.string.cloud_copy_name)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_copy_outline), null, Modifier.size(19.dp)) },
                    onClick = {
                        menu = false
                        context.getSystemService(android.content.ClipboardManager::class.java)
                            ?.setPrimaryClip(android.content.ClipData.newPlainText("PeerDesk", name))
                    })
            }
        }
    }
    HorizontalDivider(Modifier.padding(start = if (large) 12.dp else if (compact) 49.dp else 59.dp, end = 16.dp), color = colors.outlineVariant)
}
