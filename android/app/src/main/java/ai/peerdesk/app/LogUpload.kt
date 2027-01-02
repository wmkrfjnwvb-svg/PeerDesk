package ai.peerdesk.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.Build
import java.io.File

/**
 * “会话结束后上传诊断日志”的开关：数据目录里有 `log-upload-off` 就是关。
 * 上传在 Rust 核心里做（`peerdesk_net::sessionlog`），每次发送前按同一个标记判断，文件名两边必须一致。
 * 直接读写文件而不经 JNI：设置页在没有会话时也要用，不为它加载原生库。
 */
internal object LogUpload {
    const val OFF_FILE = "log-upload-off"

    fun enabled(dataDir: File): Boolean = !File(dataDir, OFF_FILE).exists()

    /** 返回改完之后真实的状态：写不进去时界面不能显示成已经关掉。 */
    fun set(dataDir: File, on: Boolean): Boolean {
        val marker = File(dataDir, OFF_FILE)
        runCatching { if (on) marker.delete() else marker.createNewFile() }
        return enabled(dataDir)
    }
}

/** 日志里的网络类型。只有大类，不读网络名、信号和位置。 */
internal fun networkKind(wifi: Boolean, cellular: Boolean, connected: Boolean): String = when {
    !connected -> "none"
    wifi -> "wifi"
    cellular -> "cellular"
    else -> "other"
}

private fun Context.networkKind(): String = runCatching {
    val manager = getSystemService(ConnectivityManager::class.java)
    val caps = manager.getNetworkCapabilities(manager.activeNetwork)
    networkKind(
        caps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true,
        caps?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true,
        caps != null,
    )
}.getOrDefault("")

/** 开始访问之前告诉核心这是什么手机，写进诊断日志的开头。型号是出厂型号，不含序列号和用户起的设备名。 */
internal fun Context.describePhone() {
    val app = runCatching { packageManager.getPackageInfo(packageName, 0).versionName }.getOrNull().orEmpty()
    Native.describe(app, Build.VERSION.SDK_INT.toString(), "${Build.MANUFACTURER} ${Build.MODEL}", networkKind())
}
