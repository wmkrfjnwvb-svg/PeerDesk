package ai.peerdesk.app

import android.app.Activity
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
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
    val context = LocalContext.current
    val auth by rememberUpdatedState(onAuthenticated)
    LaunchedEffect(model, server, code, terminal) { model.open(server, code, password, terminal) }
    LaunchedEffect(model.ready) { if (model.ready) auth() }
    val closeCurrent by rememberUpdatedState(onClose)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(model, context, lifecycle, terminal) {
        val activity = context as? Activity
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
    val draft = remember(model, terminal) { mutableStateOf("") }
    val hasDraft by remember(draft) { derivedStateOf { terminal && draft.value.isNotEmpty() } }
    var confirm by remember(model, terminal) { mutableStateOf(false) }
    fun close() {
        if (hasDraft || model.transfer != null || model.toSave != null) confirm = true else onClose()
    }
    BackHandler { if (!terminal && model.canGoBack) model.back() else close() }
    if (confirm) {
        AlertDialog(onDismissRequest = { confirm = false }, shape = RoundedCornerShape(16.dp),
            containerColor = MaterialTheme.colorScheme.surface, title = { Text(stringResource(if (hasDraft) R.string.mt_discard_title else R.string.mt_stop_title)) },
            text = { Text(stringResource(if (hasDraft) R.string.mt_discard_body else R.string.mt_stop_body)) },
            confirmButton = {
                TextButton(onClick = onClose, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                    Text(stringResource(if (hasDraft) R.string.mt_discard_close else R.string.mt_stop))
                }
            },
            dismissButton = { TextButton(onClick = { confirm = false }) { Text(stringResource(if (hasDraft) R.string.mt_cancel else R.string.mt_continue)) } })
    }
    val colors = MaterialTheme.colorScheme
    // Measure after system bars, cutouts and IME. Orientation alone misses split-screen
    // and the much shorter window left above a landscape keyboard.
    BoxWithConstraints(Modifier.fillMaxSize().background(colors.surface).safeDrawingPadding()) {
        val compact = maxHeight < 430.dp
        val short = maxHeight < 220.dp
        val width = maxWidth
        val inlineKeys = compact && (width >= 480.dp || (maxHeight < 300.dp && width >= 320.dp))
        var typeSize by remember { mutableIntStateOf(14) }
        Column(Modifier.fillMaxSize()) {
            if (!short) ToolHeader(model, terminal, hasDraft, code, compact, ::close, typeSize, onSwitch, width) { typeSize = it }
            if ((!model.ready && !model.ended) || model.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
            model.notice?.let {
                Surface(color = if (it.error) colors.errorContainer else colors.primaryContainer,
                    shape = ControlShape, modifier = Modifier.padding(horizontal = 16.dp, vertical = if (compact) 0.dp else 8.dp)) {
                    Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(it.text, Modifier.weight(1f).heightIn(max = if (compact) 48.dp else 88.dp)
                            .verticalScroll(rememberScrollState()).padding(vertical = if (compact) 2.dp else 10.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyMedium)
                        IconButton(onClick = { if (model.ended) close() else model.dismiss() }, modifier = Modifier.size(48.dp)) {
                            Icon(Icons.Default.Close, stringResource(if (model.ended) R.string.mt_close else R.string.mt_dismiss))
                        }
                    }
                }
            }
            val inlineClose: (() -> Unit)? = if (short) ::close else null
            if (terminal) {
                // Leave space for the editor and send button. Only the shortcuts scroll.
                val keyWidth = if (short || inlineKeys) {
                    (width - 300.dp - if (short) 48.dp else 0.dp).coerceAtLeast(76.dp)
                } else null
                TerminalPanel(model, compact, inlineClose, keyWidth, typeSize, draft)
            } else {
                FilePanel(model, compact, inlineClose, showUploadLabel = width >= 460.dp * LocalDensity.current.fontScale,
                    paired = width >= 740.dp && !short && LocalDensity.current.fontScale <= 1.4f)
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
private fun ToolHeader(model: MobileToolModel, terminal: Boolean, hasDraft: Boolean, code: String, compact: Boolean, close: () -> Unit, typeSize: Int, onSwitch: ((DeviceAction) -> Unit)?, width: Dp, resize: (Int) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val label = stringResource(when { model.ended -> R.string.mt_ended; model.ready -> R.string.mt_ready; else -> R.string.mt_wait })
    val color = when {
        model.ended -> colors.error
        model.ready -> colors.connected
        else -> colors.tertiary
    }
    val title = stringResource(if (terminal) R.string.mt_terminal else R.string.mt_files)
    var menu by remember(onSwitch != null) { mutableStateOf(false) }
    // The compact terminal needs four 48 dp targets and 20 dp of padding before any text.
    val statusBelow = compact && terminal && width < 212.dp + 184.dp * LocalDensity.current.fontScale
    val tightMenu = menu && width < 261.dp // Five targets, a divider and the usual padding.
    Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = if (tightMenu) 4.dp else 16.dp,
        top = if (compact) 0.dp else 6.dp, bottom = if (compact) 0.dp else 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (onSwitch != null) {
            var switching by remember { mutableStateOf<DeviceAction?>(null) }
            var ending by remember { mutableStateOf(false) }
            if (menu) {
                BackHandler { menu = false }
                val wide = width >= 640.dp * LocalDensity.current.fontScale
                IconButton({ menu = false }, Modifier.size(48.dp)) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back))
                }
                if (!tightMenu) VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
                val menuButton = if (wide) Modifier.heightIn(min = 48.dp) else Modifier.size(48.dp)
                val other = if (terminal) DeviceAction.Files else DeviceAction.Terminal
                for (action in listOf(DeviceAction.Control, other)) {
                    val caption = stringResource(action.title)
                    val description = stringResource(R.string.workspace_switch, caption)
                    TextButton(
                        onClick = { switching = action }, enabled = model.transfer == null && model.toSave == null,
                        modifier = menuButton,
                        colors = ButtonDefaults.textButtonColors(contentColor = colors.onSurface),
                        contentPadding = PaddingValues(horizontal = if (wide) 16.dp else 8.dp),
                    ) {
                        Icon(painterResource(action.icon), description)
                        if (wide) Text(caption, Modifier.padding(start = 8.dp).clearAndSetSemantics {})
                    }
                }
                val activity = LocalContext.current as? Activity
                val portrait = LocalConfiguration.current.orientation == Configuration.ORIENTATION_PORTRAIT
                IconButton({
                    activity?.requestedOrientation = if (portrait) ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        else ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                }, enabled = activity != null && !activity.isInMultiWindowMode, modifier = Modifier.size(48.dp)) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.workspace_rotate))
                }
                Spacer(Modifier.weight(1f))
                TextButton({
                    if (hasDraft || model.transfer != null || model.toSave != null) close() else ending = true
                }, colors = ButtonDefaults.textButtonColors(contentColor = colors.error),
                    modifier = menuButton,
                    contentPadding = PaddingValues(horizontal = 8.dp)) {
                    Icon(painterResource(R.drawable.ic_power_session), stringResource(R.string.workspace_end))
                    if (wide) Text(stringResource(R.string.workspace_end), Modifier.padding(start = 8.dp).clearAndSetSemantics {})
                }
                if (ending) AlertDialog(onDismissRequest = { ending = false },
                    title = { Text(stringResource(R.string.workspace_end_title)) },
                    confirmButton = { TextButton({ ending = false; close() }) { Text(stringResource(R.string.workspace_end)) } },
                    dismissButton = { TextButton({ ending = false }) { Text(stringResource(R.string.mt_cancel)) } })
            } else IconButton({ menu = true }, Modifier.size(48.dp)) {
                Icon(painterResource(R.drawable.ic_desktop), stringResource(R.string.workspace_menu))
            }
            switching?.let { destination ->
                val title = stringResource(R.string.workspace_switch, stringResource(destination.title))
                AlertDialog(onDismissRequest = { switching = null },
                    title = { Text(title) },
                    text = { Text(stringResource(if (hasDraft) R.string.mt_switch_draft else R.string.workspace_warn)) },
                    confirmButton = {
                        TextButton({ switching = null; onSwitch(destination) },
                            enabled = model.transfer == null && model.toSave == null) { Text(title) }
                    },
                    dismissButton = { TextButton({ switching = null }) { Text(stringResource(R.string.mt_cancel)) } })
            }
            if (menu) return@Row
        } else CloseTool(close)
        val large = !compact && (LocalDensity.current.fontScale > 1.3f || terminal && width < 390.dp)
        if (compact) {
            Text("$title   ${formatCode(code)}", Modifier.weight(1f).semantics { heading() },
                style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        } else {
            Column(Modifier.weight(1f).padding(start = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, Modifier.semantics { heading() }, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium.copy(fontSize = 18.sp),
                    fontWeight = FontWeight.SemiBold)
                Text(formatCode(code), maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.bodyMedium,
                    color = colors.onSurfaceVariant, fontFamily = FontFamily.Monospace)
                if (large) ConnectionLabel(label, color)
            }
        }
        if (!large && !statusBelow) ConnectionLabel(label, color)
        if (terminal) {
            for (delta in listOf(-1, 1)) {
                val description = stringResource(if (delta < 0) R.string.mt_smaller else R.string.mt_larger)
                TextButton(onClick = { resize(typeSize + delta) }, enabled = typeSize + delta in 11..22,
                    modifier = Modifier.size(48.dp).semantics { contentDescription = description },
                    contentPadding = PaddingValues(0.dp)) {
                    Text(if (delta < 0) "A−" else "A+", maxLines = 1, fontSize = 14.sp)
                }
            }
        }
        if (onSwitch != null) IconButton(close, Modifier.size(48.dp)) {
            Icon(Icons.Default.Close, stringResource(R.string.mt_close))
        }
    }
    if (statusBelow && !menu) {
        Box(Modifier.padding(start = 12.dp, end = 12.dp, bottom = 4.dp)) { ConnectionLabel(label, color) }
    }
    HorizontalDivider(color = colors.outlineVariant)
}

