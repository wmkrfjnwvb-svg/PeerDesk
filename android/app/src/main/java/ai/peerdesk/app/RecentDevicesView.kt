package ai.peerdesk.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

@Composable
internal fun RecentDevicesView(
    devices: List<RecentDevice>,
    onSelect: (RecentDevice) -> Unit,
    onRemove: (RecentDevice) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.recent_devices), Modifier.weight(1f),
                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            if (devices.size > 3) {
                TextButton(onClick = { expanded = !expanded }) {
                    Text(stringResource(if (expanded) R.string.recent_collapse else R.string.recent_all))
                }
            }
        }
        Surface(shape = RoundedCornerShape(18.dp), border = thinBorder()) {
            Column {
                val shown = if (expanded) devices else devices.take(3)
                shown.forEachIndexed { i, d ->
                    key(d.server, d.code) {
                        if (i > 0) HorizontalDivider(Modifier.padding(start = 68.dp),
                            color = MaterialTheme.colorScheme.outline.copy(alpha = 0.17f))
                        DeviceRow(d, onSelect, onRemove)
                    }
                }
            }
        }
    }
}

@Composable
private fun DeviceRow(d: RecentDevice, select: (RecentDevice) -> Unit, remove: (RecentDevice) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val code = formatCode(d.code)
    val name = d.name.ifBlank { code }
    val server = d.server.ifEmpty { stringResource(R.string.connect_server_official) }
    val os = when (d.os) {
        PeerOs.MacOs -> "macOS"
        PeerOs.Windows -> "Windows"
        PeerOs.Linux -> "Linux"
        PeerOs.Unknown -> ""
    }
    val caption = listOf(code.takeIf { d.name.isNotBlank() }, os.takeIf { it.isNotEmpty() })
        .filterNotNull().joinToString("  ·  ")
    val detail = when {
        caption.isEmpty() -> server
        d.server.isNotEmpty() -> "$caption\n$server"
        else -> caption
    }
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = stringResource(R.string.recent_select)) { select(d) }
            .padding(start = 16.dp, end = 4.dp).heightIn(min = 68.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val blue = MaterialTheme.colorScheme.primary
        Icon(painterResource(R.drawable.ic_desktop), contentDescription = null,
            modifier = Modifier.size(40.dp).background(blue.copy(alpha = 0.1f), RoundedCornerShape(12.dp)).padding(9.dp),
            tint = blue)
        Column(Modifier.weight(1f).padding(horizontal = 12.dp, vertical = 10.dp)) {
            Text(name, style = MaterialTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        Box {
            IconButton(onClick = { menu = true }) {
                Icon(Icons.Default.MoreVert, stringResource(R.string.recent_more, name),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                DropdownMenuItem(text = { Text(stringResource(R.string.recent_remove)) },
                    onClick = { menu = false; remove(d) })
            }
        }
    }
}
