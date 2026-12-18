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
private const val UNBOUND = "legacy:"

/** 选中当前设备保留正在输入的密码。切换到别的目标时只读取该目标已验证的凭据。 */
internal fun UiState.selectTarget(
    code: String = this.code,
    server: String = this.server,
    load: (String) -> String?,
): UiState {
    val next = editTarget(code, server)
    if (next.code == this.code && next.server.trim() == this.server.trim()) return next
    val saved = passwordSlot(next.server, next.code, next.profile)?.let(load).orEmpty()
    return next.copy(password = saved, rememberPassword = saved.isNotEmpty())
}

internal class DeviceCredentials(val prefs: SharedPreferences, private val profile: String) {
    fun restore(state: UiState): UiState {
        val slot = passwordSlot(state.server, state.code, profile) ?: return state
        // 旧版只有最近一次成功认证的槽。先把原密文归到原设备，即使系统暂时锁定也不改绑。
        prefs.getString(LEGACY, null)?.let { previous ->
            val edit = prefs.edit().remove(LEGACY)
            if (!prefs.contains(slot)) edit.putString(slot, UNBOUND + previous)
            edit.apply()
        }
        val password = read(slot).orEmpty()
        return state.copy(password = password, rememberPassword = password.isNotEmpty())
    }

    fun read(slot: String): String? {
        val blob = prefs.getString(slot, null) ?: return null
        return if (blob.startsWith(UNBOUND)) SecretStore.decrypt(blob.removePrefix(UNBOUND))
            else SecretStore.decrypt(blob, slot)
    }

    /** 只在对端认证成功之后调用。系统加密失败时保留上一次可用的密文。 */
    fun save(editor: SharedPreferences.Editor, state: UiState): Boolean {
        val slot = passwordSlot(state.server, state.code, profile) ?: return false
        // 新目标写入时不能使无有效设备码的旧记录误绑到新目标。
        editor.remove(LEGACY)
        if (!state.rememberPassword) {
            editor.remove(slot)
            return true
        }
        val cipher = SecretStore.encrypt(state.password, slot) ?: return false
        editor.putString(slot, cipher)
        return true
    }

    fun forget(server: String, code: String) {
        passwordSlot(server, code, profile)?.let { prefs.edit().remove(it).apply() }
    }

    fun clear() {
        val edit = prefs.edit().remove(LEGACY)
        prefs.all.keys.filter { it.startsWith(PASSWORD_PREFIX) }.forEach { edit.remove(it) }
        edit.apply()
    }

    fun count(): Int = prefs.all.keys.count { it.startsWith(PASSWORD_PREFIX) }
}
