package ai.peerdesk.app

import org.json.JSONObject

/** 保留桌面坐标（副屏可在负半轴）和真实像素尺寸。相同几何信息也可能是不同输出。 */
data class Monitor(val x: Int, val y: Int, val width: Long, val height: Long)

// optLong 会把字符串或浮点数转成整数。代次和列表下标必须精确匹配核心，不能截断。
private fun JSONObject.integer(key: String): Long? = when (val value = opt(key)) {
    is Long -> value
    is Int -> value.toLong()
    else -> null
}

internal fun JSONObject.generation(): Long? = integer("generation")?.takeIf { it > 0 }

private fun JSONObject.position(key: String): Int? =
    integer(key)?.takeIf { it in Int.MIN_VALUE..Int.MAX_VALUE }?.toInt()

private fun JSONObject.extent(key: String): Long? = integer(key)?.takeIf { it in 1..0xffff_ffffL }

internal fun JSONObject.monitors(): CoreEvent.Monitors? {
    val id = generation() ?: return null
    val screens = optJSONArray("screens") ?: return null
    if (screens.length() !in 2..16) return null
    val active = position("active")?.takeIf { it in 0 until screens.length() } ?: return null
    // 一条损坏就丢弃整张表，不能跳过后让后续屏幕序号错位。
    val items = List(screens.length()) { index ->
        val item = screens.optJSONObject(index) ?: return null
        Monitor(
            item.position("x") ?: return null, item.position("y") ?: return null,
            item.extent("width") ?: return null, item.extent("height") ?: return null,
        )
    }
    return CoreEvent.Monitors(id, active, items)
}

internal fun JSONObject.presented(): CoreEvent.Presented? {
    val id = generation() ?: return null
    val width = position("width")?.takeIf { it > 0 } ?: return null
    val height = position("height")?.takeIf { it > 0 } ?: return null
    return CoreEvent.Presented(id, width, height)
}

internal fun UiState.acceptMonitors(event: CoreEvent.Monitors): UiState {
    // 每轮 Connected 与 Peer 之间只接收一次，以免弹层内已有的序号变了含义。
    if (displaySupport != null || monitors != null || event.generation != connectionGeneration) return this
    if (switchingFrom != null && event.generation <= switchingFrom) return this
    return copy(monitors = event)
}

internal fun UiState.requestMonitor(generation: Long, index: Int, send: (Long, Int) -> Boolean): Boolean {
    val list = monitors ?: return false
    if (!verified || list.generation != generation || index == list.active || index !in list.screens.indices) return false
    return send(generation, index)
}

internal fun UiState.startSwitch(generation: Long) = copy(
    switchingFrom = generation, connectionGeneration = null, monitors = null, displaySupport = null,
    quality = null, firstPicture = null, hostViewOnly = null, view = ViewState(),
).resetInput(0)

private val UiState.switchAuthorized: Boolean
    get() = displaySupport != null && monitors != null && hostViewOnly != null

private fun UiState.showPicture(now: Long): UiState {
    val state = if (switchingFrom == null) this else copy(switchingFrom = null).resetInput(now)
    return state.copy(view = clampState(state.view, containerW, containerH, state.aspect, insets))
}

/** 只用首帧更新比例，保持真实的每秒统计独立。 */
internal fun UiState.acceptPresented(event: CoreEvent.Presented, now: Long): UiState {
    if (switchingFrom == null || !switchAuthorized || event.generation != connectionGeneration) return this
    return copy(firstPicture = event).showPicture(now)
}

internal fun UiState.acceptQuality(event: CoreEvent.Quality, now: Long): UiState {
    // 统计与 Peer 在同一有序队列。先前排队的旧画面、尚未解出画面的统计都不能解除遮罩。
    if (switchingFrom != null && (!switchAuthorized || event.width <= 0 || event.height <= 0)) return this
    val next = copy(quality = event, reconnecting = null)
    if (quality?.width == event.width && quality.height == event.height) return next
    return next.showPicture(now)
}
