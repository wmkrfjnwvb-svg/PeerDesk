package ai.peerdesk.app

import android.content.SharedPreferences
import java.security.MessageDigest
import java.util.Base64

enum class Appearance { System, Light, Dark }

enum class DeviceAction { Control, Terminal, Files }

/** 一次调用只持有操作类型。凭据留在 ViewModel 内，不进 Intent、页面路径或保存状态。 */
class ToolSession(val action: DeviceAction)

private fun hashedKey(value: String): String = Base64.getUrlEncoder().withoutPadding()
    .encodeToString(MessageDigest.getInstance("SHA-256").digest(value.toByteArray()))

/** 个人账号和本地模式使用不同的私有存储，账号标识不写入文件名。 */
internal fun profileKey(owner: String?): String = owner?.let(::hashedKey) ?: "local"

/** 设备码只在当前服务器内有效。存储槽同时作为 AES-GCM 的附加认证数据。 */
internal fun passwordSlot(server: String, code: String, profile: String = profileKey(null)): String? {
    if (code.length != 9 || !code.all { it in '0'..'9' }) return null
    return PASSWORD_PREFIX + hashedKey(profile + "\u0000" + server.trim() + "\u0000" + code)
}

private const val PASSWORD_PREFIX = "device-password-v2-"
private const val LEGACY = "password-sealed"


/** 仅供用户主动清理旧版数据。切换设备和账号时不读取或迁移旧密码。 */
internal class DeviceCredentials(val prefs: SharedPreferences) {
    fun clear() {
        val edit = prefs.edit().remove(LEGACY)
        prefs.all.keys.filter { it.startsWith(PASSWORD_PREFIX) }.forEach { edit.remove(it) }
        edit.apply()
    }

    fun count(): Int = prefs.all.keys.count { it.startsWith(PASSWORD_PREFIX) }
}
