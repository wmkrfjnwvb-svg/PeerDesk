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
    var local by mutableStateOf(runCatching {
        readBook(JSONObject(prefs.getString(LOCAL, null) ?: """{"devices":[]}"""))
    }.getOrDefault(emptyList()))
        private set
    var localLayout by mutableStateOf(readLayout(null).retain(local))
        private set
    var remoteLayout by mutableStateOf(DeviceOrganization())
        private set

    private fun layoutKey(user: Profile?) = if (user == null) "layout.local" else "layout.account." + profileKey(user.id)
    private fun readLayout(user: Profile?) = DeviceOrganization.decode(prefs.getString(layoutKey(user), null))

    fun organize(cloud: Boolean, layout: DeviceOrganization) {
        val user = if (cloud) owner ?: return else null
        if (cloud) remoteLayout = layout else localLayout = layout
        prefs.edit { putString(layoutKey(user), layout.encode()) }
    }

    var peers by mutableStateOf<List<AccountPeer>>(emptyList())
        private set
    var remote by mutableStateOf<List<BookDevice>?>(null)
        private set
    var owner by mutableStateOf<Profile?>(null)
        private set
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

    init {
        runRequest(R.string.account_expired) {
            try {
                owner = withContext(Dispatchers.IO) { client.restore() }
            } finally {
                restoring = false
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
    suspend fun refreshWhileActive(official: Boolean, host: HostStatus) {
        val sharing = official && ShareService.officialHost && host.phase == HostPhase.Waiting
        val code = if (sharing) host.code else ""
        if (!sharing) ShareService.lease(host, null)
        var updateAt = 0L
        while (currentCoroutineContext().isActive) {
            val current = owner ?: return
            if (busy) {
                delay(1000)
                continue
            }
            val report = official && SystemClock.elapsedRealtime() >= updateAt
            val wait = if (official) minOf(client.nextRefresh(), updateAt - SystemClock.elapsedRealtime())
                else client.nextRefresh()
            if (wait > 0) {
                delay(wait)
                continue
            }
            if (report) updateAt = SystemClock.elapsedRealtime() + 60000
            try {
                withContext(Dispatchers.IO) { client.restore() }
                if (report) {
                    var lease: PeerLease? = null
                    val others = withContext(Dispatchers.IO) {
                        client.reloadProfile(current)
                        client.peers(current, android.os.Build.MODEL, code, if (sharing) host.fingerprint else "") { lease = it }
                    }
                    if (owner?.session != current.session) return
                    if (sharing) ShareService.lease(host, lease)
                    peers = others
                    val devices = withContext(Dispatchers.IO) { client.book(current) }
                    if (!busy && owner?.session == current.session) {
                        remote = devices
                        remoteLayout = readLayout(current).retain(devices)
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Unauthorized) {
                if (owner?.session == current.session) forgetSession()
                return
            } catch (_: Exception) {
                // A missed presence update must not break a working connection.
            }
            if (owner?.session == current.session && !busy) owner = client.currentProfile()
            delay(1000)
        }
    }

    private fun forgetSession() {
        owner = null
        remote = null
        ShareService.lease(ShareService.status.value, null)
        peers = emptyList()
        remoteLayout = DeviceOrganization()
        issue = R.string.account_expired
    }

    fun sendSms(request: SmsRequest) {
        if (owner != null || methods?.sms != true || pending != null) return
        val current = sms
        if (current != null && request.phone != current.phone) return
        if (current is SmsChallenge && current.remaining(SystemClock.elapsedRealtime()) > 0) return
        runRequest(if (request.refreshOnly) R.string.account_captcha_load_failed else R.string.account_sms_failed) {
            sms = withContext(Dispatchers.IO) { client.sendSms(request) }
        }
    }

    fun verifySms(code: String) {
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
        if (owner != null || pending != null || busy || sms != null) return
        methods = null
        runRequest(R.string.account_unavailable) {
            methods = withContext(Dispatchers.IO) { client.methods() }
        }
    }

    fun start(open: (String) -> Unit) {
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
        owner = null
        remote = null
        ShareService.lease(ShareService.status.value, null)
        peers = emptyList()
        remoteLayout = DeviceOrganization()
        runRequest(R.string.account_logout_error) {
            withContext(Dispatchers.IO) { client.logout(current) }
        }
    }

    fun sync(edit: BookDevice? = null, delete: Boolean = false, newGroup: String? = null) {
        val current = owner ?: return
        runRequest(R.string.book_unavailable) {
            try {
                val devices = withContext(Dispatchers.IO) { client.book(current, edit, delete) }
                if (owner !== current) return@runRequest
                val layout = readLayout(current)
                val updated = if (edit != null && layout.group(newGroup) != null) layout.move(edit.code, newGroup) else layout
                organize(true, updated.retain(devices))
                remote = devices
                if (edit == null) peers = withContext(Dispatchers.IO) { client.peers(current) }
                owner = client.currentProfile()
            } catch (_: Unauthorized) {
                forgetSession()
            }
        }
    }

    fun editLocal(device: BookDevice, delete: Boolean, newGroup: String? = null) {
        local = local.edited(device, delete)
        val layout = if (localLayout.group(newGroup) != null) localLayout.move(device.code, newGroup) else localLayout
        val updated = layout.retain(local)
        if (updated != localLayout) organize(false, updated)
        prefs.edit { putString(LOCAL, writeBook(local).toString()) }
    }
}
