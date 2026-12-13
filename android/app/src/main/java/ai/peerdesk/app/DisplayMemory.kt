package ai.peerdesk.app

/** 仅来自已验证的 Peer。禁止把偏好索引带进 UiState 和事件的日志。 */
@JvmInline
value class DisplayKey private constructor(internal val value: String) {
    override fun toString() = "<private>"

    companion object {
        internal fun parse(raw: Any?): DisplayKey? {
            if (raw !is String || raw.length != 64 || raw.any { it !in '0'..'9' && it !in 'a'..'f' }) return null
            return DisplayKey(raw)
        }
    }
}

private fun DisplayPreferences.encode() = "${fps.fps},${quality.code},${mode.code},${resolution.value}"

private fun decode(value: String?): DisplayPreferences? {
    val fields = value?.takeIf { it.length <= 16 }?.split(',') ?: return null
    if (fields.size != 4) return null
    return DisplayPreferences(
        FpsLimit.entries.find { it.fps.toString() == fields[0] } ?: return null,
        PictureQuality.entries.find { it.code.toString() == fields[1] } ?: return null,
        PictureMode.entries.find { it.code.toString() == fields[2] } ?: return null,
        ResolutionLimit.entries.find { it.value.toString() == fields[3] } ?: return null,
    )
}

/** 本机按设备记忆请求，存储成功与否和远端实际采用的档位相互独立。 */
internal class DisplayMemory(
    private val read: (String) -> String?,
    private val write: (String, String?) -> Unit,
) {
    fun load(peer: CoreEvent.Peer): DisplayPreferences? =
        peer.displayKey?.let { decode(read(it.value)) ?: DisplayPreferences() }

    fun save(ui: UiState) {
        if (!ui.verified) return
        val key = ui.peer?.displayKey ?: return
        val saved = ui.savedDisplay ?: return
        write(key.value, saved.takeUnless { it == DisplayPreferences() }?.encode())
    }
}
