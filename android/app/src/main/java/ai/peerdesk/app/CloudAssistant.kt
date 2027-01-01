package ai.peerdesk.app

import android.content.ClipData
import android.content.ClipboardManager
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.*
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/** Normalized offsets survive changing cutouts, screen rotation and IME resizing. */
internal enum class Dock { Top, Right, Bottom, Left }
internal fun nearestDock(pos: Offset, width: Int, height: Int): Dock {
    val dx = width * minOf(pos.x, 1f - pos.x)
    val dy = height * minOf(pos.y, 1f - pos.y)
    return if (dy <= dx) {
        if (pos.y <= .5f) Dock.Top else Dock.Bottom
    } else if (pos.x <= .5f) Dock.Left else Dock.Right
}

internal fun Dock.snap(point: Offset): Offset = when (this) {
    Dock.Top -> point.copy(y = 0f)
    Dock.Right -> point.copy(x = 1f)
    Dock.Bottom -> point.copy(y = 1f)
    Dock.Left -> point.copy(x = 0f)
}

internal fun signalBars(q: CoreEvent.Quality?): Int = when {
    q == null -> 0
    q.rttMs > 300 || q.lossPermille > 60 -> 1
    diagnoseNetwork(q) != null -> 2
    q.rttMs > 80 || q.lossPermille > 5 -> 3
    else -> 4
}

@Composable
private fun Signal(ui: UiState, active: Boolean, open: () -> Unit) {
    val count = signalBars(ui.quality)
    val colors = MaterialTheme.colorScheme
    val color = when (count) {
        0 -> colors.onSurfaceVariant
        1 -> colors.error
        2 -> colors.tertiary
        else -> colors.connected
    }
    val details = stringResource(R.string.toolbar_info)
    val bars = stringResource(R.string.cloud_link, count)
    IconButton(open, Modifier.size(48.dp).semantics { contentDescription = details; stateDescription = bars }) {
        Canvas(Modifier.size(44.dp).background(if (active) colors.primaryContainer else Color.Transparent, ControlShape)
            .padding(horizontal = 12.dp, vertical = 13.dp)) {
            repeat(4) { i ->
                val h = (5 + i * 4).dp.toPx()
                drawRoundRect(if (i < count) color else colors.onSurfaceVariant.copy(alpha = .25f),
                    Offset((i * 5.5f).dp.toPx(), size.height - h),
                    androidx.compose.ui.geometry.Size(3.3.dp.toPx(), h),
                    androidx.compose.ui.geometry.CornerRadius(1.dp.toPx()))
            }
        }
    }
}

@Composable
private fun EdgeHandle(ui: UiState, edge: Dock, dragging: Boolean, modifier: Modifier, open: () -> Unit) {
    val side = edge == Dock.Left || edge == Dock.Right
    val at = when (edge) {
        Dock.Top -> Alignment.TopCenter
        Dock.Left -> Alignment.CenterStart
        Dock.Right -> Alignment.CenterEnd
        Dock.Bottom -> Alignment.BottomCenter
    }
    val label = stringResource(R.string.toolbar_show)
    // A shallow visual tab, but a full touch target. Dragging consumes the click.
    Box(modifier.size(if (side) 48.dp else 100.dp, if (side) 100.dp else 48.dp)
        .semantics { contentDescription = label }
        .clickable(role = Role.Button, interactionSource = null, indication = null, onClick = open),
        contentAlignment = at) {
        val shape = RoundedCornerShape(10.dp)
        val fill = feedbackColor(Color.White.copy(alpha = if (dragging) .76f else .46f))
        Box(Modifier.size(if (side) 17.dp else 76.dp, if (side) 76.dp else 17.dp)
            .background(fill, shape).border(1.dp, Color(0x33313B4A), shape),
            contentAlignment = Alignment.Center) {
            Canvas(Modifier.fillMaxSize()) {
                val color = if (ui.switchFailure == null) Color(0xA62C384A) else Color(0xFF9D4008)
                val cx = center.x
                val cy = center.y - 1.5.dp.toPx()
                val stroke = Path().apply {
                    moveTo(cx - 20.dp.toPx(), cy)
                    lineTo(cx - 6.dp.toPx(), cy)
                    quadraticTo(cx - 5.dp.toPx(), cy, cx - 4.dp.toPx(), cy + .7.dp.toPx())
                    lineTo(cx - 1.dp.toPx(), cy + 2.7.dp.toPx())
                    quadraticTo(cx, cy + 3.4.dp.toPx(), cx + 1.dp.toPx(), cy + 2.7.dp.toPx())
                    lineTo(cx + 4.dp.toPx(), cy + .7.dp.toPx())
                    quadraticTo(cx + 5.dp.toPx(), cy, cx + 6.dp.toPx(), cy)
                    lineTo(cx + 20.dp.toPx(), cy)
                }
                rotate(edge.ordinal * 90f) {
                    drawPath(stroke, color, style = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round))
                }
            }
        }
    }
}

