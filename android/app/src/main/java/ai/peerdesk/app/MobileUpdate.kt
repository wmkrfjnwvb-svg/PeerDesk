package ai.peerdesk.app

import java.io.ByteArrayOutputStream
import java.net.URL
import javax.net.ssl.HttpsURLConnection
import org.json.JSONObject

internal const val PRODUCT_SITE = "https://peerdesk.ai"
private const val REPOSITORY = "wmkrfjnwvb-svg/PeerDesk"
internal const val STABLE_RELEASE_PAGE = "https://github.com/$REPOSITORY/releases/latest"
private const val STABLE_RELEASE_API = "https://api.github.com/repos/$REPOSITORY/releases/latest"

internal sealed interface UpdateResult {
    data object Unpublished : UpdateResult
    data object Unknown : UpdateResult
    data object Current : UpdateResult
    data object Unavailable : UpdateResult
    data class Newer(val version: String) : UpdateResult
}

private val androidPackage = Regex("""peerdesk-([0-9a-fA-F]{7,40})-android-arm64\.apk""")
private val stableVersion = Regex("""[vV]?(\d+)\.(\d+)\.(\d+)""")
private val installedVersion = Regex("""[vV]?(\d+\.\d+\.\d+)(?: \(([0-9a-fA-F]{7,40})\))?""")

/** GitHub Releases 只列出公开、正式发布的 APK。CI 临时产物、草稿和预览版不算升级。 */
internal fun compareRelease(installed: String, release: JSONObject): UpdateResult {
    if (release.optBoolean("draft") || release.optBoolean("prerelease")) return UpdateResult.Unpublished
    val assets = release.optJSONArray("assets") ?: return UpdateResult.Unpublished
    val hashes = (0 until assets.length()).mapNotNull { i ->
        val asset = assets.optJSONObject(i) ?: return@mapNotNull null
        if (asset.optString("state") != "uploaded" || asset.optLong("size") <= 0) return@mapNotNull null
        androidPackage.matchEntire(asset.optString("name"))?.groupValues?.get(1)
    }
    if (hashes.isEmpty()) return UpdateResult.Unpublished
    val version = release.optString("tag_name")
    val parsed = installedVersion.matchEntire(installed.trim()) ?: return UpdateResult.Unknown
    val hash = parsed.groupValues[2]
    if (hash.isNotEmpty() && hashes.any { hash.startsWith(it, true) || it.startsWith(hash, true) }) {
        return UpdateResult.Current
    }
    val previous = stableVersion.matchEntire(parsed.groupValues[1]) ?: return UpdateResult.Unknown
    val latest = stableVersion.matchEntire(version) ?: return UpdateResult.Unknown
    for (i in 1..3) {
        val local = previous.groupValues[i].toIntOrNull() ?: return UpdateResult.Unknown
        val stable = latest.groupValues[i].toIntOrNull() ?: return UpdateResult.Unknown
        if (stable > local) return UpdateResult.Newer(version)
        if (stable < local) return UpdateResult.Current
    }
    // 同一个版本号可以对应多次 CI 构建。无法据此判断哪个提交更新。
    return UpdateResult.Unknown
}

internal fun checkAndroidRelease(installed: String): UpdateResult {
    val connection = URL(STABLE_RELEASE_API).openConnection() as HttpsURLConnection
    return try {
        connection.connectTimeout = 8_000
        connection.readTimeout = 10_000
        connection.instanceFollowRedirects = false
        connection.setRequestProperty("Accept", "application/vnd.github+json")
        connection.setRequestProperty("User-Agent", "PeerDesk-Android")
        when (connection.responseCode) {
            404 -> UpdateResult.Unpublished
            200 -> {
                val bytes = ByteArrayOutputStream()
                connection.inputStream.use { input ->
                    val block = ByteArray(8192)
                    while (true) {
                        val read = input.read(block)
                        if (read < 0) break
                        check(bytes.size() + read <= 1024 * 1024)
                        bytes.write(block, 0, read)
                    }
                }
                compareRelease(installed, JSONObject(bytes.toString("UTF-8")))
            }
            else -> UpdateResult.Unavailable
        }
    } finally {
        connection.disconnect()
    }
}
