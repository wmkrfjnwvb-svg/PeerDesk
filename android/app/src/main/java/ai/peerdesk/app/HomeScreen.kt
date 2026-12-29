package ai.peerdesk.app

import android.widget.Toast
import androidx.compose.ui.platform.LocalContext
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.sp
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
import androidx.compose.ui.semantics.contentDescription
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
        unfocusedContainerColor = fill, focusedContainerColor = MaterialTheme.colorScheme.surface,
        unfocusedBorderColor = MaterialTheme.colorScheme.outlineVariant,
        focusedBorderColor = MaterialTheme.colorScheme.primary, errorContainerColor = fill,
        unfocusedLabelColor = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}

private enum class Page(val title: Int) {
    Connect(R.string.tab_connect), Devices(R.string.tab_devices), Transfers(R.string.workspace_transfers), Settings(R.string.tab_settings)
}

@Composable
internal fun HomeScreen(ui: UiState, vm: PeerDeskViewModel, account: AccountModel) {
    var page by rememberSaveable { mutableStateOf(Page.Connect) }
    val bookState = androidx.compose.runtime.saveable.rememberSaveableStateHolder()
    val connectionMode = rememberSaveable(ui.profile) { mutableStateOf(DeviceAction.Control) }
    var settings by rememberSaveable { mutableStateOf(SettingsTab.General) }
    var pending by remember(ui.profile) { mutableStateOf<DeviceAction?>(null) }
    var prompt by rememberSaveable(ui.profile, ui.server, ui.code) { mutableStateOf<DeviceAction?>(null) }
    var verifying by remember(account.owner?.session, ui.server) { mutableStateOf<Pair<String, DeviceAction>?>(null) }
    var unavailable by remember(account.owner?.session, ui.server) { mutableStateOf<DeviceAction?>(null) }
    fun own(s: UiState) = s.code.length == 9 && account.peers.any { it.code == s.code }
    val tool = ui.tool
    if (tool != null) {
        val model = androidx.lifecycle.viewmodel.compose.viewModel<MobileToolModel>()
        DisposableEffect(model, tool) {
            model.onCompleted = { name, upload, uri -> vm.completed(tool, name, upload, uri) }
            onDispose { model.onCompleted = null }
        }
        MobileToolsScreen(
            ui.server.trim(), ui.code, ui.connectionSecret, tool.action == DeviceAction.Terminal,
            relay = vm.credential(ui.server), pin = ui.connectionPin,
            peerName = ui.recent.firstOrNull { it.matches(ui.server, ui.code) }?.name.orEmpty(),
            onSwitch = { action ->
                vm.closeTool(tool)
                if (own(ui)) verifying = ui.code to action else pending = action
            },
            model = model, onAuthenticated = { vm.toolReady(tool, model.fingerprint) }, onClose = { vm.closeTool(tool) },
        )
        return
    }
    // 恢复账号之前不展示本地模式的密码，切换账号也不复用上一个人的表单。
    val profile = remember(account.owner?.id) { profileKey(account.owner?.id) }
    if (account.restoring || profile != ui.profile || account.server != ui.server) {
        if (!account.restoring) LaunchedEffect(profile, account.server, ui.phase, ui.tool) { vm.bindProfile(profile, account.server) }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        return
    }
    if (account.owner == null) {
        StartupLogin(account)
        return
    }
    LaunchedEffect(ui.profile, ui.server, ui.code, account.owner?.session, own(ui)) {
        if (!own(ui)) vm.loadCloudPassword()
    }
    verifying?.let { request ->
        LaunchedEffect(request) {
            try {
                val grant = account.peerAccess(request.first)
                if (verifying == request) vm.launchPeer(grant, request.second)
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (_: Exception) {
                if (verifying == request) unavailable = request.second
            } finally {
                if (verifying == request) verifying = null
            }
        }
        AlertDialog(onDismissRequest = { verifying = null }, text = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                Spacer(Modifier.width(12.dp))
                Text(stringResource(R.string.peer_verifying))
            }
        }, confirmButton = { TextButton({ verifying = null }) { Text(stringResource(android.R.string.cancel)) } })
    }
    unavailable?.let { action ->
        AlertDialog(onDismissRequest = { unavailable = null },
            title = { Text(stringResource(R.string.peer_unavailable)) },
            text = { Text(stringResource(R.string.peer_check_host)) },
            confirmButton = { TextButton({ unavailable = null; pending = action }) { Text(stringResource(R.string.peer_manual)) } },
            dismissButton = { TextButton({ unavailable = null }) { Text(stringResource(android.R.string.cancel)) } })
    }
    fun begin(action: DeviceAction) {
        val selected = vm.ui.value
        if (vm.credential(selected.server).isEmpty()) {
            settings = SettingsTab.General
            page = Page.Settings
            return
        }
        vm.launchAction(action)
    }
    fun launch(action: DeviceAction) {
        val selected = vm.ui.value
        if (own(selected)) verifying = selected.code to action
        else if (canStartConnection(selected.code, selected.password)) begin(action)
        else pending = action
    }
    BackHandler(page != Page.Connect && pending == null) { page = Page.Connect }
    pending?.let { action ->
        BackHandler { pending = null }
        DeviceAuthorization(action, ui, vm, overlay = false, dismiss = { pending = null }) {
            pending = null
            begin(action)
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
                        Destination(destination, page, Modifier.fillMaxWidth(), expanded, short, select, rail = true)
                    }
                }
                VerticalDivider(color = colors.outlineVariant)
            }
            Column(Modifier.weight(1f).fillMaxHeight()) {
                if (!rail && !short && !typing && page == Page.Connect) {
                    WorkspaceBrand(compact = false, short = false, custom = ui.server.isNotBlank()) {
                        settings = SettingsTab.Network
                        page = Page.Settings
                    }
                }
                BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().background(colors.workspaceCanvas),
                    contentAlignment = Alignment.TopCenter) {
                    val wide = maxWidth >= 700.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
                    when (page) {
                        Page.Connect -> ConnectScreen(ui, vm, mode = connectionMode,
                            onAccount = { settings = SettingsTab.General; page = Page.Settings },
                            onNetwork = { settings = SettingsTab.Network; page = Page.Settings },
                            onAction = ::launch, onPrompt = { if (own(ui)) launch(it) else prompt = it }, host = { HostCard(ui.server) },
                        )
                        Page.Transfers -> TransferHistory(ui.transfers, vm::removeTransfer) {
                            // Prepare the Files form only. The user still chooses a device and authenticates.
                            connectionMode.value = DeviceAction.Files
                            page = Page.Connect
                        }
                        Page.Settings -> SettingsPage(ui, vm, account, settings, { settings = it })
                        Page.Devices -> bookState.SaveableStateProvider("devices-" + ui.profile) {
                            Devices(account, ui, wide, short = maxHeight < 480.dp, launch = { code, action ->
                                vm.chooseBookDevice(code)
                                launch(action)
                            })
                        }
                    }
                }
                if (!rail && !(typing && short)) {
                    HorizontalDivider(color = colors.outlineVariant)
                    Column(Modifier.fillMaxWidth().selectableGroup().padding(horizontal = 4.dp, vertical = 1.dp)) {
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
        prompt?.let { PasswordPrompt(ui, vm, it, ::begin) { prompt = null } }
    }
}

