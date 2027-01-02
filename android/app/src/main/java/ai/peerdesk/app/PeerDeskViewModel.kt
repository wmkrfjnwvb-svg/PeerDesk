package ai.peerdesk.app

import android.app.Application
import android.content.Context
import android.net.Uri
import android.os.SystemClock
import android.view.Surface
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

enum class Phase { Connect, Session }

/** 回到连接页时要显示的原因。文字由界面按 [Reason] 和语言取，核心的原文放进可以复制的详情。 */
sealed interface EndNotice {
    /** 还没连上就结束了。 */
    data class ConnectFailed(val reason: Reason, val details: String) : EndNotice
    /** 连上之后结束了。 */
    data class Ended(val reason: Reason, val details: String) : EndNotice
    data object Background : EndNotice
    data object NoSurface : EndNotice
}

/** 写进日志的一行：现在是哪个面板、因为什么、有哪些按钮。不含设备码和原文。 */
internal fun shownLine(ui: UiState): String {
    val end = when (val n = ui.notice) {
        null -> "none"
        is EndNotice.ConnectFailed -> "connect_failed:${n.reason.code}"
        is EndNotice.Ended -> "ended:${n.reason.code}"
        EndNotice.Background -> "background"
        EndNotice.NoSurface -> "no_surface"
    }
    val reason = when (val n = ui.notice) {
        is EndNotice.ConnectFailed -> n.reason
        is EndNotice.Ended -> n.reason
        else -> null
    }
    val panel = when {
        ui.phase == Phase.Connect -> "connect"
        ui.reconnecting != null -> "reconnecting"
        ui.peer == null -> "connecting"
        else -> "session"
    }
    val buttons = reason?.actions?.joinToString(",") { it.name.lowercase() }.orEmpty().ifEmpty { "none" }
    return "panel=$panel attempt=${ui.reconnecting?.attempt ?: 0} notice=$end buttons=$buttons route=${ui.route}"
}

class CompletedTransfer(val name: String, val code: String, val upload: Boolean, val document: Uri? = null) {
    val id = java.util.UUID.randomUUID()
}

data class UiState(
    val phase: Phase = Phase.Connect,
    val profile: String = profileKey(null),
    val appearance: Appearance = Appearance.System,
    val reduceMotion: Boolean = false,
    /** 会话结束后上传诊断日志。 */
    val logUpload: Boolean = true,
    val compatDecoder: Boolean = false,
    val tool: ToolSession? = null,
    val nextTool: DeviceAction? = null,
    val saveFailed: Boolean = false,
    val readFailed: Boolean = false,
    val peerAccess: PeerAccess? = null,
    val passwordPin: String = "",
    val saveToCloud: Boolean = false,
    /** 自己的服务器；空着用官方服务器（核心里的 OFFICIAL_SERVER）。 */
    val server: String = "",
    val code: String = "",
    val password: String = "",
    val rememberPassword: Boolean = false,
    val recent: List<RecentDevice> = emptyList(),
    val transfers: List<CompletedTransfer> = emptyList(),
    val notice: EndNotice? = null,
    /** 连接页的“高级：使用自己的服务器”是否展开。 */
    val advancedOpen: Boolean = false,

    // 会话
    val hostViewOnly: Boolean? = null,
    val localViewOnly: Boolean = false,
    val authenticated: Boolean = false,
    val input: InputGrant? = null,
    val route: Route = Route.Unknown,
    val switchingRoute: Route? = null,
    val switchFailure: Reason? = null,
    val peer: CoreEvent.Peer? = null,
    val quality: CoreEvent.Quality? = null,
    val reconnecting: CoreEvent.Reconnecting? = null,
    val coreNotice: CoreEvent.Notice? = null,
    /** 屏幕上的鼠标是展开的大鼠标，还是收成了小鼠标（默认小鼠标）。 */
    val mouseExpanded: Boolean = false,
    val buttonsDown: Set<Int> = emptySet(),
    val mouseFx: Float = MOUSE_DEFAULT_FX,
    val mouseFy: Float = MOUSE_DEFAULT_FY,
    val miniFx: Float = MINI_DEFAULT_FX,
    val miniFy: Float = MINI_DEFAULT_FY,
    /** 大小鼠标的像素尺寸，界面按 dp 换算后设置；没设置前不画。 */
    val mouseSizes: MouseSizes? = null,
    /** 点击水波（界面画，过期的会被清掉）。 */
    val ripples: List<Ripple> = emptyList(),
    /** 输入位置 = 最后一次左键点击在画面矩形里的比例位置（跟着缩放平移走）。 */
    val inputPoint: Pair<Float, Float>? = null,
    /** 软键盘弹出时可见区域的下沿（键盘顶，或快捷键栏顶）；键盘没弹出为 null。 */
    val imeVisibleBottom: Float? = null,
    /** 画面被软键盘向上顶起的距离（像素，>= 0）。 */
    val imeShift: Float = 0f,
    val toolbarVisible: Boolean = true,
    /** 工具条下沿在容器坐标里的位置（像素），界面测量后报告。 */
    val toolbarBottom: Float = 0f,
    /** 刘海（display cutout）四边的宽度（像素）。 */
    val cutout: Edges = Edges.ZERO,
    val locked: Set<ModKey> = emptySet(),

    // 画面布局
    val containerW: Float = 0f,
    val containerH: Float = 0f,
    val view: ViewState = ViewState(),
) {
    private val grant get() = peerAccess?.takeIf { code == it.code }
    internal val connectionSecret get() = grant?.ticket ?: password
    internal val connectionPin get() = grant?.fingerprint ?: passwordPin

    // QUIC 握手仅表示链路已通。收到 Peer 后才能开始操作桌面。
    val connected: Boolean get() = peer != null
    internal fun routeReady(path: Route) = copy(route = path, switchingRoute = null, switchFailure = null, authenticated = false, hostViewOnly = null).resetInput(0)
    internal fun retrying(event: CoreEvent.Reconnecting) =
        copy(reconnecting = event, switchingRoute = null, switchFailure = null, authenticated = false, hostViewOnly = null).resetInput(0)

    internal fun acceptPeer(verified: CoreEvent.Peer, now: Long = 0L) = copy(
        authenticated = true,
        peer = verified, reconnecting = null, recent = RecentDevices.record(recent, this, verified),
    ).resetInput(now)

    internal fun failure(reason: Reason, text: String): EndNotice =
        if (connected) EndNotice.Ended(reason, text) else EndNotice.ConnectFailed(reason, text)

    /** 画面平移时要避开的边距：工具条（显示时）和刘海。键盘由 imeShift 处理，不在这里。 */
    val insets: Edges get() = safeInsets(toolbarVisible, toolbarBottom, cutout)
    val peerOs: PeerOs get() = peer?.os ?: PeerOs.Unknown
    val aspect: Float get() = aspectOf(quality?.width ?: 0, quality?.height ?: 0)
    /** 没有被键盘顶起时画面的矩形（缩放、平移的计算都以它为准）。 */
    val rect: ViewRect get() = rectOf(view, containerW, containerH, aspect)
    /** 实际显示的矩形：向上顶起 [imeShift]。SurfaceView 的位置和 setView 都用它。 */
    val shownRect: ViewRect get() = rect.copy(top = rect.top - imeShift)

    /** Preserve the remote point under the center while rotating or resizing a split. */
    internal fun inContainer(width: Float, height: Float): UiState {
        if (width <= 0f || height <= 0f || width == containerW && height == containerH) return this
        val previous = rect
        val resized = rectOf(view, width, height, aspect)
        val adjusted = if (previous.width > 0f && previous.height > 0f) view.copy(
            panX = view.panX * (resized.width / previous.width),
            panY = view.panY * (resized.height / previous.height),
        ) else view
        return copy(containerW = width, containerH = height,
            view = clampState(adjusted, width, height, aspect, insets))
    }


    fun hitsDesktop(x: Float, y: Float): Boolean {
        val box = shownRect
        val safe = insets
        return x >= box.left && x < box.left + box.width && y >= box.top && y < box.top + box.height &&
            x >= safe.left && x < containerW - safe.right && y >= safe.top && y < containerH - safe.bottom &&
            y < (imeVisibleBottom ?: containerH)
    }
    val vmouse: VMouse?
        get() = mouseSizes?.let { vmouseLayout(containerW, containerH, mouseFx, mouseFy, it) }
    val miniBox: PxBox?
        get() = mouseSizes?.let { miniLayout(containerW, containerH, miniFx, miniFy, it) }
}

