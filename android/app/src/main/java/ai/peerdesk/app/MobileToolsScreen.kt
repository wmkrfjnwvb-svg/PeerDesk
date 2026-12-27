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
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.password
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.font.FontFamily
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
    onSwitch: ((DeviceAction) -> Unit)? = null, onClose: () -> Unit,
) {
    val activity = LocalActivity.current
    val auth by rememberUpdatedState(onAuthenticated)
    LaunchedEffect(model, server, code, terminal) { model.open(server, code, password, terminal) }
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
    var confirm by remember(model) { mutableStateOf(false) }
    val transfer = model.transfer != null || model.toSave != null
    fun close() {
        if (transfer || terminal && model.ready) confirm = true else onClose()
    }
    BackHandler { if (!terminal && model.canGoBack) model.back() else close() }
    if (confirm) {
        val focus = LocalFocusManager.current
        LaunchedEffect(Unit) { focus.clearFocus() }
        val title = if (transfer) R.string.mt_stop_title else R.string.workspace_end_title
        val end = if (transfer) R.string.mt_stop else R.string.workspace_end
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
            else if (terminal) Text(stringResource(R.string.workspace_close_terminal, formatCode(code)))
        }
    }
    val colors = MaterialTheme.colorScheme
    // Measure after system bars, cutouts and IME. Orientation alone misses split-screen
    // and the much shorter window left above a landscape keyboard.
    BoxWithConstraints(Modifier.fillMaxSize().background(colors.surface).safeDrawingPadding()) {
        val compact = maxHeight < 430.dp
        val scale = LocalDensity.current.fontScale
        val rail = onSwitch != null && maxHeight >= 96.dp && maxWidth >= 560.dp && (compact || maxWidth >= 600.dp)
        val expandedRail = rail && maxHeight >= 304.dp && maxWidth >= 1100.dp && scale <= 1.25f
        val railWidth = when {
            !rail -> 0.dp
            expandedRail -> 164.dp
            maxHeight < 304.dp || maxWidth < 724.dp -> 48.dp
            else -> toolCaptionWidth(maxHeight)
        }
        val iconRail = railWidth == 48.dp
        val width = if (rail) maxWidth - railWidth - 1.dp else maxWidth
        val fileRail = compact && width >= 432.dp * LocalDensity.current.fontScale.coerceAtMost(1.2f)
        val short = maxHeight < if (!terminal && !fileRail) 292.dp else 220.dp
        var typeSize by remember { mutableIntStateOf(14) }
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
            ) { Text(stringResource(R.string.workspace_warn)) }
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
                if (!short) ToolHeader(model, terminal, code, compact, ::close, ::end, typeSize, switch, rail, width,
                    menu, { menu = it }, { typeSize = it })
                if ((!model.ready && !model.ended) || model.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
                if (!(terminal && short && model.ready)) model.notice?.let { notice ->
                    val ending = short && terminal && model.ended
                    ToolBanner(notice, compact,
                        Modifier.padding(horizontal = 16.dp, vertical = if (compact) 0.dp else 8.dp),
                        close = ending, dismiss = when {
                            ending -> ::close
                            model.ended -> null
                            else -> model::dismiss
                        })
                }
                val inlineClose: (() -> Unit)? = if (short) ::close else null
                if (terminal) {
                    // Leave space for the editor and send button. Only the shortcuts scroll.
                    val keyWidth = when {
                        short && width < 425.dp -> 48.dp
                        short -> width - 348.dp
                        compact && width >= 480.dp -> width - 300.dp
                        else -> null
                    }
                    TerminalPanel(model, compact, inlineClose, keyWidth, typeSize, combinedMenu = short && width < 276.dp)
                } else {
                    FilePanel(model, compact, inlineClose, allowBack = !menu,
                        paired = width >= 690.dp * scale.coerceIn(1f, 1.35f) && !short && scale <= 1.4f,
                        sideRail = fileRail)
                }
            }
        }
    }
}

