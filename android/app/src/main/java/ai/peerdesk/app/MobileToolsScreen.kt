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
        AlertDialog(onDismissRequest = { confirm = false }, shape = RoundedCornerShape(16.dp),
            containerColor = MaterialTheme.colorScheme.surface, title = { Text(stringResource(R.string.mt_stop_title)) },
            text = { Text(stringResource(R.string.mt_stop_body)) },
            confirmButton = {
                TextButton(onClick = onClose, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                    Text(stringResource(R.string.mt_stop))
                }
            },
            dismissButton = { TextButton(onClick = { confirm = false }) { Text(stringResource(R.string.mt_continue)) } })
    }
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxSize().background(colors.surface).safeDrawingPadding().imePadding()) {
        val label = when { model.ended -> R.string.mt_ended; model.ready -> R.string.mt_ready; else -> R.string.mt_wait }
        val color = when {
            model.ended -> colors.error
            model.ready -> colors.connected
            else -> colors.tertiary
        }
        Row(Modifier.fillMaxWidth().padding(start = 4.dp, end = 16.dp, top = 6.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = { close() }, modifier = Modifier.size(48.dp)) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.mt_close))
            }
            val large = LocalDensity.current.fontScale > 1.3f
            Column(Modifier.weight(1f).padding(start = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(stringResource(if (terminal) R.string.mt_terminal else R.string.mt_files),
                    Modifier.semantics { heading() }, style = MaterialTheme.typography.titleMedium.copy(fontSize = 18.sp),
                    fontWeight = FontWeight.SemiBold)
                Text(formatCode(code), style = MaterialTheme.typography.bodyMedium,
                    color = colors.onSurfaceVariant, fontFamily = FontFamily.Monospace)
                if (large) ConnectionLabel(stringResource(label), color)
            }
            if (!large) ConnectionLabel(stringResource(label), color)
        }
        HorizontalDivider(color = colors.outlineVariant)
        if ((!model.ready && !model.ended) || model.loading) LinearProgressIndicator(Modifier.fillMaxWidth())
        model.notice?.let {
            Surface(color = if (it.error) colors.errorContainer else colors.primaryContainer,
                shape = ControlShape, modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(it.text, Modifier.weight(1f).heightIn(max = 88.dp).verticalScroll(rememberScrollState()).padding(vertical = 10.dp)
                        .semantics { liveRegion = LiveRegionMode.Polite }, style = MaterialTheme.typography.bodyMedium)
                    IconButton(onClick = { if (model.ended) close() else model.dismiss() }, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.Close, stringResource(if (model.ended) R.string.mt_close else R.string.mt_dismiss))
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
    val colors = MaterialTheme.colorScheme
    val path = model.path
    val leaf = path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\')
    Row(Modifier.fillMaxWidth().background(colors.background).padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (path.isNotEmpty()) IconButton(onClick = model::back, enabled = model.canGoBack, modifier = Modifier.size(48.dp)) {
            Icon(Icons.Default.KeyboardArrowUp, stringResource(R.string.mt_up))
        } else Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(leaf.ifEmpty { path.ifBlank { stringResource(R.string.mt_locations) } }, maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis, fontWeight = FontWeight.SemiBold,
                style = MaterialTheme.typography.titleMedium)
            if (leaf.isNotEmpty() && path.trim('/', '\\') != leaf) {
                Text(path, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
            }
        }
        IconButton(onClick = model::refresh, enabled = model.idle, modifier = Modifier.size(48.dp)) {
            Icon(Icons.Default.Refresh, stringResource(R.string.mt_refresh))
        }
    }
    val size = { bytes: Long -> Formatter.formatShortFileSize(context, bytes) }
    val locale = LocalConfiguration.current.locales[0]
    val dates = remember(locale) { DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT, locale) }
    val idle = model.idle
    key(path) {
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), contentPadding = PaddingValues(vertical = 4.dp)) {
            if (path.isBlank()) {
                if (model.places.isEmpty() && idle && model.notice == null) item {
                    FileEmpty(R.string.mt_no_locations, retry = model::refresh)
                }
                items(model.places) { place ->
                    FileRow(place.label, place.path, true, idle) { model.select(place.path) }
                }
                if (model.places.isNotEmpty()) item {
                    Text(stringResource(R.string.mt_location_hint), Modifier.padding(horizontal = 20.dp, vertical = 16.dp),
                        style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                }
            } else {
                if (model.entries.isEmpty() && idle) item { FileEmpty(R.string.mt_empty) }
                items(model.entries) { entry ->
                    val subtitle = remember(entry, dates) {
                        buildList {
                            if (!entry.folder) add(size(entry.size))
                            if (entry.modified in 1..253402300799L) add(dates.format(Date(entry.modified * 1000)))
                        }.joinToString("   ")
                    }
                    FileRow(entry.name, subtitle, entry.folder, idle) { model.pick(entry) }
                }
                if (model.truncated) item { Text(stringResource(R.string.mt_truncated), Modifier.padding(16.dp)) }
            }
        }
    }
    if (path.isNotEmpty() || model.transfer != null || staged != null) {
        HorizontalDivider(color = colors.outlineVariant)
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp)) {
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
                model.path.isNotEmpty() -> Button(
                    onClick = { picker.launch(arrayOf("*/*")) }, enabled = model.idle,
                    colors = actionColors(), shape = ControlShape, modifier = Modifier.fillMaxWidth().heightIn(min = 50.dp),
                ) {
                    Icon(painterResource(R.drawable.ic_tool_upload), null)
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.mt_upload))
                }
                else -> Unit
            }
        }
    }
}

