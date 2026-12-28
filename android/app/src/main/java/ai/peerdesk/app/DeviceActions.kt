package ai.peerdesk.app

import androidx.compose.foundation.background
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.clickable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.password
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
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

internal val connectionModes = listOf(DeviceAction.Control, DeviceAction.Files, DeviceAction.Terminal)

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

/** The title selects a target. Each labelled action launches its own tool. */
@Composable
internal fun DeviceEntry(
    name: String, code: String, detail: String, os: PeerOs, select: () -> Unit,
    open: (DeviceAction) -> Unit, hardwareName: String = name, trailing: @Composable RowScope.() -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val identity = if (name == code) code else "$name · $code"
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val scale = LocalDensity.current.fontScale.coerceAtLeast(1f)
        val stacked = maxWidth < 460.dp * scale
        val showLabels = maxWidth >= (if (stacked) 246.dp else 660.dp) * scale
        val withIcons = !showLabels || !stacked || maxWidth >= 300.dp * scale
        val badge = maxWidth >= 236.dp * scale
        @Composable fun RowScope.actions() {
            for (action in connectionModes) {
                if (stacked && action != DeviceAction.Control) {
                    VerticalDivider(Modifier.height(15.dp), color = colors.outlineVariant)
                }
                val primary = action == DeviceAction.Control
                val description = stringResource(action.title) + " · " + identity
                val width = if (stacked) Modifier.weight(1f) else Modifier.widthIn(min = 48.dp)
                TextButton(
                    onClick = { open(action) }, shape = ControlShape,
                    modifier = width.heightIn(min = 48.dp).semantics { contentDescription = description },
                    contentPadding = PaddingValues(horizontal = if (stacked) 4.dp else 10.dp, vertical = 8.dp),
                    colors = ButtonDefaults.textButtonColors(
                        contentColor = if (primary) colors.primary else colors.onSurface,
                        containerColor = Color.Transparent,
                    ),
                ) {
                    if (withIcons) Icon(painterResource(action.icon), null, Modifier.size(17.dp))
                    if (showLabels) {
                        Text(stringResource(if (primary) R.string.connect_button else action.title),
                            Modifier.padding(start = if (withIcons) 6.dp else 0.dp).clearAndSetSemantics {},
                            style = MaterialTheme.typography.labelLarge.copy(fontSize = 13.sp))
                    }
                }
            }
        }
        Column(Modifier.fillMaxWidth().padding(top = if (stacked) 7.dp else 0.dp, bottom = if (stacked) 10.dp else 0.dp)) {
            Row(Modifier.fillMaxWidth().heightIn(min = if (stacked) 57.dp else 76.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Row(Modifier.weight(1f).heightIn(min = 48.dp)
                    .clickable(onClickLabel = stringResource(R.string.recent_select), onClick = select)
                    .padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    if (badge) DesktopThumbnail(os, hardwareName)
                    Column(Modifier.weight(1f).padding(start = if (badge) 12.dp else 0.dp, end = 8.dp)) {
                        Text(name, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleMedium.copy(fontSize = 15.sp), fontWeight = FontWeight.SemiBold)
                        Text(detail, maxLines = if (stacked) 3 else 2, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp), color = colors.onSurfaceVariant)
                    }
                }
                if (!stacked) actions()
                trailing()
            }
            if (stacked) Row(Modifier.fillMaxWidth().padding(top = 4.dp)
                .clip(RoundedCornerShape(11.dp)).background(colors.surfaceContainerLow),
                verticalAlignment = Alignment.CenterVertically) { actions() }
        }
    }
}

