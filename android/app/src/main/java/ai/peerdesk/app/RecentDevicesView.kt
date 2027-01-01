package ai.peerdesk.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Composable
internal fun RecentDevicesView(
    devices: List<RecentDevice>,
    onSelect: (RecentDevice) -> Unit,
    onRemove: (RecentDevice) -> Unit,
    onAction: (RecentDevice, DeviceAction) -> Unit,
    currentServer: String = "",
) {
    var expanded by remember { mutableStateOf(false) }
    var search by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf<PeerOs?>(null) }
    var menu by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val platforms = remember(devices) { devices.map { it.os }.distinct().filter { it.caption.isNotBlank() } }
    LaunchedEffect(platforms) {
        if (filter !in platforms) filter = null
    }
    val matches = remember(devices, filter, query) {
        val needle = query.trim()
        val code = needle.filterNot { it.isWhitespace() || it == '-' }
        devices.filter { d ->
            (filter == null || filter == d.os) && (needle.isEmpty() || d.name.contains(needle, true) ||
                code.isNotEmpty() && d.code.contains(code) || d.server.contains(needle, true))
        }
    }
    fun closeSearch() {
        focus.clearFocus()
        query = ""
        search = false
    }
    BackHandler(enabled = search && !menu, onBack = ::closeSearch)
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val compact = maxWidth < 470.dp * LocalDensity.current.fontScale
        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                PhoneSection(R.string.recent_devices, Modifier.weight(1f))
                IconButton({ if (search) closeSearch() else search = true }, Modifier.size(48.dp)) {
                    Icon(if (search) Icons.Default.Close else Icons.Default.Search,
                        stringResource(if (search) R.string.workspace_close_device_search else R.string.workspace_search),
                        modifier = Modifier.size(21.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Box {
                    val all = stringResource(R.string.workspace_all)
                    val current = filter?.caption ?: all
                    val hint = stringResource(R.string.workspace_filter)
                    if (compact) {
                        IconButton({ menu = true }, Modifier.size(48.dp).semantics { stateDescription = current }) {
                            Icon(painterResource(R.drawable.ic_filter_devices), hint,
                                modifier = Modifier.size(21.dp), tint = if (filter == null) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary)
                        }
                    } else {
                        TextButton({ menu = true }, Modifier.heightIn(min = 48.dp)) {
                            Text(current)
                            Icon(Icons.Default.ArrowDropDown, hint)
                        }
                    }
                    DropdownMenu(menu, { menu = false }, shape = ControlShape) {
                        for (os in listOf(null) + platforms) {
                            DropdownMenuItem(text = { Text(os?.caption ?: all) },
                                trailingIcon = if (os == filter) {{ Icon(Icons.Default.Check, null) }} else null,
                                onClick = { filter = os; menu = false })
                        }
                    }
                }
            }
            if (compact && filter != null) {
                TextButton({ filter = null }, Modifier.heightIn(min = 48.dp)) {
                    Text(filter?.caption.orEmpty())
                    Icon(Icons.Default.Close, stringResource(R.string.workspace_clear), Modifier.padding(start = 6.dp))
                }
            }
            if (search) {
                val request = remember { FocusRequester() }
                OutlinedTextField(query, { query = it.take(128) }, Modifier.fillMaxWidth().focusRequester(request),
                    singleLine = true, label = { Text(stringResource(R.string.workspace_search)) },
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(onSearch = { focus.clearFocus() }),
                    trailingIcon = if (query.isEmpty()) null else {{
                        IconButton({ query = "" }, Modifier.size(48.dp)) {
                            Icon(Icons.Default.Close, stringResource(R.string.device_clear_search))
                        }
                    }},
                    colors = workspaceFieldColors(), shape = ControlShape)
                LaunchedEffect(request) { request.requestFocus() }
            }
            if (matches.isEmpty()) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.device_empty_search), Modifier.weight(1f).padding(vertical = 12.dp),
                        color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
                    if (query.isNotEmpty() || filter != null) {
                        TextButton({ query = ""; filter = null }, Modifier.heightIn(min = 48.dp)) {
                            Text(stringResource(R.string.recent_clear_filters))
                        }
                    }
                }
            }
            Surface(color = MaterialTheme.colorScheme.workspaceCanvas) {
                Column {
                    val shown = if (expanded) matches else matches.take(3)
                    shown.forEachIndexed { i, d ->
                        key(d.server, d.code) {
                            if (i > 0) HorizontalDivider(Modifier.padding(start = if (compact) 64.dp else 0.dp),
                                color = MaterialTheme.colorScheme.outlineVariant)
                            DeviceRow(d, onSelect, onRemove, onAction, devices.count { it.name == d.name } > 1,
                                d.server != currentServer.trim() || devices.count { it.code == d.code } > 1)
                        }
                    }
                    if (matches.size > 3) {
                        TextButton({ expanded = !expanded }, Modifier.fillMaxWidth().heightIn(min = 48.dp)) {
                            Text(stringResource(if (expanded) R.string.recent_collapse else R.string.recent_all))
                            Icon(if (expanded) Icons.Default.KeyboardArrowUp else Icons.Default.KeyboardArrowDown, null)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun DeviceRow(d: RecentDevice, select: (RecentDevice) -> Unit, remove: (RecentDevice) -> Unit, action: (RecentDevice, DeviceAction) -> Unit, duplicate: Boolean, showServer: Boolean) {
    var menu by remember { mutableStateOf(false) }
    var confirmRemoval by remember(d) { mutableStateOf(false) }
    val code = formatCode(d.code)
    val name = d.name.ifBlank { code }
    val server = d.server.ifEmpty { stringResource(R.string.connect_server_official) }
    val os = d.os.caption
    val caption = listOf(code.takeIf { d.name.isNotBlank() }, os.takeIf { it.isNotEmpty() })
        .filterNotNull().joinToString("  ·  ")
    val detail = when {
        caption.isEmpty() -> server
        showServer -> "$caption\n$server"
        else -> caption
    }
    val identity = if (duplicate && name != code) "$name · $code" else name
    DeviceEntry(name, detail, d.os, select = { select(d) }) {
        Box {
            IconButton(onClick = { menu = true }, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, identity),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false },
                shape = androidx.compose.foundation.shape.RoundedCornerShape(14.dp),
                containerColor = MaterialTheme.colorScheme.surface,
                modifier = Modifier.widthIn(min = 194.dp, max = 272.dp)) {
                Text(server, Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                ActionMenuItems { choice -> menu = false; action(d, choice) }
                DropdownMenuItem(text = { Text(stringResource(R.string.recent_remove), color = MaterialTheme.colorScheme.error) },
                    leadingIcon = { Icon(Icons.Default.Delete, null, Modifier.size(19.dp), tint = MaterialTheme.colorScheme.error) },
                    onClick = { menu = false; confirmRemoval = true })
            }
        }
    }
    if (confirmRemoval) WorkspaceDialog(
        title = stringResource(R.string.recent_remove_title),
        confirmLabel = stringResource(R.string.recent_remove_action),
        destructive = true,
        onDismiss = { confirmRemoval = false },
        onConfirm = {
            if (confirmRemoval) {
                confirmRemoval = false
                remove(d)
            }
        },
    ) {
        Text(name, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(detail, maxLines = 2, overflow = TextOverflow.Ellipsis)
        Text(stringResource(R.string.recent_remove_note))
    }
}
