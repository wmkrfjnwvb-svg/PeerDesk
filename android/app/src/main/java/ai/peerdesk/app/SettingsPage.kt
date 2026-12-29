package ai.peerdesk.app

import android.content.Intent
import androidx.core.net.toUri
import androidx.compose.foundation.Image
import androidx.compose.foundation.Canvas
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.border
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

internal enum class SettingsTab(val label: Int) {
    General(R.string.mobile_settings_general), Phone(R.string.mobile_settings_device),
    Network(R.string.mobile_settings_network), About(R.string.mobile_settings_about)
}

@Composable
internal fun SectionTabs(items: List<Int>, selected: Int, select: (Int) -> Unit) {
    val colors = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth()) {
        FlowRow(Modifier.fillMaxWidth().selectableGroup(),
            maxItemsInEachRow = if (LocalDensity.current.fontScale > 1.2f) 2 else items.size,
            horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            items.forEachIndexed { index, label ->
                val active = selected == index
                Box(Modifier.weight(1f).heightIn(min = 48.dp)
                    .selectable(active, role = Role.Tab) { select(index) }, contentAlignment = Alignment.Center) {
                    Text(stringResource(label), Modifier.padding(vertical = 12.dp),
                        textAlign = TextAlign.Center, style = MaterialTheme.typography.titleSmall,
                        fontWeight = if (active) FontWeight.Bold else FontWeight.Medium,
                        color = if (active) colors.onPrimaryContainer else colors.onSurfaceVariant)
                    Spacer(Modifier.align(Alignment.BottomCenter).width(30.dp).height(3.dp)
                        .background(feedbackColor(if (active) colors.primary else androidx.compose.ui.graphics.Color.Transparent),
                            RoundedCornerShape(2.dp)))
                }
            }
        }
        HorizontalDivider(color = colors.outlineVariant)
    }
}

