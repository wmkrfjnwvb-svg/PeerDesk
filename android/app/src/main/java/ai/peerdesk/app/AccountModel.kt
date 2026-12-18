package ai.peerdesk.app

import android.app.Application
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
private object AccountService {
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
    var remote by mutableStateOf<List<BookDevice>?>(null)
        private set
    var owner by mutableStateOf<Profile?>(null)
        private set
    var methods by mutableStateOf<Methods?>(null)
        private set
    var pending by mutableStateOf<Approval?>(null)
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
            } catch (_: Exception) {
                issue = error
            } finally {
                busy = false
            }
        }
    }

    fun discover() {
        if (owner != null || pending != null || busy) return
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
        runRequest(R.string.account_logout_error) {
            withContext(Dispatchers.IO) { client.logout(current) }
        }
    }

    fun sync(edit: BookDevice? = null, delete: Boolean = false) {
        val current = owner ?: return
        runRequest(R.string.book_unavailable) {
            try {
                remote = withContext(Dispatchers.IO) { client.book(current, edit, delete) }
            } catch (_: Unauthorized) {
                owner = null
                remote = null
                issue = R.string.account_expired
            }
        }
    }

    fun editLocal(device: BookDevice, delete: Boolean) {
        local = local.edited(device, delete)
        prefs.edit().putString(LOCAL, writeBook(local).toString()).apply()
    }
}