@Composable
private fun ToolBanner(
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
private fun CloseTool(close: () -> Unit) {
    IconButton(onClick = close, modifier = Modifier.size(48.dp)) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.mt_close))
    }
}

@Composable
private fun ToolHeader(
    model: MobileToolModel, terminal: Boolean, code: String, compact: Boolean, close: () -> Unit,
    end: () -> Unit, typeSize: Int, onSwitch: ((DeviceAction) -> Unit)?, rail: Boolean, width: Dp, menu: Boolean,
    changeMenu: (Boolean) -> Unit, resize: (Int) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val label = stringResource(when { model.ended -> R.string.mt_ended; model.ready -> R.string.mt_ready; else -> R.string.mt_wait })
    val color = when {
        model.ended -> colors.error
        model.ready -> colors.connected
        else -> colors.tertiary
    }
    val scale = LocalDensity.current.fontScale
    val narrow = width < (if (terminal) 492.dp else 380.dp) * scale
    val foldZoom = terminal && width < 304.dp * scale
    val available = width - 104.dp - (if (!terminal) 0.dp else if (foldZoom) 48.dp else 96.dp)
    val stacked = narrow && (!compact || available < 210.dp * scale)
    val title = stringResource(when {
        narrow && terminal -> R.string.device_terminal
        narrow -> R.string.device_files
        terminal -> R.string.mt_terminal
        else -> R.string.mt_files
    })
    Row(Modifier.fillMaxWidth().padding(horizontal = 4.dp).padding(
        top = if (compact) 0.dp else 6.dp, bottom = if (compact) 0.dp else 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (rail) Spacer(Modifier.width(8.dp))
        else if (onSwitch != null) {
            if (menu) {
                BackHandler { changeMenu(false) }
                val wide = width >= 640.dp * LocalDensity.current.fontScale
                IconButton({ changeMenu(false) }, Modifier.size(48.dp)) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back))
                }
                VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
                // Keep Back and End fixed even at the smallest split-window widths.
                Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically) {
                    val other = if (terminal) DeviceAction.Files else DeviceAction.Terminal
                    for (action in listOf(DeviceAction.Control, other)) {
                        val caption = stringResource(action.title)
                        val description = stringResource(R.string.workspace_switch, caption)
                        TextButton(
                            onClick = { onSwitch(action) }, enabled = model.transfer == null && model.toSave == null,
                            modifier = Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp),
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
                    modifier = Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp),
                    contentPadding = PaddingValues(horizontal = 8.dp)) {
                    Icon(painterResource(R.drawable.ic_power_session), stringResource(R.string.workspace_end))
                    if (wide) Text(stringResource(R.string.workspace_end), Modifier.padding(start = 8.dp).clearAndSetSemantics {})
                }
            } else IconButton({ changeMenu(true) }, Modifier.size(48.dp)) {
                Icon(painterResource(R.drawable.ic_workspace_tools), stringResource(R.string.workspace_menu))
            }
            if (menu) return@Row
        } else CloseTool(close)
        if (compact && !narrow) {
            Text("$title   ${formatCode(code)}", Modifier.weight(1f).semantics { heading() },
                style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        } else {
            Column(Modifier.weight(1f).padding(start = 4.dp)) {
                if (!compact || !narrow) {
                    Text(title, Modifier.semantics { heading() }, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                }
                Text(formatCode(code), maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant,
                    fontFamily = FontFamily.Monospace)
                if (stacked) ConnectionLabel(label, color)
            }
        }
        if (!stacked) ConnectionLabel(label, color)
        if (terminal) {
            @Composable fun zoom() {
                for (delta in listOf(-1, 1)) {
                    val description = stringResource(if (delta < 0) R.string.mt_smaller else R.string.mt_larger)
                    TextButton(onClick = { resize(typeSize + delta) }, enabled = typeSize + delta in 11..22,
                        modifier = Modifier.size(48.dp).semantics { contentDescription = description },
                        contentPadding = PaddingValues(0.dp)) {
                        Text(if (delta < 0) "A−" else "A+", maxLines = 1, fontSize = 14.sp)
                    }
                }
            }
            if (foldZoom) Box {
                var open by remember { mutableStateOf(false) }
                val size = stringResource(R.string.workspace_font_size)
                TextButton({ open = true }, Modifier.size(48.dp).semantics { contentDescription = size },
                    contentPadding = PaddingValues(0.dp)) { Text("Aa", maxLines = 1) }
                DropdownMenu(open, onDismissRequest = { open = false }) {
                    Text(size, Modifier.padding(horizontal = 12.dp), style = MaterialTheme.typography.labelLarge)
                    Row { zoom() }
                }
            } else zoom()
        }
        if (onSwitch != null) IconButton(close, Modifier.size(48.dp)) {
            Icon(Icons.Default.Close, stringResource(R.string.mt_close))
        }
    }
    HorizontalDivider(color = colors.outlineVariant)
}

