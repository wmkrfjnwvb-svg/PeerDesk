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

// 与核心的 u16 画面尺寸一致，拒绝 optInt 会截断或自动转换的值。
internal fun JSONObject.pictureSize(key: String): Int? = position(key)?.takeIf { it in 1..65535 }

internal fun JSONObject.presented(): CoreEvent.Presented? {
    val id = generation() ?: return null
    val width = pictureSize("width") ?: return null
    val height = pictureSize("height") ?: return null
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
    if (!desktopReady || list.generation != generation || index == list.active || index !in list.screens.indices) return false
    return send(generation, index)
}

internal fun UiState.startSwitch(generation: Long) = routeReady(Route.Unknown).copy(
    switchingFrom = generation, view = ViewState(),
)

/** 控制器在 Peer 之前发权限和屏幕列表。切换必须另有新一轮的列表和明确的权限。 */
private val UiState.canReceivePicture: Boolean
    get() = !stopping && displaySupport != null &&
        (switchingFrom == null || (monitors != null && hostViewOnly != null))

private fun UiState.reclampPicture() =
    copy(view = clampState(view, containerW, containerH, aspect, insets))

private fun UiState.showPicture(now: Long) = copy(switchingFrom = null).resetInput(now).reclampPicture()

/** 首次提交决定比例，不能据此编造每秒统计。重复事件不重置正在操作的键鼠。 */
internal fun UiState.acceptPresented(event: CoreEvent.Presented, now: Long): UiState {
    if (desktopReady || !canReceivePicture || event.generation != connectionGeneration) return this
    return copy(firstPicture = event).showPicture(now)
}

internal fun UiState.acceptQuality(event: CoreEvent.Quality, now: Long): UiState {
    // 兼容无首帧事件的核心。控制器逐连接清零 shown_size，提交过图片后才在有序队列里发正尺寸。
    if (!canReceivePicture || event.width <= 0 || event.height <= 0) return this
    val next = copy(quality = event)
    if (!desktopReady) return next.showPicture(now)
    if (quality?.width == event.width && quality.height == event.height) return next
    return next.reclampPicture()
}