@Composable
internal fun SettingsPage(
    ui: UiState, vm: PeerDeskViewModel, account: AccountModel, tab: SettingsTab, select: (SettingsTab) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val scroll = key(tab) { rememberScrollState() }
    val focus = androidx.compose.ui.platform.LocalFocusManager.current
    val backdrop = if (colors.surface == colors.background) colors.surfaceContainerLow else colors.background
    BoxWithConstraints(Modifier.safeDrawingPadding().imePadding().fillMaxSize().background(backdrop),
        contentAlignment = Alignment.TopCenter) {
        // In landscape and with an IME, let the header scroll out of the way.
        val fixed = maxHeight >= 480.dp && LocalDensity.current.fontScale <= 1.35f
        @Composable fun heading() {
            Column(Modifier.fillMaxWidth().background(colors.surface).padding(horizontal = PhoneGutter)) {
                PhoneTitle(R.string.tab_settings, Modifier.padding(top = 18.dp, bottom = 6.dp))
                SectionTabs(SettingsTab.entries.map { it.label }, tab.ordinal) {
                    focus.clearFocus()
                    select(SettingsTab.entries[it])
                }
            }
        }
        Column(Modifier.widthIn(max = 760.dp).fillMaxSize()) {
            if (fixed) heading()
            Column(Modifier.fillMaxWidth().weight(1f).verticalScroll(scroll)) {
                if (!fixed) heading()
                Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 16.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    key(tab) {
                        when (tab) {
                            SettingsTab.General -> {
                                SettingGroup { AccountCard(account) { select(SettingsTab.Network) } }
                                SettingGroup {
                                    PhoneSection(R.string.mobile_appearance, Modifier.padding(top = 10.dp, bottom = 12.dp))
                                    AppearanceSelector(ui.appearance, vm::theme)
                                    Spacer(Modifier.height(12.dp))
                                    HorizontalDivider(color = colors.outlineVariant)
                                    Row(Modifier.fillMaxWidth().heightIn(min = 66.dp)
                                        .toggleable(ui.reduceMotion, role = Role.Switch, onValueChange = vm::setReduceMotion)
                                        .padding(vertical = 8.dp),
                                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                            Text(stringResource(R.string.cloud_reduce_motion), style = MaterialTheme.typography.titleSmall)
                                            Hint(stringResource(R.string.cloud_motion_note))
                                        }
                                        Switch(ui.reduceMotion, onCheckedChange = null,
                                            colors = SwitchDefaults.colors(uncheckedBorderColor = Color.Transparent,
                                                uncheckedTrackColor = colors.onSurfaceVariant.copy(alpha = .38f),
                                                uncheckedThumbColor = Color.White))
                                    }
                                }
                                SettingGroup {
                                    val count = vm.savedCount()
                                    PreferenceLink(R.drawable.ic_privacy_lock, R.string.mobile_credentials,
                                        pluralStringResource(R.plurals.device_sort_count, count, count)) { select(SettingsTab.Phone) }
                                    HorizontalDivider(Modifier.padding(start = 32.dp), color = colors.outlineVariant)
                                    PreferenceLink(R.drawable.ic_server, R.string.mobile_server_title,
                                        ui.server.ifBlank { stringResource(R.string.official_signal_host) }) { select(SettingsTab.Network) }
                                }
                            }
                            SettingsTab.Phone -> {
                                HostCard(ui.server, inSettings = true)
                                SavedPasswords(vm)
                                GestureReference()
                            }
                            SettingsTab.Network -> SettingGroup {
                                PhoneSection(R.string.mobile_server_title, Modifier.padding(vertical = 12.dp))
                                OutlinedTextField(ui.server, vm::setServer, Modifier.fillMaxWidth(), singleLine = true,
                                    colors = workspaceFieldColors(), shape = RoundedCornerShape(12.dp),
                                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                                    leadingIcon = { Icon(painterResource(R.drawable.ic_server), null, Modifier.size(20.dp)) },
                                    label = { Text(stringResource(R.string.connect_server)) },
                                    placeholder = { Text(stringResource(R.string.official_signal_host)) })
                                Spacer(Modifier.height(12.dp))
                                Hint(stringResource(R.string.connect_server_note))
                                Spacer(Modifier.height(6.dp))
                                Hint(stringResource(R.string.mobile_server_save_note))
                                if (ui.server.isNotBlank()) TextButton({ vm.setServer("") }, Modifier.heightIn(min = 48.dp)) {
                                    Text(stringResource(R.string.mobile_official_reset))
                                } else Spacer(Modifier.height(12.dp))
                                if (!officialServer(ui.server)) key(ui.server.trim()) { CustomSignIn(ui.server.trim(), vm) }
                            }
                            SettingsTab.About -> AboutApp(vm)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingGroup(content: @Composable ColumnScope.() -> Unit) {
    Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.surface, shape = PanelCorner) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp), content = content)
    }
}

@Composable
private fun AppearanceSelector(current: Appearance, change: (Appearance) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val large = LocalDensity.current.fontScale > 1.3f
    val choices = listOf(Appearance.Light to R.string.mobile_light,
        Appearance.Dark to R.string.mobile_dark, Appearance.System to R.string.mobile_auto)
    FlowRow(Modifier.fillMaxWidth().selectableGroup(), maxItemsInEachRow = if (large) 1 else 3,
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        for ((mode, label) in choices) {
            val active = mode == current
            val target = Modifier.weight(1f).clip(ControlShape)
                .selectable(active, role = Role.RadioButton) { change(mode) }.heightIn(min = 48.dp)
            val ink = feedbackColor(if (active) colors.primary else colors.onSurfaceVariant)
            @Composable fun title() {
                Text(stringResource(label), style = MaterialTheme.typography.labelLarge, textAlign = TextAlign.Center,
                    color = ink, fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium)
            }
            if (large) {
                Row(target, verticalAlignment = Alignment.CenterVertically) {
                    RadioButton(selected = active, onClick = null)
                    Spacer(Modifier.width(10.dp))
                    title()
                }
            } else Column(target, horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp)) {
                val frame = RoundedCornerShape(11.dp)
                Box(Modifier.widthIn(max = 122.dp).fillMaxWidth().aspectRatio(1.51f).clip(frame)
                    .background(feedbackColor(if (active) colors.primaryContainer else colors.surfaceContainerLow))
                    .border(if (active) 1.8.dp else 1.dp, if (active) colors.primary else colors.outlineVariant, frame)
                    .padding(5.dp)) {
                    AppearanceSample(mode)
                }
                title()
            }
        }
    }
}

