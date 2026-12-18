package ai.peerdesk.app

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private enum class Page(val title: Int) {
    Connect(R.string.tab_connect), Devices(R.string.tab_devices), Settings(R.string.tab_settings)
}

@Composable
internal fun HomeScreen(ui: UiState, vm: PeerDeskViewModel, account: AccountModel) {
    var page by rememberSaveable { mutableStateOf(Page.Connect) }
    var settings by rememberSaveable { mutableStateOf(SettingsTab.General) }
    var pending by remember(ui.profile) { mutableStateOf<DeviceAction?>(null) }
    val tool = ui.tool
    if (tool != null) {
        MobileToolsScreen(
            ui.server.trim(), ui.code, ui.password, tool.action == DeviceAction.Terminal,
            onAuthenticated = { vm.toolReady(tool) }, onClose = { vm.closeTool(tool) },
        )
        return
    }
    // 恢复账号之前不展示本地模式的密码，切换账号也不复用上一个人的表单。
    val profile = remember(account.owner?.id) { profileKey(account.owner?.id) }
    if (account.restoring || profile != ui.profile) {
        if (!account.restoring) LaunchedEffect(profile) { vm.bindProfile(profile) }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        return
    }
    fun launch(action: DeviceAction) {
        val selected = vm.ui.value
        if (canStartConnection(selected.code, selected.password)) vm.launchAction(action)
        else pending = action
    }
    BackHandler(page != Page.Connect && pending == null) { page = Page.Connect }
    pending?.let { action ->
        DevicePasswordDialog(action, ui, vm, { pending = null }) {
            pending = null
            vm.launchAction(action)
        }
    }
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            when (page) {
                Page.Connect -> ConnectScreen(ui, vm,
                    onAccount = { settings = SettingsTab.General; page = Page.Settings },
                    onNetwork = { settings = SettingsTab.Network; page = Page.Settings },
                    onAction = ::launch, host = { HostCard(ui.server) },
                )
                Page.Settings -> SettingsPage(ui, vm, account, settings, { settings = it })
                Page.Devices -> Devices(account, ui, choose = { code ->
                    vm.chooseBookDevice(code)
                    page = Page.Connect
                }, launch = { code, action ->
                    vm.chooseBookDevice(code)
                    launch(action)
                })
            }
        }
        val divider = MaterialTheme.colorScheme.outlineVariant
        val selectedNavColor = MaterialTheme.colorScheme.primary
        NavigationBar(
            containerColor = MaterialTheme.colorScheme.surface,
            tonalElevation = 0.dp,
            modifier = Modifier.drawWithContent {
                drawContent()
                drawLine(divider, start = androidx.compose.ui.geometry.Offset(0f, 0f), end = androidx.compose.ui.geometry.Offset(size.width, 0f), strokeWidth = 1.dp.toPx())
            },
        ) {
            Page.entries.forEach { item ->
                NavigationBarItem(page == item, { page = item }, icon = {
                    when (item) {
                        Page.Connect -> Icon(painterResource(R.drawable.ic_desktop), null, Modifier.size(22.dp))
                        Page.Devices -> Icon(painterResource(R.drawable.ic_devices_outline), null, Modifier.size(22.dp))
                        Page.Settings -> Icon(painterResource(R.drawable.ic_settings_outline), null, Modifier.size(22.dp))
                    }
                }, label = { Text(stringResource(item.title), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    colors = NavigationBarItemDefaults.colors(
                        selectedIconColor = selectedNavColor,
                        selectedTextColor = selectedNavColor,
                        indicatorColor = selectedNavColor.copy(alpha = 0.16f),
                        unselectedIconColor = MaterialTheme.colorScheme.onSurfaceVariant,
                        unselectedTextColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    ),
                    modifier = Modifier.heightIn(min = 64.dp))
            }
        }
    }
}