/**
 * 界面状态和会话生命周期。
 *
 * 流程：连接页点 Connect → phase=Session，会话页的 SurfaceView 创建好后调 [startSession]；
 * 后台线程循环取事件；收到 `ended`（或用户断开、切后台）后 `free` 句柄并回到连接页。
 */
class PeerDeskViewModel(app: Application) : AndroidViewModel(app) {
    private val prefs = app.getSharedPreferences("peerdesk", Context.MODE_PRIVATE)
    private var credentials = DeviceCredentials(prefs)
    internal fun credential(server: String): String {
        val endpoint = server.trim()
        val owner = AccountService.get(getApplication()).currentProfile() ?: return ""
        if (profileKey(owner.id) != _ui.value.profile) return ""
        if (!officialServer(endpoint)) return owner.custom?.credential(endpoint, SystemClock.elapsedRealtime()).orEmpty()
        return owner.signalCredential()
    }

    private var verifiedFingerprint = ""
    private fun vault(state: UiState): PasswordVault? {
        val account = AccountService.get(getApplication())
        val owner = account.currentProfile() ?: return null
        if (profileKey(owner.id) != state.profile) return null
        if (!officialServer(state.server)) return owner.custom?.vault(state.server.trim(), SystemClock.elapsedRealtime())
        return if (owner.custom == null) account.vault(owner) else null
    }

    private fun UiState.sameTarget(other: UiState) =
        profile == other.profile && server.trim() == other.server.trim() && code == other.code

    suspend fun loadCloudPassword() {
        val target = _ui.value
        if (target.code.length != 9 || target.password.isNotEmpty() || target.tool != null || target.phase != Phase.Connect) return
        val vault = vault(target) ?: return
        delay(250)
        try {
            val saved = withContext(Dispatchers.IO) { vault.read(target.code) } ?: return
            _ui.update { state ->
                if (state.sameTarget(target) && state.password.isEmpty() && state.phase == Phase.Connect && state.tool == null)
                    state.copy(password = saved.password, passwordPin = saved.fingerprint, rememberPassword = true, readFailed = false, saveFailed = false)
                else state
            }
        } catch (e: kotlinx.coroutines.CancellationException) {
            throw e
        } catch (_: Exception) {
            _ui.update { if (it.sameTarget(target) && it.password.isEmpty() && it.peerAccess == null) it.copy(readFailed = true) else it }
        }
    }

    private fun updatePassword(state: UiState, fingerprint: String?) {
        val vault = vault(state)
        viewModelScope.launch {
            val success = runCatching {
                val saved = fingerprint?.let { CloudPassword(state.password, it) }
                withContext(Dispatchers.IO) { checkNotNull(vault).write(state.code, saved) }
            }.isSuccess
            _ui.update {
                if (it.sameTarget(state)) it.copy(saveFailed = !success, saveToCloud = false)
                else it
            }
        }
    }