@Composable
private fun ColumnScope.FilePanel(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?,
    allowBack: Boolean, paired: Boolean, sideRail: Boolean,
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
    LaunchedEffect(model.promptSave, staged) {
        if (model.promptSave && staged != null) {
            model.didPrompt()
            export.launch(staged.name)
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
    val upload = { picker.launch(arrayOf("*/*")) }
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    val dates = remember(locale) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT, locale) }
    val idle = model.idle
    @Composable fun ColumnScope.folderList() {
        FolderNavigation(model, compact, paired, order, { order = it }, query, { query = it }, allowBack, upload)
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
                    Button(onClick = { export.launch(staged.name) }, shape = ControlShape, colors = actionColors(),
                        modifier = Modifier.heightIn(min = 48.dp),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp)) {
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
                            FilledIconButton({ export.launch(staged.name) }, Modifier.size(48.dp), shape = ControlShape) {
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
            OutlinedButton({ chooseDocuments.launch(arrayOf("*/*")) }, enabled = idle && !model.readingSelection,
                modifier = Modifier.heightIn(min = 48.dp), shape = ControlShape,
                contentPadding = PaddingValues(horizontal = 12.dp)) {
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
        Column(modifier.selectable(selected = active, onClick = { focus.clearFocus(); local = isLocal }, role = Role.Tab)
            .background(if (active) colors.primaryContainer else Color.Transparent)
            .heightIn(min = 48.dp).padding(4.dp),
            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            if (sideRail) Icon(painterResource(if (isLocal) R.drawable.ic_devices_outline else R.drawable.ic_desktop),
                null, Modifier.size(20.dp), tint = tint)
            Text(title, color = tint, fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                style = MaterialTheme.typography.labelLarge, maxLines = if (sideRail) 2 else 1,
                overflow = TextOverflow.Ellipsis, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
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
                Row(Modifier.fillMaxWidth().selectableGroup(), verticalAlignment = Alignment.CenterVertically) {
                    if (inlineClose != null) CloseTool(inlineClose)
                    Side(true, Modifier.weight(1f))
                    Side(false, Modifier.weight(1f))
                }
                HorizontalDivider(color = colors.outlineVariant)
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
        if (!compact) Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(44.dp), tint = colors.onSurfaceVariant)
        Text(stringResource(message), color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyLarge)
        if (retry != null) FilledTonalButton(onClick = retry, shape = ControlShape) {
            Text(stringResource(R.string.mt_refresh))
        }
    }
}

@Composable
private fun FileRow(name: String, sub: String, folder: Boolean, enabled: Boolean, compact: Boolean, local: Boolean = false, choose: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val large = compact && LocalDensity.current.fontScale > 1.35f
    val download = stringResource(if (local) R.string.workspace_upload else R.string.mt_download)
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button,
        onClickLabel = if (folder) null else download, onClick = choose)
        .heightIn(min = if (compact) 48.dp else 66.dp).padding(horizontal = if (large) 12.dp else 20.dp, vertical = if (compact) 4.dp else 10.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
        if (!large) Icon(painterResource(if (folder) R.drawable.ic_folder_outline else R.drawable.ic_tool_document), null,
            Modifier.size(28.dp), tint = if (folder) colors.primary else colors.onSurfaceVariant)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = if (large) MaterialTheme.typography.titleSmall else MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.Medium)
            if (sub.isNotBlank()) Text(sub, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                color = colors.onSurfaceVariant, style = if (large) MaterialTheme.typography.bodySmall else MaterialTheme.typography.bodyMedium)
        }
        val action = Modifier.size(22.dp).alpha(if (enabled) 1f else .48f)
        if (folder) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, action, tint = colors.onSurfaceVariant)
        else Icon(painterResource(if (local) R.drawable.ic_tool_upload else R.drawable.ic_tool_download), download, action, tint = colors.primary)
    }
    HorizontalDivider(Modifier.padding(start = if (large) 12.dp else 62.dp, end = 20.dp), color = colors.outlineVariant)
}

