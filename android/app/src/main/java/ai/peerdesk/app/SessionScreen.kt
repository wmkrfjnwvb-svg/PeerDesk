package ai.peerdesk.app

import androidx.activity.compose.LocalActivity
import android.view.KeyEvent
import android.os.SystemClock
import android.widget.Toast
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.ViewConfiguration
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.ui.unit.Dp
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.clickable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconToggleButton
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material3.Button
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.withFrameMillis
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material.icons.filled.Info
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import kotlin.math.roundToInt
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.delay

/** 手指按着时每隔多久调一次 tick（长按拖拽靠它）。 */
private const val TICK_MS = 50L

@Composable
fun SessionScreen(ui: UiState, vm: PeerDeskViewModel) {
    val ctx = LocalContext.current
    val activity = LocalActivity.current
    val density = LocalDensity.current
    val slopPx = remember(ctx) { ViewConfiguration.get(ctx).scaledTouchSlop.toFloat() }
    val notchPx = with(density) { 40.dp.toPx() }
    val grant = ui.input
    var pressed by remember(grant) { mutableStateOf(false) }
    var keyCatcher by remember(grant) { mutableStateOf<KeyCatcherView?>(null) }
    val imeBottom = WindowInsets.ime.getBottom(density)
    val imeVisible = grant != null && imeBottom > 0
    val hostView = LocalView.current
    // 快捷键栏在键盘上方，可见区域的下沿是它的顶
    var barH by remember(grant) { mutableIntStateOf(0) }
    LaunchedEffect(density) { vm.density = density.density }
    LaunchedEffect(grant, imeBottom, barH, ui.containerH, ui.containerW, ui.aspect) {
        if (grant != null) vm.onImeChanged(grant, if (imeVisible && ui.containerH > 0f) ui.containerH - imeBottom - barH else null)
    }
    DisposableEffect(grant) {
        onDispose {
            if (grant != null) {
                keyCatcher?.clearFocus()
                activity?.window?.let { WindowCompat.getInsetsController(it, hostView).hide(WindowInsetsCompat.Type.ime()) }
            }
        }
    }
    // 大鼠标的尺寸：宽 96 dp、本体高 150 dp，上面一条 48 dp 放箭头和关闭按钮，小图标 48 dp
    LaunchedEffect(density) {
        with(density) {
            vm.setMouseSizes(
                MouseSizes(
                    width = 96.dp.toPx(), height = 150.dp.toPx(), arrowH = 48.dp.toPx(),
                    closeSize = 48.dp.toPx(), miniSize = 48.dp.toPx(),
                ),
            )
        }
    }
    val vmouse = ui.vmouse
    val miniBox = ui.miniBox
    // 长按到点了：震一下（HapticFeedbackConstants.LONG_PRESS 不需要 VIBRATE 权限）
    LaunchedEffect(vm) {
        vm.haptics.collect { hostView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS) }
    }

    // 沉浸式：会话中隐藏状态栏和导航栏（从边缘滑一下临时露出），离开会话页或 Activity 销毁时恢复
    DisposableEffect(hostView) {
        val window = activity?.window
        val controller = window?.let { WindowCompat.getInsetsController(it, hostView) }
        controller?.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller?.hide(WindowInsetsCompat.Type.systemBars())
        onDispose { controller?.show(WindowInsetsCompat.Type.systemBars()) }
    }

    // 浮动助手不改变远程画面可用空间，只避开系统切口。
    val layoutDirection = LocalLayoutDirection.current
    val cutoutInsets = WindowInsets.displayCutout
    val cutout = Edges(
        cutoutInsets.getLeft(density, layoutDirection).toFloat(),
        cutoutInsets.getTop(density).toFloat(),
        cutoutInsets.getRight(density, layoutDirection).toFloat(),
        cutoutInsets.getBottom(density).toFloat(),
    )
    var toolbarBottom by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(cutout, toolbarBottom) { vm.onSafeInsets(toolbarBottom, cutout) }

    // 返回键：第一次显示工具条并提示，2 秒内再按一次才断开（边缘滑动手势操作时容易误触）
    val backHint = stringResource(R.string.back_again_to_disconnect)
    BackHandler {
        if (!ui.connected) vm.disconnect()
        else if (vm.onBackPressed() == BackAction.ShowHint) Toast.makeText(ctx, backHint, Toast.LENGTH_SHORT).show()
    }

    // 有手指按着时每 50 ms 调一次 tick，手势识别靠它判断长按
    LaunchedEffect(grant, pressed) {
        while (grant != null && pressed) {
            delay(TICK_MS)
            vm.tick(grant)
        }
    }

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        // 裁剪容器：画面放大后超出的部分被裁掉
        Box(
            Modifier
                .fillMaxSize()
                .clipToBounds()
                .onSizeChanged { vm.onContainerSize(it.width.toFloat(), it.height.toFloat()) },
        ) desktop@{
            AndroidView(
                modifier = Modifier.fillMaxSize(),
                factory = { c ->
                    RemoteSurfaceLayout(
                        c,
                        onCreated = { vm.startSession(it, slopPx, notchPx) },
                        // Surface 没了（例如被系统回收）就不能继续显示，结束会话
                        onDestroyed = vm::onSurfaceDestroyed,
                    )
                },
                update = {
                    // 布局尺寸固定为缩放 1 倍的完整放下大小，缩放平移（和键盘顶起）靠 View 变换
                    val (bw, bh) = fitSize(ui.containerW, ui.containerH, ui.aspect)
                    it.place(ui.shownRect, bw, bh)
                },
            )
            // 保留 Surface 接收首帧，认证通过前不创建输入层。
            if (!ui.connected) return@desktop
            if (grant == null) {
                Box(Modifier.fillMaxSize().pointerInput(Unit) {
                    detectTransformGestures { center, pan, zoom, _ ->
                        vm.browse(zoom, center.x, center.y, pan.x, pan.y)
                    }
                })
                return@desktop
            }
            // 新权限创建独立分发器，不能继承之前的手指、虚拟按钮和长按。
            key(grant) {
                AndroidView(
                    modifier = Modifier.fillMaxSize(),
                    factory = { c ->
                        TouchLayerView(
                            c,
                            tapSlopPx = slopPx,
                            onTouches = { ops, mv, t -> vm.forwardTouch(grant, ops, mv, t) },
                            onRaw = vm::recordMotion,
                            onPressed = { pressed = it },
                            onMouse = { e -> vm.onMouseEvent(grant, e) },
                        )
                    },
                    update = {
                        // 大鼠标（或小鼠标）上的手指不转发给 touch，其余手指都转发
                        it.router.acceptsDesktop = ui::hitsDesktop
                        it.router.hitTest = when {
                            ui.mouseExpanded && vmouse != null -> { x, y -> vmouse.hit(x, y) }
                            !ui.mouseExpanded && miniBox != null -> { x, y -> if (miniBox.contains(x, y)) Zone.Mini else null }
                            else -> null
                        }
                    },
                )
            }
            if (ui.mouseExpanded && vmouse != null) VirtualMouse(vmouse, ui.buttonsDown)
            else if (!ui.mouseExpanded && miniBox != null) MiniMouse(miniBox)
            // 点击水波盖在最上面，不接收触摸
            if (ui.ripples.isNotEmpty()) RippleLayer(ui.ripples, onIdle = vm::pruneRipples)
        }

        if (!ui.connected) {
            ConnectionProgress(ui, vm::disconnect)
            return@Box
        }

        fun toggleKeyboard() {
            val v = keyCatcher
            val window = activity?.window
            if (v != null && window != null) {
                val controller = WindowCompat.getInsetsController(window, v)
                if (imeVisible) {
                    controller.hide(WindowInsetsCompat.Type.ime())
                } else {
                    v.requestFocus()
                    controller.show(WindowInsetsCompat.Type.ime())
                }
            }
        }

        var switchTo by remember(grant) { mutableStateOf<DeviceAction?>(null) }
        switchTo?.let { action ->
            WorkspaceDialog(
                title = stringResource(action.title),
                confirmLabel = stringResource(R.string.connect_button),
                onDismiss = { switchTo = null },
                onConfirm = { switchTo = null; vm.switchToTool(action) },
            ) { Text(stringResource(R.string.toolbar_reconnect)) }
        }
        var disconnect by remember { mutableStateOf(false) }
        if (disconnect) WorkspaceDialog(
            title = stringResource(R.string.toolbar_confirm, ui.peer?.name.orEmpty()),
            confirmLabel = stringResource(R.string.toolbar_disconnect),
            onDismiss = { disconnect = false },
            onConfirm = vm::disconnect,
            destructive = true,
        )
        SessionToolbar(
            ui, imeVisible, onBottom = { toolbarBottom = it },
            shortcutHeight = with(density) { barH.toDp() }.coerceAtLeast(56.dp),
            onKeyboard = ::toggleKeyboard, onToggle = vm::toggleToolbar,
            onZoom = vm::zoomDesktop,
            onFit = {
                if (imeVisible) toggleKeyboard()
                vm.fitDesktop()
            },
            onTool = { switchTo = it }, onViewOnly = vm::changeViewOnly, onDisconnect = { disconnect = true },
            keyboardTray = { expand ->
                if (grant != null) key(grant) {
                    SessionShortcutBar(
                        ui, Modifier.align(Alignment.BottomCenter).imePadding().onSizeChanged { barH = it.height },
                        onKey = { vm.pressKey(grant, it) }, onModifier = { vm.toggleModifier(grant, it) },
                        onShortcut = { vm.shortcut(grant, it) }, onHide = ::toggleKeyboard,
                        onTool = { switchTo = it }, onExpand = expand,
                    )
                }
            },
        )
        if (grant == null) return@Box
        key(grant) {
            // 不复用之前的 InputConnection，延迟提交的旧组合文字也带旧权限。
            AndroidView(
                modifier = Modifier.size(1.dp).align(Alignment.BottomStart),
                factory = { c ->
                    KeyCatcherView(c, onText = { vm.typeText(grant, it) }, onKey = { vm.pressKey(grant, it) })
                        .also { keyCatcher = it }
                },
            )
        }
    }
}

