package ai.peerdesk.app

import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.net.URL
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import javax.net.ssl.HttpsURLConnection

private val base64 = Base64.getUrlEncoder().withoutPadding()
internal fun challenge(secret: String): String =
    base64.encodeToString(MessageDigest.getInstance("SHA-256").digest(secret.toByteArray(Charsets.US_ASCII)))

internal class Approval {
    private val verifier = base64.encodeToString(ByteArray(32).also(SecureRandom()::nextBytes))
    private val hash = challenge(verifier)
    val prefix = hash.take(6)
    val url = "${PeerDeskSite.WEBSITE}/#account/android/$hash"
    fun body(code: String): JSONObject {
        require(code.matches(Regex("[0-9]{8}")))
        return JSONObject().put("verifier", verifier).put("code", code)
    }
}

internal data class Methods(val sms: Boolean, val wechat: Boolean) {
    companion object {
        fun parse(json: JSONObject) = Methods(json.get("sms") as Boolean, json.get("wechat") as Boolean)
    }
}

internal data class BookDevice(val code: String, val name: String, val favorite: Boolean) {
    init {
        require(code.matches(Regex("[0-9]{9}")))
        require(name == name.trim() && name.codePointCount(0, name.length) in 1..40 &&
            name.none(Char::isISOControl) && name.toByteArray().toString(Charsets.UTF_8) == name)
    }
    fun body(): JSONObject = JSONObject().put("name", name).put("favorite", favorite)
}

internal fun readBook(json: JSONObject): List<BookDevice> {
    val array = json.getJSONArray("devices")
    require(array.length() <= 200)
    val devices = List(array.length()) {
        val d = array.getJSONObject(it)
        BookDevice(d.get("code") as String, d.get("name") as String, d.get("favorite") as Boolean)
    }
    require(devices.distinctBy { it.code }.size == devices.size)
    return devices
}

internal fun writeBook(devices: List<BookDevice>): JSONObject {
    val array = JSONArray()
    devices.forEach { array.put(it.body().put("code", it.code)) }
    return JSONObject().put("devices", array)
}

internal fun List<BookDevice>.edited(device: BookDevice, delete: Boolean): List<BookDevice> {
    val rest = filterNot { it.code == device.code }
    return if (delete) rest else listOf(device) + rest
}

internal class Unauthorized : IOException()
internal fun interface AccountApi {
    fun call(method: String, path: String, body: JSONObject?, bearer: String?): JSONObject
}

internal object PeerDeskSite : AccountApi {
    const val WEBSITE_HOST = "peerdesk.cn"
    const val WEBSITE = "https://$WEBSITE_HOST"

    fun endpoint(path: String) = URL("https://api.peerdesk.cn/api/v1$path")

    override fun call(method: String, path: String, body: JSONObject?, bearer: String?): JSONObject {
        val connection = endpoint(path).openConnection() as HttpsURLConnection
        try {
            with(connection) {
                instanceFollowRedirects = false
                useCaches = false
                requestMethod = method
                connectTimeout = 10000
                readTimeout = 12000
                if (bearer != null) setRequestProperty("Authorization", "Bearer $bearer")
                if (body != null) {
                    doOutput = true
                    val bytes = body.toString().toByteArray()
                    setRequestProperty("Content-Type", "application/json")
                    // 流模式禁止自动重放带轮换凭据的 POST。
                    setFixedLengthStreamingMode(bytes.size)
                    outputStream.use { it.write(bytes) }
                }
                if (responseCode == 401) throw Unauthorized()
                check(responseCode in 200..299)
                return JSONObject(inputStream.bufferedReader().use { it.readText() })
            }
        } finally {
            connection.disconnect()
        }
    }
}

internal class Profile(val id: String, val name: String, val session: String)

internal class AccountClient(
    private val api: AccountApi,
    private val load: () -> String?,
    private val save: (String?) -> Unit,
    private val now: () -> Long,
) {
    private var profile: Profile? = null
    private var access = ""
    private var until = 0L

    fun methods() = Methods.parse(api.call("GET", "/auth/methods", null, null))

    @Synchronized fun login(approval: Approval, code: String): Profile {
        check(profile == null)
        return accept(api.call("POST", "/auth/device/exchange", approval.body(code), null), null)
    }

    @Synchronized fun restore(): Profile? {
        if (profile != null) {
            authorize()
            return profile
        }
        val token = load() ?: return null
        return rotate(token)
    }

    private fun rotate(token: String): Profile {
        // 先同步删除旧凭据，再发唯一一次请求。超时、进程退出均不可重放。
        save(null)
        val response = api.call("POST", "/auth/device/refresh", JSONObject().put("refresh", token), null)
        return accept(response, token.substringBefore('.'))
    }

    private fun accept(tokens: JSONObject, expected: String?): Profile {
        val session = tokens.get("session") as String
        val bearer = tokens.get("access") as String
        val refresh = tokens.get("refresh") as String
        val seconds = tokens.get("expires_in") as Int
        require(session.isNotBlank() && (expected == null || session == expected))
        require(refresh.startsWith("$session.") && bearer.matches(Regex("[A-Za-z0-9_-]{43}")) && seconds in 1..600)
        val deadline = now() + seconds * 1000L
        val me = api.call("GET", "/device/me", null, bearer)
        val owner = me.get("id") as String
        require(owner.isNotBlank() && me.get("session") == session)
        profile?.let { require(it.session == session && it.id == owner) }
        val verified = Profile(owner, me.get("name") as String, session)
        save(refresh)
        access = bearer
        until = deadline
        return verified.also { profile = it }
    }

    private fun clear() {
        profile = null
        access = ""
        save(null)
    }

    private fun authorize() {
        if (now() + 15000 < until) return
        try {
            rotate(checkNotNull(load()))
        } catch (e: Exception) {
            clear()
            throw Unauthorized()
        }
    }

    @Synchronized fun book(owner: Profile, edit: BookDevice? = null, delete: Boolean = false): List<BookDevice> {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        authorize()
        try {
            if (edit != null) {
                val result = api.call(if (delete) "DELETE" else "PUT", "/device/book/${edit.code}",
                    if (delete) null else edit.body(), access)
                check(result.get("ok") == true)
            }
            return readBook(api.call("GET", "/device/book", null, access))
        } catch (e: Unauthorized) {
            clear()
            throw e
        }
    }

    @Synchronized fun logout(owner: Profile) {
        check(profile?.session == owner.session)
        try {
            authorize()
            val bearer = access
            clear()
            check(api.call("POST", "/auth/device/logout", JSONObject(), bearer).get("ok") == true)
        } finally {
            if (profile != null) clear()
        }
    }
}