@Composable
private fun ColumnScope.FilePanel(model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?, showUploadLabel: Boolean, paired: Boolean) {
    val context = LocalContext.current
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(), model::upload)
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream"), model::save)
    val chooseDocuments = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments(), model::selectDocuments)
    var selected by remember(model, model.path) { mutableStateOf<SelectedDocument?>(null) }
    selected?.let { document ->
        AlertDialog(onDismissRequest = { selected = null },
            title = { Text(stringResource(R.string.workspace_upload)) },
            text = { Text(stringResource(R.string.workspace_upload_confirm, document.name, model.path)) },
            confirmButton = {
                TextButton({ selected = null; model.uploadSelected(document) },
                    enabled = model.idle && document in model.documents) { Text(stringResource(R.string.workspace_upload)) }
            },
            dismissButton = { TextButton({ selected = null }) { Text(stringResource(R.string.mt_cancel)) } })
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
    val leaf = path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\')
    val upload = { picker.launch(arrayOf("*/*")) }
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    val locale = LocalConfiguration.current.locales[0]
    val dates = remember(locale) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT, locale) }
    val idle = model.idle
    @Composable fun ColumnScope.folderList() {
        Row(Modifier.fillMaxWidth().background(colors.background).padding(horizontal = 8.dp, vertical = if (compact) 0.dp else 6.dp),
            verticalAlignment = Alignment.CenterVertically) {
            if (inlineClose != null) CloseTool(inlineClose)
            if (path.isNotEmpty()) IconButton(onClick = model::back, enabled = model.canGoBack, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Default.KeyboardArrowUp, stringResource(R.string.mt_up))
            } else Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                val title = if (compact) path else leaf.ifEmpty { path }
                val name = title.ifBlank { stringResource(R.string.mt_locations) }
                Text(if (paired) stringResource(R.string.workspace_remote) + "  ·  " + name else name, maxLines = 1,
                    overflow = TextOverflow.MiddleEllipsis, fontWeight = FontWeight.SemiBold,
                    style = MaterialTheme.typography.titleMedium)
                if (!compact && leaf.isNotEmpty() && path.trim('/', '\\') != leaf) {
                    Text(path, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                        style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                }
            }
            IconButton(onClick = model::refresh, enabled = model.idle, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Default.Refresh, stringResource(R.string.mt_refresh))
            }
            if (!paired && path.isNotEmpty() && model.transfer == null && staged == null) {
                if (showUploadLabel || !compact && LocalDensity.current.fontScale <= 1.3f) UploadButton(upload, model.idle, Modifier.heightIn(min = 48.dp))
                else FilledIconButton(upload, enabled = model.idle, shape = ControlShape, modifier = Modifier.size(48.dp)) {
                    Icon(painterResource(R.drawable.ic_tool_upload), stringResource(R.string.mt_upload))
                }
            }
        }
        key(path) {
            LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(vertical = 4.dp)) {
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
                    if (model.entries.isEmpty() && idle) item { FileEmpty(R.string.mt_empty, compact) }
                    items(model.entries) { entry ->
                        val subtitle = remember(entry, dates) {
                            buildList {
                                if (!entry.folder) add(size(entry.size))
                                if (entry.modified in 1..253402300799L) add(dates.format(Date(entry.modified * 1000)))
                            }.joinToString("   ")
                        }
                        FileRow(entry.name, subtitle, entry.folder, idle, compact) { model.pick(entry) }
                    }
                    if (model.truncated) item { Text(stringResource(R.string.mt_truncated), Modifier.padding(16.dp)) }
                }
            }
        }
    }

    @Composable fun transferStatus() {
        if (model.transfer != null || staged != null) {
            HorizontalDivider(color = colors.outlineVariant)
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = if (compact) 2.dp else 12.dp)) {
                val task = model.transfer
                when {
                    task != null -> {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(task.name, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                                style = MaterialTheme.typography.titleSmall)
                            TextButton(onClick = model::cancel,
                                colors = ButtonDefaults.textButtonColors(contentColor = colors.error)) {
                                Text(stringResource(R.string.mt_cancel))
                            }
                        }
                        if (task.total > 0) {
                            val fraction = (task.done.toDouble() / task.total).coerceIn(0.0, 1.0)
                            LinearProgressIndicator(progress = { fraction.toFloat() },
                                modifier = Modifier.fillMaxWidth().height(6.dp), trackColor = colors.surfaceVariant,
                                gapSize = 0.dp, drawStopIndicator = {})
                            val percent = remember(locale) {
                                java.text.NumberFormat.getPercentInstance(locale).apply { roundingMode = java.math.RoundingMode.DOWN }
                            }
                            Row(Modifier.fillMaxWidth().padding(top = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Text("${size(task.done)} / ${size(task.total)}", Modifier.weight(1f), style = MaterialTheme.typography.labelLarge)
                                Text(percent.format(fraction),
                                    style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
                            }
                        } else LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                    staged != null -> {
                        Text(staged.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.titleSmall)
                        FlowRow(Modifier.fillMaxWidth().padding(top = 8.dp), horizontalArrangement = Arrangement.End) {
                            TextButton(onClick = model::discard) { Text(stringResource(R.string.mt_discard)) }
                            Button(onClick = { export.launch(staged.name) }, shape = ControlShape, colors = actionColors()) {
                                Text(stringResource(R.string.mt_save))
                            }
                        }
                    }
                    else -> Unit
                }
            }
        }
    }

    // The document provider, not a guessed path, grants access to each local file.
    @Composable fun localFiles() {
        val docs = model.documents
        val busy = model.transfer != null || staged != null
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = if (compact) 4.dp else 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_devices_outline), null, Modifier.size(20.dp))
                Text(stringResource(if (paired) R.string.workspace_local else R.string.workspace_selected),
                    Modifier.weight(1f).padding(start = 8.dp).semantics { heading() },
                    style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                if (docs.isNotEmpty()) IconButton(model::clearDocuments, enabled = !busy) {
                    Icon(Icons.Default.Close, stringResource(R.string.workspace_deselect))
                }
            }
            if (!busy) {
                if (docs.isEmpty()) Text(stringResource(R.string.workspace_select_note),
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton({ chooseDocuments.launch(arrayOf("*/*")) }, enabled = idle && !model.readingSelection,
                        modifier = Modifier.heightIn(min = 48.dp), shape = ControlShape,
                        contentPadding = PaddingValues(horizontal = 12.dp)) {
                        Text(stringResource(R.string.workspace_choose))
                    }
                    if (path.isNotEmpty() && paired) UploadButton(upload, model.idle, Modifier.heightIn(min = 48.dp))
                }
                if (path.isEmpty()) Text(stringResource(R.string.workspace_destination),
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
            }
            if (model.readingSelection) LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
    @Composable fun authorizedFiles() {
        model.documents.forEach { doc ->
            FileRow(doc.name, doc.size?.takeIf { it >= 0 }?.let { size(it) }.orEmpty(),
                false, idle && path.isNotEmpty(), compact, local = true) { selected = doc }
        }
    }
    if (paired) {
        Row(Modifier.weight(1f).fillMaxWidth()) {
            Column(Modifier.fillMaxWidth(.46f).fillMaxHeight().verticalScroll(rememberScrollState())) {
                localFiles()
                transferStatus()
                authorizedFiles()
            }
            VerticalDivider(color = colors.outlineVariant)
            Column(Modifier.weight(1f).fillMaxHeight()) { folderList() }
        }
    } else {
        var local by remember { mutableStateOf(false) }
        if (!compact) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                for (isLocal in listOf(true, false)) {
                    Tab(selected = local == isLocal, onClick = { local = isLocal }, modifier = Modifier.weight(1f),
                        selectedContentColor = colors.primary, unselectedContentColor = colors.onSurfaceVariant,
                        text = { Text(stringResource(if (isLocal) R.string.workspace_local else R.string.workspace_remote)) })
                }
            }
            Row {
                repeat(2) { index ->
                    HorizontalDivider(Modifier.weight(1f), thickness = 2.dp,
                        color = if ((index == 0) == local) colors.primary else colors.outlineVariant)
                }
            }
        }
        if (!compact && local) {
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                localFiles()
                authorizedFiles()
                if (path.isNotEmpty() && model.transfer == null && staged == null) {
                    TextButton({ local = false }, Modifier.padding(horizontal = 12.dp)) {
                        Text(stringResource(R.string.workspace_remote) + "  ·  " + path, maxLines = 2,
                            overflow = TextOverflow.MiddleEllipsis)
                    }
                }
            }
        } else folderList()
        transferStatus()
    }
}

