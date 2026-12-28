package ai.peerdesk.app

import android.content.Intent
import androidx.core.net.toUri
import androidx.compose.foundation.Image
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
                    Spacer(Modifier.align(Alignment.BottomCenter).fillMaxWidth(.8f).height(2.dp)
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
    // Let the heading and tabs move out of the way when the keyboard leaves only a few rows.
    val scroll = key(tab) { rememberScrollState() }
    Column(Modifier.safeDrawingPadding().imePadding().widthIn(max = 1060.dp).fillMaxSize()
        .verticalScroll(scroll).padding(horizontal = 16.dp)) {
        Text(stringResource(R.string.tab_settings), Modifier.padding(top = 12.dp, bottom = 6.dp),
            style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
        SectionTabs(SettingsTab.entries.map { it.label }, tab.ordinal) { select(SettingsTab.entries[it]) }
        key(tab) {
            Column(Modifier.fillMaxWidth().padding(vertical = 16.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)) {
                when (tab) {
                    SettingsTab.General -> {
                        AccountCard(account)
                        PreferenceCard(R.string.mobile_appearance) {
                            AppearanceSelector(ui.appearance, vm::theme)
                        }
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp)
                            .toggleable(ui.reduceMotion, role = Role.Switch, onValueChange = vm::setReduceMotion),
                            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Column(Modifier.weight(1f)) {
                                Text(stringResource(R.string.cloud_reduce_motion), style = MaterialTheme.typography.titleSmall)
                                Hint(stringResource(R.string.cloud_motion_note))
                            }
                            Switch(ui.reduceMotion, onCheckedChange = null)
                        }
                        PreferenceLink(R.drawable.ic_privacy_lock, R.string.mobile_credentials,
                            pluralStringResource(R.plurals.mobile_credential_count, vm.savedCount(), vm.savedCount())) {
                            select(SettingsTab.Phone)
                        }
                        PreferenceLink(R.drawable.ic_server, R.string.mobile_server_title,
                            ui.server.ifBlank { stringResource(R.string.connect_server_official) }) {
                            select(SettingsTab.Network)
                        }
                    }
                    SettingsTab.Phone -> {
                        HostCard(ui.server)
                        SavedPasswords(vm)
                        PreferenceCard(R.string.mobile_gestures) {
                            Hint(stringResource(R.string.connect_gestures))
                        }
                    }
                    SettingsTab.Network -> PreferenceCard(R.string.mobile_server_title) {
                        OutlinedTextField(ui.server, vm::setServer, Modifier.fillMaxWidth(), singleLine = true,
                            colors = workspaceFieldColors(),
                            shape = RoundedCornerShape(8.dp), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                            leadingIcon = { Icon(painterResource(R.drawable.ic_server), null, Modifier.size(20.dp)) },
                            label = { Text(stringResource(R.string.connect_server)) },
                            placeholder = { Text(stringResource(R.string.connect_server_hint)) })
                        Hint(stringResource(R.string.connect_server_note))
                        Hint(stringResource(R.string.mobile_server_save_note))
                        if (ui.server.isNotBlank()) OutlinedButton({ vm.setServer("") }) {
                            Text(stringResource(R.string.mobile_official_reset))
                        }
                    }
                    SettingsTab.About -> AboutApp(vm)
                }
            }
        }
    }
}

@Composable
private fun AppearanceSelector(current: Appearance, change: (Appearance) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val large = LocalDensity.current.fontScale > 1.3f
    val choices = listOf(Appearance.Light to R.string.mobile_light,
        Appearance.Dark to R.string.mobile_dark, Appearance.System to R.string.mobile_auto)
    FlowRow(Modifier.fillMaxWidth().selectableGroup().background(colors.surfaceContainerLow, RoundedCornerShape(10.dp))
        .padding(3.dp), maxItemsInEachRow = if (large) 1 else 3, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        for ((mode, label) in choices) {
            val active = mode == current
            Box(Modifier.weight(1f).clip(ControlShape)
                .background(feedbackColor(if (active) colors.surface else androidx.compose.ui.graphics.Color.Transparent))
                .border(1.dp, if (active) colors.outlineVariant else androidx.compose.ui.graphics.Color.Transparent, ControlShape)
                .selectable(active, role = Role.RadioButton) { change(mode) }
                .heightIn(min = 48.dp).padding(horizontal = 4.dp), contentAlignment = Alignment.Center) {
                Text(stringResource(label), style = MaterialTheme.typography.labelLarge, textAlign = TextAlign.Center,
                    color = if (active) colors.onSurface else colors.onSurfaceVariant,
                    fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium)
            }
        }
    }
}

@Composable
private fun PreferenceLink(icon: Int, title: Int, note: String, onClick: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    HorizontalDivider(color = colors.outlineVariant)
    Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(onClick = onClick),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Icon(painterResource(icon), null, Modifier.size(22.dp), tint = colors.onSurfaceVariant)
        Column(Modifier.weight(1f)) {
            Text(stringResource(title), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
            Hint(note)
        }
        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = colors.onSurfaceVariant)
    }
}

@Composable
private fun PreferenceCard(title: Int, body: @Composable ColumnScope.() -> Unit) {
    val icon = when (title) {
        R.string.mobile_server_title -> R.drawable.ic_server
        R.string.mobile_gestures -> R.drawable.ic_gestures
        R.string.mobile_credentials -> R.drawable.ic_privacy_lock
        else -> R.drawable.ic_settings_outline
    }
    val colors = MaterialTheme.colorScheme
    HorizontalDivider(color = colors.outlineVariant)
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(painterResource(icon), null, Modifier.size(22.dp), tint = colors.onSurfaceVariant)
            Text(stringResource(title), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
        }
        body()
    }
}

@Composable
private fun Hint(text: String) = Text(text, style = MaterialTheme.typography.bodySmall,
    color = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
private fun SavedPasswords(vm: PeerDeskViewModel) {
    var confirm by remember { mutableStateOf(false) }
    var count by remember { mutableIntStateOf(vm.savedCount()) }
    PreferenceCard(R.string.mobile_credentials) {
        Hint(pluralStringResource(R.plurals.mobile_credential_count, count, count))
        OutlinedButton({ confirm = true }, enabled = count > 0, shape = RoundedCornerShape(8.dp)) {
            Icon(painterResource(R.drawable.ic_privacy_lock), null, Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
            Text(stringResource(R.string.mobile_clear_credentials))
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
    val scope = rememberCoroutineScope()
    val version = remember(ctx) { ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName.orEmpty() }
    var checking by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<UpdateResult?>(null) }
    var browserFailed by remember { mutableStateOf(false) }
    fun open(url: String) {
        browserFailed = !vm.openPublicPage { ctx.startActivity(Intent(Intent.ACTION_VIEW, url.toUri())) }
    }
    Surface(Modifier.fillMaxWidth(), shape = ControlShape, color = MaterialTheme.colorScheme.surfaceContainerLow) {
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
            LinkRow(R.drawable.ic_visit, R.string.mobile_website, "peerdesk.ai") { open(PRODUCT_SITE) }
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
                    Button({ open(STABLE_RELEASE_PAGE) }, shape = RoundedCornerShape(8.dp)) {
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
