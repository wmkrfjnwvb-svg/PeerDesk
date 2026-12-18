package ai.peerdesk.app

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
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
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            items.forEachIndexed { index, label ->
                val active = selected == index
                Box(Modifier.width(IntrinsicSize.Max).heightIn(min = 48.dp)
                    .selectable(active, role = Role.Tab) { select(index) }, contentAlignment = Alignment.Center) {
                    Text(stringResource(label), Modifier.padding(horizontal = 6.dp, vertical = 12.dp),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = if (active) FontWeight.Bold else FontWeight.Medium,
                        color = if (active) colors.primary else colors.onSurfaceVariant)
                    if (active) Spacer(Modifier.align(Alignment.BottomCenter).fillMaxWidth().height(3.dp)
                        .background(colors.primary, RoundedCornerShape(2.dp)))
                }
            }
        }
        HorizontalDivider(color = colors.outline.copy(alpha = .18f))
    }
}

@Composable
internal fun SettingsPage(
    ui: UiState, vm: PeerDeskViewModel, account: AccountModel, tab: SettingsTab, select: (SettingsTab) -> Unit,
) {
    Column(Modifier.safeDrawingPadding().imePadding().widthIn(max = 660.dp).fillMaxSize()
        .padding(horizontal = 18.dp)) {
        Text(stringResource(R.string.tab_settings), Modifier.padding(top = 20.dp, bottom = 10.dp),
            style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
        SectionTabs(SettingsTab.entries.map { it.label }, tab.ordinal) { select(SettingsTab.entries[it]) }
        key(tab) {
            Column(Modifier.fillMaxWidth().weight(1f).verticalScroll(rememberScrollState())
                .padding(vertical = 18.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                when (tab) {
                    SettingsTab.General -> {
                        AccountCard(account)
                        PreferenceCard(R.string.mobile_appearance) {
                            val labels = listOf(R.string.mobile_auto, R.string.mobile_light, R.string.mobile_dark)
                            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).selectableGroup(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Appearance.entries.forEachIndexed { index, mode ->
                                    FilterChip(ui.appearance == mode, { vm.theme(mode) },
                                        { Text(stringResource(labels[index])) })
                                }
                            }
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
                            shape = RoundedCornerShape(12.dp), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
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
private fun PreferenceCard(title: Int, body: @Composable ColumnScope.() -> Unit) {
    Surface(shape = RoundedCornerShape(18.dp), border = thinBorder()) {
        Column(Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(stringResource(title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            body()
        }
    }
}

@Composable
private fun Hint(text: String) = Text(text, style = MaterialTheme.typography.bodyMedium,
    color = MaterialTheme.colorScheme.onSurfaceVariant)

@Composable
private fun SavedPasswords(vm: PeerDeskViewModel) {
    var confirm by remember { mutableStateOf(false) }
    var count by remember { mutableIntStateOf(vm.savedCount()) }
    PreferenceCard(R.string.mobile_credentials) {
        Hint(stringResource(R.string.mobile_credential_count, count))
        OutlinedButton({ confirm = true }, enabled = count > 0, shape = RoundedCornerShape(12.dp)) {
            Icon(painterResource(R.drawable.ic_privacy_lock), null, Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
            Text(stringResource(R.string.mobile_clear_credentials))
        }
    }
    if (confirm) AlertDialog(onDismissRequest = { confirm = false },
        title = { Text(stringResource(R.string.mobile_clear_credentials)) },
        text = { Text(stringResource(R.string.mobile_clear_confirm)) },
        confirmButton = {
            TextButton({ vm.clearSavedPasswords(); count = vm.savedCount(); confirm = false }) {
                Text(stringResource(R.string.mobile_clear), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton({ confirm = false }) { Text(stringResource(R.string.session_cancel)) } })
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
        browserFailed = !vm.openPublicPage { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
    }
    Surface(Modifier.fillMaxWidth(), shape = RoundedCornerShape(18.dp), border = thinBorder()) {
        Column(Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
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
                    Button({ open(STABLE_RELEASE_PAGE) }, shape = RoundedCornerShape(12.dp)) {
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
