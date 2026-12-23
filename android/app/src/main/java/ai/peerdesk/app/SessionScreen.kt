package ai.peerdesk.app

import android.app.Activity
import android.content.Context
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
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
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
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** 手指按着时每隔多久调一次 tick（长按拖拽靠它）。 */
private const val TICK_MS = 50L

@Composable
fun SessionScreen(ui: UiState, vm: PeerDeskViewModel) {
    val ctx = LocalContext.current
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
    LaunchedEffect(grant, imeBottom, barH, ui.containerH) {
        if (grant != null) vm.onImeChanged(grant, if (imeVisible && ui.containerH > 0f) ui.containerH - imeBottom - barH else null)
    }
    DisposableEffect(grant) {
        onDispose {
            if (grant != null) {
                keyCatcher?.clearFocus()
                (ctx as? Activity)?.window?.let { WindowCompat.getInsetsController(it, hostView).hide(WindowInsetsCompat.Type.ime()) }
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
        val window = (ctx as? Activity)?.window
        val controller = window?.let { WindowCompat.getInsetsController(it, hostView) }
        controller?.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller?.hide(WindowInsetsCompat.Type.systemBars())
        onDispose { controller?.show(WindowInsetsCompat.Type.systemBars()) }
    }

    // 刘海和工具条下沿：画面平移要避开它们（上边距 = 工具条下沿和刘海上沿里大的那个）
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
            val window = (ctx as? Activity)?.window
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

        SessionToolbar(
            ui, imeVisible, onBottom = { toolbarBottom = it },
            onKeyboard = ::toggleKeyboard, onToggle = vm::toggleToolbar,
            onViewOnly = vm::changeViewOnly, onDisconnect = vm::disconnect,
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
            if (imeVisible) {
                SessionShortcutBar(
                    ui, Modifier.align(Alignment.BottomCenter).imePadding().onSizeChanged { barH = it.height },
                    onKey = { vm.pressKey(grant, it) },
                    onModifier = { vm.toggleModifier(grant, it) },
                    onShortcut = { vm.shortcut(grant, it) },
                    onHide = ::toggleKeyboard,
                )
            }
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
) {
    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal))) {
        // 重连时保留上一帧画面，也要让用户看见状态并能马上断开。
        if (!ui.toolbarVisible && ui.reconnecting == null) {
            Row(
                Modifier.align(Alignment.TopEnd).padding(8.dp).background(ToolbarBackground, ControlShape),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (ui.verified && ui.input == null) {
                    val label = when (ui.hostViewOnly) {
                        true -> R.string.view_only_host
                        false -> R.string.view_only
                        null -> R.string.view_only_pending
                    }
                    Text(
                        stringResource(label), Modifier.weight(1f, fill = false).padding(start = 12.dp),
                        color = Color.White, style = MaterialTheme.typography.labelMedium,
                        maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
                IconButton(onClick = onToggle, modifier = Modifier.size(48.dp)) {
                    Icon(Icons.Filled.KeyboardArrowDown, stringResource(R.string.toolbar_show), tint = Color.White)
                }
            }
            return@Box
        }
        Column(
            Modifier
                .fillMaxWidth()
                .onGloballyPositioned { onBottom(it.boundsInRoot().bottom) }
                .background(ToolbarBackground)
                // 状态文字和按钮之间的空隙也要接住触摸，避免命中下层 AndroidView。
                .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent() } }
                .padding(start = 16.dp, top = 4.dp, end = 8.dp, bottom = 10.dp),
        ) {
            SessionControls(ui, imeVisible, onKeyboard, onToggle, onViewOnly, onDisconnect)
            StatusLine(ui)
        }
    }
}

// 工具条直接叠在远端桌面上。无论系统主题和远端壁纸如何，前景都使用浅色。
private val ToolbarBackground = PeerDeskDarkColors.surface.copy(alpha = .97f)