    private var browserReturn: BrowserReturn? = null
    private val _ui = MutableStateFlow(
        UiState(profile = "",
            appearance = Appearance.entries.find { it.name == prefs.getString(KEY_THEME, null) } ?: Appearance.System,
            reduceMotion = prefs.getBoolean(KEY_REDUCE_MOTION, false),
            logUpload = LogUpload.enabled(app.filesDir),
            compatDecoder = CompatDecoder.enabled(app.filesDir),
            mouseExpanded = prefs.getBoolean(KEY_MOUSE_EXPANDED, false),
            mouseFx = prefs.getFloat(KEY_MOUSE_FX, MOUSE_DEFAULT_FX),
            mouseFy = prefs.getFloat(KEY_MOUSE_FY, MOUSE_DEFAULT_FY),
            miniFx = prefs.getFloat(KEY_MINI_FX, MINI_DEFAULT_FX),
            miniFy = prefs.getFloat(KEY_MINI_FY, MINI_DEFAULT_FY),
        ),
    )
    val ui: StateFlow<UiState> = _ui.asStateFlow()

    init {
        // 单元测试里没有原生库，写不了日志不影响界面
        viewModelScope.launch(Dispatchers.Default) {
            ui.map(::shownLine).distinctUntilChanged().collect { runCatching { Native.shown(it) } }
        }
    }

    /** 手势识别说“长按到点了”：界面收到后震一下。 */
    private val _haptics = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
    val haptics: SharedFlow<Unit> = _haptics.asSharedFlow()

    /** 屏幕密度（界面设置），换算 dp 的边距用。 */
    @Volatile var density: Float = 1f

    /** 最近 120 秒的原始触摸记录，导出给开发者看真机上的问题。 */
    val trace = GestureTrace()

    private var nextRippleId = 0L

    @Volatile private var session: NativeSession? = null

    @Volatile private var userDisconnect = false
    @Volatile private var backgroundEnd = false
    @Volatile private var surfaceLost = false
    @Volatile private var stopRequestedAt = 0L
    /** 用户点连接的时间（uptimeMillis），诊断日志的时间线从它算起。 */
    private var tappedAt = 0L
    private var watch: PhoneWatch? = null

    // —— 连接页 ——

    internal fun bindProfile(profile: String, endpoint: String? = null) {
        val current = _ui.value
        if (current.phase != Phase.Connect || current.tool != null || (current.profile == profile && (endpoint == null || current.server == endpoint))) return
        browserReturn = null
        val store = if (profile == profileKey(null)) prefs else getApplication<Application>()
            .getSharedPreferences("peerdesk-profile-$profile", Context.MODE_PRIVATE)
        credentials = DeviceCredentials(store)
        // 兼容旧版的已验证目标。手填服务器可能尚未连通过，不能给它配上旧设备码和凭据。
        val signedOut = endpoint != null && profile == profileKey(null)
        val verifiedServer = store.getString(KEY_SERVER, "").orEmpty()
        val configured = endpoint ?: store.getString(KEY_CONFIGURED_SERVER, verifiedServer).orEmpty()
        _ui.value = current.copy(
            profile = profile, transfers = emptyList(), peerAccess = null, readFailed = false, password = "", rememberPassword = false,
            passwordPin = "", saveToCloud = false,
            saveFailed = false, notice = null, advancedOpen = false,
            server = configured,
            code = if (!signedOut && configured == verifiedServer) store.getString(KEY_CODE, "").orEmpty() else "",
            recent = if (signedOut) emptyList() else RecentDevices.decode(store.getString(KEY_RECENT, null).orEmpty()),
        )
    }

    fun setReduceMotion(enabled: Boolean) {
        prefs.edit().putBoolean(KEY_REDUCE_MOTION, enabled).apply()
        _ui.update { it.copy(reduceMotion = enabled) }
    }

    fun setLogUpload(enabled: Boolean) {
        val now = LogUpload.set(getApplication<Application>().filesDir, enabled)
        _ui.update { it.copy(logUpload = now) }
    }

    /** 下一次连接起生效。 */
    fun setCompatDecoder(enabled: Boolean) {
        val now = CompatDecoder.set(getApplication<Application>().filesDir, enabled)
        _ui.update { it.copy(compatDecoder = now) }
    }

    fun theme(mode: Appearance) {
        prefs.edit().putString(KEY_THEME, mode.name).apply()
        _ui.update { it.copy(appearance = mode) }
    }

    fun setServer(v: String) {
        // 两个输入框和“恢复官方”都在这里保存。显式保存空串，避免重启后回到旧的自建服务器。
        val server = cleanServerInput(v)
        credentials.prefs.edit().putString(KEY_CONFIGURED_SERVER, server.trim()).apply()
        _ui.update { it.editTarget(server = server).copy(saveFailed = false) }
    }
    fun toggleAdvanced() = _ui.update { it.copy(advancedOpen = !it.advancedOpen) }
    fun openAdvanced() = _ui.update { it.copy(advancedOpen = true) }
    fun setCode(v: String) = _ui.update { it.editTarget(code = v).copy(saveFailed = false) }
    fun rememberPassword(enabled: Boolean) {
        val current = _ui.value
        if (enabled && vault(current) == null) {
            _ui.update { it.copy(saveFailed = true) }
            return
        }
        if (!enabled) {
            if (vault(current) != null) updatePassword(current, null)
        }
        _ui.update {
            val clear = !enabled && it.passwordPin.isNotEmpty()
            it.copy(rememberPassword = enabled, saveToCloud = enabled, saveFailed = false,
                passwordPin = if (clear) "" else it.passwordPin, password = if (clear) "" else it.password)
        }
    }

    fun chooseBookDevice(code: String) = _ui.update {
        it.editTarget(code = code).copy(notice = null, saveFailed = false)
    }

    fun chooseRecent(device: RecentDevice) {
        if (_ui.value.server.trim() != device.server.trim() && AccountService.get(getApplication()).currentProfile() != null) return
        _ui.update { it.editTarget(device.code, device.server)
            .copy(notice = null, advancedOpen = false, saveFailed = false) }
    }

