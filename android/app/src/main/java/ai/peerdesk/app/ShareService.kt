package ai.peerdesk.app

import android.app.*
import android.content.*
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.*
import android.view.WindowManager
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject
import java.nio.ByteBuffer

/** 所有 JNI 调用在同一工作线程上执行。frame 只借用缓冲区到本次同步调用返回为止。 */
internal object HostNative {
    init { System.loadLibrary("peerdesk_mobile") }
    external fun start(dataDir: String, server: String, width: Int, height: Int, allowInput: Boolean): Long
    external fun grant(handle: Long, current: String, next: String, remaining: Int)
    external fun frame(handle: Long, buffer: ByteBuffer, rowStride: Int, pixelStride: Int)
    external fun poll(handle: Long): String?
    external fun stop(handle: Long)
}

/**
 * 投屏结果只在本进程内存里传递一次。进程死亡、系统重新投递旧 Intent 或点旧通知都不能重新授权。
 * 主线程拥有权限、投屏和输入门控。后台线程独占采集缓冲区和 Native 句柄。
 */
class ShareService : Service() {
    private class Approval(val server: String, val input: Boolean, val projection: Intent)

    companion object {
        private const val CHANNEL = "peerdesk-screen-sharing"
        private const val NOTIFICATION = 2307
        private const val STOP = "ai.peerdesk.app.STOP_SHARING"
        private const val FRAME_PERIOD_MS = 50L
        private var pending: Approval? = null
        private var active: ShareService? = null
        private val state = MutableStateFlow(HostStatus())
        internal val status: StateFlow<HostStatus> = state

        internal fun lease(source: HostStatus, value: PeerLease?) {
            val service = active ?: return
            if (!officialHost || state.value !== source || source.phase != HostPhase.Waiting) return
            service.worker.post {
                if (service.handle != 0L && state.value === source) {
                    HostNative.grant(service.handle, value?.current.orEmpty(), value?.next.orEmpty(), value?.remaining ?: 0)
                }
            }
        }
        internal var officialHost = false
            private set

        internal fun notificationsVisible(context: Context): Boolean {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return false
            return manager.areNotificationsEnabled() &&
                manager.getNotificationChannel(CHANNEL)?.importance != NotificationManager.IMPORTANCE_NONE
        }

        internal fun begin(context: Context, server: String, input: Boolean, projection: Intent): Boolean {
            if (active != null || pending != null || !notificationsVisible(context) ||
                (input && !ShareInput.available())
            ) return false
            officialHost = officialServer(server)
            pending = Approval(server, input, projection)
            state.value = HostStatus(HostPhase.Starting, controls = input)
            return try {
                checkNotNull(ContextCompat.startForegroundService(context, Intent(context, ShareService::class.java)))
                true
            } catch (_: RuntimeException) {
                pending = null
                state.value = HostStatus()
                false
            }
        }

        internal fun end(context: Context) {
            pending = null
            val current = active
            if (current != null) {
                current.finish(R.string.share_ended)
            } else {
                state.value = HostStatus(notice = R.string.share_ended)
                context.stopService(Intent(context, ShareService::class.java))
            }
        }

        internal fun inputRevoked() {
            if (state.value.controls) active?.finish(R.string.share_permission_lost)
        }

        internal fun inputAuthorized() = active?.let {
            !it.finishing && state.value.acceptsInput && it.unlocked()
        } == true
    }

    private val main = Handler(Looper.getMainLooper())
    private val thread = HandlerThread("peerdesk-share")
    private lateinit var worker: Handler
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var reader: ImageReader? = null
    private var original = HostSize(0, 0)
    private var screenReceiverRegistered = false
    @Volatile private var finishing = false
    // 以下字段只在工作线程上读写。
    private var handle = 0L
    private var lastFrame = 0L
    private var frameScheduled = false