@Composable
internal fun ConnectionProgress(ui: UiState, cancel: () -> Unit) {
    val message = when {
        ui.reconnecting != null -> stringResource(R.string.session_retrying, ui.reconnecting.attempt)
        ui.route != Route.Unknown -> stringResource(R.string.session_verifying)
        else -> stringResource(R.string.session_connecting)
    }
    BoxWithConstraints(
        Modifier.fillMaxSize().background(PeerDeskDarkColors.background)
            .windowInsetsPadding(WindowInsets.safeDrawing).padding(horizontal = 16.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        val showIdentity = maxHeight >= 220.dp && maxWidth >= 160.dp
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // 取消始终留在可见区域。横屏高度不足时只滚动上方内容。
            Column(
                Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (showIdentity) Icon(painterResource(R.drawable.ic_desktop), null,
                    Modifier.size(44.dp), tint = PeerDeskDarkColors.primary)
                if (ui.code.isNotEmpty()) {
                    Text(formatCode(ui.code), style = MaterialTheme.typography.headlineSmall, color = Color.White)
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    CircularProgressIndicator(Modifier.size(16.dp), color = PeerDeskDarkColors.primary, strokeWidth = 2.dp)
                    Text(
                        message, Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        style = MaterialTheme.typography.bodyMedium, color = PeerDeskDarkColors.onSurfaceVariant,
                    )
                }
            }
            TextButton(
                onClick = cancel,
                modifier = Modifier.defaultMinSize(minHeight = 48.dp),
                shape = RoundedCornerShape(12.dp),
                colors = ButtonDefaults.textButtonColors(containerColor = Color(0xFF263852), contentColor = Color.White),
                contentPadding = PaddingValues(horizontal = 26.dp, vertical = 10.dp),
            ) { Text(stringResource(R.string.session_cancel)) }
        }
    }
}