@Composable
internal fun ActionMenuItems(onAction: (DeviceAction) -> Unit) {
    for (action in connectionModes) DropdownMenuItem(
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
internal fun DeviceAuthorization(
    action: DeviceAction, ui: UiState, vm: PeerDeskViewModel, overlay: Boolean,
    dismiss: () -> Unit, submit: () -> Unit,
) {
    val focus = remember { FocusRequester() }
    val valid = canStartConnection(ui.code, ui.password)
    val colors = MaterialTheme.colorScheme
    val name = stringResource(action.title)
    var revealed by remember(ui.profile, ui.code, ui.server) { mutableStateOf(false) }
    androidx.lifecycle.compose.LifecycleEventEffect(androidx.lifecycle.Lifecycle.Event.ON_PAUSE) {
        revealed = false
    }
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding().imePadding(), contentAlignment = Alignment.Center) {
        if (overlay) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = .36f))
                .clickable(onClick = dismiss).clearAndSetSemantics {})
        }
        val scale = LocalDensity.current.fontScale
        val short = maxHeight < 325.dp
        val peer = ui.recent.firstOrNull { it.matches(ui.server, ui.code) }
            ?.takeIf { overlay && maxHeight >= 368.dp && scale <= 1.3f && it.name.isNotBlank() }
        val inline = short && maxWidth >= 420.dp * scale
        val choiceInHeader = inline && maxWidth >= 500.dp * scale && scale <= 1.15f && !ui.saveFailed
        val shallow = choiceInHeader && maxHeight < 144.dp && maxWidth >= 540.dp * scale
        val margin = when {
            shallow -> 0.dp
            short -> 4.dp
            else -> 16.dp
        }
        @Composable fun hint(modifier: Modifier) {
            Text(stringResource(R.string.connect_password_note), modifier,
                style = if (short) MaterialTheme.typography.bodySmall else MaterialTheme.typography.bodyMedium,
                color = colors.onSurfaceVariant)
        }
        Surface(
            modifier = Modifier.widthIn(max = if (inline) 600.dp else 462.dp)
                .padding(margin).semantics { paneTitle = name },
            shape = if (short) ControlShape else PanelCorner, color = colors.surface, border = thinBorder(),
        ) {
            Column(
                Modifier.fillMaxWidth().verticalScroll(rememberScrollState())
                    .padding(horizontal = if (short) 12.dp else 18.dp, vertical = if (short) 0.dp else 12.dp),
                verticalArrangement = Arrangement.spacedBy(if (shallow) 0.dp else if (short) 2.dp else 10.dp),
            ) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    if (peer != null && this@BoxWithConstraints.maxWidth >= 360.dp) DesktopThumbnail(peer.os, peer.name)
                    else if (scale <= 1.3f) Icon(painterResource(action.icon), null, Modifier.size(24.dp), tint = colors.primary)
                    Column(Modifier.weight(1f)) {
                        if (peer != null) Text(peer.name, Modifier.semantics { heading() },
                            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (!overlay && !short) Text(name, Modifier.semantics { heading() },
                            style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
                        Text(formatCode(ui.code),
                            style = if (peer == null) MaterialTheme.typography.titleMedium else MaterialTheme.typography.bodyMedium,
                            fontFamily = FontFamily.Monospace,
                            fontWeight = if (peer == null) FontWeight.SemiBold else FontWeight.Normal)
                        if (!short || ui.server.isNotBlank()) {
                            Text(ui.server.ifBlank { stringResource(R.string.connect_server_official) },
                                style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                        }
                    }
                    if (shallow) hint(Modifier.weight(1f))
                    if (choiceInHeader) Box(Modifier.widthIn(max = 212.dp)) { RememberChoice(ui, vm) }
                    if (overlay) IconButton(dismiss, modifier = Modifier.size(48.dp)) {
                        Icon(Icons.Default.Close, stringResource(R.string.mt_cancel))
                    } else TextButton(dismiss) { Text(stringResource(R.string.session_cancel)) }
                }
                @Composable fun submitButton(modifier: Modifier) {
                    Button(onClick = { if (valid) submit() }, enabled = valid,
                        modifier = modifier.heightIn(min = 50.dp),
                        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 8.dp),
                        shape = RoundedCornerShape(11.dp), colors = actionColors()) {
                        Text(if (overlay) name else stringResource(R.string.connect_button), fontWeight = FontWeight.SemiBold)
                    }
                }
                // Keep the same editable node when the IME reduces the viewport. On a
                // short landscape window place the action in the field's row.
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(ui.password, vm::setPassword, Modifier.weight(1f).focusRequester(focus)
                        .semantics { if (!revealed) password() },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done,
                            autoCorrectEnabled = false),
                        keyboardActions = KeyboardActions(onDone = { if (valid) submit() }),
                        colors = workspaceFieldColors(), shape = RoundedCornerShape(12.dp), singleLine = true,
                        visualTransformation = if (revealed) VisualTransformation.None else PasswordVisualTransformation(),
                        label = { Text(stringResource(R.string.connect_password), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                        trailingIcon = {
                            IconButton(onClick = { revealed = !revealed }, modifier = Modifier.size(48.dp)) {
                                Icon(painterResource(if (revealed) R.drawable.ic_eye_off else R.drawable.ic_eye),
                                    stringResource(if (revealed) R.string.connect_hide_password else R.string.connect_show_password))
                            }
                        },
                    )
                    if (inline) submitButton(Modifier.widthIn(min = 102.dp, max = 180.dp))
                }
                if (!shallow) hint(Modifier.padding(bottom = if (short) 8.dp else 0.dp))
                if (!choiceInHeader) RememberChoice(ui, vm)
                if (!inline) submitButton(Modifier.fillMaxWidth())
            }
        }
    }
    LaunchedEffect(focus) { focus.requestFocus() }
}