@Composable
private fun AppearanceSample(mode: Appearance) {
    Canvas(Modifier.fillMaxSize()) {
        val unit = size.width / 90f
        scale(unit, pivot = Offset.Zero) {
            fun preview(dark: Boolean) {
                val sheet = if (dark) Color(0xFF242B3A) else Color.White
                val rail = if (dark) Color(0xFF424B5E) else Color(0xFFE8ECF4)
                val line = if (dark) Color(0xFF929CB3) else Color(0xFFB9C3D8)
                val accent = if (dark) Color(0xFF95B5FF) else Color(0xFF3367EE)
                drawRoundRect(sheet, Offset.Zero, Size(90f, 54f), CornerRadius(7f))
                drawRoundRect(rail, Offset(3f, 4f), Size(16f, 46f), CornerRadius(4f))
                drawRoundRect(accent, Offset(6f, 10f), Size(10f, 6f), CornerRadius(2f))
                drawRoundRect(line, Offset(26f, 11f), Size(28f, 4f), CornerRadius(2f))
                drawRoundRect(rail, Offset(26f, 22f), Size(55f, 11f), CornerRadius(3f))
                drawRoundRect(accent, Offset(64f, 23.5f), Size(15f, 8f), CornerRadius(2f))
                drawRoundRect(line, Offset(26f, 40f), Size(35f, 3f), CornerRadius(1.5f))
            }
            if (mode == Appearance.System) {
                clipRect(0f, 0f, 45f, 54f) { preview(false) }
                clipRect(45f, 0f, 90f, 54f) { preview(true) }
            } else preview(mode == Appearance.Dark)
        }
    }
}

@Composable
private fun PreferenceLink(icon: Int, title: Int, note: String, onClick: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth().heightIn(min = 58.dp).clickable(role = Role.Button, onClick = onClick)
        .padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Icon(painterResource(icon), null, Modifier.size(21.dp), tint = colors.onSurfaceVariant)
        FlowRow(Modifier.weight(1f), horizontalArrangement = Arrangement.SpaceBetween,
            itemVerticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(title), Modifier.padding(end = 10.dp), style = MaterialTheme.typography.titleSmall)
            Hint(note)
        }
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(18.dp), tint = colors.onSurfaceVariant)
    }
}