    fun savedCount(): Int = credentials.count()

    fun clearSavedPasswords() {
        credentials.clear()
        _ui.update { if (it.passwordPin.isNotEmpty()) it else it.copy(password = "", rememberPassword = false,
            saveFailed = false, saveToCloud = false) }
    }

    internal fun launchPeer(grant: PeerAccess, action: DeviceAction) {
        val s = _ui.value
        val profile = AccountService.get(getApplication()).currentProfile() ?: return
        if (profile.session != grant.session || profileKey(profile.id) != s.profile || grant.code != s.code ||
            s.phase != Phase.Connect || s.tool != null || credential(s.server).isEmpty()) return
        _ui.value = s.copy(peerAccess = grant, password = "", passwordPin = "", saveToCloud = false,
            rememberPassword = false, saveFailed = false, readFailed = false)
        launchAction(action)
    }

    fun launchAction(action: DeviceAction) {
        if (action == DeviceAction.Control) {
            connect()
            return
        }
        _ui.update { s ->
            if (s.phase == Phase.Connect && s.tool == null && canStartConnection(s.code, s.connectionSecret)) {
                s.copy(tool = ToolSession(action), notice = null)
            } else s
        }
    }

    fun toolReady(tool: ToolSession, fingerprint: String = "") {
        val state = _ui.value
        if (state.tool !== tool) return
        val prior = state.recent.find { it.matches(state.server, state.code) }
        val peer = CoreEvent.Peer(prior?.os ?: PeerOs.Unknown, prior?.name.orEmpty())
        val updated = state.copy(recent = RecentDevices.record(state.recent, state, peer))
        _ui.value = updated
        rememberVerified(updated, fingerprint)
    }

    // Only the user's picked document, never a staging file or a persistent storage grant.
    fun completed(tool: ToolSession, name: String, upload: Boolean, document: Uri? = null) = _ui.update { state ->
        if (state.tool !== tool) return@update state
        val record = CompletedTransfer(name, state.code, upload, document?.takeIf { it.scheme == "content" })
        state.copy(transfers = (listOf(record) + state.transfers).take(40))
    }

    fun removeTransfer(record: CompletedTransfer) = _ui.update { state ->
        state.copy(transfers = state.transfers.filterNot { it.id == record.id })
    }

    fun closeTool(tool: ToolSession) = _ui.update { if (it.tool === tool) it.copy(tool = null, peerAccess = null) else it }

    fun removeRecent(device: RecentDevice) {
        val store = credentials.prefs
        val editor = store.edit()
        if (device.matches(store.getString(KEY_SERVER, "").orEmpty(), store.getString(KEY_CODE, "").orEmpty())) {
            editor.remove(KEY_CODE).remove(KEY_SERVER)
        }
        _ui.update {
            val kept = it.recent - device
            if (device.matches(it.server, it.code)) it.editTarget(code = "").copy(recent = kept)
            else it.copy(recent = kept)
        }
        editor.putString(KEY_RECENT, RecentDevices.encode(_ui.value.recent)).apply()
    }

    // Rust 在握手验证后才发 Peer。失败的尝试不能覆盖上一次可用的设备和凭据。
    private fun authenticated(peer: CoreEvent.Peer) {
        val established = _ui.value.connected
        inputBoundary { it.acceptPeer(peer, SystemClock.uptimeMillis()) }
        // 中继升级到直连、断线重连时也会再次收到 Peer。
        if (established) return
        rememberVerified(_ui.value, verifiedFingerprint)
    }

    private fun rememberVerified(state: UiState, fingerprint: String) {
        val editor = credentials.prefs.edit().putString(KEY_CONFIGURED_SERVER, state.server.trim())
            .putString(KEY_SERVER, state.server.trim()).putString(KEY_CODE, state.code)
            .putString(KEY_RECENT, RecentDevices.encode(state.recent))
        editor.apply()
        if (state.saveToCloud && state.rememberPassword && state.passwordPin.isEmpty()) {
            updatePassword(state, fingerprint)
        }
    }

    fun setPassword(v: String) = _ui.update {
        if (it.password == v) it else it.copy(password = v, peerAccess = null, readFailed = false)
    }

    /** 点 Connect（或失败提示里的“重试”）：进会话页（真正连接在 SurfaceView 创建后）。
     *  服务器空着就用官方服务器；以前存过自己的服务器的用户照常用自己的。 */
    fun connect() {
        val s = _ui.value
        if (s.phase != Phase.Connect || s.tool != null || !canStartConnection(s.code, s.connectionSecret)) return
        tappedAt = SystemClock.uptimeMillis()
        _ui.update {
            it.copy(
                phase = Phase.Session, notice = null, route = Route.Unknown, toolbarVisible = true, nextTool = null,
                peer = null, quality = null, reconnecting = null, coreNotice = null,
                switchingRoute = null, switchFailure = null,
                view = ViewState(),
            ).endInput()
        }
    }

    // —— 会话生命周期 ——

    /** SurfaceView 创建好后调用。已经有会话在跑就忽略。 */
    fun startSession(surface: Surface, slopPx: Float, notchPx: Float) {
        if (session != null || _ui.value.phase != Phase.Session) return
        val s = _ui.value
        userDisconnect = false
        backgroundEnd = false
        surfaceLost = false
        stopRequestedAt = 0L
        backTracker.reset()
        val dataDir = getApplication<Application>().filesDir.absolutePath
        getApplication<Application>().describePhone()
        val h = Native.start(dataDir, s.server.trim(), s.code, s.connectionSecret, credential(s.server), s.connectionPin, surface, slopPx, notchPx, tappedAt)
        if (h == 0L) {
            _ui.update { it.copy(peerAccess = null, phase = Phase.Connect, notice = EndNotice.NoSurface) }
            return
        }
        val ns = NativeSession(h)
        pushedRect = null
        pushedHint = null
        hint.reset()
        trace.clear()
        trace.addContainer(SystemClock.uptimeMillis(), s.containerW, s.containerH)
        session = ns
        watch = PhoneWatch(getApplication(), Native::phoneEvent).also { it.start() }
        pushView()
        viewModelScope.launch(Dispatchers.IO) { eventLoop(ns) }
    }

