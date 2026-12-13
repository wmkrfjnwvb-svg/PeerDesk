package ai.peerdesk.app

/** 只呈现已收到的事件。重新协商链路也要再等一次首帧。 */
internal sealed interface SessionProgress {
    data object Connecting : SessionProgress
    data class Retrying(val event: CoreEvent.Reconnecting) : SessionProgress
    data object Switching : SessionProgress
    data object Verifying : SessionProgress
    data object WaitingForPicture : SessionProgress
    data object WaitingForScreen : SessionProgress
    data object Stopping : SessionProgress
}

internal val UiState.progress: SessionProgress?
    get() = when {
        desktopReady -> null
        stopping -> SessionProgress.Stopping
        displaySupport != null && connected ->
            if (switchingFrom == null) SessionProgress.WaitingForPicture else SessionProgress.WaitingForScreen
        connectionGeneration != null || route != Route.Unknown -> SessionProgress.Verifying
        reconnecting != null -> SessionProgress.Retrying(reconnecting)
        switchingFrom != null -> SessionProgress.Switching
        else -> SessionProgress.Connecting
    }