@Composable
private fun UploadButton(upload: () -> Unit, enabled: Boolean, modifier: Modifier) {
    Button(onClick = upload, enabled = enabled, colors = actionColors(), shape = ControlShape, modifier = modifier) {
        Icon(painterResource(R.drawable.ic_tool_upload), null)
        Spacer(Modifier.width(8.dp))
        Text(stringResource(R.string.mt_upload))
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
    val download = stringResource(if (local) R.string.workspace_upload else R.string.mt_download)
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button,
        onClickLabel = if (folder) null else download, onClick = choose)
        .heightIn(min = if (compact) 48.dp else 66.dp).padding(horizontal = 20.dp, vertical = if (compact) 4.dp else 10.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(if (folder) R.drawable.ic_folder_outline else R.drawable.ic_tool_document), null,
            Modifier.size(28.dp), tint = if (folder) colors.primary else colors.onSurfaceVariant)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.Medium)
            if (sub.isNotBlank()) Text(sub, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
        }
        val action = Modifier.size(22.dp).alpha(if (enabled) 1f else .48f)
        if (folder) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, action, tint = colors.onSurfaceVariant)
        else Icon(painterResource(if (local) R.drawable.ic_tool_upload else R.drawable.ic_tool_download), download, action, tint = colors.primary)
    }
    HorizontalDivider(Modifier.padding(start = 62.dp, end = 20.dp), color = colors.outlineVariant)
}

