package ai.peerdesk.app

import android.app.Application
import androidx.core.content.edit
import android.content.Context
import android.os.SystemClock
import androidx.compose.runtime.*
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.*
import org.json.JSONObject

internal const val PEER_INTERVAL_MS = 2000L
private const val TOKEN = "sealed-refresh"
private const val LOCAL = "local-book"

// 同一进程中即使 Activity 重建，也共用串行的凭据轮换。
internal object AccountService {
    private var instance: AccountClient? = null

    @Synchronized fun get(app: Application): AccountClient {
        instance?.let { return it }
        val prefs = app.getSharedPreferences("peerdesk-account", Context.MODE_PRIVATE)
        return AccountClient(PeerDeskSite, {
            prefs.getString(TOKEN, null)?.let {
                SecretStore.decrypt(it, TOKEN) ?: run {
                    prefs.edit().remove(TOKEN).commit()
                    error("Keystore")
                }
            }
        }, { value ->
            val sealed = value?.let { checkNotNull(SecretStore.encrypt(it, TOKEN)) }
            check(prefs.edit().putString(TOKEN, sealed).commit())
        }, SystemClock::elapsedRealtime).also { instance = it }
    }
}

internal class AccountModel(app: Application) : AndroidViewModel(app) {
    private val client = AccountService.get(app)
    private val prefs = app.getSharedPreferences("peerdesk-devices", Context.MODE_PRIVATE)
    var local by mutableStateOf<List<BookDevice>>(emptyList())
        private set
    var localLayout by mutableStateOf(DeviceOrganization())
        private set
    var remoteLayout by mutableStateOf(DeviceOrganization())
        private set

    private fun localKey(user: Profile) = "$LOCAL." + profileKey(user.id)
    private fun layoutKey(user: Profile, cloud: Boolean) =
        (if (cloud) "layout.account." else "layout.local.") + profileKey(user.id)
    private fun readLayout(user: Profile, cloud: Boolean = true) =
        DeviceOrganization.decode(prefs.getString(layoutKey(user, cloud), null))

    fun organize(cloud: Boolean, layout: DeviceOrganization) {
        val user = owner ?: return
        if (cloud) {
            val updates = remote.orEmpty().withPeers(peers).mapNotNull { device ->
                val path = layout.pathNames(device.code)
                if (path == remoteLayout.pathNames(device.code)) null else device.copy(group = path)
            }
            if (updates.isNotEmpty()) {
                runRequest(R.string.book_unavailable) {
                    val version = bookVersion
                    val next = withContext(Dispatchers.IO) {
                        for (device in updates) client.updateBook(user, device)
                        client.peers(user, version = version)
                    }
                    if (owner?.session == user.session) {
                        prefs.edit { putString(layoutKey(user, true), layout.encode()) }
                        applySnapshot(user, next)
                    }
                }
                return
            }
            remoteLayout = layout
        } else localLayout = layout
        prefs.edit { putString(layoutKey(user, cloud), layout.encode()) }
    }

    private var bookVersion: String? = null
    var peers by mutableStateOf<List<AccountPeer>>(emptyList())
        private set
    var remote by mutableStateOf<List<BookDevice>?>(null)
        private set
    private var activeProfile by mutableStateOf<Profile?>(null)
    var owner: Profile?
        get() = activeProfile
        private set(value) {
            if (value?.session != activeProfile?.session) {
                peers = emptyList()
                remote = null
                bookVersion = null
                remoteLayout = DeviceOrganization()
                local = value?.let { user ->
                    val saved = prefs.getString(localKey(user), null) ?: return@let null
                    runCatching { readBook(JSONObject(saved)) }.getOrNull()
                }.orEmpty()
                localLayout = value?.let { readLayout(it, false).retain(local) } ?: DeviceOrganization()
            }
            activeProfile = value
        }
    var methods by mutableStateOf<Methods?>(null)
        private set
    var pending by mutableStateOf<Approval?>(null)
        private set
    var sms by mutableStateOf<SmsPrompt?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var issue by mutableStateOf<Int?>(null)
        private set

    var restoring by mutableStateOf(true)
        private set

    private val settings = app.getSharedPreferences("peerdesk", Context.MODE_PRIVATE)
    // null 为官方，空串为选择了自建但还没有提交地址。历史连接不能决定登录方式。
    private var loginServer by mutableStateOf(settings.getString("login-server", null))
    val server: String get() = loginServer.orEmpty()
    val selfHosted: Boolean get() = loginServer != null

