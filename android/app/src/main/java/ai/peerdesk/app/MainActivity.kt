package ai.peerdesk.app

import android.os.Bundle
import android.os.Build
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.Image
import androidx.compose.ui.Alignment
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.ui.graphics.Color
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.fillMaxSize
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private var accepted by mutableStateOf(false)
    private var covered by mutableStateOf(false)
    private var addedSecureFlag = false
    private val account: AccountModel by viewModels()
    private val vm: PeerDeskViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(false)
        accepted = hasConsent
        enableEdgeToEdge()
        setContent {
            if (!accepted) {
                MaterialTheme(colorScheme = if (isSystemInDarkTheme()) PeerDeskDarkColors else PeerDeskLightColors) {
                    PrivacyWelcome {
                        privacyChoices.edit().putBoolean("accepted", true).apply()
                        accepted = true
                        vm.onForeground()
                    }
                }
                return@setContent
            }
            LaunchedEffect(Unit) {
                kotlinx.coroutines.withContext(Dispatchers.IO) { applicationContext.expireShares() }
            }
            val ui by vm.ui.collectAsStateWithLifecycle()
            val host by ShareService.status.collectAsStateWithLifecycle()
            val owner = account.owner?.session
            val official = officialServer(ui.server)
            LaunchedEffect(owner, official, host.code) {
                if (owner != null) repeatOnLifecycle(Lifecycle.State.STARTED) {
                    account.refreshWhileActive(official, if (ShareService.officialHost) host.code else "")
                }
            }
            val dark = when (ui.appearance) {
                Appearance.System -> isSystemInDarkTheme()
                Appearance.Light -> false
                Appearance.Dark -> true
            }
            DisposableEffect(dark) {
                val bars = androidx.core.view.WindowCompat.getInsetsController(window, window.decorView)
                bars.isAppearanceLightStatusBars = !dark
                bars.isAppearanceLightNavigationBars = !dark
                onDispose { }
            }
            val scheme = if (dark) PeerDeskDarkColors else PeerDeskLightColors
            MaterialTheme(colorScheme = scheme) {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    // 会话期间保持亮屏
                    DisposableEffect(ui.phase) {
                        if (ui.phase == Phase.Session) {
                            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        }
                        onDispose { window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
                    }
                    CompositionLocalProvider(LocalReduceMotion provides ui.reduceMotion) {
                        when (ui.phase) {
                            Phase.Connect -> HomeScreen(ui, vm, account)
                            Phase.Session -> SessionScreen(ui, vm)
                        }
                    }
                    if (covered) {
                        Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                            Box(contentAlignment = Alignment.Center) {
                                Image(painterResource(R.drawable.peerdesk_mark), null, Modifier.size(60.dp))
                            }
                        }
                    }
                }
            }
        }
    }

    // 遮挡最近任务中的设备信息和远程画面，不销毁表单或工具选择器的状态。
    override fun onPause() {
        covered = true
        addedSecureFlag = window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE == 0
        if (addedSecureFlag) window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        super.onPause()
    }

    override fun onResume() {
        super.onResume()
        if (accepted) vm.onForeground()
        // 文件选择器返回时，工具页的安全标志仍然有效。
        if (addedSecureFlag) window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
        addedSecureFlag = false
        covered = false
    }

    /** 第一版：离开应用就断开，回来重新连（连接页会写明）。 */
    override fun onStop() {
        if (accepted && !isChangingConfigurations) vm.onBackground()
        super.onStop()
    }
}

// Material 色彩角色在设备、远控和文件工具中共用。
internal val PeerDeskLightColors = lightColorScheme(
    primary = Color(0xFF2559DF), onPrimary = Color.White,
    primaryContainer = Color(0xFFEAF0FF), onPrimaryContainer = Color(0xFF2559DF),
    secondary = Color(0xFF606C7F), onSecondary = Color.White,
    secondaryContainer = Color(0xFFEAF0FF), onSecondaryContainer = Color(0xFF2559DF),
    tertiary = Color(0xFF925103),
    background = Color.White, onBackground = Color(0xFF181B23),
    surface = Color.White, onSurface = Color(0xFF181B23),
    surfaceContainerLow = Color(0xFFF6F7F9), surfaceContainer = Color(0xFFF6F7F9),
    surfaceContainerHigh = Color.White, surfaceContainerHighest = Color(0xFFF2F4F8),
    surfaceVariant = Color(0xFFF2F4F8), onSurfaceVariant = Color(0xFF606C7F),
    outline = Color(0xFF79859A), outlineVariant = Color(0xFFE5E8EE),
    error = Color(0xFFC33238), errorContainer = Color(0xFFFFE8EC), onErrorContainer = Color(0xFF862238),
)

internal val PeerDeskDarkColors = darkColorScheme(
    primary = Color(0xFF8CAAFF), onPrimary = Color(0xFF17191E),
    primaryContainer = Color(0xFF27365C), onPrimaryContainer = Color(0xFFB3C9FF),
    secondary = Color(0xFFABB2C0), onSecondary = Color(0xFF17191E),
    secondaryContainer = Color(0xFF27365C), onSecondaryContainer = Color(0xFFB3C9FF),
    tertiary = Color(0xFFF8B752),
    background = Color(0xFF17191E), onBackground = Color(0xFFF6F7FA),
    surface = Color(0xFF1E2128), onSurface = Color(0xFFF6F7FA),
    surfaceContainerLow = Color(0xFF111319), surfaceContainer = Color(0xFF242831),
    surfaceContainerHigh = Color(0xFF242831), surfaceContainerHighest = Color(0xFF292E38),
    surfaceVariant = Color(0xFF292E38), onSurfaceVariant = Color(0xFFABB2C0),
    outline = Color(0xFF8399B4), outlineVariant = Color(0xFF404654),
    error = Color(0xFFFF9996), errorContainer = Color(0xFF48202D), onErrorContainer = Color(0xFFFFCCD3),
)