private val terminalKeys = listOf("Ctrl+C" to "\u0003", "Tab" to "\t", "Esc" to "\u001b",
    "↑" to "\u001b[A", "↓" to "\u001b[B", "←" to "\u001b[D", "→" to "\u001b[C",
    "Ctrl+D" to "\u0004", "⌫" to "\u007f")

@Composable
private fun ColumnScope.TerminalPanel(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?, keyWidth: Dp?, typeSize: Int,
    draft: MutableState<String>,
) {
    var command by draft
    var hidden by remember { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    fun submit() {
        if (model.send("input", command + "\r")) command = ""
    }
    BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).background(Color(0xFF142031))
        .padding(horizontal = if (compact) 8.dp else 16.dp, vertical = if (compact) 4.dp else 16.dp)) {
        val page = model.page
        val scale = LocalDensity.current.fontScale
        val glyph = 8.45f * scale * typeSize / 14f
        val line = (typeSize + 6) * scale
        val cols = (maxWidth.value / glyph).toInt().coerceIn(8, 256)
        val rows = (maxHeight.value / line).toInt().coerceIn(2, 128)
        LaunchedEffect(cols, rows, model.ready) {
            if (model.ready) {
                // Don't shrink the remote shell repeatedly during the IME animation.
                kotlinx.coroutines.delay(80)
                model.send("resize", cols.toString(), rows.toString())
            }
        }
        // A previous or final frame may be larger than the newly measured grid.
        val scroll = rememberScrollState()
        val density = LocalDensity.current
        val height = maxHeight
        LaunchedEffect(page.row, page.cursor, height, line) {
            if (page.cursor) with(density) {
                val top = (page.row * line).dp.roundToPx()
                val bottom = ((page.row + 1) * line).dp.roundToPx()
                if (top < scroll.value) scroll.scrollTo(top)
                else if (bottom > scroll.value + height.roundToPx()) scroll.scrollTo(bottom - height.roundToPx())
            }
        }
        Box(Modifier.fillMaxSize().verticalScroll(scroll).horizontalScroll(rememberScrollState())) {
            SelectionContainer {
                Text(page.text, fontFamily = FontFamily.Monospace, fontSize = typeSize.sp, lineHeight = (typeSize + 6).sp,
                    color = Color(0xFFEDF3FC), softWrap = false, letterSpacing = 0.sp)
            }
            if (page.cursor && model.ready && page.col in 0 until cols && page.row in 0 until rows) {
                Box(Modifier.offset((page.col * glyph).dp, ((page.row + 1) * line - 3).dp)
                    .size(glyph.dp, 2.dp).background(Color(0xFF6DE0B4)))
            }
        }
    }
    // When the keyboard still occupies most of the window as a shell ends,
    // keep the final screen visible until Android dismisses the keyboard.
    if (model.ended && inlineClose != null) return
    @Composable fun keys(modifier: Modifier) {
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
                Button(onClick = {
                    // A local draft belongs to the editor. Interrupt and cursor keys must never
                    // transmit it. Tab completion is the only shortcut that needs a visible prefix.
                    when {
                        key == "\u007f" && command.isNotEmpty() ->
                            command = command.substring(0, command.offsetByCodePoints(command.length, -1))
                        key == "\t" && !hidden -> { if (model.send("input", command + key)) command = "" }
                        key == "\u0003" -> { if (model.send("input", key)) command = "" }
                        else -> model.send("input", key)
                    }
                }, enabled = model.ready, contentPadding = PaddingValues(horizontal = 7.dp, vertical = 4.dp),
                    border = thinBorder(),
                    colors = ButtonDefaults.buttonColors(containerColor = colors.surface, contentColor = colors.onSurface),
                    shape = RoundedCornerShape(8.dp), modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)) {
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
    if (keyWidth == null) keys(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp))
    Row(Modifier.fillMaxWidth().padding(start = if (compact) 4.dp else 12.dp, end = 8.dp,
        top = if (keyWidth != null) 4.dp else 0.dp, bottom = if (compact) 4.dp else 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (inlineClose != null) CloseTool(inlineClose)
        if (keyWidth != null) {
            keys(Modifier.widthIn(max = keyWidth))
            Spacer(Modifier.width(8.dp))
        }
        OutlinedTextField(value = command, onValueChange = { command = it }, enabled = model.ready,
            modifier = Modifier.weight(1f), singleLine = true, shape = ControlShape,
            textStyle = MaterialTheme.typography.bodyLarge.copy(fontFamily = FontFamily.Monospace),
            colors = OutlinedTextFieldDefaults.colors(focusedContainerColor = colors.background,
                unfocusedContainerColor = colors.background, unfocusedBorderColor = colors.outline),
            placeholder = { Text(stringResource(if (hidden) R.string.mt_hidden else R.string.mt_input), maxLines = 1, overflow = TextOverflow.Ellipsis) },
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = if (hidden) KeyboardType.Password else KeyboardType.Text,
                imeAction = ImeAction.Send), keyboardActions = KeyboardActions(onSend = { submit() }),
            visualTransformation = if (hidden) PasswordVisualTransformation() else VisualTransformation.None,
            trailingIcon = { IconButton(onClick = { hidden = !hidden }, modifier = Modifier.size(48.dp)) {
                Icon(painterResource(if (hidden) R.drawable.ic_eye else R.drawable.ic_eye_off),
                    stringResource(if (hidden) R.string.mt_unhide else R.string.mt_hide),
                    tint = feedbackColor(if (hidden) colors.primary else colors.onSurfaceVariant))
            } })
        Spacer(Modifier.width(8.dp))
        FilledIconButton(onClick = { submit() }, enabled = model.ready, modifier = Modifier.size(56.dp),
            colors = IconButtonDefaults.filledIconButtonColors(containerColor = PeerBlue, contentColor = Color.White),
            shape = ControlShape) {
            Icon(Icons.AutoMirrored.Filled.Send, stringResource(R.string.mt_send))
        }
    }
}
