package ai.peerdesk.app

import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp

internal val DeviceAction.title: Int get() = when (this) {
    DeviceAction.Control -> R.string.device_control
    DeviceAction.Terminal -> R.string.device_terminal
    DeviceAction.Files -> R.string.device_files
}

internal val DeviceAction.icon: Int get() = when (this) {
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
    val shape = ControlShape
    val height = if (primary) 52.dp else 48.dp
    @Composable fun control(modifier: Modifier) {
        val desktop = DeviceAction.Control
        Button(
            onClick = { onAction(desktop) }, enabled = canConnect, shape = shape,
            contentPadding = PaddingValues(horizontal = 8.dp, vertical = 12.dp),
            modifier = modifier.heightIn(min = height),
            colors = ButtonDefaults.buttonColors(
                containerColor = if (primary) PeerBlue else colors.primaryContainer,
                contentColor = if (primary) Color.White else colors.onPrimaryContainer,
                disabledContainerColor = colors.surfaceVariant, disabledContentColor = colors.onSurfaceVariant,
            ),
        ) {
            Icon(painterResource(desktop.icon), null, Modifier.size(20.dp))
            Text(stringResource(desktop.title), Modifier.padding(start = 8.dp),
                style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
        }
    }
    @Composable fun RowScope.tools(wide: Boolean) {
        for (action in listOf(DeviceAction.Terminal, DeviceAction.Files)) {
            val label = stringResource(action.title)
            Button(
                onClick = { onAction(action) },
                modifier = if (wide) Modifier.weight(1f).heightIn(min = 48.dp) else Modifier.size(height),
                enabled = canUseTools, shape = shape,
                contentPadding = PaddingValues(horizontal = 6.dp, vertical = 8.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = colors.primaryContainer, contentColor = colors.onPrimaryContainer,
                    disabledContainerColor = Color.Transparent, disabledContentColor = colors.onSurfaceVariant,
                ),
            ) {
                Icon(painterResource(action.icon), label, Modifier.size(21.dp))
                if (wide) Text(label, Modifier.padding(start = 8.dp).clearAndSetSemantics {},
                    style = MaterialTheme.typography.labelLarge)
            }
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (primary || maxWidth < 280.dp || LocalDensity.current.fontScale > 1.2f) {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                control(Modifier.fillMaxWidth())
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) { tools(true) }
            }
        } else {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically) {
                control(Modifier.weight(1f))
                tools(false)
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
        PeerOs.Linux -> colors.tertiary
        PeerOs.Windows, PeerOs.Unknown -> colors.primary
    }
    Box(modifier.size(40.dp).background(tint.copy(alpha = .09f), RoundedCornerShape(10.dp)),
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
internal fun DevicePasswordPage(
    action: DeviceAction, ui: UiState, vm: PeerDeskViewModel, dismiss: () -> Unit, submit: () -> Unit,
) {
    val focus = remember { FocusRequester() }
    val valid = canStartConnection(ui.code, ui.password)
    Box(Modifier.fillMaxSize().safeDrawingPadding().imePadding(), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.widthIn(max = 540.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(action.title), Modifier.weight(1f),
                    style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                TextButton(dismiss) { Text(stringResource(R.string.session_cancel)) }
            }
            Surface(shape = RoundedCornerShape(16.dp)) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        DeviceBadge(ui.recent.find { it.matches(ui.server, ui.code) }?.os ?: PeerOs.Unknown)
                        Column {
                            Text(formatCode(ui.code), style = MaterialTheme.typography.titleMedium)
                            Text(ui.server.ifBlank { stringResource(R.string.connect_server_official) },
                                style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    OutlinedTextField(ui.password, vm::setPassword, Modifier.fillMaxWidth().focusRequester(focus),
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { if (valid) submit() }),
                        shape = RoundedCornerShape(8.dp), singleLine = true, visualTransformation = PasswordVisualTransformation(),
                        label = { Text(stringResource(R.string.connect_password)) })
                    RememberChoice(ui, vm)
                    Button(onClick = submit, enabled = valid, modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
                        shape = ControlShape, colors = actionColors()) {
                        Text(stringResource(R.string.connect_button))
                    }
                }
            }
        }
    }
    LaunchedEffect(focus) { focus.requestFocus() }
}
