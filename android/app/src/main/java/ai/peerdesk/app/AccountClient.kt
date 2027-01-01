package ai.peerdesk.app

import android.os.Looper
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.net.URL
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64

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

internal const val MAX_BOOK_DEVICES = 5_000
internal class BookFull : IOException()

internal data class BookDevice(val code: String, val name: String, val favorite: Boolean, val group: List<String>? = null) {
    init {
        require(code.matches(Regex("[0-9]{9}")))
        require(name == name.trim() && name.codePointCount(0, name.length) in 1..40 &&
            name.none(Char::isISOControl) && name.toByteArray().toString(Charsets.UTF_8) == name)
    }
    fun body(): JSONObject = JSONObject().put("name", name).put("favorite", favorite).also { body ->
        group?.let { body.put("group", JSONArray(it)) }
    }
}

internal fun List<BookDevice>.withPeers(peers: List<AccountPeer>): List<BookDevice> {
    val saved = mapTo(mutableSetOf()) { it.code }
    return this + peers.mapNotNull {
        if (it.code.isBlank() || !saved.add(it.code)) null
        else BookDevice(it.code, it.name, false)
    }
}

internal fun readBook(json: JSONObject, field: String = "devices"): List<BookDevice> {
    val array = json.getJSONArray(field)
    require(array.length() <= MAX_BOOK_DEVICES)
    val devices = List(array.length()) {
        val d = array.getJSONObject(it)
        val path = if (d.has("group")) d.getJSONArray("group").let { groups ->
            require(groups.length() <= DeviceOrganization.MAX_DEPTH)
            List(groups.length()) { i -> (groups.get(i) as String).also { part ->
                require(part.trim() == part && part.codePointCount(0,part.length) in 1..40 && part.none(Char::isISOControl))
            } }
        } else null
        BookDevice(d.get("code") as String, d.get("name") as String, d.get("favorite") as Boolean, path)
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
    require(delete || rest.size < MAX_BOOK_DEVICES)
    return if (delete) rest else listOf(device) + rest
}

internal class MissingPassword : IOException()
private val peerTicket = Regex("p[01][.][0-9a-f]{64}")
private fun validTicket(value: String) = peerTicket.matches(value) && value.drop(3).any { it != '0' }
private fun validPin(value: String) = value.matches(Regex("[0-9A-Fa-f]{64}")) && value.any { it != '0' }

// These are in-memory connection credentials. Never put them in the editable form or password store.
class PeerAccess internal constructor(
    internal val session: String, internal val code: String,
    internal val ticket: String, internal val fingerprint: String,
) {
    init {
        require(session.isNotBlank() && code.matches(Regex("[0-9]{9}")) && validTicket(ticket) && validPin(fingerprint))
    }
}

internal class PeerLease(val current: String, val next: String, val remaining: Int) {
    init {
        require(validTicket(current) && validTicket(next) && current[1] != next[1] && remaining in 1..120)
    }
}

internal class CloudPassword(val password: String, val fingerprint: String) {
    init {
        require(validPin(fingerprint) && !peerTicket.matches(password))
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

internal class SecureConnectionFailed : IOException()
internal class TooManyRequests : IOException()

// Exactly one transport attempt. Only AccountClient can retry a rejected
// authenticated operation, and it must rotate the access token first.
internal class AccountTransport(
    private val exchange: (Boolean, String, String, String, String) -> ByteArray?,
) : AccountApi {
    override fun call(method: String, path: String, body: JSONObject?, bearer: String?) =
        request(false, PeerDeskSite.endpoint(path), method, body, bearer)

    fun loginCustom(url: URL, username: String, password: String) =
        request(true, url, "POST", JSONObject().put("username", username).put("password", password), null)

    fun customDevice(origin: URL, token: String, method: String, path: String, body: JSONObject?): JSONObject {
        require(token.matches(Regex("s1[.][a-f0-9]{64}")))
        val route = when {
            path == "/auth/device/logout" -> "/api/logout"
            path.startsWith("/device/passwords/") -> "/api" + path.removePrefix("/device")
            path.startsWith("/device/book") || path.startsWith("/device/peers") -> "/api$path"
            else -> throw Unauthorized()
        }
        return request(true, URL(origin, route), method, body, token)
    }

    fun customVault(origin: URL, token: String) = PasswordVault { method, code, body ->
        require(token.matches(Regex("s1[.][a-f0-9]{64}")))
        request(true, URL(origin, "/api/passwords/$code"), method, body, token)
    }

    private fun request(custom: Boolean, url: URL, method: String, body: JSONObject?, bearer: String?): JSONObject {
        val bytes = exchange(custom, method, url.toExternalForm(),
            bearer.orEmpty(), body?.toString().orEmpty()) ?: throw SecureConnectionFailed()
        val maxBytes = when (url.path) {
            "/api/v1/device/peers", "/api/device/peers", "/api/v1/device/book", "/api/device/book" -> 5 * 1024 * 1024
            else -> 256 * 1024
        }
        if (bytes.size !in 2..(2 + maxBytes)) throw IOException()
        val status = ((bytes[0].toInt() and 255) shl 8) or (bytes[1].toInt() and 255)
        when (status) {
            401 -> throw Unauthorized()
            404 -> throw MissingPassword()
            409 -> if (method == "PUT" && url.path.contains("/device/book/")) throw BookFull() else throw IOException()
            429 -> throw TooManyRequests()
            !in 200..299 -> throw IOException()
        }
        return JSONObject(String(bytes, 2, bytes.size - 2, Charsets.UTF_8))
    }
}

internal object PeerDeskSite : AccountApi {
    const val WEBSITE_HOST = "peerdesk.cn"
    const val WEBSITE = "https://$WEBSITE_HOST"

    fun endpoint(path: String) = URL("https://api.peerdesk.cn/api/v1$path")

    val transport = AccountTransport { custom, method, url, bearer, body ->
        check(!Looper.getMainLooper().isCurrentThread)
        Native.accountRequest(custom, method, url, bearer, body)
    }

    override fun call(method: String, path: String, body: JSONObject?, bearer: String?) =
        transport.call(method, path, body, bearer)
}

internal fun officialServer(server: String): Boolean {
    val raw = cleanServerInput(server).trim().lowercase()
    if (raw.isEmpty()) return true
    val host = raw.substringBefore(':').trimEnd().removeSuffix(".")
    val port = if (':' in raw) raw.substringAfter(':').trim().toIntOrNull() ?: return false else null
    return host == "signal.peerdesk.cn" && (port == null || port == 443)
}

internal fun invalidCustomAddress(server: String): Boolean {
    val raw = cleanServerInput(server).trim()
    if (officialServer(raw)) return true
    val bareV6 = raw.count { it == ':' } > 1 && !raw.startsWith('[')
    val authority = if (bareV6) "[$raw]" else raw
    val uri = try { java.net.URI("tcp://$authority") } catch (_: java.net.URISyntaxException) { return true }
    val host = uri.host?.lowercase()?.trimEnd('.') ?: return true
    return host == "peerdesk.cn" || host.endsWith(".peerdesk.cn") || uri.rawUserInfo != null || !uri.rawPath.isNullOrEmpty() ||
        uri.rawQuery != null || uri.rawFragment != null || authority.endsWith(':') ||
        (uri.port != -1 && uri.port !in 1..65535)
}

// Kept only in memory and bound to the exact signal endpoint selected during login.
internal class SelfHosted(val server: String, private val token: String, val expires: Long, private val origin: URL? = null, private val transport: AccountTransport = PeerDeskSite.transport) {
    init {
        require(!officialServer(server) && token.matches(Regex("s1[.][a-f0-9]{64}")))
    }

    fun request(now: Long, method: String, path: String, body: JSONObject?): JSONObject {
        if (now >= expires || origin == null) throw Unauthorized()
        if (method == "PUT" && path.substringBefore('?') == "/device/peers") body?.put("platform", "Android")
        return transport.customDevice(origin, token, method, path, body)
    }

    fun profile(user: String): Profile {
        val id = "local:" + listOf(server, origin.toString(), user).joinToString("\u0000")
        return Profile(id, user, java.util.UUID.randomUUID().toString(), null, "", "", this)
    }

    fun vault(server: String, now: Long): PasswordVault? = origin?.let {
        credential(server, now).takeIf(String::isNotEmpty)?.let { token -> transport.customVault(it, token) }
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

        fun login(server: String, origin: String, username: String, password: String, now: Long,
                  transport: AccountTransport = PeerDeskSite.transport): SelfHosted {
            require(!invalidCustomAddress(server) && username.isNotBlank() && password.isNotEmpty())
            val reply = transport.loginCustom(endpoint(origin), username.trim(), password)
            val seconds = reply.get("expires_in") as Int
            require(seconds in 1..86400)
            return SelfHosted(server, reply.get("token") as String, now + seconds * 1000L, endpoint(origin), transport)
        }
    }
}

internal val phonePattern = Regex("1[3-9][0-9]{9}")
internal data class AccountSnapshot(
    val peers: List<AccountPeer>, val version: String, val book: List<BookDevice>?, val lease: PeerLease?,
)
internal data class AccountPeer(val name: String, val platform: String, val code: String, val lastSeen: Long)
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
    val relayToken: String, private val signalPin: String, val custom: SelfHosted? = null,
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
    private val customTransport: AccountTransport = PeerDeskSite.transport,
) {
    @Volatile private var profile: Profile? = null
    fun currentProfile() = profile
    fun relayToken() = profile?.relayToken.orEmpty()
    private var access = ""
    @Volatile private var until = 0L
    fun nextRefresh() = (until - now() - if (profile?.custom == null) 30000L else 0L).coerceAtLeast(0L)

    fun methods() = Methods.parse(api.call("GET", "/auth/methods", null, null))

    @Synchronized fun sendSms(request: SmsRequest): SmsPrompt {
        check(profile == null)
        val response = api.call("POST", "/auth/sms/send", request.body(), null)
        return request.decode(response, now())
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

    @Synchronized fun loginCustom(endpoint: String, address: String, user: String, password: String): Profile {
        check(profile == null)
        val login = SelfHosted.login(endpoint, address, user, password, now(), customTransport)
        clear()
        until = login.expires
        return login.profile(user.trim()).also { profile = it }
    }

    @Synchronized fun deactivate() = clear()

    @Synchronized fun restore(): Profile? {
        profile?.custom?.let {
            if (now() >= it.expires) { clear(); throw Unauthorized() }
            return profile
        }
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
        if (owner.custom == null) profile = verifyProfile(authorized("GET", "/device/me"), owner.session)
    }

    private fun clear() {
        profile = null
        until = 0L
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
        profile?.custom?.let {
            try { return it.request(now(), method, path, body) }
            catch (e: Unauthorized) { clear(); throw e }
        }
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

    @Synchronized fun updateBook(owner: Profile, edit: BookDevice, delete: Boolean = false) {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        val result = authorized(if (delete) "DELETE" else "PUT", "/device/book/${edit.code}",
            if (delete) null else edit.body())
        check(result.get("ok") == true)
    }

    fun vault(owner: Profile) = PasswordVault { method, code, body ->
        synchronized(this) {
            if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
            authorized(method, "/device/passwords/$code", body)
        }
    }

    @Synchronized fun peerAccess(owner: Profile, code: String): PeerAccess {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        require(code.matches(Regex("[0-9]{9}")))
        val response = authorized("POST", "/device/peers/access", JSONObject().put("code", code))
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        return PeerAccess(owner.session, code, response.get("ticket") as String, response.get("fingerprint") as String)
    }

    @Synchronized fun peers(
        owner: Profile, name: String? = null, code: String = "", fingerprint: String = "",
        version: String? = null,
    ): AccountSnapshot {
        if (profile?.session != owner.session || profile?.id != owner.id) throw Unauthorized()
        require(code.isEmpty() || code.matches(Regex("[0-9]{9}")))
        val body = name?.let { JSONObject().put("name", it.trim().take(40).ifBlank { "Android" }).put("code", code) }
        if (fingerprint.isNotEmpty()) {
            require(body != null && code.isNotEmpty() && validPin(fingerprint))
            body.put("fingerprint", fingerprint)
        }
        val path = "/device/peers" + (version?.let { "?book_version=$it" } ?: "")
        val response = authorized(if (body == null) "GET" else "PUT", path, body)
        val next = response.get("book_version") as String
        require(next.matches(Regex("[0-9a-f]{64}")))
        val book = if (next == version) null else readBook(response, "book")
        val lease = if (fingerprint.isEmpty()) null else response.optJSONObject("host")?.let {
            val tickets = it.getJSONArray("tickets")
            PeerLease(tickets.get(0) as String, tickets.get(1) as String, it.getInt("remaining"))
        }
        val result = response.getJSONArray("devices")
        val peers = List(result.length()) {
            val d = result.getJSONObject(it)
            val peerCode = d.get("code") as String
            require(peerCode.isEmpty() || peerCode.matches(Regex("[0-9]{9}")))
            AccountPeer(d.get("name") as String, d.get("platform") as String, peerCode, d.getLong("last_seen"))
        }
        val visible = peers.filter { it.code.isNotEmpty() && it.code != code }
            .sortedByDescending { it.lastSeen }.distinctBy { it.code }
        return AccountSnapshot(visible, next, book, lease)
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

/** 为进行中的同账号会话再取一张授权。换了账号、对方换了身份、取不到时都是 null，不能拿去连别的设备。 */
internal fun freshGrant(current: PeerAccess?, profile: Profile?, fetch: (Profile, String) -> PeerAccess): PeerAccess? {
    if (current == null || profile == null || profile.session != current.session) return null
    return try {
        fetch(profile, current.code).takeIf { it.fingerprint == current.fingerprint && it.session == current.session }
    } catch (_: Exception) {
        null
    }
}
