package ai.peerdesk.app

import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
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
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

internal val ColorScheme.workspaceCanvas: Color
    get() = if (background == Color.White) Color(0xFFEDF1F6) else background

internal val ColorScheme.workspaceSurface: Color
    get() = if (background == Color.White) workspaceCanvas else surface

@Composable
internal fun workspaceFieldColors(): TextFieldColors {
    val fill = if (MaterialTheme.colorScheme.background == Color.White) Color.White else Color.Transparent
    return OutlinedTextFieldDefaults.colors(
        unfocusedContainerColor = fill, focusedContainerColor = fill, errorContainerColor = fill,
    )
}

private enum class Page(val title: Int) {
    Connect(R.string.tab_connect), Devices(R.string.tab_devices), Transfers(R.string.workspace_transfers), Settings(R.string.tab_settings)
}

@Composable
internal fun HomeScreen(ui: UiState, vm: PeerDeskViewModel, account: AccountModel) {
    var page by rememberSaveable { mutableStateOf(Page.Connect) }
    var settings by rememberSaveable { mutableStateOf(SettingsTab.General) }
    var pending by remember(ui.profile) { mutableStateOf<DeviceAction?>(null) }
    var prompt by rememberSaveable(ui.profile, ui.server, ui.code) { mutableStateOf<DeviceAction?>(null) }
    val tool = ui.tool
    if (tool != null) {
        val model = androidx.lifecycle.viewmodel.compose.viewModel<MobileToolModel>()
        DisposableEffect(model, tool) {
            model.onCompleted = { name, upload -> vm.completed(tool, name, upload) }
            onDispose { model.onCompleted = null }
        }
        MobileToolsScreen(
            ui.server.trim(), ui.code, ui.password, tool.action == DeviceAction.Terminal,
            onSwitch = { action ->
                vm.closeTool(tool)
                pending = action
            },
            model = model, onAuthenticated = { vm.toolReady(tool) }, onClose = { vm.closeTool(tool) },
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
        BackHandler { pending = null }
        DevicePasswordPage(action, ui, vm, { pending = null }) {
            pending = null
            vm.launchAction(action)
        }
        return
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val top = maxWidth >= 590.dp && LocalDensity.current.fontScale <= 1.25f
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = if (top) 26.dp else 16.dp)
                .heightIn(min = if (top) 60.dp else 54.dp), verticalAlignment = Alignment.CenterVertically) {
                androidx.compose.foundation.Image(painterResource(R.drawable.peerdesk_mark), null, Modifier.size(26.dp))
                Text(stringResource(R.string.app_name), Modifier.padding(start = 8.dp).weight(1f),
                    style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (top) {
                    PageNavigation(page, true) { page = it }
                    Spacer(Modifier.weight(1f))
                }
                IconButton({ settings = SettingsTab.General; page = Page.Settings }) {
                    Icon(painterResource(R.drawable.ic_settings_outline), stringResource(R.string.tab_settings))
                }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Box(Modifier.weight(1f).fillMaxWidth().background(MaterialTheme.colorScheme.workspaceCanvas), contentAlignment = Alignment.TopCenter) {
                when (page) {
                    Page.Connect -> ConnectScreen(ui, vm,
                        onAccount = { settings = SettingsTab.General; page = Page.Settings },
                        onNetwork = { settings = SettingsTab.Network; page = Page.Settings },
                        onAction = ::launch, onPrompt = { prompt = it }, host = { HostCard(ui.server) },
                    )
                    Page.Transfers -> TransferHistory(ui.transfers)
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
            if (!top) PageNavigation(page, false) { page = it }
        }
        prompt?.let { PasswordPrompt(ui, vm, it) { prompt = null } }
    }
}

@Composable
private fun TransferHistory(transfers: List<CompletedTransfer>) {
    val colors = MaterialTheme.colorScheme
    LazyColumn(Modifier.widthIn(max = 1060.dp).fillMaxSize(), contentPadding = PaddingValues(20.dp)) {
        item {
            Text(stringResource(R.string.workspace_transfers), Modifier.padding(bottom = 20.dp).semantics { heading() },
                style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.SemiBold)
        }
        if (transfers.isEmpty()) item {
            Text(stringResource(R.string.workspace_history), color = colors.onSurfaceVariant)
        }
        items(transfers) { task ->
            Row(Modifier.fillMaxWidth().heightIn(min = 76.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(if (task.upload) R.drawable.ic_tool_upload else R.drawable.ic_tool_download),
                    null, tint = colors.primary)
                Column(Modifier.weight(1f).padding(horizontal = 16.dp)) {
                    Text(stringResource(if (task.upload) R.string.mt_uploaded else R.string.mt_saved, task.name),
                        maxLines = 2, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.titleMedium)
                    Text(formatCode(task.code), color = colors.onSurfaceVariant)
                }
                Icon(Icons.Default.Check, null, tint = colors.primary)
            }
            HorizontalDivider(color = colors.outlineVariant)
        }
    }
}

@Composable
private fun PageNavigation(page: Page, top: Boolean, select: (Page) -> Unit) {
    val colors = MaterialTheme.colorScheme
    if (!top) HorizontalDivider(color = colors.outlineVariant)
    Row((if (top) Modifier else Modifier.fillMaxWidth()).selectableGroup()) {
        for (destination in listOf(Page.Connect, Page.Devices, Page.Transfers)) {
            val active = destination == page
            val ink = feedbackColor(if (active) colors.primary else colors.onSurfaceVariant)
            val icon = when (destination) {
                Page.Connect -> R.drawable.ic_desktop
                Page.Devices -> R.drawable.ic_devices_outline
                else -> R.drawable.ic_tool_download
            }
            val target = (if (top) Modifier.width(88.dp) else Modifier.weight(1f))
                .heightIn(min = if (top) 56.dp else 64.dp)
                .selectable(active, role = Role.Tab) { select(destination) }
            Column(target, horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center) {
                if (!top) Icon(painterResource(icon), null, Modifier.size(22.dp), tint = ink)
                Text(stringResource(destination.title), color = ink, textAlign = TextAlign.Center,
                    style = if (top) MaterialTheme.typography.titleMedium else MaterialTheme.typography.labelMedium,
                    fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium)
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
    Surface(color = MaterialTheme.colorScheme.workspaceSurface) {
        Column(Modifier.fillMaxWidth().padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Icon(Icons.Default.Person, null, Modifier.size(22.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Column(Modifier.weight(1f)) {
                    Text(stringResource(R.string.account), style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold)
                    if (current == null && approval == null) {
                        Text(stringResource(R.string.account_note), style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                if (current == null && approval == null && methods == null) {
                    OutlinedButton(model::discover, enabled = !model.busy, shape = ControlShape) {
                        Text(stringResource(if (model.issue == null) R.string.account_login else R.string.action_retry))
                    }
                }
            }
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
                    if (methods != null) {
                        TextButton(model::discover, enabled = !model.busy) { Text(stringResource(R.string.account_refresh)) }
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
    val wide = LocalConfiguration.current.screenWidthDp >= 720 && LocalDensity.current.fontScale <= 1.3f
    val filtered = remember(devices, query, favorites) { devices.visibleDevices(query, favorites) }
    fun change(d: BookDevice, remove: Boolean) {
        if (cloud) model.sync(d, remove) else model.editLocal(d, remove)
        edit = null
    }
    LaunchedEffect(cloud) { if (cloud && model.remote == null) model.sync() }
    edit?.takeUnless { it.delete }?.let { request ->
        BackHandler { edit = null }
        DeviceEditor(request.device, devices, cloud, { edit = null }) { change(it, false) }
        return
    }
    LazyColumn(
        modifier = Modifier.safeDrawingPadding().imePadding().widthIn(max = 1060.dp).fillMaxSize(),
        contentPadding = PaddingValues(start = 16.dp, top = 12.dp, end = 16.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.workspace_my_devices), Modifier.weight(1f),
                    style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                if (cloud) IconButton({ model.sync() }, enabled = !model.busy, modifier = Modifier.size(48.dp)) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.account_refresh))
                }
                Button({ edit = Edit() }, enabled = ready && devices.size < 200, shape = ControlShape, colors = actionColors(),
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
            @Composable fun search(modifier: Modifier) {
                OutlinedTextField(query, { query = it.take(128) }, modifier, singleLine = true,
                    shape = RoundedCornerShape(8.dp),
                    colors = OutlinedTextFieldDefaults.colors(unfocusedContainerColor = MaterialTheme.colorScheme.surface,
                        focusedContainerColor = if (MaterialTheme.colorScheme.background == Color.White) Color.White else Color.Transparent,
                        unfocusedBorderColor = MaterialTheme.colorScheme.outline),
                    leadingIcon = { Icon(Icons.Default.Search, null) },
                    trailingIcon = if (query.isNotEmpty()) {{
                        IconButton({ query = "" }, modifier = Modifier.size(48.dp)) { Icon(Icons.Default.Close, stringResource(R.string.device_clear_search)) }
                    }} else null,
                    placeholder = { Text(stringResource(R.string.book_search), maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodyMedium) })
            }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Row(Modifier.weight(1f).horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (starred in listOf(false, true)) {
                        val active = favorites == starred
                        TextButton({ favorites = starred }, modifier = Modifier.heightIn(min = 48.dp),
                            colors = ButtonDefaults.textButtonColors(contentColor = if (active) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.onSurfaceVariant)) {
                            if (starred) Icon(painterResource(R.drawable.ic_star_outline), null, Modifier.size(17.dp))
                            Text(stringResource(if (starred) R.string.device_starred else R.string.device_all),
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = if (active) FontWeight.Bold else FontWeight.Medium)
                        }
                    }
                    Text(pluralStringResource(R.plurals.device_sort_count, filtered.size, filtered.size),
                        style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                if (wide) search(Modifier.width(280.dp))
            }
            if (!wide) search(Modifier.fillMaxWidth())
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
            Surface(shape = ControlShape, color = MaterialTheme.colorScheme.surfaceContainerLow) {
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
            Row(Modifier.fillMaxWidth().heightIn(min = 74.dp), verticalAlignment = Alignment.CenterVertically) {
                Row(Modifier.weight(1f).heightIn(min = 48.dp).clickable(onClickLabel = stringResource(R.string.recent_select)) {
                    choose(device.code)
                }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    DeviceBadge(os)
                    Column(Modifier.weight(1f)) {
                        Text(device.name, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        val caption = listOf(formatCode(device.code), os.caption).filter(String::isNotBlank).joinToString("  ·  ")
                        Text(caption, maxLines = 2, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                if (wide) {
                    for (action in listOf(DeviceAction.Files, DeviceAction.Terminal)) {
                        TextButton({ launch(device.code, action) }) {
                            Icon(painterResource(action.icon), null, Modifier.size(18.dp))
                            Text(stringResource(action.title), Modifier.padding(start = 5.dp))
                        }
                    }
                }
                if (LocalDensity.current.fontScale <= 1.3f) {
                    OutlinedButton({ launch(device.code, DeviceAction.Control) }, shape = ControlShape,
                        contentPadding = PaddingValues(horizontal = 10.dp)) {
                        Text(stringResource(R.string.connect_button), maxLines = 1)
                    }
                }
                IconButton({ change(device.copy(favorite = !device.favorite), false) }, enabled = ready, modifier = Modifier.size(48.dp)) {
                    if (device.favorite) Icon(Icons.Default.Star, stringResource(R.string.book_unfavorite, device.name),
                        tint = MaterialTheme.colorScheme.primary)
                    else Icon(painterResource(R.drawable.ic_star_outline), stringResource(R.string.book_favorite, device.name),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Box {
                    var menu by remember { mutableStateOf(false) }
                    IconButton({ menu = true }, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, device.name))
                    }
                    DropdownMenu(menu, { menu = false }, shape = RoundedCornerShape(10.dp),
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
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        }
    }
    edit?.device?.let { device ->
        AlertDialog(onDismissRequest = { edit = null },
            title = { Text(stringResource(R.string.book_delete)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(formatCode(device.code) + " · " + device.name, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Text(stringResource(if (cloud) R.string.book_remove_cloud else R.string.book_remove_local))
                }
            },
            confirmButton = {
                TextButton({ change(device, true) }, enabled = ready,
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                    Text(stringResource(R.string.book_delete))
                }
            }, dismissButton = { TextButton({ edit = null }) { Text(stringResource(R.string.mt_cancel)) } })
    }
}

@Composable
private fun DeviceEditor(
    old: BookDevice?, list: List<BookDevice>, cloud: Boolean, dismiss: () -> Unit, save: (BookDevice) -> Unit,
) {
    var code by remember { mutableStateOf(old?.code.orEmpty()) }
    var name by remember { mutableStateOf(old?.name.orEmpty()) }
    val duplicate = old == null && list.any { it.code == code }
    val valid = runCatching { BookDevice(code, name.trim(), old?.favorite ?: false) }.getOrNull()
    Column(Modifier.safeDrawingPadding().imePadding().widthIn(max = 640.dp).fillMaxSize()
        .verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(if (old == null) R.string.book_add else R.string.book_edit),
                Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold)
            TextButton(dismiss) { Text(stringResource(R.string.session_cancel)) }
        }
        Surface(shape = ControlShape, color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                OutlinedTextField(code, {
                    val digits = it.filterNot { c -> c.isWhitespace() || c == '-' }
                    if (digits.length <= 9 && digits.all { c -> c in '0'..'9' }) code = digits
                }, Modifier.fillMaxWidth(), readOnly = old != null, isError = duplicate, singleLine = true,
                    visualTransformation = CodeTransformation,
                    shape = RoundedCornerShape(8.dp), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    label = { Text(stringResource(R.string.connect_code)) })
                if (duplicate) Text(stringResource(R.string.book_duplicate), color = MaterialTheme.colorScheme.error)
                OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), singleLine = true,
                    shape = RoundedCornerShape(8.dp), isError = name.codePointCount(0, name.length) > 40,
                    label = { Text(stringResource(R.string.book_name)) })
                Text(stringResource(if (cloud) R.string.book_cloud_note else R.string.book_note),
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Button({ valid?.let(save) }, modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    shape = RoundedCornerShape(8.dp), enabled = !duplicate && valid != null) {
                    Text(stringResource(R.string.book_save))
                }
            }
        }
    }
}

internal fun List<BookDevice>.visibleDevices(query: String, favorites: Boolean): List<BookDevice> {
    val name = query.trim()
    val code = name.filterNot { it.isWhitespace() || it == '-' }
    return filter { (!favorites || it.favorite) && (it.name.contains(name, true) ||
        (code.isNotBlank() && it.code.contains(code))) }.sortedByDescending { it.favorite }
}