    private fun eventLoop(ns: NativeSession) {
        var end: CoreEvent.Ended? = null
        while (viewModelScope.isActive) {
            val ev = parseEvent(ns.nextEvent(200))
            if (ev is CoreEvent.Ended) {
                end = ev
                break
            }
            if (ev != null) handleEvent(ev)
            // 已经叫核心停了却迟迟没有结束事件：不无限等
            val req = stopRequestedAt
            if (req != 0L && SystemClock.uptimeMillis() - req > STOP_GRACE_MS) break
        }
        ns.free()
        session = null
        watch?.stop()
        watch = null
        val notice: EndNotice? = when {
            backgroundEnd -> EndNotice.Background
            userDisconnect -> null
            surfaceLost -> EndNotice.NoSurface
            end == null -> _ui.value.failure(Reason.Other, "")
            end.text.isBlank() && end.ok -> null
            else -> _ui.value.failure(end.reason, end.text)
        }
        _ui.update { it.returnToForm(notice, backgroundEnd) }
    }

    /** 移除会话页同样会触发 surfaceDestroyed。与应用退入后台分开处理。 */
    fun onSurfaceDestroyed() {
        if (session == null || _ui.value.phase != Phase.Session) return
        surfaceLost = true
        stopSession()
    }

    private fun handleEvent(ev: CoreEvent) {
        when (ev) {
            is CoreEvent.SwitchFailed -> synchronized(this) {
                _ui.update {
                    if (it.switchingRoute == ev.to) it.copy(switchingRoute = null, switchFailure = ev.reason)
                    else it
                }
            }
            is CoreEvent.Connected -> {
                verifiedFingerprint = ev.fingerprint
                inputBoundary { it.routeReady(ev.route) }
            }
            is CoreEvent.ViewOnly -> inputBoundary { it.hostRestriction(ev.restricted, SystemClock.uptimeMillis()) }
            is CoreEvent.Peer -> authenticated(ev)
            is CoreEvent.Quality -> {
                _ui.update { s ->
                    val sizeChanged = ev.width != s.quality?.width || ev.height != s.quality.height
                    var next = s.copy(quality = ev, reconnecting = null)
                    if (sizeChanged) {
                        // 画面宽高比变了：按新比例重新夹住平移
                        next = next.copy(view = clampState(next.view, next.containerW, next.containerH, next.aspect, next.insets))
                    }
                    next
                }
                pushView()
            }
            is CoreEvent.Reconnecting -> inputBoundary { it.retrying(ev) }
            is CoreEvent.CredentialNeeded -> renewGrant()
            is CoreEvent.Notice -> _ui.update { it.copy(coreNotice = ev) }
            is CoreEvent.Ended -> Unit
        }
    }

    /** 网络请求不能占住事件线程。没取到也要回话，核心据此说明原因，不会一直等。 */
    private fun renewGrant() {
        val ns = session ?: return
        renewGrant { ns.credential(it) }
    }

    /** 画面、文件、终端共用。[reply] 在后台线程上调，空串表示没取到。 */
    internal fun renewGrant(reply: (String) -> Unit) {
        val current = _ui.value.peerAccess
        viewModelScope.launch(Dispatchers.IO) {
            val client = AccountService.get(getApplication())
            val fresh = freshGrant(current, client.currentProfile(), client::peerAccess)
            if (fresh != null) _ui.update { if (it.peerAccess === current) it.copy(peerAccess = fresh) else it }
            reply(fresh?.ticket.orEmpty())
        }
    }

    /** 和主线程输入互斥，防止一组按键或触摸跨过权限边界。 */
    @Synchronized
    private fun inputBoundary(change: (UiState) -> UiState) {
        _ui.update(change)
        pushView()
    }

    /** Only the driver confirms a new route. The old transport carries input during dialing. */
    @Synchronized
    internal fun requestRoute(path: Route) {
        val ns = session ?: return
        val s = _ui.value
        if (!s.verified || path == Route.Unknown || s.route == Route.Unknown || path == s.route ||
            s.switchingRoute != null || stopRequestedAt != 0L) return
        val queued = ns.switchRoute(path == Route.Relay)
        _ui.update {
            if (session !== ns) it
            else if (queued) it.copy(switchingRoute = path, switchFailure = null)
            else it.copy(switchFailure = Reason.Other)
        }
    }

    @Synchronized
    fun changeViewOnly(enabled: Boolean): Boolean {
        val ns = session ?: return false
        val next = _ui.value.requestViewOnly(enabled, SystemClock.uptimeMillis(), ns::viewOnly) ?: return false
        // 事件线程可同时更新画面统计。只合并本次切换改变的输入状态，JNI 请求只执行一次。
        inputBoundary { s ->
            if (session !== ns) s else s.copy(localViewOnly = next.localViewOnly).replaceInput(next.input)
        }
        return session === ns
    }

    private inline fun withInput(grant: InputGrant, send: (NativeSession) -> Unit) = synchronized(this) {
        if (_ui.value.acceptsInput(grant)) session?.let(send)
    }

    fun browse(factor: Float, cx: Float, cy: Float, dx: Float, dy: Float) {
        _ui.update { it.browse(factor, cx, cy, dx, dy) }
        pushView()
    }

    /** Confirmed by the user. Open an independently authorized tool only after the viewer has closed. */
    @Synchronized
    internal fun switchToTool(action: DeviceAction) {
        val current = _ui.value
        if (action == DeviceAction.Control || current.phase != Phase.Session || session == null ||
            current.input == null || !canStartConnection(current.code, current.connectionSecret) || stopRequestedAt != 0L) return
        _ui.update { s -> if (s.input === current.input) s.copy(nextTool = action) else s }
        disconnect()
    }

