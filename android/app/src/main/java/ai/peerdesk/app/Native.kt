package ai.peerdesk.app

import android.view.Surface
import androidx.annotation.Keep

/** Rust 核心（libpeerdesk_mobile.so）的 JNI 入口。类名和函数签名必须和 crates/mobile/src/android/bridge.rs 一致。 */
@Keep
object Native {
    init {
        System.loadLibrary("peerdesk_mobile")
    }

    // Worker only. The first two bytes are the big-endian HTTP status.
    external fun accountRequest(custom: Boolean, method: String, url: String, bearer: String, body: String): ByteArray?

    /** 手机的说明（应用版本、API level、型号、网络类型），在 start 之前给，写进诊断日志的开头。 */
    external fun describe(app: String, api: String, model: String, network: String)

    external fun start(
        dataDir: String, server: String, code: String, password: String, relay: String, pin: String,
        surface: Surface, slopPx: Float, notchPx: Float, tappedMs: Long,
    ): Long

    /** 会话期间手机上发生的事（换网络、发热、省电、打盹、前后台），写进诊断日志。种类见 timing.rs 的 EVENTS。 */
    external fun phoneEvent(kind: String, state: String)
    /** 系统把几次触摸移动攒成一次交来：最早的那次比最新的早多少毫秒。 */
    external fun batched(h: Long, spanMs: Long)

    external fun nextEvent(h: Long, timeoutMs: Int): String?
    external fun touch(h: Long, id: Int, phase: Int, x: Float, y: Float, tMs: Long): String?
    /** 一个 ACTION_MOVE 里所有手指的新位置，一起交（逐根交会让捏合抖）。返回同 touch。 */
    external fun moves(h: Long, ids: IntArray, xs: FloatArray, ys: FloatArray, tMs: Long): String?
    external fun tick(h: Long, tMs: Long): String?
    external fun switchRoute(handle: Long, relay: Boolean): Boolean
    /** 交回 `credential_needed` 事件要的同账号新授权；空串表示没取到。 */
    external fun credential(h: Long, ticket: String)
    /** 界面显示的变了，写一行进核心日志。 */
    external fun shown(text: String)
    external fun viewOnly(handle: Long, enabled: Boolean): Boolean
    external fun setView(
        h: Long, left: Float, top: Float, width: Float, height: Float,
        viewW: Int, viewH: Int,
    )
    /** 屏幕上大鼠标的左右键：0 左键、1 右键。 */
    external fun button(h: Long, button: Int, down: Boolean)
    /** 把远程光标移到屏幕坐标 (x, y)（和 touch 同一个坐标系，触摸层像素）；Rust 按画面矩形换算。 */
    external fun pointAt(h: Long, x: Float, y: Float)
    external fun key(h: Long, keycode: Int, down: Boolean): Boolean
    external fun text(h: Long, text: String)
    external fun releaseAll(h: Long)
    external fun stop(h: Long)
    external fun free(h: Long)
}
