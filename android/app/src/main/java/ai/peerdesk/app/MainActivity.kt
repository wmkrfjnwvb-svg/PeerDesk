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
import android.view.KeyEvent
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
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.fillMaxSize
import androidx.lifecycle.compose.collectAsStateWithLifecycle

class MainActivity : ComponentActivity() {
    private var covered by mutableStateOf(false)
    private var addedSecureFlag = false
    private val account: AccountModel by viewModels()
    private val vm: PeerDeskViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(false)
        enableEdgeToEdge()
        setContent {
            val ui by vm.ui.collectAsStateWithLifecycle()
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
                    when (ui.phase) {
                        Phase.Connect -> HomeScreen(ui, vm, account)
                        Phase.Session -> SessionScreen(ui, vm)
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
        vm.onForeground()
        // 文件选择器返回时，工具页的安全标志仍然有效。
        if (addedSecureFlag) window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
        addedSecureFlag = false
        covered = false
    }

    /** 第一版：离开应用就断开，回来重新连（连接页会写明）。 */
    override fun onStop() {
        if (!isChangingConfigurations) vm.onBackground()
        super.onStop()
    }

    /** 外接键盘：直接转给核心；系统键（返回、音量等）和核心不认识的键走系统默认。 */
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (vm.sessionActive && event.keyCode !in SYSTEM_KEYS &&
            (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP)
        ) {
            if (vm.hardwareKey(event.keyCode, event.action == KeyEvent.ACTION_DOWN, event.downTime)) return true
        }
        return super.dispatchKeyEvent(event)
    }

    private companion object {
        val SYSTEM_KEYS = setOf(
            KeyEvent.KEYCODE_BACK, KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE, KeyEvent.KEYCODE_POWER, KeyEvent.KEYCODE_HOME,
            KeyEvent.KEYCODE_APP_SWITCH, KeyEvent.KEYCODE_SLEEP, KeyEvent.KEYCODE_WAKEUP,
        )
    }
}

// Material 色彩角色在设备、远控和文件工具中共用。
internal val PeerDeskLightColors = lightColorScheme(
    primary = Color(0xFF006572), onPrimary = Color.White,
    primaryContainer = Color(0xFFDCF2F2), onPrimaryContainer = Color(0xFF005764),
    secondary = Color(0xFF526469), onSecondary = Color.White,
    secondaryContainer = Color(0xFFDCF2F2), onSecondaryContainer = Color(0xFF005764),
    tertiary = Color(0xFF925103),
    background = Color.White, onBackground = Color(0xFF152629),
    surface = Color.White, onSurface = Color(0xFF152629),
    surfaceContainerLow = Color(0xFFF3F6F6), surfaceContainer = Color(0xFFF3F6F6),
    surfaceContainerHigh = Color.White, surfaceContainerHighest = Color(0xFFE8EEEE),
    surfaceVariant = Color(0xFFE8EEEE), onSurfaceVariant = Color(0xFF526469),
    outline = Color(0xFF77889D), outlineVariant = Color(0xFFDCE5E5),
    error = Color(0xFFB62C43), errorContainer = Color(0xFFFFE8EC), onErrorContainer = Color(0xFF862238),
)

internal val PeerDeskDarkColors = darkColorScheme(
    primary = Color(0xFF70D9DE), onPrimary = Color(0xFF10191B),
    primaryContainer = Color(0xFF173E43), onPrimaryContainer = Color(0xFF8BE1E4),
    secondary = Color(0xFFAFC4C6), onSecondary = Color(0xFF10191B),
    secondaryContainer = Color(0xFF173E43), onSecondaryContainer = Color(0xFF8BE1E4),
    tertiary = Color(0xFFFBC17A),
    background = Color(0xFF10191B), onBackground = Color(0xFFECF4F4),
    surface = Color(0xFF172326), onSurface = Color(0xFFECF4F4),
    surfaceContainerLow = Color(0xFF1B292B), surfaceContainer = Color(0xFF1E2D30),
    surfaceContainerHigh = Color(0xFF1E2D30), surfaceContainerHighest = Color(0xFF2A4043),
    surfaceVariant = Color(0xFF2A4043), onSurfaceVariant = Color(0xFFAFC4C6),
    outline = Color(0xFF8399B4), outlineVariant = Color(0xFF304346),
    error = Color(0xFFFFA1AC), errorContainer = Color(0xFF48202D), onErrorContainer = Color(0xFFFFCCD3),
)
