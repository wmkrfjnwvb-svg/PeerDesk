package ai.peerdesk.app

import androidx.activity.compose.LocalActivity
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp

/** Measure selected labels before allocating the rail so a wrapped caption
 * cannot push the terminal below the fold in a short landscape window. */
@Composable
internal fun toolCaptionWidth(height: Dp): Dp {
    val density = LocalDensity.current
    val measurer = rememberTextMeasurer()
    val style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold)
    val captions = listOf(stringResource(R.string.workspace_desktop),
        stringResource(R.string.device_files), stringResource(R.string.device_terminal))
    val sizes = remember(captions, density, style, measurer) {
        captions.map { measurer.measure(it, style, softWrap = false).size }
    }
    return with(density) {
        // 8dp outside, 8dp between tabs, divider, and two 48dp utility buttons.
        val needed = sizes.fold(113.dp) { total, size ->
            total + maxOf(52.dp, 42.dp + size.height.toDp())
        }
        val width = maxOf(76.dp, sizes.maxOf { it.width }.toDp() + 16.dp)
        if (needed + 2.dp > height || width > 100.dp) 48.dp else width
    }
}

@Composable
internal fun ToolRail(
    current: DeviceAction, expanded: Boolean, iconsOnly: Boolean, canSwitch: Boolean, select: (DeviceAction) -> Unit,
    end: () -> Unit, modifier: Modifier,
) {
    val colors = MaterialTheme.colorScheme
    BoxWithConstraints(modifier.fillMaxHeight().background(colors.surfaceContainerLow)) {
        val collapse = maxHeight < 248.dp
        val onlyOther = maxHeight < 192.dp
        val inset = if (iconsOnly) 0.dp else 4.dp
        Column(Modifier.fillMaxSize().padding(inset), horizontalAlignment = Alignment.CenterHorizontally) {
            Column(Modifier.weight(1f).selectableGroup().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(inset)) {
                for (action in connectionModes) {
                    if (onlyOther && (action == current || action == DeviceAction.Control)) continue
                    val selected = current == action
                    val caption = stringResource(action.title)
                    val label = if (selected) caption else stringResource(R.string.workspace_switch, caption)
                    val visible = if (action == DeviceAction.Control && !expanded) stringResource(R.string.workspace_desktop) else caption
                    val tint = if (selected) colors.onPrimaryContainer else colors.onSurfaceVariant
                    val enabled = selected || canSwitch
                    val hit = Modifier.fillMaxWidth().background(
                        if (selected) colors.primaryContainer else androidx.compose.ui.graphics.Color.Transparent, ControlShape)
                        .selectable(selected, enabled = enabled, role = Role.Tab) { if (!selected) select(action) }
                        .heightIn(min = if (iconsOnly) 48.dp else 52.dp).alpha(if (enabled) 1f else .45f)
                    @Composable fun icon() = Icon(painterResource(action.icon), label, Modifier.size(21.dp), tint)
                    @Composable fun title() = Text(visible, Modifier.clearAndSetSemantics {}, color = tint,
                        textAlign = if (expanded) TextAlign.Start else TextAlign.Center,
                        fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                        style = if (expanded) MaterialTheme.typography.labelLarge else MaterialTheme.typography.labelMedium)
                    if (iconsOnly) {
                        Box(hit, contentAlignment = Alignment.Center) { icon() }
                    } else if (expanded) {
                        Row(hit.padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            icon()
                            title()
                        }
                    } else {
                        Column(hit.padding(vertical = 8.dp), horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterVertically)) {
                            icon()
                            title()
                        }
                    }
                }
            }
            if (collapse) {
                CompactToolMenu(onlyOther, canSwitch, select, end)
            } else {
                HorizontalDivider(color = colors.outlineVariant)
                RotateTool(expanded = expanded)
                ToolUtility(R.drawable.ic_power_session, R.string.workspace_end, expanded, end, danger = true)
            }
        }
    }
}

/** The IME can leave a landscape phone with only two 48dp slots. */
@Composable
private fun CompactToolMenu(
    showDesktop: Boolean, canSwitch: Boolean, select: (DeviceAction) -> Unit, end: () -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        IconButton({ open = true }, Modifier.size(48.dp)) {
            Icon(painterResource(R.drawable.ic_workspace_tools), stringResource(R.string.workspace_menu))
        }
        DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape) {
            Column(Modifier.width(228.dp)) {
                if (showDesktop) {
                    val title = stringResource(R.string.device_control)
                    DropdownMenuItem(
                        text = { Text(title) },
                        leadingIcon = {
                            Icon(painterResource(DeviceAction.Control.icon), stringResource(R.string.workspace_switch, title))
                        },
                        enabled = canSwitch,
                        onClick = { open = false; select(DeviceAction.Control) },
                    )
                }
                RotateTool(expanded = true)
                ToolUtility(R.drawable.ic_power_session, R.string.workspace_end, true,
                    { open = false; end() }, danger = true)
            }
        }
    }
}

@Composable
internal fun RotateTool(modifier: Modifier = Modifier, expanded: Boolean = false, assistant: Boolean = false) {
    val activity = LocalActivity.current
    val portrait = LocalConfiguration.current.orientation == Configuration.ORIENTATION_PORTRAIT
    val enabled = activity != null && !activity.isInMultiWindowMode
    fun rotate() {
        activity?.requestedOrientation = if (portrait) ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            else ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
    }
    if (assistant) {
        AssistantAction(R.drawable.ic_rotate_device, R.string.workspace_rotate,
            caption = if (portrait) R.string.cloud_landscape else R.string.cloud_portrait, enabled = enabled,
            modifier = modifier, action = ::rotate)
    } else {
        ToolUtility(R.drawable.ic_rotate_device, R.string.workspace_rotate, expanded, ::rotate, enabled = enabled)
    }
}

@Composable
private fun ToolUtility(icon: Int, title: Int, expanded: Boolean, action: () -> Unit,
    danger: Boolean = false, enabled: Boolean = true) {
    val colors = MaterialTheme.colorScheme
    val label = stringResource(title)
    val tint = if (danger) colors.error else colors.onSurfaceVariant
    if (expanded) {
        TextButton(action, Modifier.fillMaxWidth().heightIn(min = 48.dp), enabled = enabled,
            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
            colors = ButtonDefaults.textButtonColors(contentColor = tint), shape = ControlShape) {
            Icon(painterResource(icon), label, Modifier.size(21.dp))
            Spacer(Modifier.width(10.dp))
            Text(label, Modifier.weight(1f).clearAndSetSemantics {})
        }
    } else {
        IconButton(action, Modifier.size(48.dp), enabled = enabled,
            colors = IconButtonDefaults.iconButtonColors(contentColor = tint)) {
            Icon(painterResource(icon), label)
        }
    }
}
