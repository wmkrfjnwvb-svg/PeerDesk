package ai.peerdesk.app

import org.json.JSONArray
import org.json.JSONObject

/** 最近设备只保存连接目标。密码由 SecretStore 独立处理。 */
data class RecentDevice(val server: String, val code: String, val name: String, val os: PeerOs) {
    fun matches(server: String, code: String) = this.server == server.trim() && this.code == code
}

internal object RecentDevices {
    const val LIMIT = 8

    fun record(previous: List<RecentDevice>, ui: UiState, peer: CoreEvent.Peer): List<RecentDevice> {
        if (ui.code.length != 9 || ui.code.any { it !in '0'..'9' }) return previous
        val name = peer.name.filterNot(Char::isISOControl).trim().take(128)
        val target = RecentDevice(ui.server.trim(), ui.code, name, peer.os)
        return (listOf(target) + previous.filterNot { it.matches(ui.server, ui.code) }).take(LIMIT)
    }

    fun encode(devices: List<RecentDevice>): String {
        val list = JSONArray()
        for (d in devices.take(LIMIT)) {
            list.put(JSONObject().put("server", d.server).put("code", d.code)
                .put("name", d.name).put("os", d.os.name))
        }
        return list.toString()
    }

    fun decode(value: String): List<RecentDevice> {
        val entries = runCatching { JSONArray(value) }.getOrNull() ?: return emptyList()
        return buildList {
            for (i in 0 until minOf(entries.length(), LIMIT)) {
                val entry = entries.optJSONObject(i) ?: continue
                val server = (entry.opt("server") as? String)?.trim() ?: continue
                val code = entry.optString("code")
                if (code.length != 9 || code.any { it !in '0'..'9' }) continue
                if (any { it.matches(server, code) }) continue
                val os = PeerOs.entries.find { it.name == entry.optString("os") } ?: PeerOs.Unknown
                add(RecentDevice(server, code, entry.optString("name").take(128), os))
            }
        }
    }
}
