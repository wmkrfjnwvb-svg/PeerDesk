package ai.peerdesk.app

import android.app.Activity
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.*
import androidx.compose.ui.text.style.TextOverflow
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
    onAuthenticated: () -> Unit = {}, model: MobileToolModel = viewModel(), onClose: () -> Unit,
) {
    val context = LocalContext.current
    val auth by rememberUpdatedState(onAuthenticated)
    LaunchedEffect(model, server, code, terminal) { model.open(server, code, password, terminal) }
    LaunchedEffect(model.ready) { if (model.ready) auth() }
    val closeCurrent by rememberUpdatedState(onClose)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(model, context, lifecycle, terminal) {
        val activity = context as? Activity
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
            if (activity?.isChangingConfigurations != true) model.close()
        }
    }
    var confirm by remember { mutableStateOf(false) }
    fun close() { if (model.transfer != null || model.toSave != null) confirm = true else onClose() }
    BackHandler { if (!terminal && model.canGoBack) model.back() else close() }
    if (confirm) {
        AlertDialog(onDismissRequest = { confirm = false }, title = { Text(stringResource(R.string.mt_stop_title)) },
            text = { Text(stringResource(R.string.mt_stop_body)) },
            confirmButton = { TextButton(onClick = onClose) { Text(stringResource(R.string.mt_stop)) } },
            dismissButton = { TextButton(onClick = { confirm = false }) { Text(stringResource(R.string.mt_continue)) } })
    }
    Column(Modifier.fillMaxSize().safeDrawingPadding().imePadding()) {
        Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = 12.dp, top = 6.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = { close() }) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.mt_close))
            }
            Column(Modifier.weight(1f)) {
                Text(stringResource(if (terminal) R.string.mt_terminal else R.string.mt_files),
                    style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                Text(code.chunked(3).joinToString(" "), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant, fontFamily = FontFamily.Monospace)
            }
            val label = when { model.ended -> R.string.mt_ended; model.ready -> R.string.mt_ready; else -> R.string.mt_wait }
            val color = if (model.ready) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
            Surface(shape = RoundedCornerShape(50), color = color.copy(alpha = .1f)) {
                Text(stringResource(label), Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
                    style = MaterialTheme.typography.labelMedium, color = color)
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = .6f))
        if ((!model.ready && !model.ended) || model.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
        model.notice?.let {
            val colors = MaterialTheme.colorScheme
            Surface(color = if (it.error) colors.errorContainer else colors.primaryContainer,
                shape = RoundedCornerShape(12.dp), modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(it.text, Modifier.weight(1f).padding(vertical = 10.dp), style = MaterialTheme.typography.bodyMedium)
                    IconButton(onClick = { if (model.ended) close() else model.dismiss() }) {
                        Icon(Icons.Default.Close, stringResource(R.string.mt_close))
                    }
                }
            }
        }
        if (terminal) TerminalPanel(model) else FilePanel(model)
    }
}