@Composable
internal fun SessionToolbar(
    ui: UiState,
    imeVisible: Boolean,
    onBottom: (Float) -> Unit,
    onKeyboard: () -> Unit,
    onToggle: () -> Unit,
    onViewOnly: (Boolean) -> Boolean,
    onDisconnect: () -> Unit,
    onTool: ((DeviceAction) -> Unit)? = null,
    onFit: (() -> Unit)? = null,
    onZoom: ((Boolean) -> Unit)? = null,
    shortcutHeight: Dp = 56.dp,
    keyboardTray: (@Composable (expand: (() -> Unit)?) -> Unit)? = null,
) {
    // The assistant floats over the existing projection, never changes its input transform.
    LaunchedEffect(Unit) { onBottom(0f) }
    val colors = MaterialTheme.colorScheme
    val retry = ui.reconnecting != null
    var axis by remember { mutableStateOf<Boolean?>(null) }
    var showInfo by remember { mutableStateOf(false) }
    var edge by remember { mutableStateOf(false) }
    var dragging by remember { mutableStateOf(false) }
    var anchor by remember { mutableStateOf<Offset?>(null) }
    // The IME can leave less than two rows of desktop. Dock frequently used
    // actions directly in the key strip and only float a second row on request.
    val typing = imeVisible && ui.input != null && keyboardTray != null
    val canDock = typing && !retry && ui.coreNotice == null && ui.quality?.let(::diagnoseNetwork) == null
    var raised by remember(canDock, ui.input) { mutableStateOf(false) }
    val expanded = ui.toolbarVisible || retry || raised
    BackHandler(enabled = raised) { raised = false }
    if (typing) {
        val expand: (() -> Unit)? = if (canDock && !raised) ({ raised = true }) else null
        keyboardTray(expand)
        if (expand != null) return
    }
    LaunchedEffect(expanded, dragging) {
        edge = false
        if (!expanded && !dragging) {
            delay(2000L)
            edge = true
        }
    }
    val readonly = ui.verified && ui.input == null
    val fit = onFit?.takeIf { isZoomed(ui.view) }
    var more by remember(expanded, readonly, retry) { mutableStateOf(false) }
    LaunchedEffect(more) { if (!more) showInfo = false }
    BackHandler(enabled = more) {
        if (showInfo) showInfo = false else more = false
    }
    val detail = expanded && (showInfo || retry || readonly || ui.coreNotice != null || ui.quality?.let(::diagnoseNetwork) != null)
    BoxWithConstraints(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)
        .padding(bottom = if (imeVisible) shortcutHeight else 0.dp)) {
        val width = constraints.maxWidth
        val height = constraints.maxHeight
        val toolCount = if (onTool != null && ui.input != null) 2 else 0
        val (fitW, fitH) = fitSize(width.toFloat(), height.toFloat(), ui.aspect)
        val side = (width - fitW) / 2
        val bottom = (height - fitH) / 2
        val useSide = if (maxWidth < 240.dp) maxHeight >= 240.dp
            else (axis ?: (side > bottom)) && maxHeight >= 288.dp
        val vertical = expanded && !detail && useSide
        // Never demote Files or Terminal on phones. Each command takes one 48dp slot.
        // Collapse, keyboard and More remain available. Move secondary actions into More first.
        val barLength = if (vertical) maxHeight else maxWidth
        val primary = 3 + toolCount
        val directFit = onZoom == null || barLength >= 336.dp
        val menuFit: (() -> Unit)? = if (fit == null || directFit) null else ({
            more = false
            showInfo = false
            fit()
        })
        val showEnd = detail || retry || readonly || barLength >= 48.dp * (primary + 1)
        val showWatch = readonly || barLength >= 48.dp * (primary + 2)
        val canRotate = maxHeight >= 288.dp && maxWidth >= 290.dp
        val showRotate = canRotate && barLength >= 48.dp * (primary + 3)
        var size by remember { mutableStateOf(androidx.compose.ui.unit.IntSize.Zero) }
        val w = (width - size.width).coerceAtLeast(0)
        val h = (height - size.height).coerceAtLeast(0)
        // Place the assistant just outside the fitted desktop if the letterbox allows.
        // Keep the user's anchor normalized across rotations and viewport resizes.
        val gap = with(androidx.compose.ui.platform.LocalDensity.current) { 10.dp.toPx() }
        val pos = anchor ?: when {
            !expanded -> Offset(if (useSide) 0f else 1f, .5f)
            vertical -> Offset((maxOf(gap, (side - size.width) / 2) / w.coerceAtLeast(1)).coerceIn(0f, .5f), .5f)
            else -> Offset(.5f, ((height - maxOf(bottom - gap, size.height + gap)) / h.coerceAtLeast(1)).coerceIn(.5f, 1f))
        }
        val x = if (expanded || dragging) pos.x else if (pos.x < .5f) 0f else 1f
        val y = pos.y
        val drag = Modifier.pointerInput(w, h, vertical, expanded) {
            detectDragGestures(
                onDragStart = { dragging = true },
                onDragCancel = { dragging = false },
                onDragEnd = { dragging = false },
            ) { change, delta ->
                change.consume()
                val from = anchor ?: pos
                anchor = Offset(
                    (from.x + delta.x / w.coerceAtLeast(1)).coerceIn(0f, 1f),
                    (from.y + delta.y / h.coerceAtLeast(1)).coerceIn(0f, 1f),
                )
            }
        }
        androidx.compose.material3.Surface(
            modifier = Modifier.offset { IntOffset((x * w).roundToInt(), (y * h).roundToInt()) }
                .onSizeChanged { size = it }.widthIn(max = if (detail) 410.dp else 480.dp),
            shape = RoundedCornerShape(8.dp), border = thinBorder(), shadowElevation = if (edge) 0.dp else 2.dp,
            color = if (edge) colors.primaryContainer else colors.surface,
            contentColor = colors.onSurface,
        ) {
            if (retry) {
                ReconnectStatus(ui, onDisconnect)
            } else if (!expanded) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (readonly) {
                        val label = when (ui.hostViewOnly) {
                            true -> R.string.view_only_host
                            false -> R.string.view_only
                            null -> R.string.view_only_pending
                        }
                        Text(stringResource(label), Modifier.weight(1f, fill = false).padding(start = 10.dp),
                            style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    IconButton(onClick = onToggle, modifier = drag.size(48.dp, 72.dp)) {
                        Icon(Icons.Filled.KeyboardArrowDown, stringResource(R.string.toolbar_show),
                            Modifier.rotate(if (edge) (if (x < .5f) -90f else 90f) else 0f), tint = colors.primary)
                    }
                }
            } else {
                @Composable fun actions() {
                    if (more && !readonly) {
                        IconButton({
                            more = false
                            showInfo = false
                        }, modifier = drag.size(48.dp)) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_back),
                                tint = colors.primary)
                        }
                        @Composable fun option(caption: Int, onClick: () -> Unit, icon: @Composable () -> Unit) {
                            val fixed = 96.dp + if (showWatch) 0.dp else 48.dp
                            val choices = 1 + (if (canRotate) 1 else 0) + (if (fit != null && directFit) 1 else 0) +
                                (if (onZoom != null) 1 else 0)
                            val labels = LocalDensity.current.fontScale <= 1.25f && barLength >= fixed + 64.dp * choices
                            Column(Modifier.size(if (labels) 64.dp else 48.dp, 48.dp).clickable(onClick = onClick),
                                verticalArrangement = Arrangement.Center,
                                horizontalAlignment = Alignment.CenterHorizontally) {
                                icon()
                                if (labels) Text(stringResource(caption), Modifier.clearAndSetSemantics {},
                                    fontSize = 11.sp, lineHeight = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        if (!showWatch) WatchControl(ui, onViewOnly)
                        option(R.string.workspace_stats, { showInfo = !showInfo }) {
                            Icon(Icons.Filled.Info, stringResource(R.string.toolbar_info), Modifier.size(20.dp),
                                tint = if (showInfo) colors.primary else colors.onSurface)
                        }
                        if (onZoom != null) DesktopZoom(ui.view, onZoom, menuFit) { open ->
                            option(R.string.workspace_zoom, open) {
                                Icon(painterResource(R.drawable.ic_desktop_zoom),
                                    stringResource(R.string.workspace_zoom_desktop), Modifier.size(20.dp))
                            }
                        }
                        if (fit != null && directFit) {
                            option(R.string.workspace_fit, { more = false; showInfo = false; fit() }) {
                                Icon(painterResource(R.drawable.ic_fit_desktop), stringResource(R.string.workspace_fit_desktop),
                                    Modifier.size(20.dp))
                            }
                        }
                        if (canRotate) {
                            option(R.string.workspace_axis, { axis = !vertical; more = false; showInfo = false }) {
                                Icon(painterResource(R.drawable.ic_rotate_toolbar), stringResource(R.string.toolbar_axis), Modifier.size(20.dp))
                            }
                        }
                        IconButton(onDisconnect, modifier = Modifier.size(48.dp)) {
                            Icon(painterResource(R.drawable.ic_power_session), stringResource(R.string.toolbar_disconnect),
                                tint = colors.error)
                        }
                        return
                    }
                    val collapse = stringResource(R.string.toolbar_hide)
                    IconButton(onClick = { if (raised) raised = false else onToggle() }, modifier = drag.size(48.dp)
                        .semantics { contentDescription = collapse }) {
                        Box(contentAlignment = Alignment.Center) {
                            androidx.compose.foundation.Canvas(Modifier.size(18.dp, 22.dp)) {
                                for (i in 0..1) for (j in 0..2) {
                                    drawCircle(colors.onSurfaceVariant, 1.5.dp.toPx(),
                                        Offset(this.size.width * (.30f + .40f * i), this.size.height * (.17f + .33f * j)))
                                }
                            }
                        }
                    }
                    if (ui.verified && showWatch) WatchControl(ui, onViewOnly)
                    if (readonly && onZoom != null) DesktopZoom(ui.view, onZoom, menuFit) { open ->
                        IconButton(open, Modifier.size(48.dp)) {
                            Icon(painterResource(R.drawable.ic_desktop_zoom), stringResource(R.string.workspace_zoom_desktop))
                        }
                    }
                    if (readonly && fit != null && directFit) IconButton(fit, Modifier.size(48.dp)) {
                        Icon(painterResource(R.drawable.ic_fit_desktop), stringResource(R.string.workspace_fit_desktop))
                    }
                    if (ui.input != null) IconToggleButton(checked = imeVisible, onCheckedChange = { onKeyboard() }, modifier = Modifier.size(48.dp)) {
                        ToolIcon(R.drawable.ic_keys, R.string.toolbar_keyboard, imeVisible)
                    }
                    if (onTool != null && ui.input != null) {
                        for (action in listOf(DeviceAction.Files, DeviceAction.Terminal)) {
                            IconButton(onClick = { onTool(action) }, modifier = Modifier.size(48.dp)) {
                                Icon(painterResource(action.icon), stringResource(action.title))
                            }
                        }
                    }
                    if (!readonly) {
                        IconButton(onClick = { more = true }, modifier = Modifier.size(48.dp)) {
                            Icon(Icons.Default.MoreVert, stringResource(R.string.workspace_more))
                        }
                        if (showRotate) {
                            IconButton(onClick = { axis = !vertical; showInfo = false }, modifier = Modifier.size(48.dp)) {
                                Icon(painterResource(R.drawable.ic_rotate_toolbar), stringResource(R.string.toolbar_axis))
                            }
                        }
                    }
                    if (detail && toolCount == 0 && maxWidth >= 320.dp) {
                        TextButton(onClick = onDisconnect, colors = ButtonDefaults.textButtonColors(contentColor = colors.error)) {
                            Text(stringResource(R.string.toolbar_disconnect), maxLines = 1)
                        }
                    } else if (showEnd) {
                        IconButton(onClick = onDisconnect, modifier = Modifier.size(48.dp)) {
                            Icon(painterResource(R.drawable.ic_power_session), stringResource(R.string.toolbar_disconnect), tint = colors.error)
                        }
                    }
                }
                if (vertical) {
                    Column(Modifier.verticalScroll(rememberScrollState()), horizontalAlignment = Alignment.CenterHorizontally) {
                        actions()
                    }
                } else {
                    Column {
                        Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) { actions() }
                        if (detail) {
                            Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())
                                .padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                if (showInfo) Text(ui.peer?.name.orEmpty(), fontWeight = FontWeight.SemiBold, maxLines = 1,
                                    overflow = TextOverflow.MiddleEllipsis)
                                StatusLine(ui)
                                if (showInfo) ui.quality?.let { q ->
                                    Text(stringResource(R.string.workspace_performance, q.width, q.height,
                                        q.decodeMs, q.queueMs), style = MaterialTheme.typography.bodySmall,
                                        color = colors.onSurfaceVariant)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** Keep the reason readable and cancellation reachable even on a shallow split. */
@Composable
private fun ReconnectStatus(ui: UiState, disconnect: () -> Unit) {
    BoxWithConstraints(Modifier.widthIn(max = 396.dp).padding(horizontal = 12.dp, vertical = 6.dp)) {
        val shallow = maxHeight < 112.dp
        val label = stringResource(R.string.toolbar_disconnect)
        val error = MaterialTheme.colorScheme.error
        @Composable fun action() {
            if (shallow) IconButton(disconnect, Modifier.size(48.dp)) {
                Icon(painterResource(R.drawable.ic_power_session), label, tint = error)
            } else TextButton(disconnect, Modifier.heightIn(min = 48.dp),
                colors = ButtonDefaults.textButtonColors(contentColor = error)) {
                Text(label)
            }
        }
        if (shallow || maxWidth >= 330.dp * LocalDensity.current.fontScale) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) { StatusLine(ui) }
                action()
            }
        } else {
            Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
                Column(Modifier.fillMaxWidth().weight(1f, fill = false)
                    .verticalScroll(rememberScrollState()).padding(top = 6.dp)) { StatusLine(ui) }
                action()
            }
        }
    }
}

@Composable
private fun ToolIcon(icon: Int, label: Int, active: Boolean) {
    Icon(
        painterResource(icon), stringResource(label),
        Modifier.size(38.dp).background(feedbackColor(if (active) MaterialTheme.colorScheme.primary else Color.Transparent), ControlShape)
            .padding(7.dp),
        tint = if (active) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurface,
    )
}

/** 主机只允许观看时只读，权限尚未确认时不呈现可操作的开关。 */
@Composable
private fun WatchControl(ui: UiState, change: (Boolean) -> Boolean) {
    val restricted = ui.hostViewOnly ?: return
    if (restricted) {
        Icon(Icons.Filled.Lock, stringResource(R.string.view_only_host),
            modifier = Modifier.padding(12.dp), tint = MaterialTheme.colorScheme.tertiary)
        return
    }
    val watching = ui.localViewOnly
    val context = LocalContext.current
    val label = if (watching) R.string.view_only_resume else R.string.view_only
    IconToggleButton(
        modifier = Modifier.size(48.dp),
        checked = watching,
        onCheckedChange = { enabled ->
            if (!change(enabled)) Toast.makeText(context, R.string.view_only_failed, Toast.LENGTH_SHORT).show()
        },
    ) {
        ToolIcon(R.drawable.ic_eye, label, watching)
    }
}

/** 一行状态；网络变差时再加一行原因和建议。不弹窗。 */
@Composable
private fun StatusLine(ui: UiState) {
    val r = ui.reconnecting
    val q = ui.quality
    val line: String = when {
        // 网络断了是常态，不重复原因；重拨失败（例如对方不在线了）才说为什么。核心的原文不显示
        r != null && (r.reason == Reason.NetworkLost || r.reason == Reason.Other) ->
            stringResource(R.string.session_reconnecting, r.attempt)
        r != null -> stringResource(R.string.session_reconnecting_why, r.attempt, stringResource(r.reason.cause))
        q == null -> stringResource(R.string.status_waiting)
        else -> {
            val (v, mbps) = splitBitrate(q.recvKbps)
            val rate = if (mbps) stringResource(R.string.status_mbps, v) else stringResource(R.string.status_kbps, q.recvKbps)
            val route = when (ui.route) {
                Route.Direct -> stringResource(R.string.route_direct) + " · "
                Route.Relay -> stringResource(R.string.route_relay) + " · "
                Route.Unknown -> ""
            }
            route + stringResource(R.string.status_line, q.rttMs, q.fps, rate, formatLoss(q.lossPermille))
        }
    }
    val status = when {
        r != null || q == null -> MaterialTheme.colorScheme.tertiary
        ui.route == Route.Relay -> MaterialTheme.colorScheme.tertiary
        else -> MaterialTheme.colorScheme.connected
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Box(Modifier.size(7.dp).background(feedbackColor(status), CircleShape))
        Text(
            line, if (r == null) Modifier else Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = if (r != null) status else MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp),
        )
    }
    if (ui.verified && ui.input == null) {
        val message = when (ui.hostViewOnly) {
            true -> R.string.view_only_host
            false -> R.string.view_only_active
            null -> R.string.view_only_pending
        }
        Text(
            stringResource(message),
            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.labelLarge,
        )
    }
    val problem = q?.let(::diagnoseNetwork)
    if (r == null && problem != null) {
        val why = when (problem) {
            is NetworkProblem.LocalRouter -> stringResource(R.string.diag_router, problem.routerMs)
            NetworkProblem.Internet -> stringResource(R.string.diag_internet)
            NetworkProblem.Unmeasured -> stringResource(R.string.diag_unmeasured)
        }
        Text(why, color = MaterialTheme.colorScheme.tertiary, style = MaterialTheme.typography.bodySmall)
    }
    // 服务器的通知（例如免费中继额度用完）：按原因说；认不出原因时才用服务器的原文
    ui.coreNotice?.let { n ->
        val text = if (n.reason == Reason.Other) n.text
        else stringResource(n.reason.cause) + " " + stringResource(n.reason.fix)
        Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
internal fun SessionShortcutBar(
    ui: UiState,
    modifier: Modifier,
    onKey: (Int) -> Unit,
    onModifier: (ModKey) -> Unit,
    onShortcut: (Int) -> Unit,
    onHide: () -> Unit,
    onTool: ((DeviceAction) -> Unit)? = null,
    onExpand: (() -> Unit)? = null,
) {
    if (ui.input == null) return
    val cmd = metaLabelIsCmd(ui.peerOs)
    val metaLabel = stringResource(if (cmd) R.string.key_cmd else R.string.key_win)
    val colors = MaterialTheme.colorScheme
    @Composable fun RowScope.shortcuts() {
        // Keep the tools and keyboard dismissal fixed while shortcuts scroll.
        Row(
            Modifier.weight(1f).padding(horizontal = 4.dp).horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            KeyButton(stringResource(R.string.key_esc)) { onKey(KeyEvent.KEYCODE_ESCAPE) }
            KeyButton(stringResource(R.string.key_tab)) { onKey(KeyEvent.KEYCODE_TAB) }
            KeyButton(stringResource(R.string.key_ctrl), ModKey.Ctrl in ui.locked) { onModifier(ModKey.Ctrl) }
            KeyButton(stringResource(R.string.key_alt), ModKey.Alt in ui.locked) { onModifier(ModKey.Alt) }
            KeyButton(metaLabel, ModKey.Meta in ui.locked) { onModifier(ModKey.Meta) }
            KeyButton("←", description = stringResource(R.string.session_key_left)) { onKey(KeyEvent.KEYCODE_DPAD_LEFT) }
            KeyButton("↑", description = stringResource(R.string.session_key_up)) { onKey(KeyEvent.KEYCODE_DPAD_UP) }
            KeyButton("↓", description = stringResource(R.string.session_key_down)) { onKey(KeyEvent.KEYCODE_DPAD_DOWN) }
            KeyButton("→", description = stringResource(R.string.session_key_right)) { onKey(KeyEvent.KEYCODE_DPAD_RIGHT) }
            KeyButton((if (cmd) "⌘" else "Ctrl") + "+C") { onShortcut(KeyEvent.KEYCODE_C) }
            KeyButton((if (cmd) "⌘" else "Ctrl") + "+V") { onShortcut(KeyEvent.KEYCODE_V) }
        }
    }
    @Composable fun hideKeyboard(hide: () -> Unit) {
        IconButton(onClick = hide, modifier = Modifier.size(48.dp)) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Icon(painterResource(R.drawable.ic_keys), null, tint = colors.primary)
                Icon(
                    Icons.Filled.KeyboardArrowDown, stringResource(R.string.session_hide_keyboard),
                    Modifier.size(16.dp), tint = colors.primary,
                )
            }
        }
    }
    BoxWithConstraints(
        modifier.fillMaxWidth().background(colors.surface)
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent() } }
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal))
            .padding(vertical = 4.dp),
    ) {
        // A narrow split can be just four touch targets wide. Keep the two
        // frequently used tools and keyboard dismissal visible in either layout.
        val folded = maxWidth < 264.dp && onExpand != null && onTool != null
        val tiny = folded && maxWidth < 192.dp
        Row(Modifier.fillMaxWidth().padding(horizontal = if (maxWidth < 200.dp) 0.dp else 4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            if (onExpand != null && onTool != null) {
                for (tool in listOf(DeviceAction.Files, DeviceAction.Terminal)) {
                    IconButton({ onTool(tool) }, Modifier.size(48.dp)) {
                        Icon(painterResource(tool.icon), stringResource(tool.title), tint = colors.primary)
                    }
                }
            }
            if (folded) {
                var open by remember { mutableStateOf(false) }
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    IconButton({ open = true }, Modifier.size(48.dp)) {
                        Icon(painterResource(R.drawable.ic_workspace_tools), stringResource(R.string.workspace_shortcuts),
                            tint = colors.primary)
                    }
                    DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
                        Row(Modifier.width(248.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween) {
                            IconButton({ open = false; onExpand() }, Modifier.size(48.dp)) {
                                Icon(Icons.Default.MoreVert, stringResource(R.string.workspace_more), tint = colors.primary)
                            }
                            if (tiny) hideKeyboard { open = false; onHide() } else shortcuts()
                        }
                        if (tiny) Row(Modifier.width(248.dp)) { shortcuts() }
                    }
                }
            } else {
                shortcuts()
                if (onExpand != null) IconButton(onExpand, Modifier.size(48.dp)) {
                    Icon(Icons.Default.MoreVert, stringResource(R.string.workspace_more), tint = colors.primary)
                }
            }
            if (!tiny) hideKeyboard(onHide)
        }
    }
}