    /** 用户点 Disconnect。 */
    fun disconnect() {
        if (session == null) {
            _ui.update { it.copy(peerAccess = null, phase = Phase.Connect) }
            return
        }
        userDisconnect = true
        stopSession()
    }

    /** 只为主动打开的官网或正式发布页保留一次原表单，不复制密码到 Intent 或保存状态。 */
    internal fun openPublicPage(start: () -> Unit): Boolean {
        browserReturn = _ui.value.browserContext()
        return try {
            start()
            true
        } catch (_: Exception) {
            browserReturn = null
            false
        }
    }

    internal fun onForeground() {
        watch?.app("resumed")
        browserReturn = null
    }

    /** Activity 进入后台（onStop）：释放按住的键和手指，断开。第一版回到前台需要重新连。 */
    fun onBackground() {
        // 文件选择器与系统授权会短暂切到后台，不能破坏进行中的工具连接。
        val returning = browserReturn
        browserReturn = null
        _ui.update { it.backgroundForm(returning) }
        watch?.app("background")
        if (session != null) backgroundEnd = true
        stopSession()
    }

    /** 被别的窗口盖住（下拉通知栏不算，弹出系统对话框、分屏切走算）。画面和连接照常。 */
    fun onPaused() {
        watch?.app("paused")
    }

    private fun stopSession() {
        val ns = session ?: return
        ns.releaseAll()
        ns.stop()
        if (stopRequestedAt == 0L) stopRequestedAt = SystemClock.uptimeMillis()
    }

    override fun onCleared() {
        session?.let {
            it.releaseAll()
            it.stop()
            it.free()
        }
        session = null
        watch?.stop()
        watch = null
    }

    // —— 触控和画面 ——

    fun onContainerSize(w: Float, h: Float) {
        if (w != _ui.value.containerW || h != _ui.value.containerH) trace.addContainer(SystemClock.uptimeMillis(), w, h)
        _ui.update { it.inContainer(w, h) }
        pushView()
    }

    /** 触摸层交来的：按下/抬起/取消逐根走 touch，同一个 ACTION_MOVE 里所有手指的移动一起走 moves。 */
    fun forwardTouch(grant: InputGrant, touches: List<TouchOp>, moves: List<TouchOp>, tMs: Long) = withInput(grant) { ns ->
        val ops = ArrayList<ViewOp>()
        touches.forEach { ops += parseViewOps(ns.touch(it.id, it.phase, it.x, it.y, tMs)) }
        if (moves.isNotEmpty()) {
            ops += parseViewOps(
                ns.moves(
                    IntArray(moves.size) { moves[it].id },
                    FloatArray(moves.size) { moves[it].x },
                    FloatArray(moves.size) { moves[it].y },
                    tMs,
                ),
            )
        }
        applyViewOps(ops)
    }

    /** 系统攒了几次移动才交来一次（诊断日志用）。 */
    fun recordBatch(spanMs: Long) {
        session?.batched(spanMs)
    }

    /** 记录一个原始 MotionEvent（导出手势记录用）。 */
    fun recordMotion(t: Long, action: Int, index: Int, ids: IntArray, xs: FloatArray, ys: FloatArray) =
        trace.addMotion(t, action, index, ids, xs, ys)

    /** 手势记录的 JSON Lines 文本（头部带密度和容器尺寸）。 */
    /** 上一次会话有没有手势记录（连接页据此显示“导出上次的手势记录”）。 */
    fun hasTrace(): Boolean = !trace.isEmpty()

    fun traceText(): String {
        val s = _ui.value
        return trace.toJsonLines(density, s.containerW, s.containerH)
    }

    fun tick(grant: InputGrant) = withInput(grant) { ns ->
        applyViewOps(parseViewOps(ns.tick(SystemClock.uptimeMillis())))
    }

    private fun applyViewOps(ops: List<ViewOp>) {
        if (ops.isEmpty()) return
        if (ops.any { it == ViewOp.Haptic }) _haptics.tryEmit(Unit)
        val taps = ops.filterIsInstance<ViewOp.Tap>()
        // 点击坐标是动作发生时的屏幕坐标，输入位置按变换之前显示的矩形换算
        val before = _ui.value.shownRect
        _ui.update { it.copy(view = applyOps(it.view, ops, it.containerW, it.containerH, it.aspect, it.imeShift, it.insets)) }
        taps.forEach { addRippleAt(it.x, it.y, it.button); if (it.button == 0) setInputPoint(before, it.x, it.y) }
        pushView()
    }

    // —— 点击水波 ——

    private fun addRippleAt(x: Float, y: Float, button: Int) {
        val now = SystemClock.uptimeMillis()
        val r = Ripple(nextRippleId++, x, y, button, now)
        _ui.update { it.copy(ripples = addRipple(it.ripples, r, now)) }
    }

    /** 界面画完最后一个水波后清理。 */
    fun pruneRipples() {
        val now = SystemClock.uptimeMillis()
        _ui.update { if (it.ripples.isEmpty()) it else it.copy(ripples = pruneRipples(it.ripples, now)) }
    }

    // —— 软键盘和输入位置 ——

    /** 记住输入位置（最后一次左键点击）。键盘在时按“新输入位置”的规则重算顶起量。 */
    private fun setInputPoint(shown: ViewRect, x: Float, y: Float) {
        val fr = toFraction(shown, x, y) ?: return
        _ui.update { s ->
            val bottom = s.imeVisibleBottom
            val shift = if (bottom == null) s.imeShift else {
                imeShiftOnNewPoint(s.imeShift, inputPointY(s.rect, fr.second), bottom, 48f * density, 16f * density)
            }
            s.copy(inputPoint = fr, imeShift = shift)
        }
    }

