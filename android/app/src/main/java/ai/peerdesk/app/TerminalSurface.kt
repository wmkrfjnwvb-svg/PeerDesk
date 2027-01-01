package ai.peerdesk.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.collectIsDraggedAsState
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.*
import androidx.compose.ui.text.style.TextIndent
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import kotlinx.coroutines.launch

private val ink = Color(0xFFE8EDF6)
private val background = Color(0xFF14171E)

private val terminalKeys = listOf(
    "Esc" to "\u001b", "Tab" to "\t", "Ctrl" to "ctrl",
    "←" to "\u001b[D", "↑" to "\u001b[A", "↓" to "\u001b[B", "→" to "\u001b[C",
    "Home" to "\u001b[H", "End" to "\u001b[F", "Ctrl+C" to "\u0003", "Ctrl+L" to "\u000c",
    "Enter ↵" to "\r", "Ctrl+D" to "\u0004", "⌫" to "\u007f",
)

/** Keep composing text, selection and masked drafts in memory only, never in SavedState. */
@Stable
internal class PromptState(private val model: MobileToolModel) {
    var draft by mutableStateOf(TextFieldValue())
        private set
    var hidden by mutableStateOf(false)
    var ctrl by mutableStateOf(false)
    var review by mutableStateOf<String?>(null)
    var query by mutableStateOf<String?>(null)
    val focus = FocusRequester()

    fun edit(value: TextFieldValue) {
        val text = value.text
        if (value.composition == null && text.any(Char::isISOControl)) {
            // Do not submit pasted lines or shell control sequences automatically.
            review = text.replace(Regex("[\\p{Cc}]+"), " ")
            return
        }
        if (value.composition == null && ctrl && draft.text.length + 1 == text.length) {
            val c = text.getOrNull(value.selection.start - 1)?.uppercaseChar()
            if (c != null && c in 'A'..'Z') {
                ctrl = false
                key((c.code - 64).toChar().toString())
                return
            }
        }
        draft = value
    }

    fun acceptPaste() {
        review?.let { draft = TextFieldValue(it, TextRange(it.length)) }
        review = null
    }

    fun submit() {
        if (draft.composition == null && model.ready && model.send("input", draft.text + "\r")) {
            draft = TextFieldValue()
            ctrl = false
        }
    }

    fun key(code: String) {
        if (!model.ready || draft.composition != null) return
        val text = draft.text
        val start = draft.selection.min
        val end = draft.selection.max
        when {
            code == "ctrl" -> ctrl = !ctrl
            code == "\r" -> submit()
            code == "\u007f" && text.isNotEmpty() -> {
                val from = if (start == end && start > 0) text.offsetByCodePoints(start, -1) else start
                draft = TextFieldValue(text.removeRange(from, end), TextRange(from))
            }
            text.isNotEmpty() && code in setOf("\u001b[D", "\u001b[C", "\u001b[H", "\u001b[F", "\u0001", "\u0005") -> {
                val pos = when (code) {
                    "\u001b[D" -> if (start == end && start > 0) text.offsetByCodePoints(start, -1) else start
                    "\u001b[C" -> if (start == end && end < text.length) text.offsetByCodePoints(end, 1) else end
                    "\u001b[H", "\u0001" -> 0
                    else -> text.length
                }
                draft = draft.copy(selection = TextRange(pos))
            }
            // Never send a masked or unsubmitted draft with interrupt or cursor keys.
            code == "\t" && !hidden -> if (model.send("input", text + code)) draft = TextFieldValue()
            code == "\u0003" -> if (model.send("input", code)) draft = TextFieldValue()
            else -> model.send("input", code)
        }
    }

    fun hardware(event: KeyEvent): Boolean {
        if (event.type != KeyEventType.KeyDown || draft.composition != null) return false
        when {
            event.key == Key.Enter || event.key == Key.NumPadEnter -> submit()
            event.key == Key.Tab && !event.isShiftPressed -> key("\t")
            event.key == Key.DirectionUp -> key("\u001b[A")
            event.key == Key.DirectionDown -> key("\u001b[B")
            event.key == Key.DirectionLeft && draft.text.isEmpty() -> key("\u001b[D")
            event.key == Key.DirectionRight && draft.text.isEmpty() -> key("\u001b[C")
            event.key == Key.Backspace && draft.text.isEmpty() -> key("\u007f")
            event.key == Key.Escape -> key("\u001b")
            event.key == Key.C && event.isCtrlPressed && draft.selection.collapsed -> key("\u0003")
            event.key == Key.L && event.isCtrlPressed -> key("\u000c")
            else -> return false
        }
        return true
    }
}