@Composable
private fun KeyButton(
    label: String,
    locked: Boolean? = null,
    description: String? = null,
    onClick: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val selected = locked == true
    Button(
        onClick = onClick,
        modifier = Modifier.defaultMinSize(minWidth = 48.dp, minHeight = 48.dp)
            .semantics { if (locked != null) this.selected = locked },
        shape = ControlShape,
        contentPadding = PaddingValues(horizontal = 7.dp, vertical = 6.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = feedbackColor(if (selected) colors.primary else colors.surfaceVariant),
            contentColor = if (selected) colors.onPrimary else colors.onSurface,
        ),
    ) {
        if (description == null) {
            Text(label, maxLines = 1)
        } else {
            // 方向键与其他按键使用相同的底色。读屏时读出键名，不朗读符号。
            Text(
                label, Modifier.clearAndSetSemantics { contentDescription = description },
                style = MaterialTheme.typography.titleLarge, maxLines = 1,
            )
        }
    }
}

/** 箭头光标的外形（相对箭头尖的坐标，单位 dp）。 */
private fun arrowPath(): Path = Path().apply {
    moveTo(0f, 0f)
    lineTo(0f, 17f)
    lineTo(4.2f, 13f)
    lineTo(7.4f, 20f)
    lineTo(10f, 19f)
    lineTo(6.9f, 12.2f)
    lineTo(12f, 12.2f)
    close()
}

