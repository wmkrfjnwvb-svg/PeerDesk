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

internal class MissingPassword : IOException()
internal class CloudPassword(val password: String, val fingerprint: String) {
    init {
        require(fingerprint.matches(Regex("[0-9A-Fa-f]{64}")) && fingerprint.any { it != '0' })
        require(password.toByteArray().size in 1..1024 && !password.contains('\u0000') &&
            !password.matches(Regex("[abcdefghjkmnpqrstuvwxyz23456789]{8}|[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{10}")))
    }
}

internal fun interface PasswordVault {
    fun exchange(method: String, code: String, body: JSONObject?): JSONObject

    fun read(code: String): CloudPassword? {
        require(code.matches(Regex("[0-9]{9}")))
        val item = try { exchange("GET", code, null) } catch (_: MissingPassword) { return null }
        return CloudPassword(item.get("password") as String, item.get("fingerprint") as String)
    }

    fun write(code: String, saved: CloudPassword?) {
        require(code.matches(Regex("[0-9]{9}")))
        val body = saved?.let { JSONObject().put("password", it.password).put("fingerprint", it.fingerprint) }
        check(exchange(if (saved == null) "DELETE" else "PUT", code, body).get("ok") == true)
    }
}

internal class Unauthorized : IOException()
internal fun interface AccountApi {
    fun call(method: String, path: String, body: JSONObject?, bearer: String?): JSONObject
}

internal object PeerDeskSite : AccountApi {
    const val WEBSITE_HOST = "peerdesk.cn"
    const val WEBSITE = "https://$WEBSITE_HOST"

    fun endpoint(path: String) = URL("https://api.peerdesk.cn/api/v1$path")

    override fun call(method: String, path: String, body: JSONObject?, bearer: String?) =
        request(endpoint(path), method, body, bearer)

    fun loginCustom(url: URL, username: String, password: String) =
        request(url, "POST", JSONObject().put("username", username).put("password", password), null)

    fun customVault(origin: URL, token: String) = PasswordVault { method, code, body ->
        require(token.matches(Regex("s1[.][a-f0-9]{64}")))
        request(URL(origin, "/api/passwords/$code"), method, body, token)
    }

    private fun request(url: URL, method: String, body: JSONObject?, bearer: String?): JSONObject {
        val connection = url.openConnection() as HttpsURLConnection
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
                if (responseCode == 404) throw MissingPassword()
                if (responseCode == 401) throw Unauthorized()
                check(responseCode in 200..299)
                return JSONObject(inputStream.bufferedReader().use { it.readText() })
            }
        } finally {
            connection.disconnect()
        }
    }
}

internal fun officialServer(server: String): Boolean = server.trim().lowercase() in setOf(
    "", "signal.peerdesk.cn", "signal.peerdesk.cn:443", "api.peerdesk.cn", "api.peerdesk.cn:4433"
)

// Kept only in memory and bound to the exact signal endpoint selected during login.
internal class SelfHosted(private val server: String, private val token: String, private val expires: Long, private val origin: URL? = null) {
    init {
        require(!officialServer(server) && token.matches(Regex("s1[.][a-f0-9]{64}")))
    }

    fun vault(server: String, now: Long): PasswordVault? = origin?.let {
        credential(server, now).takeIf(String::isNotEmpty)?.let { token -> PeerDeskSite.customVault(it, token) }
    }

    fun credential(endpoint: String, now: Long) = if (endpoint == server && now < expires) token else ""

    companion object {
        fun endpoint(origin: String): URL {
            val uri = java.net.URI(origin.trim())
            val host = requireNotNull(uri.host).lowercase().trimEnd('.')
            require(uri.scheme == "https" && host.isNotEmpty() && uri.rawUserInfo == null &&
                host != "peerdesk.cn" && !host.endsWith(".peerdesk.cn") &&
                uri.rawQuery == null && uri.rawFragment == null && uri.rawPath in listOf("", "/") &&
                (uri.port == -1 || uri.port in 1..65535))
            return uri.resolve("/api/login").toURL()
        }

        fun login(server: String, origin: String, username: String, password: String, now: Long): SelfHosted {
            require(!officialServer(server) && username.isNotBlank() && password.isNotEmpty())
            val reply = PeerDeskSite.loginCustom(endpoint(origin), username.trim(), password)
            val seconds = reply.get("expires_in") as Int
            require(seconds in 1..86400)
            return SelfHosted(server, reply.get("token") as String, now + seconds * 1000L, endpoint(origin))
        }
    }
}

internal val phonePattern = Regex("1[3-9][0-9]{9}")
internal class AccountPeer(val name: String, val platform: String, val code: String, val lastSeen: Long)
internal class SmsChallenge(val challenge: String)
internal class Membership(json: JSONObject) {
    val vip = json.get("vip") as Boolean
    val unlimited = json.get("unlimited") as Boolean
    val remainingBytes = json.getLong("remaining_bytes")
    val monthlyBytes = json.getLong("monthly_bytes")
    val expiresAt = json.getLong("expires_at")
    init { require(remainingBytes >= 0 && monthlyBytes >= 0 && expiresAt >= 0) }
}
internal class Profile(
    val id: String, val name: String, val session: String, val membership: Membership?,
    val relayToken: String, private val signalPin: String,
) {
    fun signalCredential(): String {
        if (!signalPin.matches(Regex("[a-f0-9]{64}")) || signalPin.all { it == '0' }) return ""
        return "$relayToken@$signalPin"
    }
}