@Composable
internal fun ColumnScope.TerminalPanel(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?, typeSize: Int, state: PromptState,
    sideKeys: Boolean = false, tools: (@Composable () -> Unit)? = null,
) {
    val colors = MaterialTheme.colorScheme
    val keyboard = LocalSoftwareKeyboardController.current
    val search = state.query
    val query = search.orEmpty()
    val matches = remember(model.page.text, query) {
        buildList {
            if (query.isNotEmpty()) {
                var i = model.page.text.indexOf(query, ignoreCase = true)
                while (i >= 0) {
                    add(i)
                    i = model.page.text.indexOf(query, i + query.length, ignoreCase = true)
                }
            }
        }
    }
    var current by remember(search, model.page.text) { mutableIntStateOf(0) }
    fun move(step: Int) {
        if (matches.isNotEmpty()) current = (current + step + matches.size) % matches.size
    }
    if (search != null && !model.ended) {
        val focus = remember { FocusRequester() }
        BackHandler { state.query = null }
        val title = stringResource(R.string.cloud_find)
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val showArrows = maxWidth >= 284.dp && matches.size > 1
            val countFits = maxWidth >= (if (showArrows) 196.dp else 100.dp) + 96.dp * LocalDensity.current.fontScale
            Row(Modifier.fillMaxWidth().padding(start = 14.dp).heightIn(min = 48.dp),
                verticalAlignment = Alignment.CenterVertically) {
                BasicTextField(search, { state.query = it.take(256) }, Modifier.weight(1f).focusRequester(focus)
                    .semantics { contentDescription = title }, singleLine = true,
                    textStyle = MaterialTheme.typography.bodyMedium.copy(color = colors.onSurface),
                    cursorBrush = SolidColor(colors.primary),
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { move(1); keyboard?.hide() }),
                    decorationBox = { inner ->
                        if (search.isEmpty()) Text(title, color = colors.onSurfaceVariant,
                            style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        inner()
                    })
                if (search.isNotEmpty() && countFits) {
                    val index = if (matches.isEmpty()) 0 else current + 1
                    Text("$index / ${matches.size}", Modifier.padding(horizontal = 6.dp)
                        .semantics { liveRegion = LiveRegionMode.Polite },
                        maxLines = 1, style = MaterialTheme.typography.labelMedium,
                        color = if (matches.isEmpty()) colors.error else colors.onSurfaceVariant)
                }
                if (showArrows) {
                    IconButton({ move(-1) }, Modifier.size(48.dp)) {
                        Icon(Icons.Default.KeyboardArrowUp, stringResource(R.string.pocket_prev_match))
                    }
                    IconButton({ move(1) }, Modifier.size(48.dp)) {
                        Icon(Icons.Default.KeyboardArrowDown, stringResource(R.string.pocket_next_match))
                    }
                }
                IconButton({ state.query = null }, Modifier.size(48.dp)) {
                    Icon(Icons.Default.Close, stringResource(R.string.pocket_end_find))
                }
            }
        }
        LaunchedEffect(focus) { focus.requestFocus() }
    }
    // Keep the same editor and focus as the IME changes the available height.
    val keysVisible = !model.ended && search == null
    Row(Modifier.weight(1f).fillMaxWidth()) {
        TerminalOutput(model, compact, typeSize, state, Modifier.weight(1f).fillMaxHeight(), matches, matches.getOrNull(current))
        if (keysVisible && sideKeys) TerminalKeys(model, compact, inlineClose, state, tools, vertical = true)
    }
    if (!keysVisible) return

    state.review?.let { value ->
        WorkspaceDialog(stringResource(R.string.cloud_paste_title), stringResource(R.string.cloud_paste),
            onConfirm = state::acceptPaste, onDismiss = { state.review = null }) {
            Text(if (state.hidden) stringResource(R.string.mt_hidden) else value,
                fontFamily = FontFamily.Monospace)
        }
    }

    if (!sideKeys) TerminalKeys(model, compact, inlineClose, state, tools, vertical = false)
}