    /**
     * 界面报告键盘状态：visibleBottom 是可见区域的下沿（键盘顶，有快捷键栏时是它的顶），键盘没弹出传 null。
     * 弹出时顶起量按 [imeShiftOnOpen]，之后（键盘高度变化）按 [imeShiftOnNewPoint]，关闭回 0。
     */
    @Synchronized
    fun onImeChanged(grant: InputGrant, visibleBottom: Float?) {
        // 收起快捷栏就取消尚未发出的组合键。状态流可能重试更新，清理只执行一次。
        if (visibleBottom == null && _ui.value.acceptsInput(grant)) grant.shortcuts.reset()
        _ui.update { s ->
            if (!s.acceptsInput(grant)) return@update s
            if (visibleBottom == null) return@update s.copy(
                imeVisibleBottom = null, imeShift = 0f, locked = emptySet(),
            )
            val p = s.inputPoint
            val shift = if (p == null) 0f else {
                val y = inputPointY(s.rect, p.second)
                if (s.imeVisibleBottom == null) imeShiftOnOpen(y, visibleBottom, 48f * density)
                else imeShiftOnNewPoint(s.imeShift, y, visibleBottom, 48f * density, 16f * density)
            }
            s.copy(imeVisibleBottom = visibleBottom, imeShift = shift)
        }
        pushView()
    }

    /** 上次告诉核心的画面矩形和尺寸提示；没变就不再发（每个质量事件、长按震动都会走到 [pushView]）。 */
    private var pushedRect: ViewRect? = null
    private var pushedHint: Pair<Int, Int>? = null
    private var hintJob: Job? = null
    private val hint = SizeHintDebouncer(HINT_DELAY_MS) { SystemClock.uptimeMillis() }

    /**
     * 把画面矩形告诉核心（布局、缩放、平移、键盘顶起变了都要调）。
     * 矩形每次变化都发（触点换算要用）；编码尺寸提示（viewW/viewH）防抖，最后一次变化后 300 ms 才更新，
     * 之前一直用上一次的值（见 [SizeHintDebouncer]）。矩形和提示都没变什么也不做。
     */
    @Synchronized
    private fun pushView() {
        val ns = session ?: return
        val s = _ui.value
        if (s.containerW <= 0f || s.containerH <= 0f) return
        val rect = s.shownRect
        // 被控端按“画面画出来有多大”编码：放大时画面变大，字也要跟着清楚（被控端按自己的原始分辨率封顶）
        val size = hint.submit(rect.width.toInt(), rect.height.toInt())
        val rectChanged = rect != pushedRect
        if (!rectChanged && size == pushedHint) return
        pushedRect = rect
        pushedHint = size
        if (rectChanged) trace.addRect(SystemClock.uptimeMillis(), rect)
        ns.setView(rect, size.first, size.second)
        // 画面缩放、平移、布局变了，同一个箭头尖对应的远程位置也变了：大鼠标展开着就重新对一次。
        // 只在矩形变了时做：否则触屏拖拽（按着左键）中途来一个质量事件，选区会跳到箭头尖。
        if (rectChanged) pointAtTip(ns, s)
        if (hint.hasPending()) {
            hintJob?.cancel()
            hintJob = viewModelScope.launch {
                delay(HINT_DELAY_MS + 20)
                pushView()
            }
        }
    }

    private fun pointAtTip(ns: NativeSession? = session, s: UiState = _ui.value) {
        if (ns == null || s.input == null || !s.mouseExpanded) return
        s.vmouse?.let { ns.pointAt(it.tipX, it.tipY) }
    }

    fun setMouseSizes(sizes: MouseSizes) {
        if (_ui.value.mouseSizes != sizes) _ui.update { it.copy(mouseSizes = sizes) }
    }

    /** 触摸层认出的鼠标动作。 */
    fun onMouseEvent(grant: InputGrant, e: MouseEvent) = withInput(grant) { ns ->
        when (e) {
            is MouseEvent.ButtonDown -> {
                val state = _ui.value
                val tip = state.vmouse ?: return@withInput
                if (!state.hitsDesktop(tip.tipX, tip.tipY)) return@withInput
                pointAtTip() // 先把光标放到箭头尖，再按键
                mouseButton(ns, e.index, true)
                // 按下时尖上冒一个水波；左键按下的位置也是输入位置
                _ui.value.vmouse?.let { m ->
                    addRippleAt(m.tipX, m.tipY, e.index)
                    if (e.index == 0) setInputPoint(_ui.value.shownRect, m.tipX, m.tipY)
                }
            }
            is MouseEvent.ButtonUp -> mouseButton(ns, e.index, false)
            is MouseEvent.Move -> {
                _ui.update { s ->
                    val z = s.mouseSizes ?: return@update s
                    val (fx, fy) = dragMouseGroup(
                        s.mouseFx, s.mouseFy, e.dx, e.dy, s.containerW, s.containerH, z.width, z.arrowH + z.height,
                    )
                    s.copy(mouseFx = fx, mouseFy = fy)
                }
                pointAtTip()
            }
            is MouseEvent.MiniMove -> _ui.update { s ->
                val z = s.mouseSizes ?: return@update s
                val (fx, fy) = dragMouseGroup(s.miniFx, s.miniFy, e.dx, e.dy, s.containerW, s.containerH, z.miniSize, z.miniSize)
                s.copy(miniFx = fx, miniFy = fy)
            }
            MouseEvent.DragEnd -> saveMouse()
            // 收起不发任何输入；已按住的键由触摸层在抬起时松开
            MouseEvent.Collapse -> {
                _ui.update { s ->
                    val z = s.mouseSizes
                    val big = s.vmouse
                    if (z == null || big == null) return@update s.copy(mouseExpanded = false)
                    val (fx, fy) = collapsedFrom(big.bounds, s.containerW, s.containerH, z)
                    s.copy(mouseExpanded = false, miniFx = fx, miniFy = fy)
                }
                saveMouse()
            }
            MouseEvent.Expand -> {
                _ui.update { s ->
                    val z = s.mouseSizes
                    val mini = s.miniBox
                    if (z == null || mini == null) return@update s.copy(mouseExpanded = true)
                    val (fx, fy) = expandedFrom(mini, s.containerW, s.containerH, z)
                    s.copy(mouseExpanded = true, mouseFx = fx, mouseFy = fy)
                }
                saveMouse()
                pointAtTip()
            }
        }
    }

