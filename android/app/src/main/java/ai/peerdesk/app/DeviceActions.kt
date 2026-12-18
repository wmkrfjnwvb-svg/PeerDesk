package ai.peerdesk.app

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

internal val DeviceAction.title: Int get() = when (this) {
    DeviceAction.Control -> R.string.device_control
    DeviceAction.Terminal -> R.string.device_terminal
    DeviceAction.Files -> R.string.device_files
}

private val DeviceAction.icon: Int get() = when (this) {
    DeviceAction.Control -> R.drawable.ic_desktop
    DeviceAction.Terminal -> R.drawable.ic_terminal_outline
    DeviceAction.Files -> R.drawable.ic_folder_outline
}

/** 首页和单台设备始终采用相同次序。工具有独立的 48dp 触控区域。 */
@Composable
internal fun DeviceActions(
    onAction: (DeviceAction) -> Unit,
    canConnect: Boolean = true,
    canUseTools: Boolean = true,
    primary: Boolean = false,
) {
    val colors = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(12.dp)
    val outline = BorderStroke(1.dp, colors.outline.copy(alpha = 0.32f))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        val desktop = DeviceAction.Control
        val caption = stringResource(desktop.title)
        Button(
            onClick = { onAction(desktop) }, enabled = canConnect, shape = shape,
            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 10.dp),
            modifier = Modifier.weight(1f).heightIn(min = if (primary) 52.dp else 48.dp),
            colors = if (primary) ButtonDefaults.buttonColors() else ButtonDefaults.buttonColors(
                containerColor = colors.primary.copy(alpha = 0.09f), contentColor = colors.primary,
            ),
        ) {
            Icon(painterResource(desktop.icon), null, Modifier.size(19.dp))
            Text(caption, Modifier.padding(start = 8.dp), style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        for (action in listOf(DeviceAction.Terminal, DeviceAction.Files)) {
            OutlinedIconButton({ onAction(action) }, Modifier.size(if (primary) 52.dp else 48.dp),
                enabled = canUseTools, shape = shape, border = outline) {
                Icon(painterResource(action.icon), stringResource(action.title), Modifier.size(21.dp))
            }
        }
    }
}

@Composable
internal fun ActionMenuItems(onAction: (DeviceAction) -> Unit) {
    for (action in DeviceAction.entries) DropdownMenuItem(
        text = { Text(stringResource(action.title)) },
        leadingIcon = { Icon(painterResource(action.icon), null, Modifier.size(19.dp)) },
        onClick = { onAction(action) },
    )
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
}

@Composable
internal fun DeviceBadge(os: PeerOs, modifier: Modifier = Modifier) {
    val colors = MaterialTheme.colorScheme
    val tint = when (os) {
        PeerOs.MacOs -> colors.onSurface
        PeerOs.Linux -> if (colors.background.red < .5f) androidx.compose.ui.graphics.Color(0xFFF6BB63)
            else androidx.compose.ui.graphics.Color(0xFF965312)
        PeerOs.Windows, PeerOs.Unknown -> colors.primary
    }
    Box(modifier.size(42.dp).background(tint.copy(alpha = .09f), RoundedCornerShape(13.dp)),
        contentAlignment = Alignment.Center) {
        Icon(painterResource(if (os == PeerOs.Windows) R.drawable.ic_windows_outline else R.drawable.ic_desktop),
            null, Modifier.size(23.dp), tint = tint)
    }
}

internal val PeerOs.caption: String get() = when (this) {
    PeerOs.MacOs -> "macOS"
    PeerOs.Linux -> "Linux"
    PeerOs.Windows -> "Windows"
    PeerOs.Unknown -> ""
}

@Composable
internal fun RememberChoice(ui: UiState, vm: PeerDeskViewModel) {
    Row(Modifier.toggleable(value = ui.rememberPassword, role = Role.Checkbox,
        onValueChange = vm::rememberPassword).heightIn(min = 48.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Checkbox(checked = ui.rememberPassword, onCheckedChange = null)
        Text(stringResource(R.string.remember_password), style = MaterialTheme.typography.bodyMedium)
    }
    if (ui.saveFailed) Text(stringResource(R.string.device_save_failed),
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
}

@Composable
internal fun DevicePasswordDialog(
    action: DeviceAction, ui: UiState, vm: PeerDeskViewModel, dismiss: () -> Unit, submit: () -> Unit,
) {
    val focus = remember { FocusRequester() }
    val valid = canStartConnection(ui.code, ui.password)
    AlertDialog(onDismissRequest = dismiss,
        properties = androidx.compose.ui.window.DialogProperties(
            securePolicy = androidx.compose.ui.window.SecureFlagPolicy.SecureOn),
        title = { Text(stringResource(action.title)) }, text = {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(formatCode(ui.code), style = MaterialTheme.typography.titleMedium)
            Text(ui.server.ifBlank { stringResource(R.string.connect_server_official) },
                style = MaterialTheme.typography.bodySmall, maxLines = 2, overflow = TextOverflow.Ellipsis)
            OutlinedTextField(ui.password, vm::setPassword, Modifier.fillMaxWidth().focusRequester(focus),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { if (valid) submit() }),
                singleLine = true, visualTransformation = PasswordVisualTransformation(),
                label = { Text(stringResource(R.string.connect_password)) })
            RememberChoice(ui, vm)
        }
    }, confirmButton = {
        Button(onClick = submit, enabled = valid) { Text(stringResource(R.string.connect_button)) }
    }, dismissButton = { TextButton(dismiss) { Text(stringResource(R.string.session_cancel)) } })
    LaunchedEffect(Unit) { focus.requestFocus() }
}