@Composable
private fun FileEmpty(message: Int, retry: (() -> Unit)? = null) {
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(44.dp), tint = colors.onSurfaceVariant)
        Text(stringResource(message), color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyLarge)
        if (retry != null) FilledTonalButton(onClick = retry, shape = ControlShape) {
            Text(stringResource(R.string.mt_refresh))
        }
    }
}

@Composable
private fun FileRow(name: String, sub: String, folder: Boolean, enabled: Boolean, choose: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val download = stringResource(R.string.mt_download)
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button,
        onClickLabel = if (folder) null else download, onClick = choose)
        .heightIn(min = 66.dp).padding(horizontal = 20.dp, vertical = 10.dp),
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
        else Icon(painterResource(R.drawable.ic_tool_download), download, action, tint = colors.primary)
    }
    HorizontalDivider(Modifier.padding(start = 62.dp, end = 20.dp), color = colors.outlineVariant)
}

private val terminalKeys = listOf("Ctrl+C" to "\u0003", "Tab" to "\t", "Esc" to "\u001b",
    "↑" to "\u001b[A", "↓" to "\u001b[B", "←" to "\u001b[D", "→" to "\u001b[C",
    "Ctrl+D" to "\u0004", "⌫" to "\u007f")

@Composable
private fun ColumnScope.TerminalPanel(model: MobileToolModel) {
    var command by remember { mutableStateOf("") }
    var hidden by remember { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    fun submit() {
        if (model.send("input", command + "\r")) command = ""
    }
    BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).background(Color(0xFF0D1726)).padding(16.dp)) {
        val page = model.page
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
                color = Color(0xFFEDF3FC), softWrap = false, letterSpacing = 0.sp)
        }
        if (page.cursor && model.ready && page.col in 0 until cols && page.row in 0 until rows) {
            Box(Modifier.offset((page.col * glyph).dp, ((page.row + 1) * line - 3).dp)
                .size(glyph.dp, 2.dp).background(Color(0xFF6DE0B4)))
        }
    }
    Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp)) {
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
                colors = ButtonDefaults.buttonColors(containerColor = colors.surfaceVariant, contentColor = colors.onSurface),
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
    Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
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
