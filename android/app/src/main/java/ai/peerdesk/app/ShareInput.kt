package ai.peerdesk.app

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Intent
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject

/**
 * 服务只有 Android 能绑定。无障碍事件不写盘，也不发送给远端。
 * 系统开关、当次本机授权、已认证连接、未锁屏四者同时满足才能执行用户输入。
 */
class ShareInput : AccessibilityService() {
    companion object {
        private var current: ShareInput? = null
        private val ready = MutableStateFlow(false)
        internal val bound: StateFlow<Boolean> = ready

        internal fun available() = current != null
        internal fun release() = current?.clear()
        internal fun receive(event: JSONObject, screen: HostSize) {
            if (ShareService.inputAuthorized()) current?.input(event, screen)
        }
    }

    private val pointer = HostPointer()
    private val modifiers = mutableSetOf<Int>()

    override fun onServiceConnected() {
        super.onServiceConnected()
        current = this
        ready.value = true
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // 切换窗口时丢弃未完成的手势，避免在另一窗口补发。
        if (ShareService.status.value.acceptsInput &&
            event?.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED
        ) clear()
    }

    override fun onInterrupt() {
        clear()
        ShareService.inputRevoked()
    }

    private fun disconnected() {
        if (current !== this) return
        clear()
        current = null
        ready.value = false
        ShareService.inputRevoked()
    }

    override fun onUnbind(intent: Intent?): Boolean {
        disconnected()
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        disconnected()
        super.onDestroy()
    }

    private fun clear() {
        pointer.release()
        modifiers.clear()
    }

    private fun input(event: JSONObject, screen: HostSize) {
        val type = event.optString("type")
        when (type) {
            "release" -> return clear()
            "move" -> {
                val x = event.optInt("x", -1)
                val y = event.optInt("y", -1)
                if (x in 0..65535 && y in 0..65535) pointer.move(screen.point(x, y)) else clear()
                return
            }
        }
        val root = rootInActiveWindow ?: return clear()
        val owner = root.packageName?.toString() ?: return clear()
        if (protectedHostPackage(owner, packageName)) return clear()
        val focus = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
        if (focus != null && (focus.isPassword || Build.VERSION.SDK_INT >= 34 && focus.isAccessibilityDataSensitive)) {
            return clear()
        }
        when (type) {
            "button" -> {
                val down = event.getBoolean("down")
                when (event.getInt("button")) {
                    0 -> perform(pointer.button(down, SystemClock.elapsedRealtime()), root, screen)
                    1 -> if (down) performGlobalAction(GLOBAL_ACTION_BACK)
                }
            }
            "wheel" -> perform(pointer.scroll(event.getInt("dx"), event.getInt("dy"), screen), root, screen)
            "text" -> edit(focus, event.getString("text"))
            "key" -> key(focus, event.getInt("code"), event.getBoolean("down"))
        }
    }

    private fun perform(swipe: HostSwipe?, root: AccessibilityNodeInfo, size: HostSize) {
        if (swipe == null) return
        val bounds = Rect()
        root.getBoundsInScreen(bounds)
        // 不允许从系统状态栏或导航边缘发起手势。
        val inset = (resources.displayMetrics.density * 24).toInt()
        if (swipe.points.any { !bounds.contains(it.x, it.y) || it.y < inset || it.y >= size.height - inset }) return
        val path = Path()
        swipe.points.forEachIndexed { index, point ->
            val x = point.x.toFloat()
            val y = point.y.toFloat()
            if (index == 0) path.moveTo(x, y) else path.lineTo(x, y)
        }
        val stroke = GestureDescription.StrokeDescription(path, 0L, swipe.duration)
        dispatchGesture(GestureDescription.Builder().addStroke(stroke).build(), null, null)
    }

    private fun key(node: AccessibilityNodeInfo?, code: Int, down: Boolean) {
        if (code in 224..231) {
            if (down) modifiers.add(code) else modifiers.remove(code)
            return
        }
        if (!down || modifiers.any { it != 225 && it != 229 }) return
        when (code) {
            41 -> performGlobalAction(GLOBAL_ACTION_BACK)
            42 -> edit(node, null)
            40 -> if (Build.VERSION.SDK_INT >= 30 && node?.isEditable == true && !node.isMultiLine) {
                node.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
            } else edit(node, "\n")
            else -> hostKey(code, modifiers.isNotEmpty())?.let { edit(node, it) }
        }
    }

    private fun edit(node: AccessibilityNodeInfo?, input: String?) {
        if (node == null || !node.isEditable || !node.isFocused || !node.isEnabled ||
            node.isPassword || !node.isVisibleToUser
        ) return
        val text = if (node.isShowingHintText) "" else node.text?.toString().orEmpty()
        val start = if (text.isEmpty()) 0 else node.textSelectionStart
        val end = if (text.isEmpty()) 0 else node.textSelectionEnd
        val edit = editHostText(text, start, end, input, backspace = input == null) ?: return
        val changed = node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, edit.text)
        })
        if (changed) node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, edit.selection)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, edit.selection)
        })
    }
}
