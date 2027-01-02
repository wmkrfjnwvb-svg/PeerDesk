package ai.peerdesk.app

import androidx.activity.compose.LocalActivity
import android.view.KeyEvent
import android.view.Window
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.IconButton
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
import androidx.compose.ui.unit.sp
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.widthIn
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

/** Only the foreground remote display can claim hardware keys. Retain normal window dispatch
 * for system shortcuts and keys that the current input grant does not accept. */
internal class RemoteKeyCallback(
    private val original: Window.Callback,
    private val send: (Int, Boolean, Long) -> Boolean,
) : Window.Callback by original {
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode !in SYSTEM_KEYS &&
            (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP) &&
            send(event.keyCode, event.action == KeyEvent.ACTION_DOWN, event.downTime)
        ) return true
        return original.dispatchKeyEvent(event)
    }

    private companion object {
        val SYSTEM_KEYS = setOf(
            KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE, KeyEvent.KEYCODE_POWER, KeyEvent.KEYCODE_HOME,
            KeyEvent.KEYCODE_APP_SWITCH, KeyEvent.KEYCODE_SLEEP, KeyEvent.KEYCODE_WAKEUP,
        )
    }
}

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
    fun hideKeyboard() {
        activity?.window?.let { WindowCompat.getInsetsController(it, hostView).hide(WindowInsetsCompat.Type.ime()) }
    }
    DisposableEffect(activity, grant, vm) {
        val window = activity?.window
        val original = window?.callback
        val remote = if (grant != null && original != null) RemoteKeyCallback(original, vm::hardwareKey) else null
        if (remote != null) window?.callback = remote
        onDispose {
            if (remote != null && window?.callback === remote) window.callback = original
        }
    }
    DisposableEffect(grant) {
        onDispose {
            if (grant != null) {
                keyCatcher?.clearFocus()
                hideKeyboard()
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
    // Touch mode leaves the desktop clear. The miniature mouse appears only when
    // the user explicitly minimizes an open virtual mouse, and remains draggable.
    var minimizedMouse by remember(grant) { mutableStateOf(false) }
    val miniBox = ui.miniBox.takeIf { minimizedMouse }
    // 长按到点了：震一下（HapticFeedbackConstants.LONG_PRESS 不需要 VIBRATE 权限）
    LaunchedEffect(vm) {
        vm.haptics.collect { hostView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS) }
    }

    // 沉浸式：会话中隐藏状态栏和导航栏（从边缘滑一下临时露出），离开会话页或 Activity 销毁时恢复
    DisposableEffect(hostView) {
        val original = activity?.requestedOrientation
        val window = activity?.window
        val controller = window?.let { WindowCompat.getInsetsController(it, hostView) }
        controller?.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller?.hide(WindowInsetsCompat.Type.systemBars())
        onDispose {
            controller?.show(WindowInsetsCompat.Type.systemBars())
            if (activity != null && original != null && !activity.isChangingConfigurations &&
                activity.requestedOrientation != original) activity.requestedOrientation = original
        }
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

    // 系统输入法通常先消费返回。事件到达应用时也优先收键盘，不启动断开倒计时。
    LaunchedEffect(grant, imeVisible) { vm.resetBackHint() }
    val backHint = stringResource(R.string.back_again_to_disconnect)
    BackHandler {
        if (!ui.connected) vm.disconnect()
        else if (imeVisible) hideKeyboard()
        else if (vm.onBackPressed() == BackAction.ShowHint) Toast.makeText(ctx, backHint, Toast.LENGTH_SHORT).show()
    }

    // 有手指按着时每 50 ms 调一次 tick，手势识别靠它判断长按
    LaunchedEffect(grant, pressed) {
        while (grant != null && pressed) {
            delay(TICK_MS)
            vm.tick(grant)
        }
    }

    Box(Modifier.fillMaxSize().background(Color(0xFF111318))) {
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
                            onMouse = { event ->
                                if (event == MouseEvent.Collapse) minimizedMouse = true
                                vm.onMouseEvent(grant, event)
                            },
                        ).apply { onBatched = vm::recordBatch }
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

        fun showKeyboard() {
            val v = keyCatcher ?: return
            val window = activity?.window ?: return
            v.requestFocus()
            WindowCompat.getInsetsController(window, v).show(WindowInsetsCompat.Type.ime())
        }
        fun toggleKeyboard() {
            if (imeVisible) hideKeyboard() else showKeyboard()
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
        var restoreKeyboard by remember(grant) { mutableStateOf(false) }
        // 取消时只恢复同一授权下原本打开的键盘，不用 toggle，以免反向收起。
        LaunchedEffect(disconnect, grant) {
            if (!disconnect && restoreKeyboard) {
                restoreKeyboard = false
                if (!imeVisible && grant != null) showKeyboard()
            }
        }
        if (disconnect) SessionDisconnectDialog(
            ui.peer?.name, onCancel = { disconnect = false }, onConfirm = vm::disconnect,
        )
        SessionToolbar(
            ui, imeVisible, onBottom = { toolbarBottom = it },
            shortcutHeight = with(density) { barH.toDp() }.coerceAtLeast(56.dp),
            onKeyboard = ::toggleKeyboard, onToggle = vm::toggleToolbar,
            onZoom = vm::zoomDesktop, onRoute = vm::requestRoute,
            onMouse = grant?.let { token ->
                {
                    minimizedMouse = false
                    vm.onMouseEvent(token, if (ui.mouseExpanded) MouseEvent.Collapse else MouseEvent.Expand)
                }
            },
            onFit = {
                if (imeVisible) toggleKeyboard()
                vm.fitDesktop()
            },
            onTool = { vm.resetBackHint(); switchTo = it }, onViewOnly = vm::changeViewOnly,
            onDisconnect = {
                vm.resetBackHint()
                restoreKeyboard = imeVisible
                disconnect = true
            },
            onOpenPanel = vm::resetBackHint,
            keyboardTray = { expand ->
                if (grant != null) key(grant) {
                    SessionShortcutBar(
                        ui, Modifier.align(Alignment.BottomCenter).imePadding().onSizeChanged { barH = it.height },
                        onKey = { vm.pressKey(grant, it) }, onModifier = { vm.toggleModifier(grant, it) },
                        onShortcut = { vm.shortcut(grant, it) }, onHide = ::toggleKeyboard,
                        onTool = { vm.resetBackHint(); switchTo = it }, onExpand = expand,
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
internal fun SessionDisconnectDialog(peerName: String?, onCancel: () -> Unit, onConfirm: () -> Unit) {
    val name = remember(peerName) { disconnectPeerLabel(peerName) }
    var stopping by remember { mutableStateOf(false) }
    fun cancel() {
        if (!stopping) onCancel()
    }
    fun confirm() {
        if (stopping) return
        stopping = true
        onConfirm()
    }
    WorkspaceDialog(
        title = stringResource(R.string.toolbar_confirm),
        confirmLabel = stringResource(if (stopping) R.string.toolbar_disconnecting else R.string.toolbar_disconnect),
        onDismiss = ::cancel,
        onConfirm = ::confirm,
        confirmEnabled = !stopping,
        secondaryEnabled = !stopping,
        destructive = true,
    ) {
        Text(if (name == null) stringResource(R.string.toolbar_disconnect_unknown)
            else stringResource(R.string.toolbar_disconnect_peer, name))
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

/** Keep the reason readable and cancellation reachable even on a shallow split. */
@Composable
internal fun ReconnectStatus(ui: UiState, disconnect: () -> Unit) {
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
internal fun ToolIcon(icon: Int, label: Int, active: Boolean) {
    Icon(
        painterResource(icon), stringResource(label),
        Modifier.size(38.dp).background(feedbackColor(if (active) MaterialTheme.colorScheme.primaryContainer else Color.Transparent), ControlShape)
            .padding(8.dp),
        tint = if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
    )
}

/** 主机只允许观看时只读，权限尚未确认时不呈现可操作的开关。 */
@Composable
internal fun WatchControl(ui: UiState, change: (Boolean) -> Boolean) {
    val restricted = ui.hostViewOnly ?: return
    if (restricted) {
        Icon(Icons.Filled.Lock, stringResource(R.string.view_only_host),
            modifier = Modifier.padding(12.dp), tint = MaterialTheme.colorScheme.tertiary)
        return
    }
    val watching = ui.localViewOnly
    val context = LocalContext.current
    val label = if (watching) R.string.view_only_resume else R.string.view_only
    AssistantAction(R.drawable.ic_eye, label, caption = if (watching) R.string.cloud_resume else R.string.cloud_watch,
        active = watching, checked = watching) {
        if (!change(!watching)) Toast.makeText(context, R.string.view_only_failed, Toast.LENGTH_SHORT).show()
    }
}

/** 一行状态；网络变差时再加一行原因和建议。不弹窗。 */
@Composable
internal fun StatusLine(ui: UiState) {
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
    val reduced = LocalReduceMotion.current || remember(context, ripples) { context.reducedMotion() }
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
