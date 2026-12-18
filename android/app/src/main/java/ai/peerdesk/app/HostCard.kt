package ai.peerdesk.app

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle

private data class Permissions(val notify: Boolean, val requestNotify: Boolean)

private fun permissions(context: Context) = Permissions(
    notify = ShareService.notificationsVisible(context),
    requestNotify = Build.VERSION.SDK_INT >= 33 &&
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED,
)

/** 每次返回应用只刷新状态。只有用户点过确认按钮才允许启动系统授权界面。 */
@Composable
internal fun HostCard(server: String) {
    if (LocalActivityResultRegistryOwner.current == null) {
        HostPanel(HostStatus(), {}, {}, {})
        return
    }
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val state by ShareService.status.collectAsStateWithLifecycle()
    val inputReady by ShareInput.bound.collectAsStateWithLifecycle()
    var grants by remember { mutableStateOf(permissions(context)) }
    var confirm by remember { mutableStateOf(false) }
    var input by remember { mutableStateOf(false) }
    var request by remember { mutableStateOf<ShareRequest?>(null) }
    var failure by remember { mutableStateOf<Int?>(null) }
    var details by remember(state.phase) { mutableStateOf(state.phase == HostPhase.Waiting) }

    DisposableEffect(owner, context) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                grants = permissions(context)
                if (grants.notify && failure == R.string.share_notify_needed) failure = null
            }
        }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    val capture = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { response ->
        val data = response.data
        val pending = request
        if (pending?.step == HostConsent.ScreenCapture) {
            request = null
            val valid = pending.acceptsCapture(response.resultCode == Activity.RESULT_OK, data != null)
            failure = when {
                !valid || data == null -> R.string.share_screen_declined
                !ShareService.begin(context, pending.server, pending.control, data) -> R.string.share_error
                else -> null
            }
        }
    }
    fun requestCapture() {
        runCatching {
            val manager = context.getSystemService(MediaProjectionManager::class.java) ?: error("No projection service")
            // 触摸坐标只对整屏有效。服务仍会检查系统最终给出的捕获区域。
            val intent = if (Build.VERSION.SDK_INT >= 34) {
                manager.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
            } else manager.createScreenCaptureIntent()
            capture.launch(intent)
        }.onFailure {
            request = null
            failure = R.string.share_error
        }
    }
    val notify = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        val pending = request
        if (pending?.step == HostConsent.NotifyPermission) {
            grants = permissions(context)
            request = pending.withNotification(allowed && grants.notify)
            if (request == null) failure = R.string.share_notify_needed else requestCapture()
        }
    }
    fun openSettings(intent: Intent) {
        runCatching { context.startActivity(intent) }.onFailure {
            failure = R.string.share_error
            confirm = false
        }
    }
    fun stop() {
        details = false
        ShareService.end(context)
    }
    HostPanel(
        state,
        start = {
            if (request == null) {
                failure = null
                grants = permissions(context)
                input = false
                confirm = true
            }
        },
        showCode = { details = true },
        stop = ::stop,
    )
    if (!state.active) {
        failure?.let { Text(stringResource(it), color = MaterialTheme.colorScheme.error) }
        if (failure == R.string.share_notify_needed) {
            TextButton({
                openSettings(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName))
            }) { Text(stringResource(R.string.share_notify_settings)) }
        }
    }
    if (confirm && !state.active) {
        val step = consentStep(input, inputReady, grants.requestNotify, grants.notify)
        AlertDialog(
            onDismissRequest = { confirm = false },
            title = { Text(stringResource(R.string.share_confirm)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(stringResource(R.string.share_disclosure))
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 48.dp)
                            .toggleable(input, role = Role.Checkbox) { input = it },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Checkbox(input, onCheckedChange = null)
                        Spacer(Modifier.width(10.dp))
                        Text(stringResource(R.string.share_allow), style = MaterialTheme.typography.titleSmall)
                    }
                    if (input) Text(stringResource(R.string.share_access_notice))
                    if (step == HostConsent.InputSettings) Text(stringResource(R.string.share_access_needed))
                    if (!grants.notify) Text(stringResource(R.string.share_notify_needed))
                }
            },
            dismissButton = { TextButton({ confirm = false }) { Text(stringResource(R.string.share_cancel)) } },
            confirmButton = {
                Button({
                    when (step) {
                        HostConsent.InputSettings -> openSettings(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                        HostConsent.NotifySettings -> openSettings(
                            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                        )
                        HostConsent.NotifyPermission, HostConsent.ScreenCapture -> {
                            request = ShareRequest(server.trim(), input, step)
                            confirm = false
                            if (step == HostConsent.NotifyPermission && Build.VERSION.SDK_INT >= 33) {
                                runCatching { notify.launch(Manifest.permission.POST_NOTIFICATIONS) }.onFailure {
                                    request = null
                                    failure = R.string.share_notify_needed
                                }
                            } else requestCapture()
                        }
                    }
                }) {
                    Text(stringResource(when (step) {
                        HostConsent.InputSettings -> R.string.share_access_settings
                        HostConsent.NotifySettings -> R.string.share_notify_settings
                        else -> R.string.share_continue
                    }))
                }
            },
        )
    }
    if (details && state.phase == HostPhase.Waiting) {
        AlertDialog(
            properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
            onDismissRequest = { details = false },
            title = { Text(stringResource(R.string.share_waiting)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(stringResource(R.string.share_id))
                    Text(state.code, style = MaterialTheme.typography.headlineSmall, fontFamily = FontFamily.Monospace)
                    Text(stringResource(R.string.share_password))
                    Text(state.password, style = MaterialTheme.typography.headlineSmall, fontFamily = FontFamily.Monospace)
                    Text(stringResource(R.string.share_hint))
                }
            },
            confirmButton = { Button({ details = false }) { Text(stringResource(R.string.share_hide)) } },
            dismissButton = { TextButton(::stop) { Text(stringResource(R.string.share_stop)) } },
        )
    }
}

@Composable
private fun HostPanel(state: HostStatus, start: () -> Unit, showCode: () -> Unit, stop: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    OutlinedCard(Modifier.fillMaxWidth(), colors = CardDefaults.outlinedCardColors(containerColor = colors.surface)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Icon(painterResource(R.drawable.ic_desktop), null, tint = colors.primary)
                Text(stringResource(R.string.share_title), style = MaterialTheme.typography.titleMedium)
            }
            Text(stringResource(when (state.phase) {
                HostPhase.Idle -> state.notice ?: R.string.share_intro
                HostPhase.Starting -> R.string.share_starting
                HostPhase.Waiting -> R.string.share_waiting
                HostPhase.Connected -> if (state.controls) R.string.share_controlled else R.string.share_connected
            }), color = if (state.active) colors.primary else colors.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
            if (state.active) {
                if (state.acceptsInput) {
                    Text(stringResource(R.string.share_control_hint), style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant)
                }
                if (state.phase == HostPhase.Waiting) {
                    OutlinedButton(showCode, Modifier.fillMaxWidth()) { Text(stringResource(R.string.share_credentials)) }
                }
                Button(stop, Modifier.fillMaxWidth(), colors = ButtonDefaults.buttonColors(containerColor = colors.error)) {
                    Text(stringResource(R.string.share_stop))
                }
            } else {
                OutlinedButton(start, Modifier.fillMaxWidth()) { Text(stringResource(R.string.share_start)) }
            }
        }
    }
}
