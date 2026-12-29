package ai.peerdesk.app

import kotlin.math.roundToInt

/** 每个会话都是全新的授权。没有持久化凭据、投屏令牌或上一次允许输入的选择。 */
internal enum class HostPhase { Idle, Starting, Waiting, Connected }

internal data class HostStatus(
    val phase: HostPhase = HostPhase.Idle,
    val controls: Boolean = false,
    val code: String = "",
    val password: String = "",
    val notice: Int? = null,
    val fingerprint: String = "",
) {
    val active get() = phase != HostPhase.Idle
    val acceptsInput get() = phase == HostPhase.Connected && controls

    fun ready(device: String, secret: String): HostStatus {
        if (phase != HostPhase.Starting || device.isBlank() || secret.isBlank()) return this
        return copy(phase = HostPhase.Waiting, code = device, password = secret)
    }

    fun connected(): HostStatus =
        if (phase == HostPhase.Waiting) HostStatus(HostPhase.Connected, controls) else this

    // 避免 UI 调试输出、断言和异常中出现一次性密码。
    override fun toString() = "HostStatus(phase=$phase, controls=$controls, notice=$notice)"
}

internal enum class HostConsent { InputSettings, NotifyPermission, NotifySettings, ScreenCapture }

/** 只在本次界面实例中等待一次系统结果。中途取消、重建或旧回调不能借用另一阶段的授权。 */
internal class ShareRequest(val server: String, val control: Boolean, val step: HostConsent) {
    fun withNotification(granted: Boolean): ShareRequest? =
        if (granted && step == HostConsent.NotifyPermission) {
            ShareRequest(server, control, HostConsent.ScreenCapture)
        } else null

    fun acceptsCapture(returnedOk: Boolean, hasData: Boolean) =
        step == HostConsent.ScreenCapture && returnedOk && hasData
}

/** 只由本机确认按钮调用。系统通知权限与禁用通知渠道需要不同的处理。 */
internal fun consentStep(
    control: Boolean,
    inputReady: Boolean,
    needsNotificationGrant: Boolean,
    notificationsVisible: Boolean,
): HostConsent = when {
    control && !inputReady -> HostConsent.InputSettings
    needsNotificationGrant -> HostConsent.NotifyPermission
    !notificationsVisible -> HostConsent.NotifySettings
    else -> HostConsent.ScreenCapture
}

internal data class HostSize(val width: Int, val height: Int) {
    fun encoded(): HostSize {
        require(width >= 2 && height >= 2)
        val scale = minOf(1.0, 1280.0 / maxOf(width, height))
        fun even(value: Int) = ((value * scale / 2).roundToInt() * 2).coerceIn(2, 1280)
        return HostSize(even(width), even(height))
    }

    fun point(x: Int, y: Int) = HostPoint(
        (x.coerceIn(0, 65535) * (width - 1).toDouble() / 65535).roundToInt(),
        (y.coerceIn(0, 65535) * (height - 1).toDouble() / 65535).roundToInt(),
    )
}

internal data class HostPoint(val x: Int, val y: Int)

/** 仅在本次鼠标按下、移动、抬起均可操作时生成点击或拖动。失去授权和 ReleaseAll 只清空。 */
internal class HostPointer {
    private var point: HostPoint? = null
    private var pressedAt = 0L
    private val points = mutableListOf<HostPoint>()

    fun release() {
        points.clear()
        point = null
    }

    fun move(next: HostPoint) {
        point = next
        if (points.isEmpty() || points.last() == next) return
        if (points.size == 128) points.removeAt(1)
        points.add(next)
    }

    fun button(down: Boolean, elapsedMs: Long): HostSwipe? {
        val current = point ?: return null
        if (down) {
            points.clear()
            points.add(current)
            pressedAt = elapsedMs
            return null
        }
        if (points.isEmpty()) return null
        val stroke = HostSwipe(points.toList(), (elapsedMs - pressedAt).coerceIn(40L, 1500L))
        points.clear()
        return stroke
    }

    fun scroll(dx: Int, dy: Int, screen: HostSize): HostSwipe? {
        val from = point ?: return null
        if (points.isNotEmpty() || dx == 0 && dy == 0) return null
        fun delta(value: Int, side: Int): Int =
            (value.coerceIn(-480, 480) * side / 1200.0).roundToInt()
        val to = HostPoint(
            (from.x - delta(dx, screen.width)).coerceIn(0, screen.width - 1),
            (from.y + delta(dy, screen.height)).coerceIn(0, screen.height - 1),
        )
        return if (to == from) null else HostSwipe(listOf(from, to), 140L)
    }
}

internal data class HostSwipe(val points: List<HostPoint>, val duration: Long)

internal data class HostEdit(val text: String, val selection: Int)

/** 只用于已验证过的普通可编辑控件。删除以码点为界，不能留下孤立的代理字符。 */
internal fun editHostText(text: String, start: Int, end: Int, input: String?, backspace: Boolean): HostEdit? {
    if (text.length > 32_768 || start !in 0..text.length || end !in 0..text.length) return null
    var left = minOf(start, end)
    val right = maxOf(start, end)
    if (backspace && left == right) {
        if (left == 0) return null
        left = Character.offsetByCodePoints(text, left, -1)
    }
    val insert = if (backspace) "" else input?.takeIf { it.isNotEmpty() && it.length <= 128 } ?: return null
    return HostEdit(text.replaceRange(left, right, insert), left + insert.length)
}

private val blockedComponents = setOf(
    "settings", "systemui", "permissioncontroller", "packageinstaller", "securitycenter",
)

internal fun protectedHostPackage(name: String, local: String): Boolean {
    if (name.isBlank() || name == local || name == "android") return true
    return name.split('.').any { it in blockedComponents }
}

internal fun hostKey(code: Int, shift: Boolean): String? = when (code) {
    in 4..29 -> ((if (shift) 'A' else 'a') + (code - 4)).toString()
    in 30..39 -> (if (shift) "!@#$%^&*()" else "1234567890")[code - 30].toString()
    44 -> " "
    45 -> if (shift) "_" else "-"
    46 -> if (shift) "+" else "="
    54 -> if (shift) "<" else ","
    55 -> if (shift) ">" else "."
    56 -> if (shift) "?" else "/"
    else -> null
}
