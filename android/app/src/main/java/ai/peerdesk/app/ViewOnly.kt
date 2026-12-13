package ai.peerdesk.app

/**
 * 一次连续控制期。每次恢复都创建新实例，旧触摸层和旧输入法的回调不能借用新权限。
 * 物理键的 downTime 和 uptimeMillis 同源，可以识别上一次控制留下的长按重复和抬键。
 */
class InputGrant internal constructor(private val sinceMs: Long) {
    internal val shortcuts = ShortcutBarState()
    internal fun acceptsKey(downTime: Long) = downTime >= sinceMs
}

internal fun UiState.acceptsInput(grant: InputGrant): Boolean = input === grant

/** 验证过当前链路时才有显示能力快照，即使其中所有显示控制项都不可用。 */
internal val UiState.verified get() = connected && displaySupport != null && switchingFrom == null && !stopping

/** 遮罩、触摸、仅观看手势和键盘共用这个条件。 */
internal val UiState.desktopReady get() = verified && (firstPicture != null || quality != null)

internal fun UiState.resetInput(now: Long) = replaceInput(
    if (desktopReady && hostViewOnly == false && !localViewOnly) InputGrant(now) else null,
)

internal fun UiState.replaceInput(grant: InputGrant?): UiState = copy(
    input = grant,
    locked = emptySet(), buttonsDown = emptySet(), ripples = emptyList(),
    imeVisibleBottom = null, imeShift = 0f, inputPoint = null,
)

internal fun UiState.hostRestriction(restricted: Boolean?, now: Long): UiState =
    if (hostViewOnly == restricted) this else copy(hostViewOnly = restricted).resetInput(now)

/** 迁移保留本地偏好。会话结束时连偏好也清掉。 */
internal fun UiState.endInput() = copy(hostViewOnly = null, localViewOnly = false).resetInput(0)

internal fun UiState.requestViewOnly(enabled: Boolean, now: Long, send: (Boolean) -> Boolean): UiState? {
    if (!desktopReady || hostViewOnly != false || !send(enabled)) return null
    return copy(localViewOnly = enabled).resetInput(now)
}

/** 仅观看时只调整本机画面，不进入鼠标、滚轮或长按识别。 */
internal fun UiState.browse(factor: Float, cx: Float, cy: Float, dx: Float, dy: Float): UiState {
    if (!desktopReady || input != null) return this
    val zoomed = applyZoom(view, factor, cx, cy, containerW, containerH, aspect, insets)
    return copy(view = applyPan(zoomed, dx, dy, containerW, containerH, aspect, insets))
}