internal class AccountClient(
    private val api: AccountApi,
    private val load: () -> String?,
    private val save: (String?) -> Unit,
    private val now: () -> Long,
) {
    @Volatile private var profile: Profile? = null
    fun currentProfile() = profile
    fun relayToken() = profile?.relayToken.orEmpty()
    private var access = ""
    @Volatile private var until = 0L
    fun nextRefresh() = (until - now() - 30000L).coerceAtLeast(0L)

    fun methods() = Methods.parse(api.call("GET", "/auth/methods", null, null))

    @Synchronized fun sendSms(phone: String): SmsChallenge {
        check(profile == null)
        require(phone.matches(phonePattern))
        val result = api.call("POST", "/auth/sms/send", JSONObject().put("phone", phone), null)
        val challenge = result.get("challenge") as String
        require(challenge.isNotBlank())
        return SmsChallenge(challenge)
    }

    @Synchronized fun loginSms(sms: SmsChallenge, code: String): Profile {
        check(profile == null)
        require(code.matches(Regex("[0-9]{6}")))
        val body = JSONObject().put("challenge", sms.challenge).put("code", code).put("platform", "android")
        return accept(api.call("POST", "/auth/device/sms", body, null), null)
    }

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
        return accept(response, token)
    }

    private fun accept(tokens: JSONObject, expected: String?): Profile {
        val session = tokens.get("session") as String
        val bearer = tokens.get("access") as String
        val refresh = tokens.get("refresh") as String
        val seconds = tokens.get("expires_in") as Int
        require(session.isNotBlank() && (expected == null || session == expected.substringBefore('.')))
        require(refresh.startsWith("$session.") && refresh != expected && seconds in 1..600)
        require(bearer.matches(Regex("[A-Za-z0-9_-]+[.][A-Za-z0-9_-]+[.][A-Za-z0-9_-]+")))
        val deadline = now() + seconds * 1000L
        val verified = verifyProfile(api.call("GET", "/device/me", null, bearer), session)
        save(refresh)
        access = bearer
        until = deadline
        return verified.also { profile = it }
    }

    private fun verifyProfile(me: JSONObject, session: String): Profile {
        val owner = me.get("id") as String
        require(owner.isNotBlank() && me.get("session") == session)
        profile?.let { require(it.session == session && it.id == owner) }
        val relay = me.get("relay_token") as String
        require(relay.matches(Regex("r1[.][A-Za-z0-9_-]{43}")))
        val pin = me.opt("signal_pin") as? String ?: ""
        return Profile(owner, me.get("name") as String, session,
            me.optJSONObject("membership")?.let(::Membership), relay, pin)
    }

    @Synchronized fun reloadProfile(owner: Profile) {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        profile = verifyProfile(authorized("GET", "/device/me"), owner.session)
    }

    private fun clear() {
        profile = null
        access = ""
        save(null)
    }

    private fun authorize(force: Boolean = false) {
        if (!force && now() + 30000 < until) return
        try {
            rotate(checkNotNull(load()))
        } catch (e: Exception) {
            clear()
            throw Unauthorized()
        }
    }

    // Retry only the rejected operation, never an already successful write.
    private fun authorized(method: String, path: String, body: JSONObject? = null): JSONObject {
        authorize()
        return try {
            api.call(method, path, body, access)
        } catch (_: Unauthorized) {
            authorize(force = true)
            try {
                api.call(method, path, body, access)
            } catch (e: Unauthorized) {
                clear()
                throw e
            }
        }
    }

    @Synchronized fun book(owner: Profile, edit: BookDevice? = null, delete: Boolean = false): List<BookDevice> {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        if (edit != null) {
            val result = authorized(if (delete) "DELETE" else "PUT", "/device/book/${edit.code}",
                if (delete) null else edit.body())
            check(result.get("ok") == true)
        }
        return readBook(authorized("GET", "/device/book"))
    }

    fun vault(owner: Profile) = PasswordVault { method, code, body ->
        synchronized(this) {
            if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
            authorized(method, "/device/passwords/$code", body)
        }
    }

    @Synchronized fun peers(owner: Profile, name: String? = null, code: String = ""): List<AccountPeer> {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        require(code.isEmpty() || code.matches(Regex("[0-9]{9}")))
        val body = name?.let { JSONObject().put("name", it.trim().take(40).ifBlank { "Android" }).put("code", code) }
        val result = authorized(if (body == null) "GET" else "PUT", "/device/peers", body).getJSONArray("devices")
        return List(result.length()) {
            val d = result.getJSONObject(it)
            val peerCode = d.get("code") as String
            require(peerCode.isEmpty() || peerCode.matches(Regex("[0-9]{9}")))
            AccountPeer(d.get("name") as String, d.get("platform") as String, peerCode, d.getLong("last_seen"))
        }
    }

    @Synchronized fun logout(owner: Profile) {
        check(profile?.session == owner.session)
        try {
            check(authorized("POST", "/auth/device/logout", JSONObject()).get("ok") == true)
        } finally {
            if (profile != null) clear()
        }
    }
}