private val terminalKeys = listOf("Ctrl+C" to "\u0003", "Tab" to "\t", "Esc" to "\u001b",
    "↑" to "\u001b[A", "↓" to "\u001b[B", "←" to "\u001b[D", "→" to "\u001b[C",
    "Ctrl+D" to "\u0004", "⌫" to "\u007f")

@Composable
private fun ColumnScope.TerminalPanel(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?, keyWidth: Dp?, typeSize: Int,
    combinedMenu: Boolean,
) {
    // Keep the final remote frame read-only. Never leave a private draft in the ended editor.
    var command by remember(model, model.ended) { mutableStateOf("") }
    var hidden by remember(model, model.ended) { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    fun submit() {
        if (model.send("input", command + "\r")) command = ""
    }
    fun shortcut(key: String) {
        // Interrupt and cursor keys never transmit the local draft. Tab completion
        // is the only shortcut that needs a visible prefix.
        when {
            key == "\u007f" && command.isNotEmpty() ->
                command = command.substring(0, command.offsetByCodePoints(command.length, -1))
            key == "\t" && !hidden -> { if (model.send("input", command + key)) command = "" }
            key == "\u0003" -> { if (model.send("input", key)) command = "" }
            else -> model.send("input", key)
        }
    }
    @Composable fun keys(modifier: Modifier, after: (() -> Unit)? = null) {
        Row(modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            terminalKeys.forEach { (label, key) ->
                val description = when (label) {
                    "↑" -> stringResource(R.string.session_key_up)
                    "↓" -> stringResource(R.string.session_key_down)
                    "←" -> stringResource(R.string.session_key_left)
                    "→" -> stringResource(R.string.session_key_right)
                    "⌫" -> stringResource(R.string.mt_backspace)
                    else -> null
                }
                Button(onClick = { shortcut(key); after?.invoke() }, enabled = model.ready,
                    contentPadding = PaddingValues(horizontal = 7.dp, vertical = 4.dp),
                    border = thinBorder(),
                    colors = ButtonDefaults.buttonColors(containerColor = colors.surface, contentColor = colors.onSurface),
                    shape = ControlShape, modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)) {
                    if (description != null) {
                        Text(label, Modifier.clearAndSetSemantics { contentDescription = description },
                            style = MaterialTheme.typography.titleLarge, maxLines = 1)
                    } else {
                        Text(label, fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Medium, maxLines = 1)
                    }
                }
            }
        }
    }
    @Composable fun commandMenu(close: (() -> Unit)? = null) {
        Box {
            var open by remember { mutableStateOf(false) }
            IconButton(onClick = { open = true }, enabled = close != null || model.ready, modifier = Modifier.size(48.dp)) {
                if (close != null) Icon(painterResource(R.drawable.ic_workspace_tools), stringResource(R.string.workspace_menu))
                else Icon(painterResource(R.drawable.ic_keys), stringResource(R.string.workspace_shortcuts))
            }
            DropdownMenu(open, onDismissRequest = { open = false }) {
                Row(Modifier.width(244.dp)) {
                    if (close != null) CloseTool { open = false; close() }
                    keys(Modifier.weight(1f).padding(horizontal = 6.dp)) { open = false }
                }
            }
        }
    }
    // In a shallow IME viewport an extra error row can hide the prompt.
    // Borrow the shortcut slot until retry or dismissal without resizing the PTY.
    val warning = model.notice?.takeIf { inlineClose != null && model.ready }
    @Composable fun warningButton(notice: ToolNotice) {
        Box {
            var open by remember(notice) { mutableStateOf(false) }
            FilledIconButton({ open = true }, Modifier.size(48.dp)
                .semantics { liveRegion = LiveRegionMode.Polite }, shape = ControlShape,
                colors = IconButtonDefaults.filledIconButtonColors(containerColor = colors.errorContainer)) {
                Icon(Icons.Default.Info, notice.text, tint = colors.onErrorContainer)
            }
            DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
                ToolBanner(notice, compact = false, Modifier.width(272.dp), dismiss = model::dismiss)
            }
        }
    }
    // In very narrow split windows, a session menu beside the output leaves the
    // entire bottom row to the editor and the send action.
    Row(Modifier.fillMaxWidth().weight(1f)) {
        if (combinedMenu && !model.ended) {
            if (warning != null) warningButton(warning) else commandMenu(inlineClose)
        }
        TerminalOutput(model, compact, typeSize, Modifier.weight(1f).fillMaxHeight())
    }
    // The final frame should remain visible while Android dismisses the keyboard.
    if (model.ended) return
    val narrow = keyWidth == 48.dp
    if (keyWidth == null) keys(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp))
    Row(Modifier.fillMaxWidth().padding(start = if (narrow) 0.dp else if (compact) 4.dp else 12.dp,
        end = if (narrow) 0.dp else 8.dp, top = if (keyWidth != null) 4.dp else 0.dp,
        bottom = if (compact) 4.dp else 8.dp), verticalAlignment = Alignment.CenterVertically) {
        if (!combinedMenu) {
            if (inlineClose != null) CloseTool(inlineClose)
            if (warning != null && keyWidth != null) {
                if (keyWidth >= 192.dp) {
                    ToolBanner(warning, compact = true, Modifier.width(keyWidth), dismiss = model::dismiss)
                    Spacer(Modifier.width(8.dp))
                } else warningButton(warning)
            } else if (narrow) commandMenu()
            else if (keyWidth != null) {
                keys(Modifier.widthIn(max = keyWidth))
                Spacer(Modifier.width(8.dp))
            }
        }
        OutlinedTextField(value = command, onValueChange = { command = it }, enabled = model.ready,
            modifier = Modifier.weight(1f).semantics { if (hidden) password() }, singleLine = true, shape = ControlShape,
            textStyle = MaterialTheme.typography.bodyLarge.copy(fontFamily = FontFamily.Monospace),
            colors = OutlinedTextFieldDefaults.colors(focusedContainerColor = colors.background,
                unfocusedContainerColor = colors.background, unfocusedBorderColor = colors.outline),
            placeholder = { Text(stringResource(if (hidden) R.string.mt_hidden else R.string.mt_input), maxLines = 1, overflow = TextOverflow.Ellipsis) },
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = if (hidden) KeyboardType.Password else KeyboardType.Text,
                imeAction = ImeAction.Send), keyboardActions = KeyboardActions(onSend = { submit() }),
            visualTransformation = if (hidden) PasswordVisualTransformation() else VisualTransformation.None,
            trailingIcon = { IconButton(onClick = { hidden = !hidden }, enabled = model.ready, modifier = Modifier.size(48.dp)) {
                Icon(painterResource(if (hidden) R.drawable.ic_eye else R.drawable.ic_eye_off),
                    stringResource(if (hidden) R.string.mt_unhide else R.string.mt_hide),
                    tint = feedbackColor(if (hidden) colors.primary else colors.onSurfaceVariant))
            } })
        Spacer(Modifier.width(if (narrow) 4.dp else 8.dp))
        FilledIconButton(onClick = { submit() }, enabled = model.ready, modifier = Modifier.size(if (narrow) 48.dp else 56.dp),
            colors = IconButtonDefaults.filledIconButtonColors(containerColor = MaterialTheme.colorScheme.primary, contentColor = MaterialTheme.colorScheme.onPrimary),
            shape = ControlShape) {
            Icon(Icons.AutoMirrored.Filled.Send, stringResource(R.string.mt_send))
        }
    }
}

