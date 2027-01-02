package ai.peerdesk.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.PowerManager

/** 系统的发热档位写成名字。不认识的新档位写数字。 */
internal fun thermalName(status: Int): String = when (status) {
    PowerManager.THERMAL_STATUS_NONE -> "none"
    PowerManager.THERMAL_STATUS_LIGHT -> "light"
    PowerManager.THERMAL_STATUS_MODERATE -> "moderate"
    PowerManager.THERMAL_STATUS_SEVERE -> "severe"
    PowerManager.THERMAL_STATUS_CRITICAL -> "critical"
    PowerManager.THERMAL_STATUS_EMERGENCY -> "emergency"
    PowerManager.THERMAL_STATUS_SHUTDOWN -> "shutdown"
    else -> "level_$status"
}

/** 同一种状态连着报几次只留第一次：网络的信号强弱变化也会触发回调，不能每次写一行。 */
internal class ChangesOnly(private val report: (String, String) -> Unit) {
    private val last = HashMap<String, String>()

    @Synchronized
    fun set(kind: String, state: String) {
        if (last.put(kind, state) != state) report(kind, state)
    }
}

/**
 * 会话期间盯着会拖慢解码和网络的事：换网络、发热、省电模式、打盹。开始时各报一次现状，之后变了才报。
 * 只报种类和档位，不读网络名、信号和位置。系统不给的（个别机型）就没有那一种，不影响会话。
 */
internal class PhoneWatch(private val context: Context, report: (String, String) -> Unit) {
    private val changes = ChangesOnly(report)
    private val power = context.getSystemService(PowerManager::class.java)
    private val net = context.getSystemService(ConnectivityManager::class.java)
    private val thermal = PowerManager.OnThermalStatusChangedListener { changes.set("thermal", thermalName(it)) }
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            changes.set("network", networkKind(
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI),
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR),
                true,
            ))
        }
        override fun onLost(network: Network) = changes.set("network", "none")
    }
    private val modes = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) = reportModes()
    }

    private fun reportModes() {
        changes.set("power_save", if (power.isPowerSaveMode) "on" else "off")
        changes.set("doze", if (power.isDeviceIdleMode) "on" else "off")
    }

    fun start() {
        runCatching { net.registerDefaultNetworkCallback(network) }
        // 注册后系统会马上报一次当前档位
        runCatching { power.addThermalStatusListener(thermal) }
        runCatching {
            context.registerReceiver(modes, IntentFilter().apply {
                addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
                addAction(PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED)
            })
        }
        runCatching { reportModes() }
    }

    fun app(state: String) = changes.set("app", state)

    fun stop() {
        runCatching { net.unregisterNetworkCallback(network) }
        runCatching { power.removeThermalStatusListener(thermal) }
        runCatching { context.unregisterReceiver(modes) }
    }
}
