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

/** 按点击时的能力重新检查。画质和模式是同一条请求，始终携带完整的一对值。 */
internal fun UiState.requestDisplay(choice: DisplayChoice, send: (Int, Int) -> Boolean): DisplayPreferences? {
    if (!verified) return null
    val support = displaySupport ?: return null
    val next = when (choice) {
        is FpsLimit -> display.copy(fps = choice)
        is PictureQuality -> display.copy(quality = choice)
        is PictureMode -> display.copy(mode = choice)
        is ResolutionLimit -> display.copy(resolution = choice)
    }
    val accepted = when (choice) {
        is FpsLimit -> support.fps && send(1, choice.fps)
        is PictureQuality, is PictureMode -> support.picture && send(2, next.mode.code + next.quality.code)
        is ResolutionLimit -> support.resolution && send(3, choice.value)
    }
    return next.takeIf { accepted }
}
