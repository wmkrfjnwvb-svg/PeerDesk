package ai.peerdesk.app

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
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
    var page by remember { mutableStateOf(Page.Connect) }
    BackHandler(page != Page.Connect) { page = Page.Connect }
    Column(Modifier.fillMaxSize()) {
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            when (page) {
                Page.Connect -> ConnectScreen(ui, vm) { page = Page.Settings }
                Page.Settings -> Column(
                    Modifier.safeDrawingPadding().widthIn(max = 540.dp).fillMaxWidth()
                        .verticalScroll(rememberScrollState()).padding(20.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    Text(stringResource(page.title), style = MaterialTheme.typography.headlineSmall)
                    AccountCard(account)
                    ConnectionOptions(ui, vm)
                    if (ui.recent.isNotEmpty()) RecentDevicesView(ui.recent, {
                        vm.chooseRecent(it)
                        page = Page.Connect
                    }, vm::removeRecent)
                }
                Page.Devices -> Devices(account) { code ->
                    vm.chooseBookDevice(code)
                    page = Page.Connect
                }
            }
        }
        val divider = MaterialTheme.colorScheme.outlineVariant
        val selectedNavColor = if (isSystemInDarkTheme()) Color(0xFF80B3FF) else Color(0xFF1968E8)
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
private fun AccountCard(model: AccountModel) {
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
private fun Devices(model: AccountModel, choose: (String) -> Unit) {
    val owner = model.owner
    var cloud by remember(owner) { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    var edit by remember(owner, cloud) { mutableStateOf<Edit?>(null) }
    val devices = if (cloud) model.remote.orEmpty() else model.local
    val ready = !cloud || (!model.busy && model.remote != null && model.issue == null)
    val filtered = devices.filter { it.name.contains(query.trim(), true) || it.code.contains(query.trim()) }
        .sortedByDescending { it.favorite }
    fun change(d: BookDevice, remove: Boolean) {
        if (cloud) model.sync(d, remove) else model.editLocal(d, remove)
        edit = null
    }
    LaunchedEffect(cloud) { if (cloud) model.sync() }
    Column(Modifier.safeDrawingPadding().widthIn(max = 540.dp).fillMaxSize().padding(horizontal = 20.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(top = 12.dp)) {
            Text(stringResource(R.string.tab_devices), Modifier.weight(1f), style = MaterialTheme.typography.headlineSmall)
            if (cloud) IconButton({ model.sync() }, enabled = !model.busy) {
                Icon(Icons.Default.Refresh, stringResource(R.string.account_refresh))
            }
            FilledTonalButton({ edit = Edit() }, enabled = ready && devices.size < 200) {
                Text(stringResource(R.string.book_add))
            }
        }
        if (owner != null) Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            FilterChip(!cloud, { cloud = false }, { Text(stringResource(R.string.book_local)) })
            FilterChip(cloud, { cloud = true }, { Text(stringResource(R.string.book_remote)) })
        }
        if (cloud && model.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        if (cloud || model.issue == R.string.account_expired) model.issue?.let {
            Text(stringResource(it), color = MaterialTheme.colorScheme.error)
        }
        OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), singleLine = true,
            leadingIcon = { Icon(Icons.Default.Search, null) }, label = { Text(stringResource(R.string.book_search)) })
        LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp), contentPadding = PaddingValues(bottom = 16.dp)) {
            item {
                Text(stringResource(if (cloud) R.string.book_cloud_note else R.string.book_note),
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            if (filtered.isEmpty() && ready) item { Text(stringResource(R.string.book_empty)) }
            items(filtered, key = { it.code }) { d ->
                Surface(shape = MaterialTheme.shapes.medium, border = thinBorder()) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        IconButton({ change(d.copy(favorite = !d.favorite), false) }, enabled = ready) {
                            Icon(Icons.Default.Star,
                                stringResource(if (d.favorite) R.string.book_unfavorite else R.string.book_favorite, d.name),
                                tint = if (d.favorite) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outlineVariant)
                        }
                        Column(Modifier.weight(1f).clickable(onClickLabel = stringResource(R.string.recent_select)) {
                            choose(d.code)
                        }.padding(vertical = 14.dp)) {
                            Text(d.name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleMedium)
                            Text(formatCode(d.code), fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        Box {
                            var menu by remember { mutableStateOf(false) }
                            IconButton({ menu = true }, enabled = ready) {
                                Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, d.name))
                            }
                            DropdownMenu(menu, { menu = false }) {
                                DropdownMenuItem({ Text(stringResource(R.string.book_edit)) }, { menu = false; edit = Edit(d) })
                                DropdownMenuItem({ Text(stringResource(R.string.book_delete)) }, { menu = false; edit = Edit(d, true) })
                            }
                        }
                    }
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