@Composable
internal fun AccountCard(model: AccountModel) {
    val context = LocalContext.current
    val current = model.owner
    val approval = model.pending
    val methods = model.methods
    LaunchedEffect(current, model.busy, approval) {
        if (!model.busy && current == null && approval == null && methods == null && model.issue == null) {
            model.discover()
        }
    }
    Surface(shape = MaterialTheme.shapes.large, border = thinBorder()) {
        Column(Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(stringResource(R.string.account), style = MaterialTheme.typography.titleLarge)
            if (model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            model.issue?.let { Text(stringResource(it), color = MaterialTheme.colorScheme.error) }
            when {
                current != null -> {
                    Text(current.name.ifBlank { current.id })
                    OutlinedButton(model::logout, enabled = !model.busy) { Text(stringResource(R.string.account_logout)) }
                }
                approval != null -> {
                    var code by remember(approval) { mutableStateOf("") }
                    Text(approval.prefix, fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.headlineMedium, color = MaterialTheme.colorScheme.primary)
                    Text(stringResource(R.string.account_prefix, approval.prefix))
                    OutlinedTextField(code, { if (it.length <= 8 && it.all { c -> c in '0'..'9' }) code = it },
                        Modifier.fillMaxWidth(), enabled = !model.busy, singleLine = true,
                        label = { Text(stringResource(R.string.account_code)) },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                        visualTransformation = PasswordVisualTransformation())
                    Row {
                        Button({ model.login(code) }, enabled = !model.busy && code.length == 8) {
                            Text(stringResource(R.string.account_login))
                        }
                        TextButton(model::cancel, enabled = !model.busy) { Text(stringResource(R.string.session_cancel)) }
                    }
                }
                else -> {
                    Text(stringResource(R.string.account_note), style = MaterialTheme.typography.bodyMedium)
                    if (methods != null) {
                        val label = when {
                            methods.sms && methods.wechat -> R.string.account_both
                            methods.sms -> R.string.account_sms
                            methods.wechat -> R.string.account_wechat
                            else -> null
                        }
                        if (label == null) Text(stringResource(R.string.account_disabled))
                        else Button({
                            model.start { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(it))) }
                        }, Modifier.fillMaxWidth(), enabled = !model.busy) { Text(stringResource(label)) }
                    }
                    TextButton(model::discover, enabled = !model.busy) {
                        Text(stringResource(if (methods == null) R.string.action_retry else R.string.account_refresh))
                    }
                }
            }
        }
    }
}

private data class Edit(val device: BookDevice? = null, val delete: Boolean = false)