private val LocalActionScroll = compositionLocalOf<ScrollState?> { null }

@Composable
internal fun AssistantAction(
    icon: Int, label: Int, modifier: Modifier = Modifier, caption: Int = label,
    active: Boolean = false, danger: Boolean = false, enabled: Boolean = true, checked: Boolean? = null,
    actionLabel: String? = null, action: () -> Unit,
) {
    val description = actionLabel ?: stringResource(label)
    val colors = MaterialTheme.colorScheme
    val color = when {
        !enabled -> colors.onSurface.copy(alpha = .38f)
        danger -> colors.error
        active -> colors.primary
        else -> colors.onSurface
    }
    val scroll = LocalActionScroll.current
    val scope = rememberCoroutineScope()
    val reduce = LocalReduceMotion.current
    var clipped by remember { mutableIntStateOf(0) }
    fun activate() {
        // A partial tile is a scroll affordance, never a live action (especially Disconnect).
        if (clipped == 0 || scroll == null || scroll.maxValue == 0) return action()
        val target = if (clipped > 0) scroll.maxValue else 0
        scope.launch { if (reduce) scroll.scrollTo(target) else scroll.animateScrollTo(target) }
    }
    val interaction = if (checked != null) Modifier.toggleable(checked, enabled, Role.Checkbox) { activate() }
        else Modifier.clickable(enabled, role = Role.Button, onClick = ::activate)
    Column(
        modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp)
            .onGloballyPositioned { coords ->
                val visible = coords.boundsInWindow()
                clipped = when {
                    visible.width + 1 >= coords.size.width || coords.size.width >= (scroll?.viewportSize ?: 0) -> 0
                    coords.positionInWindow().x + 1 < visible.left -> -1
                    else -> 1
                }
            }
            .semantics { contentDescription = description }.then(interaction).padding(2.dp)
            .background(feedbackColor(if (active) colors.primaryContainer else Color.Transparent), ControlShape)
            .padding(horizontal = 3.dp, vertical = 2.dp),
        verticalArrangement = Arrangement.spacedBy(1.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Icon(painterResource(icon), null, Modifier.size(19.dp), color)
        Text(stringResource(caption), Modifier.clearAndSetSemantics {}, color = color, fontSize = 11.sp,
            lineHeight = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

/** The strip is the only scrollable part. The grip, signal and fold control stay anchored. */
@Composable
private fun SwipeTools(modifier: Modifier, actions: @Composable RowScope.() -> Unit) {
    val scroll = rememberScrollState()
    val colors = MaterialTheme.colorScheme
    val description = stringResource(R.string.cloud_swipe)
    val scope = rememberCoroutineScope()
    val reduce = LocalReduceMotion.current
    Box(modifier) {
        CompositionLocalProvider(LocalActionScroll provides scroll) {
            Row(Modifier.horizontalScroll(scroll).semantics {
                if (scroll.maxValue > 0) stateDescription = description
            }, verticalAlignment = Alignment.CenterVertically, content = actions)
        }
        if (scroll.maxValue > 0) {
            for (next in listOf(false, true)) {
                if (if (next) !scroll.canScrollForward else !scroll.canScrollBackward) continue
                val align = if (next) Alignment.CenterEnd else Alignment.CenterStart
                val gradient = listOf(Color.Transparent, colors.surface, colors.surface)
                Box(Modifier.align(align).size(18.dp, 46.dp)
                    .background(Brush.horizontalGradient(if (next) gradient else gradient.reversed()))
                    .clickable(role = Role.Button) {
                        scope.launch {
                            val step = scroll.viewportSize * 3 / 4 * if (next) 1 else -1
                            val target = (scroll.value + step).coerceIn(0, scroll.maxValue)
                            if (reduce) scroll.scrollTo(target) else scroll.animateScrollTo(target)
                        }
                    }, contentAlignment = align) {
                    Icon(Icons.Default.KeyboardArrowDown, if (next) description else stringResource(R.string.cloud_first_tools),
                        Modifier.size(16.dp).graphicsLayer { rotationZ = if (next) -90f else 90f }, colors.primary)
                }
            }
            Canvas(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(2.dp)) {
                val progress = scroll.value.toFloat() / scroll.maxValue.coerceAtLeast(1)
                val visible = size.width / (size.width + scroll.maxValue)
                val length = visible.coerceIn(.15f, .55f) * size.width
                drawRect(colors.primary.copy(alpha = .12f))
                drawRect(colors.primary.copy(alpha = .65f), Offset(progress * (size.width - length), 0f),
                    androidx.compose.ui.geometry.Size(length, size.height))
            }
        }
    }
}

@Composable
internal fun SessionToolbar(
    ui: UiState, imeVisible: Boolean, onBottom: (Float) -> Unit, onKeyboard: () -> Unit,
    onToggle: () -> Unit, onViewOnly: (Boolean) -> Boolean, onDisconnect: () -> Unit,
    onTool: ((DeviceAction) -> Unit)? = null, onFit: (() -> Unit)? = null, onZoom: ((Boolean) -> Unit)? = null,
    onRoute: ((Route) -> Unit)? = null, onMouse: (() -> Unit)? = null, onOpenPanel: () -> Unit = {},
    shortcutHeight: Dp = 56.dp, keyboardTray: (@Composable (expand: (() -> Unit)?) -> Unit)? = null,
) {
    LaunchedEffect(Unit) { onBottom(0f) }
    val retry = ui.reconnecting != null
    val readonly = ui.verified && ui.input == null
    val typing = imeVisible && ui.input != null && keyboardTray != null
    val canDock = typing && !retry && ui.coreNotice == null
    var raised by remember(canDock, ui.input) { mutableStateOf(false) }
    val expanded = ui.toolbarVisible || retry || raised
    var info by remember(expanded, retry) { mutableStateOf(false) }
    var more by remember(expanded, readonly, retry) { mutableStateOf(false) }
    var anchor by remember { mutableStateOf(Offset(.5f, 0f)) }
    var edge by remember { mutableStateOf(Dock.Top) }
    var dragging by remember { mutableStateOf(false) }
    var measured by remember { mutableStateOf(IntSize.Zero) }
    fun fold() {
        info = false
        more = false
        if (raised) raised = false else onToggle()
    }
    // 系统返回和工具栏箭头逐层退出，不能把查看连接详情当成第一次断开请求。
    BackHandler(enabled = info || more || raised) {
        when {
            info -> info = false
            more -> more = false
            else -> raised = false
        }
    }
    if (typing) {
        val expand: (() -> Unit)? = if (canDock && !raised) ({ raised = true }) else null
        keyboardTray(expand)
        if (expand != null) return
    }
    val colors = MaterialTheme.colorScheme
    BoxWithConstraints(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)
        .padding(bottom = if (imeVisible) shortcutHeight else 0.dp)) {
        val portrait = maxWidth < 645.dp
        val inset = if (expanded && maxWidth > 240.dp) 8.dp else 0.dp
        val gapX = with(LocalDensity.current) { inset.roundToPx() }
        val gapY = if (maxHeight >= 88.dp) gapX else 0
        val freeW = (constraints.maxWidth - measured.width - 2 * gapX).coerceAtLeast(0)
        val freeH = (constraints.maxHeight - measured.height - 2 * gapY).coerceAtLeast(0)
        fun reset() { edge = Dock.Top; anchor = Offset(.5f, 0f) }
        val drag = Modifier.pointerInput(expanded, freeW, freeH) {
            detectDragGestures(
                onDragStart = { dragging = true },
                onDragEnd = {
                    edge = if (expanded) nearestDock(anchor, constraints.maxWidth, constraints.maxHeight)
                        else nearestDock(anchor, freeW, freeH)
                    if (!expanded) anchor = edge.snap(anchor)
                    dragging = false
                },
                onDragCancel = { dragging = false },
            ) { change, delta ->
                change.consume()
                anchor = Offset(
                    if (freeW == 0) .5f else (anchor.x + delta.x / freeW).coerceIn(0f, 1f),
                    if (freeH == 0) 0f else (anchor.y + delta.y / freeH).coerceIn(0f, 1f),
                )
            }
        }
        val place = Modifier.offset {
            val pos = if (expanded || dragging) anchor else edge.snap(anchor)
            IntOffset(gapX + (pos.x * freeW).roundToInt(), gapY + (pos.y * freeH).roundToInt())
        }.onSizeChanged { measured = it }
        if (!expanded) {
            EdgeHandle(ui, edge, dragging, place.then(drag), onToggle)
            return@BoxWithConstraints
        }
        val width = minOf(maxWidth - 2 * inset, if (portrait) 374.dp else 490.dp)
        val maxH = (maxHeight - inset * 2).coerceAtLeast(48.dp)
        val compact = width < 224.dp
        val above = anchor.y > .5f
        val density = LocalDensity.current
        val available = with(density) { (freeH * if (above) anchor.y else 1f - anchor.y).toDp() }
        // A narrow split window may have space for the strip or panel, but not both.
        val inline = info && available < 144.dp
        if (info) {
            Box(Modifier.matchParentSize().clickable(interactionSource = null, indication = null) { info = false })
        }
        Surface(place.width(width).heightIn(max = maxH), color = colors.surface,
            shape = RoundedCornerShape(13.dp), border = BorderStroke(1.dp, colors.outlineVariant), shadowElevation = 5.dp) {
            if (retry) {
                ReconnectStatus(ui, onDisconnect)
                return@Surface
            }
            if (inline) {
                ConnectionDetails(ui, onRoute, { info = false }, ::fold, drag)
                return@Surface
            }
            Column(Modifier.fillMaxWidth()) {
                val fit = onFit?.takeIf { isZoomed(ui.view) }
                Row(Modifier.fillMaxWidth().padding(vertical = if (maxH < 72.dp) 0.dp else if (portrait) 5.dp else 3.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    if (!compact) {
                        val label = stringResource(R.string.cloud_move)
                        Box(drag.size(48.dp).semantics {
                            contentDescription = label
                            onClick { reset(); true }
                        }.pointerInput(Unit) { detectTapGestures(onDoubleTap = { reset() }) },
                            contentAlignment = Alignment.Center) {
                            Canvas(Modifier.size(12.dp, 18.dp)) {
                                for (i in 0..1) for (j in 0..2) {
                                    drawCircle(colors.onSurfaceVariant, 1.4.dp.toPx(),
                                        Offset(size.width * (.25f + .50f * i), size.height * (.17f + .33f * j)))
                                }
                            }
                        }
                    }
                    if (more) IconButton({ more = false }, Modifier.size(48.dp)) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back))
                    } else Signal(ui, info) { onOpenPanel(); info = !info }
                    VerticalDivider(Modifier.height(28.dp), color = colors.outlineVariant)
                    key(more, readonly) {
                        SwipeTools(Modifier.weight(1f)) {
                            if (more || readonly || onTool == null) {
                                if (ui.verified) WatchControl(ui, onViewOnly)
                                if (onZoom != null) DesktopZoom(ui.view, onZoom, fit?.let {
                                    { more = false; it() }
                                }) { open ->
                                    AssistantAction(R.drawable.ic_desktop_zoom, R.string.workspace_zoom_desktop,
                                        caption = R.string.cloud_zoom, action = open)
                                }
                                if (fit != null && onZoom == null) {
                                    AssistantAction(R.drawable.ic_fit_desktop, R.string.workspace_fit_desktop,
                                        caption = R.string.cloud_fit) { more = false; fit() }
                                }
                            }
                            if (!more && !readonly) {
                                if (ui.input != null) {
                                    if (onMouse != null) {
                                        AssistantAction(if (ui.mouseExpanded) R.drawable.ic_mouse else R.drawable.ic_gestures,
                                            if (ui.mouseExpanded) R.string.cloud_mouse else R.string.cloud_touch,
                                            active = true) { info = false; onMouse() }
                                    }
                                    AssistantAction(R.drawable.ic_keys, R.string.toolbar_keyboard, caption = R.string.cloud_keys,
                                        active = imeVisible, checked = imeVisible) { info = false; onKeyboard() }
                                    RotateTool(assistant = true)
                                    if (onTool != null) {
                                        VerticalDivider(Modifier.height(20.dp), color = colors.outlineVariant)
                                        for (action in listOf(DeviceAction.Files, DeviceAction.Terminal)) {
                                            AssistantAction(action.icon, action.title) { info = false; onTool(action) }
                                        }
                                    }
                                }
                                AssistantAction(R.drawable.ic_session_options, R.string.workspace_more,
                                    caption = R.string.cloud_session) { onOpenPanel(); info = false; more = true }
                            }
                            if (readonly) RotateTool(assistant = true)
                            if (more || readonly || !portrait || onTool == null) {
                                AssistantAction(R.drawable.ic_power_session, R.string.toolbar_disconnect,
                                    caption = R.string.cloud_end, danger = true) { info = false; onDisconnect() }
                            }
                        }
                    }
                    VerticalDivider(Modifier.height(28.dp), color = colors.outlineVariant)
                    IconButton(::fold, (if (compact) drag else Modifier).size(48.dp)) {
                        Icon(Icons.Default.KeyboardArrowDown, stringResource(R.string.toolbar_hide),
                            Modifier.size(20.dp).graphicsLayer { rotationZ = 180f }, colors.onSurfaceVariant)
                    }
                }
                if (readonly || ui.coreNotice != null) {
                    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())
                        .padding(horizontal = 12.dp, vertical = 6.dp)) { StatusLine(ui) }
                }
            }
        }
        if (info && !inline) {
            val cardWidth = minOf(330.dp, width)
            // Keep the leading edge attached to the strip, even in landscape. Measure
            // the sheet before placing it above a low handle so no frame spills off screen.
            val x = gapX + (freeW * anchor.x).roundToInt()
            val center = x + with(density) { (if (compact) 24.dp else 72.dp).roundToPx() }
            val y = gapY + (freeH * anchor.y).roundToInt()
            Box(Modifier.layout { child, limit ->
                val sheet = child.measure(limit)
                layout(sheet.width, sheet.height) {
                    sheet.place(x, if (above) y - sheet.height else y + measured.height)
                }
            }.width(cardWidth).heightIn(max = available)) {
                Surface(Modifier.padding(top = if (above) 0.dp else 8.dp, bottom = if (above) 8.dp else 0.dp),
                    color = colors.surface, shape = RoundedCornerShape(12.dp), shadowElevation = 5.dp) {
                    ConnectionDetails(ui, onRoute, { info = false }, ::fold, drag)
                }
                Canvas(Modifier.align(if (above) Alignment.BottomStart else Alignment.TopStart)
                    .fillMaxWidth().height(9.dp)) {
                    val pointer = Path().apply {
                        val base = if (above) 0f else size.height
                        moveTo(center - x - 8.dp.toPx(), base)
                        lineTo((center - x).toFloat(), size.height - base)
                        lineTo(center - x + 8.dp.toPx(), base)
                        close()
                    }
                    drawPath(pointer, colors.surface)
                }
            }
        }
    }
}

