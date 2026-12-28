package ai.peerdesk.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.rememberTextMeasurer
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
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

internal val ColorScheme.workspaceCanvas: Color
    get() = background

internal val ColorScheme.workspaceSurface: Color
    get() = surface

@Composable
internal fun workspaceFieldColors(): TextFieldColors {
    val fill = MaterialTheme.colorScheme.surfaceContainerLow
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
    val connectionMode = rememberSaveable(ui.profile) { mutableStateOf(DeviceAction.Control) }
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
            peerName = ui.recent.firstOrNull { it.matches(ui.server, ui.code) }?.name.orEmpty(),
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
        DeviceAuthorization(action, ui, vm, overlay = false, dismiss = { pending = null }) {
            pending = null
            vm.launchAction(action)
        }
        return
    }
    val colors = MaterialTheme.colorScheme
    val select: (Page) -> Unit = {
        if (it == Page.Settings) settings = SettingsTab.General
        page = it
    }
    // Keep the page subtree in place when the keyboard or a split-screen resize changes the rail.
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding()) {
        val rail = maxWidth >= 600.dp || (maxWidth >= 480.dp && maxHeight < 430.dp)
        val expanded = maxWidth >= 960.dp && LocalDensity.current.fontScale <= 1.35f
        val short = maxHeight < if (rail) 352.dp else 300.dp
        // On a short phone the IME and bottom navigation can leave less than one
        // editor plus its validation message. Restore the tabs on keyboard dismissal.
        val typing = WindowInsets.ime.getBottom(LocalDensity.current) > 0
        val labels = Page.entries.map { stringResource(it.title) }
        val type = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold)
        val measure = rememberTextMeasurer()
        val longest = remember(labels, type, measure) {
            labels.maxOf { measure.measure(it, type, softWrap = false).size.width }
        }
        val captionWidth = with(LocalDensity.current) { longest.toDp() }
        val railWidth = if (expanded) 184.dp else (captionWidth + 20.dp).coerceIn(88.dp, 136.dp)
        val tightLabels = (captionWidth + 8.dp) * Page.entries.size > maxWidth - 8.dp
        val twoRows = tightLabels && maxHeight >= 440.dp
        val pageModifier = if (prompt == null) Modifier else Modifier.clearAndSetSemantics {}
        Row(pageModifier.fillMaxSize()) {
            if (rail) {
                Column(
                    Modifier.width(railWidth).fillMaxHeight()
                        .background(colors.surfaceContainerLow).verticalScroll(rememberScrollState())
                        .padding(horizontal = 6.dp, vertical = if (short) 0.dp else 8.dp)
                        .selectableGroup(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(if (short) 0.dp else 4.dp),
                ) {
                    WorkspaceBrand(compact = !expanded, short = short)
                    Page.entries.forEach { destination ->
                        Destination(destination, page, Modifier.fillMaxWidth(), expanded, short, select)
                    }
                }
                VerticalDivider(color = colors.outlineVariant)
            }
            Column(Modifier.weight(1f).fillMaxHeight()) {
                if (!rail && !short && !typing) {
                    WorkspaceBrand(compact = false, short = false)
                    HorizontalDivider(color = colors.outlineVariant)
                }
                BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().background(colors.workspaceCanvas),
                    contentAlignment = Alignment.TopCenter) {
                    val wide = maxWidth >= 700.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
                    when (page) {
                        Page.Connect -> ConnectScreen(ui, vm, mode = connectionMode,
                            onAccount = { settings = SettingsTab.General; page = Page.Settings },
                            onNetwork = { settings = SettingsTab.Network; page = Page.Settings },
                            onAction = ::launch, onPrompt = { prompt = it }, host = { HostCard(ui.server) },
                        )
                        Page.Transfers -> TransferHistory(ui.transfers) {
                            // Prepare the Files form only. The user still chooses a device and authenticates.
                            connectionMode.value = DeviceAction.Files
                            page = Page.Connect
                        }
                        Page.Settings -> SettingsPage(ui, vm, account, settings, { settings = it })
                        Page.Devices -> Devices(account, ui, wide, choose = { code ->
                            vm.chooseBookDevice(code)
                            page = Page.Connect
                        }, launch = { code, action ->
                            vm.chooseBookDevice(code)
                            launch(action)
                        })
                    }
                }
                if (!rail && !(typing && short)) {
                    HorizontalDivider(color = colors.outlineVariant)
                    Column(Modifier.fillMaxWidth().selectableGroup().padding(4.dp)) {
                        Page.entries.chunked(if (twoRows) 2 else 4).forEach { destinations ->
                            Row(Modifier.fillMaxWidth()) {
                                destinations.forEach { destination ->
                                    Destination(destination, page, Modifier.weight(1f), false, short, select,
                                        horizontal = twoRows, iconsOnly = tightLabels && !twoRows)
                                }
                            }
                        }
                    }
                }
            }
        }
        prompt?.let { PasswordPrompt(ui, vm, it) { prompt = null } }
    }
}