@Composable
private fun GestureReference() {
    val colors = MaterialTheme.colorScheme
    val rows = listOf(
        R.string.pocket_gesture_tap to R.string.pocket_gesture_tap_value,
        R.string.pocket_gesture_hold to R.string.pocket_gesture_hold_value,
        R.string.pocket_gesture_drag to R.string.pocket_gesture_drag_value,
        R.string.pocket_gesture_pan to R.string.pocket_gesture_pan_value,
        R.string.pocket_gesture_scroll to R.string.pocket_gesture_scroll_value,
        R.string.pocket_gesture_zoom to R.string.pocket_gesture_zoom_value,
        R.string.pocket_gesture_mouse to R.string.pocket_gesture_mouse_value,
    )
    SettingGroup {
        PhoneSection(R.string.mobile_gestures, Modifier.padding(vertical = 10.dp))
        rows.forEachIndexed { index, (gesture, action) ->
            if (index > 0) HorizontalDivider(color = colors.outlineVariant)
            FlowRow(Modifier.fillMaxWidth().heightIn(min = 42.dp).padding(vertical = 9.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                itemVerticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(action), Modifier.padding(end = 12.dp), style = MaterialTheme.typography.bodyMedium)
                Text(stringResource(gesture), style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun Hint(text: String) = Text(text, style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp),
    color = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
private fun SavedPasswords(vm: PeerDeskViewModel) {
    var confirm by remember { mutableStateOf(false) }
    var count by remember { mutableIntStateOf(vm.savedCount()) }
    val colors = MaterialTheme.colorScheme
    SettingGroup {
        Row(Modifier.fillMaxWidth().heightIn(min = 68.dp).padding(vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Icon(painterResource(R.drawable.ic_privacy_lock), null, Modifier.size(21.dp), tint = colors.onSurfaceVariant)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(stringResource(R.string.mobile_credentials), style = MaterialTheme.typography.titleSmall)
                Hint(pluralStringResource(R.plurals.mobile_credential_count, count, count))
            }
            if (count > 0) TextButton({ confirm = true }, Modifier.heightIn(min = 48.dp)) {
                Text(stringResource(R.string.mobile_clear), color = colors.error)
            }
        }
    }
    if (confirm) WorkspaceDialog(
        title = stringResource(R.string.mobile_clear_credentials),
        confirmLabel = stringResource(R.string.mobile_clear),
        onDismiss = { confirm = false },
        onConfirm = { vm.clearSavedPasswords(); count = vm.savedCount(); confirm = false },
        destructive = true,
    ) { Text(stringResource(R.string.mobile_clear_confirm)) }
}

@Composable
private fun AboutApp(vm: PeerDeskViewModel) {
    val ctx = LocalContext.current
    val activity = androidx.activity.compose.LocalActivity.current
    var privacy by remember { mutableStateOf(false) }
    if (privacy) PrivacyDetails(onDismiss = { privacy = false }, withdraw = {
        ctx.privacyChoices.edit().clear().putBoolean("accepted", false).apply()
        ShareService.end(ctx)
        activity?.finishAffinity()
    })
    val scope = rememberCoroutineScope()
    val version = remember(ctx) { ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName.orEmpty() }
    var checking by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<UpdateResult?>(null) }
    var browserFailed by remember { mutableStateOf(false) }
    fun open(url: String) {
        browserFailed = !vm.openPublicPage { ctx.startActivity(Intent(Intent.ACTION_VIEW, url.toUri())) }
    }
    Surface(Modifier.fillMaxWidth(), shape = PanelCorner, color = MaterialTheme.colorScheme.surface) {
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Image(painterResource(R.drawable.peerdesk_mark), null, Modifier.size(52.dp))
                Column {
                    Text(stringResource(R.string.app_name), style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.SemiBold)
                    Hint(version)
                }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outline.copy(alpha = .18f))
            LinkRow(R.drawable.ic_privacy_lock, R.string.privacy_policy) { privacy = true }
            HorizontalDivider(color = MaterialTheme.colorScheme.outline.copy(alpha = .18f))
            LinkRow(R.drawable.ic_visit, R.string.mobile_website, PeerDeskSite.WEBSITE_HOST) {
                open(PeerDeskSite.WEBSITE)
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outline.copy(alpha = .18f))
            LinkRow(R.drawable.ic_upgrade, if (checking) R.string.mobile_checking else R.string.mobile_check,
                enabled = !checking) {
                checking = true
                result = null
                browserFailed = false
                scope.launch {
                    try {
                        result = withContext(Dispatchers.IO) { checkAndroidRelease(version) }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        result = UpdateResult.Unavailable
                    } finally {
                        checking = false
                    }
                }
            }
            if (checking) LinearProgressIndicator(Modifier.fillMaxWidth())
            when (val status = result) {
                null -> Hint(stringResource(R.string.mobile_release_note))
                UpdateResult.Unpublished -> Hint(stringResource(R.string.mobile_release_missing))
                UpdateResult.Current -> Hint(stringResource(R.string.mobile_release_current))
                UpdateResult.Unavailable -> Hint(stringResource(R.string.mobile_release_error))
                is UpdateResult.Newer, UpdateResult.Unknown -> {
                    val known = status as? UpdateResult.Newer
                    Hint(if (known == null) stringResource(R.string.mobile_release_unknown)
                        else stringResource(R.string.mobile_release_available, known.version))
                    PhoneButton({ open(STABLE_RELEASE_PAGE) }) {
                        Text(stringResource(if (known == null) R.string.mobile_release_view else R.string.mobile_release_get))
                    }
                }
            }
            if (browserFailed) Text(stringResource(R.string.account_browser_error),
                color = MaterialTheme.colorScheme.error)
        }
    }
}

@Composable
private fun LinkRow(icon: Int, title: Int, detail: String? = null, enabled: Boolean = true, onClick: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(10.dp))
        .clickable(enabled = enabled, role = Role.Button, onClick = onClick).padding(vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(icon), null, Modifier.size(22.dp), tint = colors.primary)
        Text(stringResource(title), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
        detail?.let { Hint(it) }
    }
}