    private fun rememberServer(value: String?) {
        loginServer = value
        settings.edit { putString("login-server", value) }
    }

    init {
        val current = client.currentProfile()
        val saved = app.getSharedPreferences("peerdesk-account", Context.MODE_PRIVATE).contains(TOKEN)
        if (current == null && !saved) {
            restoring = false
        } else if (current?.custom?.server == server && client.nextRefresh() > 0) {
            owner = current
            restoring = false
        } else runRequest(R.string.account_expired) {
            try {
                owner = withContext(Dispatchers.IO) {
                    val live = client.currentProfile()?.custom
                    if (live?.server == server || (live == null && !selfHosted)) client.restore()
                    else { client.deactivate(); null }
                }
            } finally {
                restoring = false
            }
        }
    }

    fun beginSelfHosted() = switchTo("")

    fun selectServer(address: String) {
        val next = cleanServerInput(address).trim()
        if (officialServer(next)) switchTo(null)
        else if (!invalidCustomAddress(next)) switchTo(next)
    }

    private fun switchTo(next: String?) {
        if (busy || loginServer == next) return
        val old = owner
        forgetSession()
        methods = null
        pending = null
        sms = null
        rememberServer(next)
        runRequest(R.string.account_logout_error) {
            withContext(Dispatchers.IO) {
                if (old != null) client.logout(old) else client.deactivate()
            }
        }
    }

    fun loginCustom(endpoint: String, address: String, username: String, password: String) {
        if (!selfHosted || busy || owner != null || invalidCustomAddress(endpoint)) return
        rememberServer(endpoint)
        runRequest(R.string.account_custom_failed) {
            owner = withContext(Dispatchers.IO) {
                client.loginCustom(endpoint, address, username, password)
            }
        }
    }

    suspend fun peerAccess(code: String): PeerAccess {
        val current = owner ?: throw Unauthorized()
        require(peers.any { it.code == code })
        val access = withContext(Dispatchers.IO) { client.peerAccess(current, code) }
        if (owner?.session != current.session) throw Unauthorized()
        return access
    }