@Composable
private fun TransferHistory(transfers: List<CompletedTransfer>, openFiles: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    LazyColumn(Modifier.widthIn(max = 1060.dp).fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 16.dp)) {
        item {
            FlowRow(Modifier.fillMaxWidth().padding(bottom = 12.dp),
                horizontalArrangement = Arrangement.SpaceBetween, verticalArrangement = Arrangement.spacedBy(8.dp),
                itemVerticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.workspace_transfers), Modifier.semantics { heading() },
                    style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                Button(openFiles, Modifier.heightIn(min = 48.dp), shape = ControlShape, colors = actionColors(),
                    contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                    Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(20.dp))
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.workspace_new_transfer))
                }
            }
            Text(stringResource(R.string.workspace_history), Modifier.padding(bottom = 16.dp),
                color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
            if (transfers.isNotEmpty()) HorizontalDivider(color = colors.outlineVariant)
        }
        items(transfers) { task ->
            Row(Modifier.fillMaxWidth().heightIn(min = 76.dp).padding(vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(if (task.upload) R.drawable.ic_tool_upload else R.drawable.ic_tool_download),
                    null, tint = colors.primary)
                Column(Modifier.weight(1f).padding(horizontal = 14.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(task.name, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Medium)
                    val direction = if (task.upload) R.string.workspace_uploaded_to else R.string.workspace_saved_from
                    Text(stringResource(direction, formatCode(task.code)), style = MaterialTheme.typography.bodyMedium,
                        color = colors.onSurfaceVariant)
                }
                Icon(Icons.Default.Check, null, tint = colors.connected)
            }
            HorizontalDivider(color = colors.outlineVariant)
        }
    }
}