    private val screenOff = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == Intent.ACTION_SCREEN_OFF) finish(R.string.share_ended)
        }
    }

    private val callback = object : MediaProjection.Callback() {
        override fun onStop() = finish(R.string.share_ended)
        override fun onCapturedContentResize(width: Int, height: Int) {
            // 禁止把单应用窗口的坐标错误映射到整块屏幕，尤其是系统允许改变捕获范围时。
            if (HostSize(width, height) != original) finish(R.string.share_resized)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            end(this)
            stopSelf()
            return START_NOT_STICKY
        }
        if (active != null) return START_NOT_STICKY
        val approved = pending
        pending = null
        if (approved == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        active = this
        try {
            val manager = getSystemService(NotificationManager::class.java) ?: error("No notification service")
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL, getString(R.string.share_notifications), NotificationManager.IMPORTANCE_LOW)
            )
            startForeground(NOTIFICATION, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
            check(allowed())
            ContextCompat.registerReceiver(
                this, screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), ContextCompat.RECEIVER_NOT_EXPORTED,
            )
            screenReceiverRegistered = true
            startProjection(approved)
            main.post(checkAccess)
        } catch (_: RuntimeException) {
            finish(R.string.share_error)
        }
        return START_NOT_STICKY
    }

    private fun notification(): Notification {
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP), flags)
        val stop = PendingIntent.getService(this, 1, Intent(this, ShareService::class.java).setAction(STOP), flags)
        val title = when (state.value.phase) {
            HostPhase.Connected -> if (state.value.controls) R.string.share_controlled else R.string.share_connected
            HostPhase.Waiting -> R.string.share_waiting
            else -> R.string.share_starting
        }
        val builder = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_desktop)
            .setContentTitle(getString(title))
            .setContentText(getString(R.string.share_notice))
            .setContentIntent(open)
            .setDeleteIntent(stop)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .addAction(Notification.Action.Builder(null, getString(R.string.share_stop), stop).build())
        if (Build.VERSION.SDK_INT >= 31) builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return builder.build()
    }

    private fun unlocked() = getSystemService(PowerManager::class.java)?.isInteractive == true &&
        getSystemService(KeyguardManager::class.java)?.isKeyguardLocked == false

    private fun allowed() = unlocked() && notificationsVisible(this) &&
        (!state.value.controls || ShareInput.available())

    private val checkAccess = object : Runnable {
        override fun run() {
            if (finishing) return
            if (!allowed()) finish(R.string.share_permission_lost) else main.postDelayed(this, 500L)
        }
    }

    @Suppress("DEPRECATION")
    private fun screenSize(): HostSize {
        val wm = getSystemService(WindowManager::class.java) ?: error("No window manager")
        if (Build.VERSION.SDK_INT >= 30) {
            val bounds = wm.maximumWindowMetrics.bounds
            return HostSize(bounds.width(), bounds.height())
        }
        val p = Point()
        wm.defaultDisplay.getRealSize(p)
        return HostSize(p.x, p.y)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (display != null && screenSize() != original) finish(R.string.share_resized)
    }

    private fun startProjection(approval: Approval) {
        original = screenSize()
        val size = original.encoded()
        val manager = getSystemService(MediaProjectionManager::class.java) ?: error("No projection service")
        val screen = manager.getMediaProjection(Activity.RESULT_OK, approval.projection) ?: error("No projection")
        projection = screen
        screen.registerCallback(callback, main)
        thread.start()
        worker = Handler(thread.looper)
        val images = ImageReader.newInstance(size.width, size.height, PixelFormat.RGBA_8888, 3)
        reader = images
        display = checkNotNull(screen.createVirtualDisplay(
            "PeerDesk", size.width, size.height, resources.displayMetrics.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, images.surface, null, main,
        ))
        worker.post {
            guarded {
                if (finishing) return@guarded
                handle = HostNative.start(filesDir.absolutePath, approval.server, size.width, size.height, approval.input)
                check(handle != 0L)
                if (!finishing) {
                    images.setOnImageAvailableListener({ source -> scheduleFrame(source) }, worker)
                    // 监听器安装前首帧可能已经排队。即使画面此后静止也取一次。
                    scheduleFrame(images)
                    worker.post(events)
                }
            }
        }
    }

    private inline fun guarded(block: () -> Unit) {
        try {
            block()
        } catch (_: Exception) {
            main.post { finish(R.string.share_error) }
        } catch (_: LinkageError) {
            main.post { finish(R.string.share_error) }
        }
    }

    // 始终从队列取最新一帧。最后一帧即使恰好落在限速窗口内也必须送出。
    private fun scheduleFrame(images: ImageReader) {
        if (finishing || frameScheduled) return
        frameScheduled = true
        val delay = (FRAME_PERIOD_MS - (SystemClock.elapsedRealtime() - lastFrame)).coerceAtLeast(0L)
        worker.postDelayed({
            frameScheduled = false
            guarded { sendImage(images) }
        }, delay)
    }

    private fun sendImage(images: ImageReader) {
        if (finishing) return
        images.acquireLatestImage()?.use { image ->
            val now = SystemClock.elapsedRealtime()
            val plane = image.planes.firstOrNull() ?: return
            val pixels = plane.buffer
            if (!pixels.isDirect || plane.pixelStride !in 4..16) error("Unexpected capture format")
            pixels.position(0)
            HostNative.frame(handle, pixels, plane.rowStride, plane.pixelStride)
            lastFrame = now
        }
    }

    private val events = object : Runnable {
        override fun run() = guarded {
            if (finishing) return@guarded
            // 等主线程处理完这一批再读下一批，避免后台无限排队或断线后重放旧输入。
            val batch = ArrayList<JSONObject>()
            for (i in 0 until 32) {
                val encoded = HostNative.poll(handle) ?: break
                batch.add(JSONObject(encoded))
            }
            if (batch.isEmpty()) {
                if (!finishing) worker.postDelayed(this, 12L)
            } else {
                main.post {
                    if (!finishing) batch.forEach(::receive)
                    if (!finishing) worker.post(this)
                }
            }
        }
    }

    private fun receive(event: JSONObject) {
        if (finishing || active !== this) return
        try {
            when (event.optString("type")) {
                "ready" -> {
                    state.value = state.value.ready(event.getString("code"), event.getString("password"))
                        .copy(fingerprint = event.getString("fingerprint"))
                    check(state.value.phase == HostPhase.Waiting)
                }
                "connected" -> {
                    state.value = state.value.connected()
                    check(state.value.phase == HostPhase.Connected)
                }
                "ended" -> return finish(R.string.share_ended)
                "error" -> return finish(R.string.share_error)
                else -> {
                    if (state.value.acceptsInput) ShareInput.receive(event, original)
                    return
                }
            }
            check(allowed())
            getSystemService(NotificationManager::class.java)?.notify(NOTIFICATION, notification())
        } catch (_: Exception) {
            finish(R.string.share_error)
        }
    }

    private fun finish(message: Int) {
        if (finishing) return
        finishing = true
        main.removeCallbacks(checkAccess)
        if (active === this) {
            state.value = HostStatus(notice = message)
            ShareInput.release()
        }
        if (screenReceiverRegistered) {
            unregisterReceiver(screenOff)
            screenReceiverRegistered = false
        }
        runCatching { projection?.unregisterCallback(callback) }
        runCatching { display?.release() }
        display = null
        runCatching { projection?.stop() }
        projection = null
        if (::worker.isInitialized) {
            worker.post {
                try {
                    runCatching { reader?.close() }
                    if (handle != 0L) HostNative.stop(handle)
                    handle = 0L
                } finally {
                    thread.quitSafely()
                }
            }
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (active === this) {
            finish(R.string.share_ended)
            active = null
        }
        super.onDestroy()
    }
}
