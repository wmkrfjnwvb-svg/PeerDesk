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
import androidx.compose.foundation.clickable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle

private data class Permissions(val notify: Boolean, val requestNotify: Boolean)

private fun permissions(context: Context, activity: Activity?) = Permissions(
    notify = ShareService.notificationsVisible(context),
    requestNotify = Build.VERSION.SDK_INT >= 33 &&
        (!context.privacyChoices.getBoolean("notifyAsked", false) ||
            activity?.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS) == true) &&
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED,
)

/** 每次返回应用只刷新状态。只有用户点过确认按钮才允许启动系统授权界面。 */
@Composable
internal fun HostCard(server: String, inSettings: Boolean = false) {
    if (LocalActivityResultRegistryOwner.current == null) {
        HostPanel(HostStatus(), {}, {}, {}, inSettings = inSettings)
        return
    }
    val context = LocalContext.current
    val activity = androidx.activity.compose.LocalActivity.current
    val owner = LocalLifecycleOwner.current
    val state by ShareService.status.collectAsStateWithLifecycle()
    val inputReady by ShareInput.bound.collectAsStateWithLifecycle()
    var grants by remember { mutableStateOf(permissions(context, activity)) }
    var access by remember { mutableStateOf(false) }
    var confirm by remember { mutableStateOf(false) }
    var input by remember { mutableStateOf(false) }
    var request by remember { mutableStateOf<ShareRequest?>(null) }
    var failure by remember { mutableStateOf<Int?>(null) }
    var details by remember(state.phase) { mutableStateOf(state.phase == HostPhase.Waiting) }

    DisposableEffect(owner, context) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                grants = permissions(context, activity)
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
            if (!allowed) context.privacyChoices.edit().putBoolean("notifyAsked", true).apply()
            grants = permissions(context, activity)
            request = null
            if (pending.withNotification(allowed && grants.notify) == null) {
                failure = R.string.share_notify_needed
            } else confirm = true
        }
    }
    fun openSettings(intent: Intent) {
        runCatching { context.startActivity(intent) }.onFailure {
            failure = R.string.share_error
            confirm = false
        }
    }
    fun openNotifications() {
        openSettings(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName))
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
                grants = permissions(context, activity)
                input = false
                confirm = true
            }
        },
        showCode = { details = true },
        stop = ::stop,
        pending = request != null,
        failure = failure,
        onNotifications = ::openNotifications,
        inSettings = inSettings,
    )
    if (access && !state.active) {
        WorkspaceDialog(
            title = stringResource(R.string.privacy_input),
            confirmLabel = stringResource(R.string.privacy_allow),
            dismissLabel = stringResource(R.string.privacy_view),
            onDismiss = { access = false; input = false },
            onConfirm = {
                access = false
                openSettings(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            },
        ) {
            Text(stringResource(R.string.share_input_description))
            Text(stringResource(R.string.privacy_access))
        }
    } else if (confirm && !state.active) {
        val step = consentStep(input, inputReady, grants.requestNotify, grants.notify)
        WorkspaceDialog(
            title = stringResource(R.string.share_confirm),
            confirmLabel = stringResource(when (step) {
                HostConsent.InputSettings -> R.string.share_access_settings
                HostConsent.NotifySettings -> R.string.share_notify_settings
                HostConsent.NotifyPermission -> R.string.share_notify_request
                HostConsent.ScreenCapture -> R.string.share_continue
            }),
            dismissLabel = stringResource(R.string.share_cancel),
            onDismiss = { confirm = false },
            onConfirm = {
                when (step) {
                    HostConsent.InputSettings -> access = true
                    HostConsent.NotifySettings -> openNotifications()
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
            },
        ) {
            Text(stringResource(R.string.share_disclosure))
            val choice = ControlShape
            val colors = MaterialTheme.colorScheme
            Surface(shape = choice, color = feedbackColor(if (input) colors.primaryContainer else colors.background)) {
                Row(
                    Modifier.fillMaxWidth().clip(choice)
                        .toggleable(input, role = Role.Checkbox) { input = it }
                        .heightIn(min = 48.dp).padding(horizontal = 12.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Checkbox(input, onCheckedChange = null)
                    Text(stringResource(R.string.share_allow), style = MaterialTheme.typography.titleSmall)
                }
            }
            if (input) Text(stringResource(R.string.share_access_notice))
            val hint = when (step) {
                HostConsent.InputSettings -> R.string.share_access_needed
                HostConsent.NotifySettings, HostConsent.NotifyPermission -> R.string.share_notify_needed
                HostConsent.ScreenCapture -> null
            }
            if (hint != null) Text(
                stringResource(hint),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = colors.onSurface, style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
    if (details && state.phase == HostPhase.Waiting) {
        WorkspaceDialog(
            title = stringResource(R.string.share_waiting),
            confirmLabel = stringResource(R.string.share_hide),
            dismissLabel = stringResource(R.string.share_stop),
            onDismiss = { details = false },
            onConfirm = { details = false },
            onSecondary = ::stop,
            securePolicy = SecureFlagPolicy.SecureOn,
        ) {
            Text(stringResource(R.string.share_id))
            Text(formatCode(state.code), style = MaterialTheme.typography.headlineSmall, fontFamily = FontFamily.Monospace)
            Text(stringResource(R.string.share_password))
            Text(state.password, style = MaterialTheme.typography.headlineSmall, fontFamily = FontFamily.Monospace)
            Text(stringResource(R.string.share_hint))
        }
    }
}

@Composable
internal fun HostPanel(
    state: HostStatus,
    start: () -> Unit,
    showCode: () -> Unit,
    stop: () -> Unit,
    pending: Boolean = false,
    failure: Int? = null,
    onNotifications: () -> Unit = {},
    inSettings: Boolean = false,
) {
    val colors = MaterialTheme.colorScheme
    val backdrop = if (inSettings) colors.surface else colors.surfaceContainerLow
    val message = when (state.phase) {
        HostPhase.Idle -> failure ?: state.notice ?: R.string.share_intro
        HostPhase.Starting -> R.string.share_starting
        HostPhase.Waiting -> R.string.share_waiting
        HostPhase.Connected -> if (state.controls) R.string.share_controlled else R.string.share_connected
    }
    if (!state.active && state.phase == HostPhase.Idle && failure == null && state.notice == null) {
        Surface(modifier = Modifier.fillMaxWidth(), shape = PanelCorner, color = backdrop) {
            BoxWithConstraints(Modifier.fillMaxWidth().clickable(enabled = !pending, role = Role.Button,
                onClickLabel = stringResource(R.string.share_start), onClick = start).padding(horizontal = 14.dp, vertical = 10.dp)) {
                val small = maxWidth < 272.dp * LocalDensity.current.fontScale
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Icon(painterResource(R.drawable.ic_devices_outline), null, Modifier.size(22.dp), tint = colors.primary)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(stringResource(R.string.share_title), style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold)
                        Text(stringResource(if (small) R.string.share_start else R.string.pocket_share_notice),
                            color = if (small) colors.primary else colors.onSurfaceVariant,
                            style = MaterialTheme.typography.bodySmall)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        if (!small) Text(stringResource(R.string.share_start), color = colors.primary,
                            style = MaterialTheme.typography.labelLarge)
                        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(19.dp), tint = colors.primary)
                    }
                }
            }
        }
        return
    }
    Surface(
        modifier = Modifier.fillMaxWidth(), shape = PanelCorner,
        color = backdrop,
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Icon(painterResource(R.drawable.ic_devices_outline), null, Modifier.size(22.dp), tint = colors.primary)
                Text(
                    stringResource(R.string.share_title),
                    style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                )
            }
            Text(
                stringResource(message), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = when {
                    state.active -> colors.primary
                    message == R.string.share_error || message == R.string.share_permission_lost -> colors.error
                    else -> colors.onSurfaceVariant
                },
                style = MaterialTheme.typography.bodyMedium,
            )
            if (state.active) {
                if (state.acceptsInput) {
                    Text(
                        stringResource(R.string.share_control_hint), style = MaterialTheme.typography.bodyMedium,
                        color = colors.onSurfaceVariant,
                    )
                }
                if (state.phase == HostPhase.Waiting) {
                    PhoneButton(showCode, fullWidth = true, tone = PhoneButtonTone.Outline) {
                        Text(stringResource(R.string.share_credentials))
                    }
                }
                PhoneButton(stop, fullWidth = true, tone = PhoneButtonTone.Danger) {
                    Text(stringResource(R.string.share_stop))
                }
            } else {
                if (failure == R.string.share_notify_needed) {
                    TextButton(onNotifications, Modifier.fillMaxWidth()) { Text(stringResource(R.string.share_notify_settings)) }
                }
                PhoneButton(start, enabled = !pending, tone = PhoneButtonTone.Outline) {
                    Text(stringResource(R.string.share_start))
                }
            }
        }
    }
}