/**
 * 展开的大鼠标：顶上一个箭头（尖 = 远程光标位置）和右上角的关闭按钮，下面是鼠标：
 * 上半左右两个键，下半是身体（拖把）。只负责画，触摸由触摸层按坐标分流（见 [TouchRouter]）。
 */
@Composable
private fun VirtualMouse(m: VMouse, down: Set<Int>) {
    val d = LocalDensity.current
    val primary = MaterialTheme.colorScheme.primary
    val leftDesc = stringResource(R.string.mouse_left_desc)
    val rightDesc = stringResource(R.string.mouse_right_desc)
    val bodyDesc = stringResource(R.string.mouse_handle_desc)
    val closeDesc = stringResource(R.string.mouse_close_desc)
    Canvas(Modifier.fillMaxSize()) {
        val u = d.density
        val shell = Color.Black.copy(alpha = 0.5f)
        val line = Color.White.copy(alpha = 0.85f)
        // 鼠标外形：上圆下圆的长圆角矩形，上半分成左右两键
        val top = m.left.top
        val l = m.left.left
        val w = m.left.width * 2
        val h = (m.body.top + m.body.height) - top
        val r = CornerRadius(w / 2, w / 2)
        val shellPath = Path().apply { addRoundRect(RoundRect(l, top, l + w, top + h, r)) }
        drawPath(shellPath, shell)
        if (0 in down) {
            val p = Path().apply {
                addRoundRect(RoundRect(m.left.left, m.left.top, m.left.left + m.left.width, m.left.top + m.left.height, topLeftCornerRadius = r))
            }
            drawPath(p, primary.copy(alpha = 0.85f))
        }
        if (1 in down) {
            val p = Path().apply {
                addRoundRect(RoundRect(m.right.left, m.right.top, m.right.left + m.right.width, m.right.top + m.right.height, topRightCornerRadius = r))
            }
            drawPath(p, primary.copy(alpha = 0.85f))
        }
        drawPath(shellPath, line, style = Stroke(width = 1.6f * u))
        drawLine(line, Offset(l + w / 2, top), Offset(l + w / 2, m.left.top + m.left.height), 1.4f * u)
        drawLine(line, Offset(l, m.body.top), Offset(l + w, m.body.top), 1.4f * u)
        // 身体上的“抓握”提示：三道短横线
        for (i in -1..1) {
            val y = m.body.top + m.body.height / 2 + i * 6 * u
            drawLine(line.copy(alpha = 0.5f), Offset(l + w / 2 - 12 * u, y), Offset(l + w / 2 + 12 * u, y), 1.6f * u)
        }
        // 关闭按钮：圆底加叉
        val cx = m.close.left + m.close.width / 2
        val cy = m.close.top + m.close.height / 2
        drawCircle(Color.Black.copy(alpha = 0.6f), radius = 14 * u, center = Offset(cx, cy))
        drawLine(Color.White, Offset(cx - 4 * u, cy - 4 * u), Offset(cx + 4 * u, cy + 4 * u), 1.8f * u)
        drawLine(Color.White, Offset(cx - 4 * u, cy + 4 * u), Offset(cx + 4 * u, cy - 4 * u), 1.8f * u)
        // 箭头光标，尖对准 (tipX, tipY)
        translate(m.tipX, m.tipY) {
            // 按住任意一个键时箭头缩到 0.8 倍（围着尖缩），像点击时光标变小
            val k = if (down.isNotEmpty()) ARROW_PRESSED_SCALE else 1f
            scale(u * 1.2f * k, u * 1.2f * k, pivot = Offset.Zero) {
                val p = arrowPath()
                drawPath(p, Color.White)
                drawPath(p, Color.Black, style = Stroke(width = 1.2f))
            }
        }
    }
    // 给无障碍用的透明块，不接收触摸
    Box(Modifier.fillMaxSize()) {
        fun Modifier.at(b: PxBox) = this
            .offset { IntOffset(b.left.roundToInt(), b.top.roundToInt()) }
            .size(with(d) { b.width.toDp() }, with(d) { b.height.toDp() })
        Box(Modifier.at(m.left).semantics { contentDescription = leftDesc })
        Box(Modifier.at(m.right).semantics { contentDescription = rightDesc })
        Box(Modifier.at(m.body).semantics { contentDescription = bodyDesc })
        Box(Modifier.at(m.close).semantics { contentDescription = closeDesc })
    }
}

