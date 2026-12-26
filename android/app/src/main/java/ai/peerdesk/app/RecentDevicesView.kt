package ai.peerdesk.app

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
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
) {
    var expanded by remember { mutableStateOf(false) }
    var search by remember { mutableStateOf(false) }
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf<PeerOs?>(null) }
    var menu by remember { mutableStateOf(false) }
    val matches = devices.filter { d ->
        (filter == null || filter == d.os) && (query.isBlank() || d.name.contains(query, true)
            || d.code.contains(query.filterNot(Char::isWhitespace)) || d.server.contains(query, true))
    }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.recent_devices), Modifier.weight(1f),
                style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
            IconButton({ search = !search; query = "" }) {
                Icon(if (search) Icons.Default.Close else Icons.Default.Search,
                    stringResource(if (search) R.string.recent_close_search else R.string.workspace_search))
            }
            Box {
                TextButton({ menu = true }) {
                    Text(filter?.caption ?: stringResource(R.string.workspace_all))
                    Icon(Icons.Default.ArrowDropDown, stringResource(R.string.workspace_filter))
                }
                DropdownMenu(menu, { menu = false }) {
                    DropdownMenuItem({ Text(stringResource(R.string.workspace_all)) }, { filter = null; menu = false })
                    devices.map { it.os }.distinct().filter { it.caption.isNotBlank() }.forEach { os ->
                        DropdownMenuItem({ Text(os.caption) }, { filter = os; menu = false })
                    }
                }
            }
        }
        if (search) OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), singleLine = true,
            label = { Text(stringResource(R.string.workspace_search)) }, colors = workspaceFieldColors(), shape = ControlShape)
        if (matches.isEmpty()) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.device_empty_search), Modifier.weight(1f))
                TextButton(onClick = { query = ""; filter = null }) {
                    Text(stringResource(R.string.recent_clear_filters))
                }
            }
            return@Column
        }
        if (matches.size > 3) {
            TextButton(onClick = { expanded = !expanded }) {
                Text(stringResource(if (expanded) R.string.recent_collapse else R.string.recent_all))
            }
        }
        Surface(color = MaterialTheme.colorScheme.workspaceSurface) {
            Column {
                val shown = if (expanded) matches else matches.take(3)
                shown.forEachIndexed { i, d ->
                    key(d.server, d.code) {
                        if (i > 0) HorizontalDivider(Modifier.padding(start = 68.dp),
                            color = MaterialTheme.colorScheme.outlineVariant)
                        DeviceRow(d, onSelect, onRemove, onAction)
                    }
                }
            }
        }
    }
}

@Composable
private fun DeviceRow(d: RecentDevice, select: (RecentDevice) -> Unit, remove: (RecentDevice) -> Unit, action: (RecentDevice, DeviceAction) -> Unit) {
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
        d.server.isNotEmpty() -> "$caption\n$server"
        else -> caption
    }
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = stringResource(R.string.recent_select)) { select(d) }
            .heightIn(min = 78.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        DeviceBadge(d.os)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 10.dp)) {
            Text(name, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        if (androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp >= 720) {
            for (tool in listOf(DeviceAction.Files, DeviceAction.Terminal)) {
                TextButton({ action(d, tool) }) {
                    Icon(androidx.compose.ui.res.painterResource(tool.icon), null, Modifier.size(18.dp))
                    Text(stringResource(tool.title), Modifier.padding(start = 5.dp))
                }
            }
            Spacer(Modifier.width(12.dp))
        }
        if (androidx.compose.ui.platform.LocalDensity.current.fontScale <= 1.3f) {
            OutlinedButton({ action(d, DeviceAction.Control) }, shape = ControlShape,
                contentPadding = PaddingValues(horizontal = 14.dp)) { Text(stringResource(R.string.connect_button)) }
        }
        Box {
            IconButton(onClick = { menu = true }, modifier = Modifier.size(48.dp)) {
                Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, name),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                ActionMenuItems { choice -> menu = false; action(d, choice) }
                DropdownMenuItem(text = { Text(stringResource(R.string.recent_remove), color = MaterialTheme.colorScheme.error) },
                    onClick = { menu = false; confirmRemoval = true })
            }
        }
    }
    if (confirmRemoval) AlertDialog(
        onDismissRequest = { confirmRemoval = false },
        title = { Text(stringResource(R.string.recent_remove_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(name, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(detail, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(stringResource(R.string.recent_remove_note))
            }
        },
        confirmButton = {
            TextButton(onClick = {
                if (confirmRemoval) {
                    confirmRemoval = false
                    remove(d)
                }
            }) { Text(stringResource(R.string.recent_remove_action), color = MaterialTheme.colorScheme.error) }
        },
        dismissButton = {
            TextButton(onClick = { confirmRemoval = false }) { Text(stringResource(R.string.mt_cancel)) }
        },
    )
}