@Composable
private fun TransferHistory(
    transfers: List<CompletedTransfer>, remove: (CompletedTransfer) -> Unit, openFiles: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    var filter by rememberSaveable { mutableIntStateOf(0) }
    LaunchedEffect(transfers.isEmpty()) { if (transfers.isEmpty()) filter = 0 }
    val visible = transfers.filter { filter == 0 || it.upload == (filter == 1) }
    BoxWithConstraints(Modifier.widthIn(max = 960.dp).fillMaxSize()) {
        val compact = maxHeight < 390.dp || LocalDensity.current.fontScale > 1.35f
        val inset = if (compact) 0.dp else ((maxHeight - 390.dp) * .32f).coerceIn(0.dp, 145.dp)
        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(
            start = PhoneGutter, top = 14.dp, end = PhoneGutter, bottom = 28.dp)) {
            item {
                FlowRow(Modifier.fillMaxWidth().heightIn(min = 48.dp),
                    horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
                    PhoneTitle(R.string.workspace_transfers)
                    if (transfers.isNotEmpty()) TextButton(openFiles, Modifier.heightIn(min = 48.dp)) {
                        Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(4.dp))
                        Text(stringResource(R.string.pocket_move_files))
                    }
                }
            }
            if (transfers.isEmpty()) {
                item {
                    Spacer(Modifier.height(inset))
                    EmptyWorkspace(R.string.pocket_empty_transfers, R.string.pocket_empty_files,
                        compact, art = { TransferArt() }) {
                        PhoneAction(R.string.workspace_new_transfer, R.drawable.ic_folder_outline, onClick = openFiles)
                    }
                }
            } else {
                item {
                    SectionTabs(listOf(R.string.pocket_transfer_all, R.string.pocket_uploads, R.string.pocket_downloads),
                        filter) { filter = it }
                    Spacer(Modifier.height(8.dp))
                }
                if (visible.isEmpty()) item {
                    Text(stringResource(R.string.pocket_no_direction), Modifier.fillMaxWidth().padding(vertical = 32.dp),
                        textAlign = TextAlign.Center, color = colors.onSurfaceVariant)
                }
                items(visible, key = { it.id }) { task ->
                    TransferActions(task, remove = { remove(task) }) {
                        val ink = if (task.upload) colors.primary else colors.connected
                        Box(Modifier.size(40.dp).background(ink.copy(alpha = .08f), RoundedCornerShape(11.dp)),
                            contentAlignment = Alignment.Center) {
                            Icon(painterResource(if (task.upload) R.drawable.ic_tool_upload else R.drawable.ic_tool_download),
                                null, Modifier.size(21.dp), tint = ink)
                        }
                        Column(Modifier.weight(1f).padding(horizontal = 12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(task.name, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Medium,
                                maxLines = 2, overflow = TextOverflow.Ellipsis)
                            val dir = if (task.upload) R.string.workspace_uploaded_to else R.string.workspace_saved_from
                            Text(stringResource(dir, formatCode(task.code)), style = MaterialTheme.typography.bodySmall,
                                color = colors.onSurfaceVariant)
                        }
                    }
                    HorizontalDivider(Modifier.padding(start = 52.dp), color = colors.outlineVariant)
                }
            }
            item {
                Text(stringResource(R.string.workspace_history), Modifier.fillMaxWidth().padding(vertical = 14.dp),
                    color = colors.onSurfaceVariant, textAlign = TextAlign.Center,
                    style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

@Composable
private fun WorkspaceBrand(compact: Boolean, short: Boolean, custom: Boolean = false, network: (() -> Unit)? = null) {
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
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(start = PhoneGutter, end = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            androidx.compose.foundation.Image(mark, null, Modifier.size(25.dp))
            Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold,
                letterSpacing = (-.4).sp, maxLines = 1)
            Spacer(Modifier.weight(1f))
            if (network != null) {
                val label = stringResource(if (custom) R.string.pocket_self_hosted else R.string.connect_server_official)
                val ink = MaterialTheme.colorScheme.onSurfaceVariant
                Row(Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp).clip(ControlShape)
                    .clickable(role = Role.Button, onClick = network).padding(horizontal = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically) {
                    val iconOnly = LocalDensity.current.fontScale > 1.2f
                    Icon(painterResource(R.drawable.ic_server), if (iconOnly) label else null, Modifier.size(17.dp), tint = ink)
                    if (!iconOnly) Text(label, style = MaterialTheme.typography.labelMedium, color = ink)
                }
            }
        }
    }
}

@Composable
private fun Destination(
    destination: Page, page: Page, modifier: Modifier, expanded: Boolean, short: Boolean, select: (Page) -> Unit,
    horizontal: Boolean = false, iconsOnly: Boolean = false, rail: Boolean = false,
) {
    val colors = MaterialTheme.colorScheme
    val active = destination == page
    val ink = feedbackColor(if (active) colors.onPrimaryContainer else colors.onSurfaceVariant)
    val label = stringResource(destination.title)
    val image = when (destination) {
        Page.Connect -> R.drawable.ic_desktop
        Page.Devices -> R.drawable.ic_devices_outline
        Page.Transfers -> R.drawable.ic_transfer_pair
        Page.Settings -> R.drawable.ic_settings_outline
    }
    val target = modifier.heightIn(min = if (expanded || horizontal || short) 48.dp else 60.dp)
        .background(feedbackColor(if (active && rail) colors.primaryContainer else Color.Transparent), ControlShape)
        .clip(ControlShape)
        .selectable(active, role = Role.Tab) { select(destination) }
    @Composable fun symbol() {
        Icon(painterResource(image), if (destination == Page.Settings || iconsOnly) label else null, Modifier.size(22.dp), tint = ink)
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
            if (!iconsOnly) { Spacer(Modifier.height(2.dp)); caption() }
        }
    }
}

private data class Edit(val device: BookDevice? = null, val delete: Boolean = false, val suggestion: RecentDevice? = null)

@Composable
private fun Devices(
    model: AccountModel, ui: UiState, wide: Boolean, short: Boolean, launch: (String, DeviceAction) -> Unit,
) {
    val owner = model.owner
    var cloud by rememberSaveable(owner?.id) { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    var favorites by rememberSaveable { mutableStateOf(false) }
    var edit by remember(owner?.session, cloud) { mutableStateOf<Edit?>(null) }
    val devices = if (cloud) model.remote.orEmpty() else model.local
    val context = LocalContext.current
    val full = devices.size >= MAX_BOOK_DEVICES
    fun showLimit() = Toast.makeText(context, R.string.book_limit, Toast.LENGTH_LONG).show()
    val ready = !cloud || (!model.busy && model.remote != null && (model.issue == null || model.issue == R.string.book_limit))
    val layout = if (cloud) model.remoteLayout else model.localLayout
    var selected by rememberSaveable(owner?.id, cloud) { mutableStateOf<String?>(null) }
    val group = selected?.takeIf { it.isEmpty() || layout.group(it) != null }
    var filter by rememberSaveable(owner?.id, cloud) { mutableStateOf(BookFilter.All) }
    var groupsOpen by remember(owner?.session, cloud) { mutableStateOf(false) }
    var moving by remember(owner?.session, cloud) { mutableStateOf<BookDevice?>(null) }
    val narrowed = query.isNotBlank() || favorites || group != null || filter != BookFilter.All
    // The address book stores only a code, so never suggest a peer on a different server.
    val recent = remember(ui.recent, ui.server) { ui.recent.filter { it.server == ui.server.trim() } }
    val suggested = if (cloud || !ready || full || narrowed) emptyList()
        else recent.filter { peer -> devices.none { it.code == peer.code } }
    val filtered = remember(devices, query, favorites, group, filter, recent, layout) {
        layout.visible(devices.visibleDevices(query, favorites), group, filter, recent)
    }
    fun change(d: BookDevice, remove: Boolean) {
        val adding = devices.none { it.code == d.code } && !remove
        if (adding && full) {
            edit = null
            showLimit()
            return
        }
        val newGroup = group?.takeIf { adding && it.isNotEmpty() }
        if (cloud) model.sync(d, remove, newGroup) else model.editLocal(d, remove, newGroup)
        if (adding) {
            filter = BookFilter.All
            favorites = false
            query = ""
        }
        edit = null
    }
    if (groupsOpen || moving != null) {
        val target = moving
        GroupPicker(layout, if (target == null) group else layout.members[target.code].orEmpty(), target,
            save = { result, id ->
                model.organize(cloud, result)
                if (target == null) selected = id
                groupsOpen = false
                moving = null
            }, dismiss = { groupsOpen = false; moving = null })
    }
    LaunchedEffect(cloud) { if (cloud && model.remote == null) model.sync() }
    edit?.takeUnless { it.delete }?.let { request ->
        BackHandler { edit = null }
        DeviceEditor(request.device, devices, cloud, request.suggestion, { edit = null }) { change(it, false) }
        return
    }
    val colors = MaterialTheme.colorScheme
    val empty = devices.isEmpty() && ready && !narrowed
    val scale = LocalDensity.current.fontScale
    val compact = scale > 1.25f || short
    val emptyAction = empty && suggested.isEmpty() && !compact
    LazyColumn(
        modifier = Modifier.safeDrawingPadding().imePadding().widthIn(max = 960.dp).fillMaxSize(),
        contentPadding = PaddingValues(start = PhoneGutter, top = 14.dp, end = PhoneGutter, bottom = 24.dp),
    ) {
        item {
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.spacedBy(8.dp), itemVerticalAlignment = Alignment.CenterVertically) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PhoneTitle(R.string.workspace_my_devices, Modifier.heightIn(min = 40.dp).padding(top = 3.dp))
                    if (ready && !empty && scale <= 1.3f) {
                        val count = pluralStringResource(R.plurals.device_sort_count, filtered.size, filtered.size)
                        Text(filtered.size.toString(), Modifier.semantics { contentDescription = count },
                            style = MaterialTheme.typography.titleSmall, color = colors.onSurfaceVariant)
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (cloud) IconButton({ model.sync() }, enabled = !model.busy, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.Refresh, stringResource(R.string.account_refresh))
                    }
                    if (!emptyAction) TextButton({ if (full) showLimit() else edit = Edit() },
                        modifier = Modifier.heightIn(min = 48.dp), enabled = ready, shape = ControlShape) {
                        Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(5.dp))
                        Text(stringResource(R.string.book_add), fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
        if (owner != null) item {
            SectionTabs(listOf(R.string.device_local_list, R.string.book_remote), if (cloud) 1 else 0) {
                cloud = it == 1
            }
        }
        if (owner != null && !narrowed && model.peers.isNotEmpty()) {
            item { PhoneSection(R.string.account_other_devices) }
            items(model.peers) { peer ->
                val relative = android.text.format.DateUtils.getRelativeTimeSpanString(peer.lastSeen * 1000L)
                Row(Modifier.fillMaxWidth().heightIn(min = 56.dp)
                    .clickable(enabled = peer.code.isNotEmpty()) { launch(peer.code, DeviceAction.Control) }
                    .padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(peer.name, style = MaterialTheme.typography.titleSmall)
                        Text(peer.platform + "  " + formatCode(peer.code), style = MaterialTheme.typography.bodySmall,
                            color = colors.onSurfaceVariant)
                    }
                    Text(relative.toString(), style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                }
            }
        }
        if (!empty || layout.groups.isNotEmpty()) item {
            @Composable fun search(modifier: Modifier) {
                OutlinedTextField(query, { query = it.take(128) }, modifier, singleLine = true,
                    shape = RoundedCornerShape(12.dp), colors = workspaceFieldColors(),
                    textStyle = MaterialTheme.typography.bodyMedium,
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
            @Composable fun tabs() {
                Row(Modifier.selectableGroup()) {
                    for (starred in listOf(false, true)) {
                        val active = favorites == starred
                        val tint = if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
                        Row(Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp)
                            .selectable(active, role = Role.Tab) { favorites = starred }
                            .padding(horizontal = 5.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally)) {
                            if (starred) Icon(painterResource(R.drawable.ic_star_outline), null, Modifier.size(17.dp), tint = tint)
                            Text(stringResource(if (starred) R.string.device_starred else R.string.device_all),
                                style = MaterialTheme.typography.titleSmall, color = tint,
                                fontWeight = if (active) FontWeight.Bold else FontWeight.Medium)
                        }
                    }
                }
            }
            @Composable fun controls(modifier: Modifier) {
                Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.End) {
                    OrganizationControls(layout, group, filter, ready, onGroups = { groupsOpen = true }) { result, chosen ->
                        model.organize(cloud, result)
                        filter = chosen
                    }
                }
            }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                BoxWithConstraints(Modifier.weight(1f).padding(bottom = if (wide) 0.dp else 8.dp)) {
                    if (maxWidth < 275.dp * scale) {
                        Column {
                            tabs()
                            controls(Modifier.fillMaxWidth())
                        }
                    } else Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        tabs()
                        controls(Modifier.weight(1f))
                    }
                }
                if (wide) search(Modifier.width(280.dp))
            }
            if (!wide) search(Modifier.fillMaxWidth())
            if (filter != BookFilter.All) InputChip(
                selected = true, onClick = { filter = BookFilter.All },
                label = { Text(stringResource(filter.title)) },
                trailingIcon = { Icon(Icons.Default.Close, stringResource(R.string.pocket_clear_filter), Modifier.size(16.dp)) })
            Spacer(Modifier.height(8.dp))
        }
        if (cloud && model.busy) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
        if (cloud || model.issue == R.string.account_expired) model.issue?.let { issue ->
            item { Text(stringResource(issue), color = MaterialTheme.colorScheme.error) }
        }
        if (empty && suggested.isEmpty()) item {
            if (!compact) Spacer(Modifier.height(54.dp))
            EmptyWorkspace(R.string.device_empty_title, R.string.device_empty_note, compact,
                art = { EmptyBookArt() }) {
                if (emptyAction) PhoneAction(R.string.book_add, R.drawable.ic_devices_outline) { edit = Edit() }
            }
        } else if (filtered.isEmpty() && ready && !empty) item {
            val (title, note) = if (query.isNotBlank()) R.string.device_empty_search to R.string.device_search_note
                else if (filter != BookFilter.All || group != null) R.string.org_no_match to R.string.org_filter_note
                else R.string.device_no_favorites to R.string.device_star_note
            EmptyWorkspace(title, note, true, art = {}) {
                TextButton({ query = ""; favorites = false; selected = null; filter = BookFilter.All }, Modifier.heightIn(min = 48.dp)) {
                    Text(stringResource(R.string.pocket_clear_filter))
                }
            }
        }
        items(filtered, key = { it.code }) { device ->
            val known = ui.recent.firstOrNull { it.matches(ui.server, device.code) }
            val os = known?.os ?: PeerOs.Unknown
            val caption = listOf(formatCode(device.code), os.caption, layout.group(layout.members[device.code])?.name.orEmpty()).filter(String::isNotBlank).joinToString("  ·  ")
            val identity = if (devices.count { it.name == device.name } > 1)
                device.name + " · " + formatCode(device.code) else device.name
            DeviceEntry(device.name, caption, os, select = { launch(device.code, DeviceAction.Control) },
                hardwareName = known?.name ?: device.name) {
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
                        DropdownMenuItem({ Text(stringResource(R.string.org_move)) }, { menu = false; moving = device },
                            leadingIcon = { Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(19.dp)) },
                            enabled = ready)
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
        if (suggested.isNotEmpty()) {
            item {
                if (empty) Text(stringResource(R.string.device_empty_note), Modifier.padding(top = 4.dp),
                    style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
                PhoneSection(R.string.pocket_recent_add, Modifier.padding(top = 24.dp, bottom = 6.dp))
            }
            items(suggested, key = { "add-" + it.code }) { peer ->
                val number = formatCode(peer.code)
                val label = peer.name.ifBlank { number }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Row(Modifier.weight(1f).clip(ControlShape)
                        .clickable(role = Role.Button, onClickLabel = stringResource(R.string.device_control)) {
                            launch(peer.code, DeviceAction.Control)
                        }.heightIn(min = 76.dp).padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        DesktopThumbnail(peer.os, label)
                        Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                            Text(label, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold,
                                maxLines = 1, overflow = TextOverflow.Ellipsis)
                            val detail = listOf(number.takeIf { peer.name.isNotBlank() }, peer.os.caption.takeIf { it.isNotEmpty() })
                                .filterNotNull().joinToString("  ·  ")
                            if (detail.isNotBlank()) Text(detail, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                        }
                    }
                    IconButton({ edit = Edit(suggestion = peer) }, Modifier.size(48.dp).testTag("add-recent-" + peer.code)) {
                        Icon(Icons.Default.Add, stringResource(R.string.pocket_select_recent, label),
                            Modifier.size(22.dp), tint = colors.primary)
                    }
                }
                HorizontalDivider(Modifier.padding(start = 66.dp), color = colors.outlineVariant)
            }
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
    old: BookDevice?, list: List<BookDevice>, cloud: Boolean, suggestion: RecentDevice?, dismiss: () -> Unit, save: (BookDevice) -> Unit,
) {
    var code by remember { mutableStateOf(old?.code ?: suggestion?.code.orEmpty()) }
    var name by remember { mutableStateOf(old?.name ?: suggestion?.name.orEmpty()) }
    val duplicate = old == null && list.any { it.code == code }
    val displayName = name.trim()
    val length = displayName.codePointCount(0, displayName.length)
    val valid = runCatching { BookDevice(code, displayName, old?.favorite ?: false) }.getOrNull()
    Column(Modifier.safeDrawingPadding().imePadding().widthIn(max = 640.dp).fillMaxSize()
        .verticalScroll(rememberScrollState()).padding(horizontal = PhoneGutter, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(if (old == null) R.string.book_add else R.string.book_edit),
                Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold)
            TextButton(dismiss, Modifier.heightIn(min = 48.dp)) { Text(stringResource(R.string.mt_cancel)) }
        }
        Surface(shape = ControlShape, color = MaterialTheme.colorScheme.surface) {
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                OutlinedTextField(code, {
                    val digits = it.filterNot { c -> c.isWhitespace() || c == '-' }
                    if (digits.length <= 9 && digits.all { c -> c in '0'..'9' }) code = digits
                }, Modifier.fillMaxWidth(), readOnly = old != null, isError = duplicate, singleLine = true,
                    visualTransformation = CodeTransformation,
                    colors = workspaceFieldColors(), shape = RoundedCornerShape(12.dp), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number,
                        imeAction = androidx.compose.ui.text.input.ImeAction.Next),
                    label = { Text(stringResource(R.string.connect_code)) })
                if (duplicate) Text(stringResource(R.string.book_duplicate), color = MaterialTheme.colorScheme.error)
                OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), singleLine = true,
                    colors = workspaceFieldColors(), shape = RoundedCornerShape(12.dp), isError = length > 40,
                    supportingText = { Text(stringResource(R.string.workspace_name_length, length)) },
                    label = { Text(stringResource(R.string.book_name)) })
                Text(stringResource(if (cloud) R.string.book_cloud_note else R.string.book_note),
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                PhoneButton({ valid?.let(save) }, enabled = !duplicate && valid != null, fullWidth = true) {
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