@Composable
private fun Devices(
    model: AccountModel, ui: UiState, choose: (String) -> Unit, launch: (String, DeviceAction) -> Unit,
) {
    val owner = model.owner
    var cloud by remember(owner) { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var favorites by rememberSaveable { mutableStateOf(false) }
    var edit by remember(owner, cloud) { mutableStateOf<Edit?>(null) }
    val devices = if (cloud) model.remote.orEmpty() else model.local
    val ready = !cloud || (!model.busy && model.remote != null && model.issue == null)
    val filtered = remember(devices, query, favorites) { devices.visibleDevices(query, favorites) }
    fun change(d: BookDevice, remove: Boolean) {
        if (cloud) model.sync(d, remove) else model.editLocal(d, remove)
        edit = null
    }
    LaunchedEffect(cloud) { if (cloud && model.remote == null) model.sync() }
    LazyColumn(
        modifier = Modifier.safeDrawingPadding().imePadding().widthIn(max = 660.dp).fillMaxSize(),
        contentPadding = PaddingValues(start = 18.dp, top = 18.dp, end = 18.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.tab_devices), Modifier.weight(1f),
                    style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                if (cloud) IconButton({ model.sync() }, enabled = !model.busy) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.account_refresh))
                }
                Button({ edit = Edit() }, enabled = ready && devices.size < 200, shape = RoundedCornerShape(12.dp),
                    contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                    Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                    Spacer(Modifier.width(5.dp))
                    Text(stringResource(R.string.book_add), maxLines = 1)
                }
            }
        }
        if (owner != null) item {
            SectionTabs(listOf(R.string.device_local_list, R.string.book_remote), if (cloud) 1 else 0) {
                cloud = it == 1
            }
        }
        item {
            OutlinedTextField(query, { query = it.take(128) }, Modifier.fillMaxWidth(), singleLine = true,
                shape = RoundedCornerShape(13.dp),
                colors = OutlinedTextFieldDefaults.colors(unfocusedContainerColor = MaterialTheme.colorScheme.surface,
                    unfocusedBorderColor = MaterialTheme.colorScheme.outline.copy(alpha = .35f)),
                leadingIcon = { Icon(Icons.Default.Search, null) },
                trailingIcon = if (query.isNotEmpty()) {{
                    IconButton({ query = "" }) { Icon(Icons.Default.Close, stringResource(R.string.device_clear_search)) }
                }} else null,
                placeholder = { Text(stringResource(R.string.book_search), maxLines = 1, overflow = TextOverflow.Ellipsis) })
        }
        item {
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                FilterChip(!favorites, { favorites = false }, { Text(stringResource(R.string.device_all)) })
                FilterChip(favorites, { favorites = true }, { Text(stringResource(R.string.device_starred)) },
                    leadingIcon = { Icon(Icons.Default.Star, null, Modifier.size(16.dp)) })
                Text(stringResource(R.string.device_sort_count, filtered.size),
                    style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (cloud && model.busy) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
        if (cloud || model.issue == R.string.account_expired) model.issue?.let { issue ->
            item { Text(stringResource(issue), color = MaterialTheme.colorScheme.error) }
        }
        if (filtered.isEmpty() && ready) item {
            val (title, note) = when {
                query.isNotBlank() -> R.string.device_empty_search to R.string.device_search_note
                favorites -> R.string.device_no_favorites to R.string.device_star_note
                else -> R.string.device_empty_title to R.string.device_empty_note
            }
            Surface(shape = RoundedCornerShape(18.dp), border = thinBorder()) {
                Column(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 36.dp),
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    DeviceBadge(PeerOs.Unknown)
                    Text(stringResource(title), style = MaterialTheme.typography.titleMedium)
                    Text(stringResource(note), style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
                }
            }
        }
        items(filtered, key = { it.code }) { device ->
            val known = ui.recent.firstOrNull { it.matches(ui.server, device.code) }
            val os = known?.os ?: PeerOs.Unknown
            Surface(shape = RoundedCornerShape(18.dp), border = thinBorder()) {
                Column(Modifier.fillMaxWidth().padding(14.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Row(Modifier.weight(1f).clickable(onClickLabel = stringResource(R.string.recent_select)) {
                            choose(device.code)
                        }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            DeviceBadge(os)
                            Column(Modifier.weight(1f)) {
                                Text(device.name, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                                val caption = listOf(formatCode(device.code), os.caption).filter(String::isNotBlank).joinToString("  ·  ")
                                Text(caption, maxLines = 2, overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                        IconButton({ change(device.copy(favorite = !device.favorite), false) }, enabled = ready) {
                            Icon(Icons.Default.Star,
                                stringResource(if (device.favorite) R.string.book_unfavorite else R.string.book_favorite, device.name),
                                tint = if (device.favorite) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outline.copy(alpha = .48f))
                        }
                        Box {
                            var menu by remember { mutableStateOf(false) }
                            IconButton({ menu = true }) {
                                Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, device.name))
                            }
                            DropdownMenu(menu, { menu = false }, shape = RoundedCornerShape(14.dp),
                                containerColor = MaterialTheme.colorScheme.surface) {
                                ActionMenuItems { action -> menu = false; launch(device.code, action) }
                                DropdownMenuItem({ Text(stringResource(R.string.book_edit)) }, { menu = false; edit = Edit(device) },
                                    leadingIcon = { Icon(Icons.Default.Edit, null, Modifier.size(19.dp)) }, enabled = ready)
                                DropdownMenuItem({ Text(stringResource(R.string.book_delete), color = MaterialTheme.colorScheme.error) },
                                    { menu = false; edit = Edit(device, true) }, enabled = ready,
                                    leadingIcon = { Icon(Icons.Default.Delete, null, Modifier.size(19.dp), tint = MaterialTheme.colorScheme.error) })
                            }
                        }
                    }
                    DeviceActions({ action -> launch(device.code, action) })
                }
            }
        }
    }
    edit?.let { request ->
        DeviceDialog(request, devices, cloud, { edit = null }) { change(it, request.delete) }
    }
}

@Composable
private fun DeviceDialog(edit: Edit, list: List<BookDevice>, cloud: Boolean, dismiss: () -> Unit, save: (BookDevice) -> Unit) {
    val old = edit.device
    var code by remember { mutableStateOf(old?.code.orEmpty()) }
    var name by remember { mutableStateOf(old?.name.orEmpty()) }
    val duplicate = old == null && list.any { it.code == code }
    val valid = runCatching { BookDevice(code, name.trim(), old?.favorite ?: false) }.getOrNull()
    AlertDialog(onDismissRequest = dismiss, title = {
        Text(stringResource(when {
            edit.delete -> R.string.book_delete
            old == null -> R.string.book_add
            else -> R.string.book_edit
        }))
    }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(stringResource(if (cloud) R.string.book_cloud_note else R.string.book_note))
            if (edit.delete) Text("$name · ${formatCode(code)}")
            else {
                OutlinedTextField(code, { if (it.length <= 9 && it.all { c -> c in '0'..'9' }) code = it },
                    readOnly = old != null, isError = duplicate, singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    label = { Text(stringResource(R.string.connect_code)) })
                if (duplicate) Text(stringResource(R.string.book_duplicate), color = MaterialTheme.colorScheme.error)
                OutlinedTextField(name, { name = it }, singleLine = true, label = { Text(stringResource(R.string.book_name)) })
            }
        }
    }, confirmButton = {
        TextButton({ valid?.let(save) }, enabled = !duplicate && valid != null) {
            Text(stringResource(if (edit.delete) R.string.book_delete else R.string.book_save))
        }
    }, dismissButton = { TextButton(dismiss) { Text(stringResource(R.string.session_cancel)) } })
}


internal fun List<BookDevice>.visibleDevices(query: String, favorites: Boolean): List<BookDevice> {
    val name = query.trim()
    val code = name.filterNot { it.isWhitespace() || it == '-' }
    return filter { (!favorites || it.favorite) && (it.name.contains(name, true) ||
        (code.isNotBlank() && it.code.contains(code))) }.sortedByDescending { it.favorite }
}