@Composable
private fun ConnectionDetails(
    ui: UiState, switch: ((Route) -> Unit)?, back: () -> Unit, fold: () -> Unit, modifier: Modifier,
) {
    val colors = MaterialTheme.colorScheme
    val ctx = LocalContext.current
    val details = rememberScrollState()
    val stats by remember { derivedStateOf { details.value > details.maxValue / 2 } }
    val scope = rememberCoroutineScope()
    val reduce = LocalReduceMotion.current
    val q = ui.quality
    val peer = ui.peer?.name.orEmpty().ifBlank { formatCode(ui.code) }
    val displayed = ui.switchingRoute ?: ui.route
    val route = stringResource(if (displayed == Route.Direct) R.string.route_direct else R.string.route_relay)
    val status = when {
        ui.switchingRoute != null -> stringResource(R.string.cloud_switching, route)
        ui.route == Route.Unknown -> stringResource(R.string.status_waiting)
        else -> stringResource(R.string.cloud_using, route)
    }
    val metrics = if (q == null) "" else stringResource(R.string.cloud_metrics, q.rttMs, formatLoss(q.lossPermille))
    val perf = if (q == null) "" else stringResource(R.string.workspace_performance, q.width, q.height, q.decodeMs, q.queueMs)
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
        Row(modifier.fillMaxWidth().heightIn(min = 54.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(back, Modifier.size(48.dp)) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back), Modifier.size(19.dp))
            }
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.toolbar_info), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                Text(peer, color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
                    maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            }
            Column(Modifier.weight(1f), horizontalAlignment = Alignment.End) {
                Text(status, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    style = MaterialTheme.typography.labelLarge, color = colors.primary)
                if (q != null) Text(metrics, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
            }
            IconButton(fold, Modifier.size(48.dp)) {
                Icon(Icons.Default.KeyboardArrowDown, stringResource(R.string.toolbar_hide),
                    Modifier.size(20.dp).graphicsLayer { rotationZ = 180f })
            }
        }
        HorizontalDivider(color = colors.outlineVariant)
        val windowHeight = (if (ui.switchFailure == null) 108.dp else 162.dp) *
            LocalDensity.current.fontScale.coerceIn(1f, 1.5f)
        Box(Modifier.fillMaxWidth().heightIn(max = windowHeight)) {
            Column(Modifier.verticalScroll(details)) {
                Column(Modifier.selectableGroup().padding(horizontal = 8.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (direct in listOf(true, false)) {
                        val option = if (direct) Route.Direct else Route.Relay
                        val selected = ui.route == option
                        val active = if (selected) colors.primary else colors.onSurfaceVariant
                        Row(Modifier.fillMaxWidth().background(if (selected) colors.primaryContainer else Color.Transparent, ControlShape)
                            .selectable(selected, role = Role.RadioButton, enabled = switch != null &&
                                ui.verified && ui.switchingRoute == null && ui.route != Route.Unknown) {
                                if (!selected) switch?.invoke(option)
                            }.heightIn(min = 48.dp).padding(horizontal = 10.dp, vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Icon(painterResource(if (direct) R.drawable.ic_pair_path else R.drawable.ic_server),
                                null, Modifier.size(20.dp), tint = active)
                            Column(Modifier.weight(1f)) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Text(stringResource(if (direct) R.string.route_direct else R.string.route_relay),
                                        style = MaterialTheme.typography.titleSmall, color = if (selected) active else colors.onSurface)
                                    if (direct) Text(stringResource(R.string.cloud_default), Modifier.padding(start = 8.dp),
                                        color = colors.onSurfaceVariant, style = MaterialTheme.typography.labelSmall)
                                }
                                Text(stringResource(if (direct) R.string.cloud_direct_note else R.string.cloud_relay_note),
                                    color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
                            }
                            if (ui.switchingRoute == option) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                            else if (selected) Icon(Icons.Default.Check, null,
                                Modifier.size(18.dp).background(colors.primary, CircleShape).padding(2.dp), colors.onPrimary)
                            else Spacer(Modifier.size(18.dp).border(1.dp, colors.outline, CircleShape))
                        }
                    }
                }
                ui.switchFailure?.let {
                    Text(stringResource(R.string.cloud_failed, stringResource(it.cause)),
                        Modifier.padding(horizontal = 16.dp, vertical = 6.dp).semantics { liveRegion = LiveRegionMode.Polite },
                        color = colors.error, style = MaterialTheme.typography.bodySmall)
                }
                Column(Modifier.fillMaxWidth().heightIn(min = windowHeight)
                    .padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    StatusLine(ui)
                    if (q != null) Text(perf, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                }
            }
            Canvas(Modifier.align(Alignment.CenterEnd).padding(end = 3.dp, top = 6.dp, bottom = 6.dp)
                .width(3.dp).height(windowHeight)) {
                val progress = details.value.toFloat() / details.maxValue.coerceAtLeast(1)
                val length = size.height * .45f
                drawRect(colors.outlineVariant)
                drawRoundRect(colors.onSurfaceVariant.copy(alpha = .60f),
                    Offset(0f, progress * (size.height - length)), androidx.compose.ui.geometry.Size(size.width, length),
                    androidx.compose.ui.geometry.CornerRadius(size.width / 2))
            }
        }
        HorizontalDivider(color = colors.outlineVariant)
        Row(Modifier.padding(start = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Default.Lock, null, Modifier.size(15.dp), tint = colors.connected)
            Text(stringResource(R.string.cloud_secure), Modifier.weight(1f).padding(start = 6.dp),
                color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
            TextButton({
                val target = if (stats) 0 else details.maxValue
                scope.launch { if (reduce) details.scrollTo(target) else details.animateScrollTo(target) }
            }) {
                Text(stringResource(if (stats) R.string.cloud_paths else R.string.cloud_stats),
                    style = MaterialTheme.typography.labelMedium)
                Icon(Icons.Default.KeyboardArrowDown, null, Modifier.size(16.dp).graphicsLayer { rotationZ = if (stats) 180f else 0f })
            }
            IconButton({
                val diagnostics = listOf(status, metrics, perf).filter { it.isNotBlank() }.joinToString("\n")
                ctx.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("PeerDesk", diagnostics))
            }, Modifier.size(48.dp)) {
                Icon(painterResource(R.drawable.ic_copy_outline), stringResource(R.string.cloud_diagnostics),
                    Modifier.size(18.dp), colors.onSurfaceVariant)
            }
        }
    }
}