    /** 屏幕上的左键（0）、右键（1）。重复的按下/抬起不转发。 */
    private fun mouseButton(ns: NativeSession, index: Int, down: Boolean) {
        if ((index in _ui.value.buttonsDown) == down) return
        _ui.update { it.copy(buttonsDown = if (down) it.buttonsDown + index else it.buttonsDown - index) }
        ns.button(index, down)
    }

    /** 记住大小鼠标的位置。 */
    private fun saveMouse() {
        val s = _ui.value
        prefs.edit()
            .putFloat(KEY_MOUSE_FX, s.mouseFx).putFloat(KEY_MOUSE_FY, s.mouseFy)
            .putFloat(KEY_MINI_FX, s.miniFx).putFloat(KEY_MINI_FY, s.miniFy)
            .putBoolean(KEY_MOUSE_EXPANDED, s.mouseExpanded)
            .apply()
    }

    /** 显示/收起工具条：上边距变了，重新夹住平移。 */
    fun toggleToolbar() {
        resetBackHint()
        setToolbarVisible(!_ui.value.toolbarVisible)
    }

    private fun setToolbarVisible(visible: Boolean) {
        _ui.update { reclamp(it.copy(toolbarVisible = visible)) }
        pushView()
    }

    fun zoomDesktop(increase: Boolean) {
        _ui.update { it.zoomStep(increase) }
        pushView()
    }

    fun fitDesktop() {
        _ui.update { reclamp(it.copy(view = ViewState())) }
        pushView()
    }

    private fun reclamp(s: UiState): UiState =
        s.copy(view = clampState(s.view, s.containerW, s.containerH, s.aspect, s.insets))

    /** 界面报告工具条下沿和刘海：变了就重新夹住平移并告诉核心。 */
    fun onSafeInsets(toolbarBottom: Float, cutout: Edges) {
        if (toolbarBottom == _ui.value.toolbarBottom && cutout == _ui.value.cutout) return
        _ui.update { reclamp(it.copy(toolbarBottom = toolbarBottom, cutout = cutout)) }
        pushView()
    }

    // —— 返回键 ——

    private val backTracker = BackPressTracker(BACK_WINDOW_MS) { SystemClock.uptimeMillis() }

    fun resetBackHint() = backTracker.reset()

    /**
     * 会话中按返回：第一次显示工具条并让界面提示，2 秒内再按一次才断开。
     * 返回要界面做的事（提示文字界面自己取）。
     */
    fun onBackPressed(): BackAction {
        val a = backTracker.onBack()
        when (a) {
            BackAction.ShowHint -> if (!_ui.value.toolbarVisible) setToolbarVisible(true)
            BackAction.Disconnect -> disconnect()
        }
        return a
    }

    // —— 键盘 ——

    private fun send(grant: InputGrant, actions: (ShortcutBarState) -> List<KeyAction>) = withInput(grant) { ns ->
        actions(grant.shortcuts).forEach { ns.key(it.keycode, it.down) }
        _ui.update { it.copy(locked = ModKey.entries.filter(grant.shortcuts::isLocked).toSet()) }
    }

    fun toggleModifier(grant: InputGrant, m: ModKey) = send(grant) { it.toggle(m); emptyList() }

    fun pressKey(grant: InputGrant, keycode: Int) = send(grant) { it.press(keycode) }

    fun shortcut(grant: InputGrant, keycode: Int) = send(grant) {
        ShortcutBarState.shortcut(_ui.value.peerOs, keycode)
    }

    /** 软键盘提交的文字。 */
    fun typeText(grant: InputGrant, text: String) = withInput(grant) { ns ->
        if (text.isEmpty()) return@withInput
        val keys = grant.shortcuts.typed(text)
        if (keys == null) ns.text(text) else keys.forEach { ns.key(it.keycode, it.down) }
        _ui.update { it.copy(locked = ModKey.entries.filter(grant.shortcuts::isLocked).toSet()) }
    }

    /** 外接键盘：只转发本轮控制期间按下的键。 */
    @Synchronized
    fun hardwareKey(keycode: Int, down: Boolean, downTime: Long): Boolean {
        val grant = _ui.value.input ?: return false
        if (!grant.acceptsKey(downTime)) return false
        return session?.key(keycode, down) ?: false
    }

    companion object {
        private const val KEY_CONFIGURED_SERVER = "configured-server"
        private const val KEY_SERVER = "server" // 和 KEY_CODE 同属上一次通过认证的目标
        private const val KEY_MOUSE_FX = "mouse_fx"
        private const val KEY_MOUSE_FY = "mouse_fy"
        private const val KEY_MINI_FX = "mini_fx"
        private const val KEY_MINI_FY = "mini_fy"
        private const val KEY_MOUSE_EXPANDED = "mouse_expanded"
        private const val KEY_CODE = "code"
        private const val KEY_RECENT = "recent-devices"
        private const val KEY_THEME = "appearance"
        private const val KEY_REDUCE_MOTION = "reduce_motion"
        private const val STOP_GRACE_MS = 3000L
        /** 编码尺寸提示在最后一次变化后等这么久才更新。 */
        const val HINT_DELAY_MS = 300L
        /** 会话中第二次返回要在这么久之内才断开。 */
        const val BACK_WINDOW_MS = 2000L
    }
}