@Composable
private fun TerminalOutput(model: MobileToolModel, compact: Boolean, typeSize: Int, modifier: Modifier) {
    BoxWithConstraints(modifier.background(Color(0xFF101B1E))
        .padding(horizontal = if (compact) 8.dp else 16.dp, vertical = if (compact) 4.dp else 16.dp)) {
        val page = model.page
        // Use the same font metrics for the PTY grid, glyphs and cursor. Font scaling
        // can be nonlinear, so multiplying sp by fontScale fails on large-text phones.
        val density = LocalDensity.current
        val style = LocalTextStyle.current.copy(fontFamily = FontFamily.Monospace, fontSize = typeSize.sp,
            lineHeight = (typeSize + 6).sp, letterSpacing = 0.sp)
        val measurer = rememberTextMeasurer()
        // Compose trims line-height padding at the paragraph edges. Sample two
        // interior lines so each successive cursor row advances by the true pitch.
        val sample = remember(measurer, style) { measurer.measure("0123456789\n0\n0\n0", style, softWrap = false) }
        val glyph = with(density) { ((sample.getLineRight(0) - sample.getLineLeft(0)) / 10f).toDp() }
        val line = with(density) { (sample.getLineTop(2) - sample.getLineTop(1)).toDp() }
        val cols = (maxWidth / glyph).toInt().coerceIn(8, 256)
        val rows = (maxHeight / line).toInt().coerceIn(2, 128)
        LaunchedEffect(cols, rows, model.ready) {
            if (model.ready) {
                // Don't shrink the remote shell repeatedly during the IME animation.
                kotlinx.coroutines.delay(80)
                model.send("resize", cols.toString(), rows.toString())
            }
        }
        // A previous or final frame may be larger than the newly measured grid.
        val horizontal = rememberScrollState()
        val vertical = rememberScrollState()
        val width = maxWidth
        val height = maxHeight
        val caretX = glyph * page.col.coerceAtLeast(0)
        val caretY = line * page.row.coerceAtLeast(0)
        LaunchedEffect(caretY, caretX, page.cursor, height, width, line, glyph) {
            if (page.cursor) with(density) {
                suspend fun ScrollState.reveal(origin: Dp, size: Dp, viewport: Dp) {
                    if (origin.roundToPx() < value) scrollTo(origin.roundToPx())
                    else if ((origin + size - viewport).roundToPx() > value)
                        scrollTo((origin + size - viewport).roundToPx())
                }
                vertical.reveal(caretY, line, height)
                horizontal.reveal(caretX, glyph, width)
            }
        }
        Box(Modifier.fillMaxSize().verticalScroll(vertical).horizontalScroll(horizontal)) {
            SelectionContainer {
                Text(page.text, style = style, color = Color(0xFFEAF4F5), softWrap = false)
            }
            if (page.cursor && model.ready && page.col in 0 until cols && page.row in 0 until rows) {
                Box(Modifier.offset(caretX, caretY + line - 3.dp).testTag("terminal-cursor")
                    .size(glyph, 2.dp).background(Color(0xFF74E2D6)))
            }
        }
    }
}
