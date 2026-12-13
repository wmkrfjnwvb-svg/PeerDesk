package ai.peerdesk.app

/** 本次观看的请求值。即使核心已接收，被控端和网络仍可限制实际画面。 */
data class DisplayPreferences(
    val fps: FpsLimit = FpsLimit.Auto,
    val quality: PictureQuality = PictureQuality.Auto,
    val mode: PictureMode = PictureMode.Everyday,
    val resolution: ResolutionLimit = ResolutionLimit.Auto,
)

sealed interface DisplayChoice

enum class FpsLimit(val fps: Int) : DisplayChoice {
    Auto(0), F30(30), F60(60), F144(144), F240(240), F360(360),
}

enum class PictureQuality(val code: Int) : DisplayChoice {
    Auto(0), Smooth(1), Hd(2), Ultra(3), Original(4),
}

enum class PictureMode(val code: Int) : DisplayChoice { Everyday(0), Design(16) }

enum class ResolutionLimit(val value: Int) : DisplayChoice {
    Auto(0), Native(1), P720(720), P1080(1080), P1440(1440), P2160(2160),
}

/** 三条消息分别协商。画质和模式始终同一条提交，也只整组覆盖本地记录。 */
private enum class Group(val kind: Int) {
    Rate(1), Picture(2), Resolution(3);

    fun supported(by: CoreEvent.Display) = when (this) {
        Rate -> by.fps
        Picture -> by.picture
        Resolution -> by.resolution
    }

    fun value(of: DisplayPreferences) = when (this) {
        Rate -> of.fps.fps
        Picture -> of.mode.code + of.quality.code
        Resolution -> of.resolution.value
    }

    fun merge(base: DisplayPreferences, from: DisplayPreferences) = when (this) {
        Rate -> base.copy(fps = from.fps)
        Picture -> base.copy(quality = from.quality, mode = from.mode)
        Resolution -> base.copy(resolution = from.resolution)
    }
}

private val DisplayChoice.group get() = when (this) {
    is FpsLimit -> Group.Rate
    is PictureQuality, is PictureMode -> Group.Picture
    is ResolutionLimit -> Group.Resolution
}

/** 按点击时的能力重新检查。 */
internal fun UiState.requestDisplay(choice: DisplayChoice, send: (Int, Int) -> Boolean): DisplayPreferences? {
    val group = choice.group
    if (!verified || !group.supported(displaySupport ?: return null)) return null
    val next = when (choice) {
        is FpsLimit -> display.copy(fps = choice)
        is PictureQuality -> display.copy(quality = choice)
        is PictureMode -> display.copy(mode = choice)
        is ResolutionLimit -> display.copy(resolution = choice)
    }
    return next.takeIf { send(group.kind, group.value(next)) }
}

internal fun UiState.chooseDisplay(
    owner: CoreEvent.Peer, choice: DisplayChoice, send: (Int, Int) -> Boolean,
): UiState? {
    if (peer !== owner) return null
    val accepted = requestDisplay(choice, send) ?: return null
    return copy(display = accepted, savedDisplay = savedDisplay?.let { choice.group.merge(it, accepted) })
}

/** 能力分批出现，只恢复新增项。迁移时核心保留已接受的选择，无需重复发送。 */
internal fun UiState.restoreDisplay(support: CoreEvent.Display, send: (Int, Int) -> Boolean): UiState {
    val before = displaySupport ?: return this
    val updated = acceptDisplay(support)
    val target = savedDisplay ?: return updated
    var accepted = display
    for (group in Group.entries) {
        if (!group.supported(support) || group.supported(before)) continue
        val value = group.value(target)
        if (group.value(display) != value && send(group.kind, value)) accepted = group.merge(accepted, target)
    }
    return updated.copy(display = accepted)
}

internal val UiState.restoreIncomplete: Boolean
    get() {
        val saved = savedDisplay ?: return false
        val support = displaySupport ?: return false
        return Group.entries.any { it.supported(support) && it.value(display) != it.value(saved) }
    }

internal val UiState.hasDisplayChanges: Boolean
    get() {
        val support = displaySupport ?: return false
        return (savedDisplay != null && savedDisplay != DisplayPreferences()) ||
            Group.entries.any { it.supported(support) && it.value(display) != 0 }
    }

/** 明确恢复全部默认值。旧端未开放的项目只清本地记忆，核心拒绝的组保留以便重试。 */
internal fun UiState.resetDisplay(owner: CoreEvent.Peer, send: (Int, Int) -> Boolean): UiState? {
    val support = displaySupport ?: return null
    if (!verified || peer !== owner) return null
    val defaults = DisplayPreferences()
    var accepted = display
    var saved = savedDisplay
    for (group in Group.entries) {
        if (group.supported(support)) {
            if (group.value(display) != 0 && !send(group.kind, 0)) continue
            accepted = group.merge(accepted, defaults)
        }
        saved = saved?.let { group.merge(it, defaults) }
    }
    return copy(display = accepted, savedDisplay = saved)
}