@Composable
private fun TerminalKeys(
    model: MobileToolModel, compact: Boolean, inlineClose: (() -> Unit)?, state: PromptState,
    tools: (@Composable () -> Unit)?, vertical: Boolean,
) {
    val colors = MaterialTheme.colorScheme
    val keyboard = LocalSoftwareKeyboardController.current
    val ime = WindowInsets.ime.getBottom(LocalDensity.current) > 0
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    val reduce = LocalReduceMotion.current
    @Composable fun shortcuts() {
        terminalKeys.forEach { (label, code) ->
            val description = when (label) {
                "↑" -> stringResource(R.string.session_key_up)
                "↓" -> stringResource(R.string.session_key_down)
                "←" -> stringResource(R.string.session_key_left)
                "→" -> stringResource(R.string.session_key_right)
                "⌫" -> stringResource(R.string.mt_backspace)
                "Enter ↵" -> stringResource(R.string.mt_send)
                else -> null
            }
            val active = code == "ctrl" && state.ctrl
            Box(Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp)
                .clickable(enabled = model.ready, role = Role.Button) { state.key(code) }
                .padding(horizontal = 2.dp, vertical = 5.dp)
                .defaultMinSize(minHeight = 38.dp)
                .background(if (active) colors.primaryContainer else colors.surface, ControlShape)
                .border(1.dp, if (active) colors.primary else colors.outlineVariant, ControlShape)
                .padding(horizontal = if (vertical) 2.dp else 9.dp, vertical = 6.dp), contentAlignment = Alignment.Center) {
                Text(if (vertical && code == "\r") "↵" else label, if (description == null) Modifier else Modifier.clearAndSetSemantics {
                    contentDescription = description
                }, fontSize = if (label.length == 1) 18.sp else 13.sp,
                    lineHeight = 18.sp, maxLines = 1, color = when {
                        !model.ready -> colors.outline
                        active -> colors.primary
                        else -> colors.onSurface
                    })
            }
        }
        IconButton({ state.hidden = !state.hidden }, enabled = model.ready,
            modifier = Modifier.size(48.dp)) {
            Icon(painterResource(if (state.hidden) R.drawable.ic_eye else R.drawable.ic_eye_off),
                stringResource(if (state.hidden) R.string.mt_unhide else R.string.mt_hide),
                Modifier.size(21.dp), if (state.hidden) colors.primary else colors.onSurfaceVariant)
        }
    }
    @Composable fun toggleKeyboard() {
        IconButton({
            if (ime) keyboard?.hide() else {
                state.focus.requestFocus()
                keyboard?.show()
            }
        }, Modifier.size(48.dp), enabled = model.ready) {
            Box {
                Icon(painterResource(R.drawable.ic_keys),
                    stringResource(if (ime) R.string.session_hide_keyboard else R.string.toolbar_keyboard),
                    Modifier.size(21.dp), if (ime || state.hidden) colors.primary else colors.onSurfaceVariant)
                if (state.hidden) {
                    Icon(Icons.Default.Lock, null, Modifier.align(Alignment.BottomEnd).offset(5.dp, 3.dp)
                        .background(colors.surface, ControlShape).size(13.dp), colors.primary)
                }
            }
        }
    }
    if (vertical) {
        BoxWithConstraints(Modifier.width(56.dp).fillMaxHeight()) {
            // Show a whole number of keys, including on shallow landscape keyboards.
            val slots = ((maxHeight - 48.dp) / 48.dp).toInt().coerceAtLeast(1)
            Column(Modifier.align(Alignment.TopCenter).height((slots * 48).dp).verticalScroll(scroll),
                horizontalAlignment = Alignment.CenterHorizontally) {
                tools?.invoke()
                shortcuts()
                if (inlineClose != null) CloseTool(inlineClose)
            }
            if (maxHeight >= (slots * 48 + 64).dp && scroll.canScrollForward) {
                Icon(Icons.Default.KeyboardArrowDown, null, Modifier.align(Alignment.TopCenter)
                    .offset(y = (slots * 48).dp).size(16.dp), colors.onSurfaceVariant)
            }
            Box(Modifier.align(Alignment.BottomCenter)) { toggleKeyboard() }
        }
        return
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val available = maxWidth
        val tight = available < 344.dp
        Row(Modifier.fillMaxWidth().padding(horizontal = if (tight) 0.dp else 6.dp,
            vertical = if (compact) 0.dp else 3.dp), verticalAlignment = Alignment.CenterVertically) {
            if (inlineClose != null) CloseTool(inlineClose)
            tools?.invoke()
            val warning = model.notice?.takeIf { inlineClose != null && model.ready }
            if (warning != null) {
                if (available >= 468.dp) ToolBanner(warning, true, Modifier.width(185.dp), dismiss = model::dismiss)
                else Box {
                    var open by remember(warning) { mutableStateOf(false) }
                    IconButton({ open = true }, Modifier.size(48.dp).semantics { liveRegion = LiveRegionMode.Polite }) {
                        Icon(Icons.Default.Info, warning.text, tint = colors.error)
                    }
                    DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
                        ToolBanner(warning, false, Modifier.width(272.dp), dismiss = model::dismiss)
                    }
                }
            }
            Row(Modifier.weight(1f).horizontalScroll(scroll), verticalAlignment = Alignment.CenterVertically) {
                shortcuts()
            }
            if (scroll.maxValue > 0 && available >= 236.dp) {
                val back = !scroll.canScrollForward
                IconButton({
                    scope.launch {
                        val target = if (back) 0 else (scroll.value + scroll.viewportSize * 3 / 4).coerceAtMost(scroll.maxValue)
                        if (reduce) scroll.scrollTo(target) else scroll.animateScrollTo(target)
                    }
                }, Modifier.size(48.dp)) {
                    Icon(if (back) Icons.AutoMirrored.Filled.KeyboardArrowLeft else Icons.AutoMirrored.Filled.KeyboardArrowRight,
                        stringResource(if (back) R.string.cloud_start else R.string.cloud_expand),
                        Modifier.size(20.dp), colors.primary)
                }
            }
            VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
            toggleKeyboard()
        }
    }
}