    // Lifecycle foreground checks share the same serialized operation as book edits.
    suspend fun refreshWhileActive(endpoint: String, host: HostStatus) {
        if (endpoint.trim() != server) return
        val sharing = ShareService.hostServer == server && host.phase == HostPhase.Waiting
        val code = if (sharing) host.code else ""
        if (!sharing) ShareService.lease(host, null)
        var updateAt = 0L
        var peersAt = 0L
        while (currentCoroutineContext().isActive) {
            val current = owner ?: return
            if (busy) {
                delay(1000)
                continue
            }
            val now = SystemClock.elapsedRealtime()
            val report = now >= updateAt
            val wait = minOf(client.nextRefresh(), updateAt - now, peersAt - now)
            if (wait > 0) {
                delay(wait)
                continue
            }
            if (report) updateAt = SystemClock.elapsedRealtime() + 60000
            try {
                if (report || client.nextRefresh() <= 0) withContext(Dispatchers.IO) { client.restore() }
                if (report || now >= peersAt) {
                    val version = bookVersion
                    val snapshot = withContext(Dispatchers.IO) {
                        if (report) client.reloadProfile(current)
                        client.peers(current, if (report) android.os.Build.MODEL else null,
                            if (report) code else "", if (report && sharing) host.fingerprint else "", version)
                    }
                    if (owner?.session != current.session) return
                    if (report && sharing) ShareService.lease(host, snapshot.lease)
                    // 编辑已推进版本时，不得用在途的旧轮询覆盖它。
                    if (!busy && bookVersion == version) applySnapshot(current, snapshot)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Unauthorized) {
                if (owner?.session == current.session) forgetSession()
                return
            } catch (_: Exception) {
                // A missed presence update must not break a working connection.
            }
            if (owner?.session != current.session) return
            if (!busy) owner = client.currentProfile()
            peersAt = SystemClock.elapsedRealtime() + PEER_INTERVAL_MS
            if (client.nextRefresh() == 0L) delay(1000)
        }
    }

    private fun forgetSession() {
        if (owner != null && ShareService.status.value.phase != HostPhase.Idle) ShareService.end(getApplication())
        owner = null
        ShareService.lease(ShareService.status.value, null)
        issue = R.string.account_expired
    }

    fun sendSms(request: SmsRequest) {
        if (selfHosted || owner != null || methods?.sms != true || pending != null) return
        val current = sms
        if (current != null && request.phone != current.phone) return
        if (current is SmsChallenge && current.remaining(SystemClock.elapsedRealtime()) > 0) return
        runRequest(if (request.refreshOnly) R.string.account_captcha_load_failed else R.string.account_sms_failed) {
            sms = withContext(Dispatchers.IO) { client.sendSms(request) }
        }
    }

    fun verifySms(code: String) {
        if (selfHosted) return
        val current = sms as? SmsChallenge ?: return
        runRequest(R.string.account_sms_denied) {
            owner = withContext(Dispatchers.IO) { client.loginSms(current, code) }
            methods = null
            sms = null
        }
    }

    // 每次只允许一个账号操作。退出及切换账号时不能有旧账号请求在途。
    private fun runRequest(error: Int, action: suspend () -> Unit) {
        if (busy) return
        busy = true
        issue = null
        viewModelScope.launch {
            try {
                action()
            } catch (e: CancellationException) {
                throw e
            } catch (_: BookFull) {
                issue = R.string.book_limit
            } catch (_: TooManyRequests) {
                issue = R.string.account_rate_limited
            } catch (_: SecureConnectionFailed) {
                issue = if (error == R.string.account_logout_error) error else R.string.account_secure_failed
            } catch (_: Exception) {
                issue = error
            } finally {
                busy = false
            }
        }
    }

    fun discover() {
        if (selfHosted || owner != null || pending != null || busy || sms != null) return
        methods = null
        runRequest(R.string.account_unavailable) {
            methods = withContext(Dispatchers.IO) { client.methods() }
        }
    }

    fun start(open: (String) -> Unit) {
        if (selfHosted) return
        val available = methods ?: return
        if (busy || owner != null || pending != null || !(available.sms || available.wechat)) return
        issue = null
        try {
            val request = Approval()
            open(request.url)
            pending = request
        } catch (_: Exception) {
            issue = R.string.account_browser_error
        }
    }

    fun cancel() {
        if (!busy) {
            pending = null
            sms = null
            issue = null
        }
    }

    fun login(code: String) {
        if (selfHosted) return
        val approval = pending ?: return
        runRequest(R.string.account_denied) {
            owner = withContext(Dispatchers.IO) { client.login(approval, code) }
            methods = null
            pending = null
        }
    }

    fun logout() {
        val current = owner ?: return
        if (busy) return
        forgetSession()
        runRequest(R.string.account_logout_error) {
            withContext(Dispatchers.IO) { client.logout(current) }
        }
    }

    private fun applySnapshot(current: Profile, snapshot: AccountSnapshot) {
        if (peers != snapshot.peers) peers = snapshot.peers
        snapshot.book?.let { devices ->
            remoteLayout = readLayout(current).applyPaths(devices)
            remote = devices
            bookVersion = snapshot.version
        }
    }

    fun sync(edit: BookDevice? = null, delete: Boolean = false, newGroup: String? = null) {
        val current = owner ?: return
        runRequest(R.string.book_unavailable) {
            try {
                val version = bookVersion
                val snapshot = withContext(Dispatchers.IO) {
                    if (edit != null) {
                        val path = remoteLayout.path(newGroup ?: remoteLayout.members[edit.code]).map { it.name }
                        client.updateBook(current, edit.copy(group = path), delete)
                    }
                    client.peers(current, version = version)
                }
                if (owner?.session != current.session) return@runRequest
                applySnapshot(current, snapshot)
                owner = client.currentProfile()
            } catch (_: Unauthorized) {
                forgetSession()
            }
        }
    }

    fun editLocal(device: BookDevice, delete: Boolean, newGroup: String? = null) {
        val user = owner ?: return
        local = local.edited(device, delete)
        val layout = if (localLayout.group(newGroup) != null) localLayout.move(device.code, newGroup) else localLayout
        val updated = layout.retain(local)
        if (updated != localLayout) organize(false, updated)
        prefs.edit { putString(localKey(user), writeBook(local).toString()) }
    }
}