@Composable
private fun SessionControls(
    ui: UiState,
    imeVisible: Boolean,
    onKeyboard: () -> Unit,
    onToggle: () -> Unit,
    onViewOnly: (Boolean) -> Boolean,
    onDisconnect: () -> Unit,
) {
    val watch = ui.verified && ui.hostViewOnly != null
    val keyboard = ui.input != null
    val collapse = ui.reconnecting == null
    val buttons = listOf(watch, keyboard, collapse).count { it }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        // 操作区保留 48dp。窄屏把设备名移到上一行，断开操作固定在末端。
        val toolsWidth = 48.dp * buttons
        val scale = LocalDensity.current.fontScale
        val compact = maxWidth - toolsWidth < 24.dp + 96.dp * scale ||
            (keyboard && maxWidth - toolsWidth < 218.dp * scale)
        val disconnect = stringResource(R.string.toolbar_disconnect)
        val name = ui.peer?.name?.takeIf { it.isNotBlank() } ?: stringResource(R.string.app_name)
        val stacked = maxWidth - toolsWidth - (if (compact) 48.dp else 112.dp * scale) < 70.dp * scale
        @Composable fun identity(modifier: Modifier) {
            Text(name, modifier.padding(end = 8.dp), color = PeerDeskDarkColors.onSurface,
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        }
        Column {
            if (stacked) identity(Modifier.fillMaxWidth().padding(top = 4.dp))
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f), contentAlignment = if (stacked) Alignment.CenterStart else Alignment.CenterEnd) {
                    if (!stacked) identity(Modifier.fillMaxWidth().padding(end = toolsWidth))
                    Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
                        if (watch) WatchControl(ui, onViewOnly)
                        if (keyboard) IconToggleButton(checked = imeVisible, onCheckedChange = { onKeyboard() }, modifier = Modifier.size(48.dp)) {
                            ToolIcon(R.drawable.ic_keys, R.string.toolbar_keyboard, imeVisible)
                        }
                        if (collapse) IconButton(onClick = onToggle, modifier = Modifier.size(48.dp)) {
                            Icon(Icons.Filled.KeyboardArrowUp, stringResource(R.string.toolbar_hide), tint = Color.White)
                        }
                    }
                }
                if (compact) {
                    IconButton(onClick = onDisconnect, modifier = Modifier.size(48.dp)) {
                        Icon(
                            painterResource(R.drawable.ic_session_disconnect), disconnect,
                            Modifier.size(38.dp).background(PeerDeskDarkColors.errorContainer, RoundedCornerShape(10.dp)).padding(7.dp),
                            tint = PeerDeskDarkColors.onErrorContainer,
                        )
                    }
                } else {
                    TextButton(
                        onClick = onDisconnect,
                        modifier = Modifier.defaultMinSize(minHeight = 48.dp),
                        shape = RoundedCornerShape(10.dp),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        colors = ButtonDefaults.textButtonColors(
                            containerColor = PeerDeskDarkColors.errorContainer, contentColor = PeerDeskDarkColors.onErrorContainer,
                        ),
                    ) { Text(disconnect, maxLines = 1, overflow = TextOverflow.Ellipsis) }
                }
            }
        }
    }
}

@Composable
private fun ToolIcon(icon: Int, label: Int, active: Boolean) {
    Icon(
        painterResource(icon), stringResource(label),
        Modifier.size(38.dp).background(feedbackColor(if (active) PeerBlue else Color.Transparent), ControlShape)
            .padding(7.dp),
        tint = Color.White,
    )
}

/** 主机只允许观看时只读，权限尚未确认时不呈现可操作的开关。 */
@Composable
private fun WatchControl(ui: UiState, change: (Boolean) -> Boolean) {
    val restricted = ui.hostViewOnly ?: return
    if (restricted) {
        Icon(Icons.Filled.Lock, stringResource(R.string.view_only_host),
            modifier = Modifier.padding(12.dp), tint = PeerDeskDarkColors.tertiary)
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
        r != null || q == null -> PeerDeskDarkColors.tertiary
        ui.route == Route.Relay -> PeerDeskDarkColors.tertiary
        else -> PeerDeskDarkColors.connected
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        Box(Modifier.size(7.dp).background(feedbackColor(status), CircleShape))
        Text(
            line, if (r == null) Modifier else Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = if (r != null) status else PeerDeskDarkColors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp),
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
            color = PeerDeskDarkColors.primary, style = MaterialTheme.typography.labelLarge,
        )
    }
    val problem = q?.let(::diagnoseNetwork)
    if (r == null && problem != null) {
        val why = when (problem) {
            is NetworkProblem.LocalRouter -> stringResource(R.string.diag_router, problem.routerMs)
            NetworkProblem.Internet -> stringResource(R.string.diag_internet)
            NetworkProblem.Unmeasured -> stringResource(R.string.diag_unmeasured)
        }
        Text(why, color = Color(0xFFFFC857), style = MaterialTheme.typography.bodySmall)
    }
    // 服务器的通知（例如免费中继额度用完）：按原因说；认不出原因时才用服务器的原文
    ui.coreNotice?.let { n ->
        val text = if (n.reason == Reason.Other) n.text
        else stringResource(n.reason.cause) + " " + stringResource(n.reason.fix)
        Text(text, color = Color.White.copy(alpha = 0.8f), style = MaterialTheme.typography.bodySmall)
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
) {
    if (ui.input == null) return
    val cmd = metaLabelIsCmd(ui.peerOs)
    val metaLabel = stringResource(if (cmd) R.string.key_cmd else R.string.key_win)
    val colors = MaterialTheme.colorScheme
    Row(
        modifier.fillMaxWidth().background(colors.surface)
            .pointerInput(Unit) { awaitPointerEventScope { while (true) awaitPointerEvent() } }
            .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Horizontal))
            .padding(horizontal = 4.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // 快捷键可以横向滑动，收起键盘操作留在原位。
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
        IconButton(onClick = onHide, modifier = Modifier.size(48.dp)) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Icon(painterResource(R.drawable.ic_keys), null, tint = colors.primary)
                Icon(
                    Icons.Filled.KeyboardArrowDown, stringResource(R.string.session_hide_keyboard),
                    Modifier.size(16.dp), tint = colors.primary,
                )
            }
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
        shape = RoundedCornerShape(8.dp),
        contentPadding = PaddingValues(horizontal = 7.dp, vertical = 6.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = feedbackColor(if (selected) PeerBlue else colors.surfaceVariant),
            contentColor = if (selected) Color.White else colors.onSurface,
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
    var now by remember { mutableStateOf(SystemClock.uptimeMillis()) }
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
