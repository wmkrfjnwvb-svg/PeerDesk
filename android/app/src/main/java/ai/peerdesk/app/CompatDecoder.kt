package ai.peerdesk.app

import java.io.File

/**
 * “兼容解码”开关：数据目录里有 `decoder-compat` 就用旧的解码路径，默认没有。
 * Rust 核心在每次连接开始时看这个文件（`peerdesk_mobile::backend::COMPAT_FILE`），文件名两边必须一致。
 */
internal object CompatDecoder {
    const val FILE = "decoder-compat"

    fun enabled(dataDir: File): Boolean = File(dataDir, FILE).exists()

    /** 返回改完之后真实的状态。 */
    fun set(dataDir: File, on: Boolean): Boolean {
        val marker = File(dataDir, FILE)
        runCatching { if (on) marker.createNewFile() else marker.delete() }
        return enabled(dataDir)
    }
}