/** 点击水波：左键一圈实心加描边，右键双圈。不接收触摸。 */
@Composable
private fun RippleLayer(ripples: List<Ripple>, onIdle: () -> Unit) {
    val context = LocalContext.current
    val reduced = remember(context, ripples) { context.reducedMotion() }
    var now by remember { mutableLongStateOf(SystemClock.uptimeMillis()) }
    LaunchedEffect(ripples, reduced) {
        if (reduced) {
            // Keep a stationary click mark, with one wakeup per expiry instead of one per frame.
            val expires = ripples.minOfOrNull { it.startMs } ?: return@LaunchedEffect
            delay((expires + RIPPLE_DURATION_MS - SystemClock.uptimeMillis()).coerceAtLeast(1))
            onIdle()
            return@LaunchedEffect
        }
        while (true) {
            withFrameMillis { now = SystemClock.uptimeMillis() }
            if (ripples.all { isExpired(it, now) }) {
                onIdle()
                break
            }
        }
    }
    val d = LocalDensity.current.density
    Canvas(Modifier.fillMaxSize()) {
        for (r in ripples) {
            if (isExpired(r, now)) continue
            val p = if (reduced) .22f else rippleProgress(r, now)
            val radius = rippleRadiusDp(p) * d
            val a = rippleAlpha(p)
            val c = Offset(r.x, r.y)
            if (r.button == 1) {
                val color = Color(0xFFFFB74D)
                drawCircle(color.copy(alpha = (a * 2f).coerceAtMost(1f)), radius, c, style = Stroke(2f * d))
                drawCircle(color.copy(alpha = (a * 2f).coerceAtMost(1f)), radius * 0.6f, c, style = Stroke(2f * d))
            } else {
                val color = Color(0xFF4DA3FF)
                drawCircle(color.copy(alpha = a), radius, c)
                drawCircle(color.copy(alpha = (a * 1.5f).coerceAtMost(1f)), radius, c, style = Stroke(1.5f * d))
            }
        }
    }
}

/** 收起后的小鼠标。 */
@Composable
private fun MiniMouse(box: PxBox) {
    val d = LocalDensity.current
    val desc = stringResource(R.string.mouse_mini_desc)
    Box(
        Modifier
            .offset { IntOffset(box.left.roundToInt(), box.top.roundToInt()) }
            .size(with(d) { box.width.toDp() }, with(d) { box.height.toDp() })
            .background(Color.Black.copy(alpha = 0.55f), CircleShape)
            .semantics { contentDescription = desc },
        contentAlignment = Alignment.Center,
    ) {
        Icon(painterResource(R.drawable.ic_mouse), contentDescription = null, tint = Color.White, modifier = Modifier.size(26.dp))
    }
}