@Composable
private fun TerminalOutput(
    model: MobileToolModel, compact: Boolean, typeSize: Int, state: PromptState, modifier: Modifier,
    matches: List<Int>, activeMatch: Int?,
) {
    val keyboard = LocalSoftwareKeyboardController.current
    BoxWithConstraints(modifier.testTag("terminal-screen").background(background)
        .padding(horizontal = if (compact) 12.dp else 15.dp, vertical = if (compact) 2.dp else 11.dp)) {
        val page = model.page
        val density = LocalDensity.current
        val style = LocalTextStyle.current.copy(fontFamily = FontFamily.Monospace, fontSize = typeSize.sp,
            lineHeight = (typeSize + if (compact) 4 else 6).sp, letterSpacing = 0.sp, color = ink)
        val measurer = rememberTextMeasurer()
        val sample = remember(measurer, style) { measurer.measure("0123456789\n0\n0\n0", style, softWrap = false) }
        val glyph = with(density) { ((sample.getLineRight(0) - sample.getLineLeft(0)) / 10f).toDp() }
        val line = with(density) { (sample.getLineTop(2) - sample.getLineTop(1)).toDp() }
        val width = maxWidth
        val height = maxHeight
        val cols = (width / glyph).toInt().coerceIn(8, 256)
        val rows = (height / line).toInt().coerceIn(2, 128)
        LaunchedEffect(cols, rows, model.ready) {
            if (model.ready) {
                kotlinx.coroutines.delay(80)
                model.send("resize", cols.toString(), rows.toString())
            }
        }

        val horizontal = rememberScrollState()
        val vertical = rememberScrollState()
        val dragged by vertical.interactionSource.collectIsDraggedAsState()
        var reading by remember(model) { mutableStateOf(false) }
        val atEnd by remember { derivedStateOf { !vertical.canScrollForward } }
        LaunchedEffect(dragged, atEnd) {
            if (dragged) reading = true else if (atEnd) reading = false
        }
        val caretX = glyph * page.col.coerceAtLeast(0)
        val caretY = line * page.row.coerceAtLeast(0)
        var draftLayout by remember { mutableStateOf<TextLayoutResult?>(null) }
        var focused by remember { mutableStateOf(false) }
        val draft = state.draft
        val offset = draft.selection.end
        val cursor = draftLayout?.takeIf { it.layoutInput.text.length == draft.text.length }?.getCursorRect(offset)
        val cursorY = caretY + with(density) { cursor?.top?.toDp() ?: 0.dp }
        val cursorX = with(density) { cursor?.left?.toDp() ?: caretX }
        val query = state.query.orEmpty()
        val output = remember(page.text, query, activeMatch) {
            buildAnnotatedString {
                append(page.text)
                for (i in matches) {
                    val highlight = if (i == activeMatch) Color(0xFFFFD279) else Color(0xFFACC8F9)
                    addStyle(SpanStyle(background = highlight, color = background), i, i + query.length)
                }
            }
        }
        var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
        val hit = activeMatch?.let { index ->
            layout?.takeIf { it.layoutInput.text.text == page.text }?.getBoundingBox(index)
        }
        LaunchedEffect(draft.text) { reading = false }
        LaunchedEffect(cursorY, cursorX, page.cursor, height, width, line, glyph, offset, hit, state.query,
            vertical.maxValue, reading) {
            with(density) {
                suspend fun ScrollState.reveal(origin: Dp, size: Dp, viewport: Dp) {
                    if (origin.roundToPx() < value) scrollTo(origin.roundToPx())
                    else if ((origin + size - viewport).roundToPx() > value)
                        scrollTo((origin + size - viewport).roundToPx())
                }
                if (hit != null) {
                    vertical.reveal(hit.top.toDp(), hit.height.toDp(), height)
                    horizontal.reveal(hit.left.toDp(), minOf(width, glyph * query.length), width)
                } else if (!reading && !dragged && state.query == null && (page.cursor || focused || page.row > 0)) {
                    vertical.reveal(cursorY, line, height)
                    horizontal.reveal(cursorX, glyph, width)
                }
            }
        }
        // Only this scroll surface moves. The native editor shares the grid metrics,
        // starts at the live VT cursor and wraps subsequent lines at column zero.
        Box(Modifier.fillMaxSize().testTag("terminal-viewport").verticalScroll(vertical).horizontalScroll(horizontal)
            .pointerInput(model.ready) {
                detectTapGestures {
                    if (state.query != null) state.query = null
                    else if (model.ready) {
                        reading = false
                        state.focus.requestFocus()
                        keyboard?.show()
                    }
                }
            }) {
            SelectionContainer {
                Text(output, style = style, softWrap = false, onTextLayout = { layout = it })
            }
            if (!model.ended) {
                val rowWidth = maxOf(width, caretX + glyph)
                val input = stringResource(if (state.hidden) R.string.mt_hidden else R.string.mt_input)
                BasicTextField(
                    value = draft, onValueChange = state::edit, enabled = model.ready && state.query == null,
                    modifier = Modifier.padding(top = caretY).width(rowWidth).heightIn(min = line)
                        .focusRequester(state.focus).onFocusChanged { focused = it.isFocused }
                        .onPreviewKeyEvent(state::hardware)
                        .semantics { contentDescription = input; if (state.hidden) password() },
                    textStyle = style.copy(textIndent = TextIndent(firstLine = with(density) { caretX.toSp() })),
                    cursorBrush = SolidColor(ink),
                    onTextLayout = { draftLayout = it },
                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false,
                        keyboardType = if (state.hidden) KeyboardType.Password else KeyboardType.Text,
                        imeAction = ImeAction.Send),
                    keyboardActions = KeyboardActions(onSend = { state.submit() }),
                    visualTransformation = if (state.hidden) PasswordVisualTransformation() else VisualTransformation.None,
                )
                if (!focused && page.cursor && model.ready && draft.selection.collapsed) {
                    Box(Modifier.offset(cursorX, cursorY + 1.dp).testTag("terminal-cursor")
                        .size(glyph, line - 3.dp).background(ink))
                }
            }
        }
        if (vertical.maxValue in 1 until Int.MAX_VALUE) {
            val scope = rememberCoroutineScope()
            val reduce = LocalReduceMotion.current
            val track = with(density) { height.toPx() }
            val thumb = (track * track / (track + vertical.maxValue))
                .coerceAtLeast(with(density) { 23.dp.toPx() }).coerceAtMost(track)
            val travel = track - thumb
            // A visible handle with a larger hit area in the outer gutter.
            Canvas(Modifier.align(Alignment.CenterEnd).offset(x = if (compact) 12.dp else 15.dp)
                .width(22.dp).fillMaxHeight().testTag("terminal-scrollbar")
                .draggable(rememberDraggableState { dy ->
                    if (travel > 0f) {
                        reading = true
                        vertical.dispatchRawDelta(dy * vertical.maxValue / travel)
                    }
                }, orientation = Orientation.Vertical, onDragStopped = {
                    reading = vertical.canScrollForward
                })) {
                val w = if (reading || dragged) 4.dp.toPx() else 3.dp.toPx()
                val x = size.width - w - 3.dp.toPx()
                val y = travel * vertical.value / vertical.maxValue.coerceAtLeast(1)
                drawRoundRect(ink.copy(alpha = .10f), Offset(x, 0f), Size(w, size.height), CornerRadius(w))
                drawRoundRect(ink.copy(alpha = if (reading || dragged) .76f else .45f),
                    Offset(x, y), Size(w, thumb), CornerRadius(w))
            }
            if (reading && !atEnd && state.query == null) {
                IconButton(onClick = {
                    scope.launch {
                        if (reduce) vertical.scrollTo(vertical.maxValue)
                        else vertical.animateScrollTo(vertical.maxValue)
                        reading = false
                    }
                }, modifier = Modifier.align(Alignment.BottomEnd).size(48.dp)) {
                    Icon(Icons.Default.KeyboardArrowDown, stringResource(R.string.mt_follow_output),
                        Modifier.size(32.dp).background(Color(0xFF354050), androidx.compose.foundation.shape.CircleShape)
                            .padding(4.dp), tint = ink)
                }
            }
        }
    }
}