@Composable
private fun WorkspaceBrand(compact: Boolean, short: Boolean) {
    val title = stringResource(R.string.app_name)
    val mark = painterResource(R.drawable.peerdesk_mark)
    if (compact) {
        Column(Modifier.padding(vertical = if (short) 3.dp else 10.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            if (!short) androidx.compose.foundation.Image(mark, null, Modifier.size(28.dp))
            Text(title, Modifier.padding(top = 4.dp), style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    } else {
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 14.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            androidx.compose.foundation.Image(mark, null, Modifier.size(26.dp))
            Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
private fun Destination(
    destination: Page, page: Page, modifier: Modifier, expanded: Boolean, short: Boolean, select: (Page) -> Unit,
    horizontal: Boolean = false, iconsOnly: Boolean = false,
) {
    val colors = MaterialTheme.colorScheme
    val active = destination == page
    val ink = feedbackColor(if (active) colors.onPrimaryContainer else colors.onSurfaceVariant)
    val label = stringResource(destination.title)
    val image = when (destination) {
        Page.Connect -> R.drawable.ic_desktop
        Page.Devices -> R.drawable.ic_devices_outline
        Page.Transfers -> R.drawable.ic_tool_download
        Page.Settings -> R.drawable.ic_settings_outline
    }
    val target = modifier.heightIn(min = if (expanded || horizontal || short) 48.dp else 60.dp)
        .background(feedbackColor(if (active) colors.primaryContainer else Color.Transparent), ControlShape)
        .selectable(active, role = Role.Tab) { select(destination) }
    @Composable fun symbol() {
        Icon(painterResource(image), if (destination == Page.Settings || iconsOnly) label else null, Modifier.size(21.dp), tint = ink)
    }
    @Composable fun caption() {
        Text(label, if (destination == Page.Settings) Modifier.clearAndSetSemantics {} else Modifier, color = ink,
            textAlign = TextAlign.Center, maxLines = 1, overflow = TextOverflow.Ellipsis,
            style = if (expanded) MaterialTheme.typography.labelLarge else MaterialTheme.typography.labelMedium,
            fontWeight = if (active) FontWeight.Bold else FontWeight.Medium)
    }
    if (expanded || horizontal) {
        val spacing = if (expanded) 12.dp else 6.dp
        Row(target.padding(horizontal = spacing), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(spacing)) {
            symbol()
            caption()
        }
    } else {
        Column(target, horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center) {
            symbol()
            if (!iconsOnly) caption()
        }
    }
}

private data class Edit(val device: BookDevice? = null, val delete: Boolean = false)

@Composable
private fun Devices(
    model: AccountModel, ui: UiState, wide: Boolean, choose: (String) -> Unit, launch: (String, DeviceAction) -> Unit,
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
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.spacedBy(8.dp), itemVerticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.workspace_my_devices), Modifier.semantics { heading() },
                    style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (cloud) IconButton({ model.sync() }, enabled = !model.busy, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.Refresh, stringResource(R.string.account_refresh))
                    }
                    Button({ edit = Edit() }, modifier = Modifier.heightIn(min = 48.dp),
                        enabled = ready && devices.size < 200, shape = ControlShape, colors = actionColors(),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                        Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(5.dp))
                        Text(stringResource(R.string.book_add))
                    }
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
                        focusedContainerColor = MaterialTheme.colorScheme.surfaceContainerLow,
                        unfocusedBorderColor = MaterialTheme.colorScheme.outline),
                    leadingIcon = { Icon(Icons.Default.Search, null) },
                    trailingIcon = if (query.isNotEmpty()) {{
                        IconButton({ query = "" }, modifier = Modifier.size(48.dp)) { Icon(Icons.Default.Close, stringResource(R.string.device_clear_search)) }
                    }} else null,
                    placeholder = {
                        val hint = if (LocalDensity.current.fontScale > 1.3f) R.string.workspace_search else R.string.book_search
                        Text(stringResource(hint), maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyMedium)
                    })
            }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                FlowRow(Modifier.weight(1f).selectableGroup().padding(bottom = if (wide) 0.dp else 8.dp),
                    itemVerticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    for (starred in listOf(false, true)) {
                        val active = favorites == starred
                        val tint = if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
                        Row(Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp)
                            .selectable(active, role = Role.Tab) { favorites = starred }
                            .padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally)) {
                            if (starred) Icon(painterResource(R.drawable.ic_star_outline), null, Modifier.size(17.dp), tint = tint)
                            Text(stringResource(if (starred) R.string.device_starred else R.string.device_all),
                                style = MaterialTheme.typography.titleSmall, color = tint,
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
            val caption = listOf(formatCode(device.code), os.caption).filter(String::isNotBlank).joinToString("  ·  ")
            val identity = if (devices.count { it.name == device.name } > 1)
                device.name + " · " + formatCode(device.code) else device.name
            DeviceEntry(device.name, formatCode(device.code), caption, os, select = { choose(device.code) },
                open = { launch(device.code, it) }) {
                IconButton({ change(device.copy(favorite = !device.favorite), false) }, enabled = ready, modifier = Modifier.size(48.dp)) {
                    if (device.favorite) Icon(Icons.Default.Star, stringResource(R.string.book_unfavorite, identity),
                        tint = MaterialTheme.colorScheme.primary)
                    else Icon(painterResource(R.drawable.ic_star_outline), stringResource(R.string.book_favorite, identity),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Box {
                    var menu by remember { mutableStateOf(false) }
                    IconButton({ menu = true }, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, identity))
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
        WorkspaceDialog(
            title = stringResource(R.string.book_delete),
            confirmLabel = stringResource(R.string.book_delete),
            destructive = true,
            onDismiss = { edit = null },
            onConfirm = { change(device, true) },
        ) { Text(device.name + " · " + formatCode(device.code)) }
    }
}

@Composable
private fun DeviceEditor(
    old: BookDevice?, list: List<BookDevice>, cloud: Boolean, dismiss: () -> Unit, save: (BookDevice) -> Unit,
) {
    var code by remember { mutableStateOf(old?.code.orEmpty()) }
    var name by remember { mutableStateOf(old?.name.orEmpty()) }
    val duplicate = old == null && list.any { it.code == code }
    val displayName = name.trim()
    val length = displayName.codePointCount(0, displayName.length)
    val valid = runCatching { BookDevice(code, displayName, old?.favorite ?: false) }.getOrNull()
    Column(Modifier.safeDrawingPadding().imePadding().widthIn(max = 640.dp).fillMaxSize()
        .verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(if (old == null) R.string.book_add else R.string.book_edit),
                Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold)
            TextButton(dismiss, Modifier.heightIn(min = 48.dp)) { Text(stringResource(R.string.mt_cancel)) }
        }
        Surface(shape = ControlShape, color = MaterialTheme.colorScheme.surfaceContainerLow) {
            Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                OutlinedTextField(code, {
                    val digits = it.filterNot { c -> c.isWhitespace() || c == '-' }
                    if (digits.length <= 9 && digits.all { c -> c in '0'..'9' }) code = digits
                }, Modifier.fillMaxWidth(), readOnly = old != null, isError = duplicate, singleLine = true,
                    visualTransformation = CodeTransformation,
                    shape = ControlShape, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number,
                        imeAction = androidx.compose.ui.text.input.ImeAction.Next),
                    label = { Text(stringResource(R.string.connect_code)) })
                if (duplicate) Text(stringResource(R.string.book_duplicate), color = MaterialTheme.colorScheme.error)
                OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), singleLine = true,
                    shape = ControlShape, isError = length > 40,
                    supportingText = { Text(stringResource(R.string.workspace_name_length, length)) },
                    label = { Text(stringResource(R.string.book_name)) })
                Text(stringResource(if (cloud) R.string.book_cloud_note else R.string.book_note),
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Button({ valid?.let(save) }, modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    shape = ControlShape, enabled = !duplicate && valid != null, colors = actionColors()) {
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