@Composable
private fun ColumnScope.FilePanel(model: MobileToolModel) {
    val context = LocalContext.current
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(), model::upload)
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream"), model::save)
    val staged = model.toSave
    LaunchedEffect(model.promptSave, staged) {
        if (model.promptSave && staged != null) {
            model.didPrompt()
            export.launch(staged.name)
        }
    }
    Row(Modifier.fillMaxWidth().padding(start = 8.dp, end = 8.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        if (model.path.isNotEmpty()) IconButton(onClick = model::back, enabled = model.canGoBack) {
            Icon(Icons.Default.KeyboardArrowUp, stringResource(R.string.mt_up))
        } else Spacer(Modifier.width(10.dp))
        val path = model.path
        val leaf = path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\')
        Column(Modifier.weight(1f)) {
            Text(leaf.ifEmpty { path.ifBlank { stringResource(R.string.mt_locations) } }, maxLines = 1,
                overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.titleSmall)
            if (leaf.isNotEmpty() && path != leaf) {
                Text(path, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        IconButton(onClick = model::refresh, enabled = model.idle) {
            Icon(Icons.Default.Refresh, stringResource(R.string.mt_refresh))
        }
    }
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    val dates = remember { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT) }
    key(model.path) {
        LazyColumn(Modifier.weight(1f).padding(horizontal = 12.dp), contentPadding = PaddingValues(vertical = 4.dp)) {
            if (model.path.isBlank()) {
                if (model.places.isEmpty() && model.idle && model.notice == null) item {
                    Column(Modifier.fillMaxWidth().padding(24.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                        Text(stringResource(R.string.mt_no_locations), style = MaterialTheme.typography.bodyMedium)
                        TextButton(onClick = model::refresh) { Text(stringResource(R.string.mt_refresh)) }
                    }
                }
                items(model.places) { place ->
                    FileRow(R.drawable.ic_folder_outline, place.label, place.path, true, model.idle) { model.select(place.path) }
                }
            } else {
                if (model.entries.isEmpty() && model.idle) item {
                    Text(stringResource(R.string.mt_empty), Modifier.padding(24.dp), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                items(model.entries) { entry ->
                    val subtitle = buildList {
                        if (!entry.folder) add(size(entry.size))
                        if (entry.modified in 1..253402300799L) add(dates.format(Date(entry.modified * 1000)))
                    }.joinToString(" · ")
                    FileRow(if (entry.folder) R.drawable.ic_folder_outline else R.drawable.ic_tool_document,
                        entry.name, subtitle, entry.folder, model.idle) { model.pick(entry) }
                }
                if (model.truncated) item { Text(stringResource(R.string.mt_truncated), Modifier.padding(16.dp)) }
            }
        }
    }
    Surface(tonalElevation = 2.dp) {
        Column(Modifier.fillMaxWidth().padding(16.dp)) {
            val task = model.transfer
            when {
                task != null -> {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(task.name, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        TextButton(onClick = model::cancel) { Text(stringResource(R.string.mt_cancel)) }
                    }
                    if (task.total > 0) {
                        LinearProgressIndicator(progress = { (task.done.toFloat() / task.total).coerceIn(0f, 1f) },
                            modifier = Modifier.fillMaxWidth())
                        Text("${size(task.done)} / ${size(task.total)}", Modifier.padding(top = 6.dp), style = MaterialTheme.typography.labelMedium)
                    } else LinearProgressIndicator(Modifier.fillMaxWidth())
                }
                staged != null -> {
                    Text(staged.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                        TextButton(onClick = model::discard) { Text(stringResource(R.string.mt_discard)) }
                        Button(onClick = { export.launch(staged.name) }) { Text(stringResource(R.string.mt_save)) }
                    }
                }
                model.path.isNotEmpty() -> Button(
                    onClick = { picker.launch(arrayOf("*/*")) }, enabled = model.idle,
                    shape = RoundedCornerShape(12.dp), modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                ) {
                    Icon(painterResource(R.drawable.ic_tool_upload), null)
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.mt_upload))
                }
                else -> Text(stringResource(R.string.mt_location_hint), style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun FileRow(icon: Int, name: String, sub: String, folder: Boolean, enabled: Boolean, choose: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, onClick = choose).padding(horizontal = 6.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        val colors = MaterialTheme.colorScheme
        Surface(shape = RoundedCornerShape(10.dp), color = if (folder) colors.primaryContainer else colors.surfaceVariant) {
            Icon(painterResource(icon), null, Modifier.padding(10.dp).size(22.dp), tint = if (folder) colors.primary else colors.onSurfaceVariant)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(name, maxLines = 2, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium)
            if (sub.isNotBlank()) Text(sub, maxLines = 1, overflow = TextOverflow.Ellipsis,
                color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
        }
        if (folder) Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = colors.onSurfaceVariant)
        else Icon(painterResource(R.drawable.ic_tool_download), stringResource(R.string.mt_download), tint = colors.primary)
    }
}

private val terminalKeys = listOf("Ctrl+C" to "\u0003", "Tab" to "\t", "Esc" to "\u001b",
    "↑" to "\u001b[A", "↓" to "\u001b[B", "←" to "\u001b[D", "→" to "\u001b[C",
    "Ctrl+D" to "\u0004", "⌫" to "\u007f")

@Composable
private fun ColumnScope.TerminalPanel(model: MobileToolModel) {
    var command by remember { mutableStateOf("") }
    var hidden by remember { mutableStateOf(false) }
    val page = model.page
    fun submit() {
        if (model.send("input", command + "\r")) command = ""
    }
    BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).background(Color(0xFF101827)).padding(12.dp)) {
        val scale = LocalDensity.current.fontScale
        val glyph = 8.45f * scale
        val line = 20f * scale
        val cols = (maxWidth.value / glyph).toInt().coerceIn(8, 256)
        val rows = (maxHeight.value / line).toInt().coerceIn(2, 128)
        LaunchedEffect(cols, rows, model.ready) {
            if (model.ready) model.send("resize", cols.toString(), rows.toString())
        }
        SelectionContainer {
            Text(page.text, fontFamily = FontFamily.Monospace, fontSize = 14.sp, lineHeight = 20.sp,
                color = Color(0xFFDDEAFE), softWrap = false, letterSpacing = 0.sp)
        }
        if (page.cursor && model.ready && page.col in 0 until cols && page.row in 0 until rows) {
            Box(Modifier.offset((page.col * glyph).dp, ((page.row + 1) * line - 3).dp)
                .size(glyph.dp, 2.dp).background(Color(0xFF6AE3BF)))
        }
    }
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        terminalKeys.forEach { (label, key) ->
            OutlinedButton(onClick = {
                // A local draft belongs to the editor. Interrupt and cursor keys must never
                // transmit it. Tab completion is the only shortcut that needs a visible prefix.
                when {
                    key == "\u007f" && command.isNotEmpty() ->
                        command = command.substring(0, command.offsetByCodePoints(command.length, -1))
                    key == "\t" && !hidden -> { if (model.send("input", command + key)) command = "" }
                    key == "\u0003" -> { if (model.send("input", key)) command = "" }
                    else -> model.send("input", key)
                }
            }, enabled = model.ready, contentPadding = PaddingValues(horizontal = 10.dp),
                shape = RoundedCornerShape(8.dp), modifier = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)) { Text(label) }
        }
    }
    Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        OutlinedTextField(value = command, onValueChange = { command = it }, enabled = model.ready,
            modifier = Modifier.weight(1f), singleLine = true, shape = RoundedCornerShape(12.dp),
            placeholder = { Text(stringResource(R.string.mt_input)) },
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = if (hidden) KeyboardType.Password else KeyboardType.Text,
                imeAction = ImeAction.Send), keyboardActions = KeyboardActions(onSend = { submit() }),
            visualTransformation = if (hidden) PasswordVisualTransformation() else VisualTransformation.None,
            trailingIcon = { IconButton(onClick = { hidden = !hidden }) {
                Icon(painterResource(if (hidden) R.drawable.ic_eye else R.drawable.ic_eye_off),
                    stringResource(if (hidden) R.string.mt_unhide else R.string.mt_hide))
            } })
        FilledIconButton(onClick = { submit() }, enabled = model.ready) {
            Icon(Icons.AutoMirrored.Filled.Send, stringResource(R.string.mt_send))
        }
    }
}
