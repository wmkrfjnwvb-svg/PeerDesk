package ai.peerdesk.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties

@Composable
internal fun DisplayButton(ui: UiState, vm: PeerDeskViewModel) {
    val owner = ui.peer ?: return
    if (!ui.verified) return
    var open by remember(owner, ui.connectionGeneration) { mutableStateOf(false) }
    IconButton(onClick = { open = true }) {
        Icon(
            Icons.Filled.Settings, stringResource(R.string.display_title),
            Modifier.background(Color(0xFF1D4ED8), RoundedCornerShape(10.dp)).padding(7.dp),
            tint = Color.White,
        )
    }
    if (open) {
        // 单独的窗口接管触摸和返回键，避免滚动选项时误操作远端桌面。
        Dialog(onDismissRequest = { open = false }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
            DisplayPanel(
                ui, change = { vm.changeDisplay(owner, it) }, reset = { vm.resetDisplay(owner) },
                viewOnly = vm::changeViewOnly, selectMonitor = vm::selectMonitor, close = { open = false },
            )
        }
    }
}

@Composable
internal fun DisplayPanel(
    ui: UiState,
    change: (DisplayChoice) -> Boolean,
    reset: () -> Boolean,
    viewOnly: (Boolean) -> Boolean,
    selectMonitor: (Long, Int) -> Boolean,
    close: () -> Unit,
) {
    val support = ui.displaySupport ?: return
    val current = ui.display
    val stream = ui.quality
    val colors = MaterialTheme.colorScheme
    val styles = MaterialTheme.typography
    Surface(
        modifier = Modifier.safeDrawingPadding().padding(12.dp).widthIn(max = 480.dp).fillMaxWidth(),
        shape = RoundedCornerShape(24.dp),
    ) {
        Column {
            Row(
                Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(stringResource(R.string.display_title), Modifier.semantics { heading() }, style = styles.titleLarge)
                    ui.peer?.name?.takeIf { it.isNotBlank() }?.let { name ->
                        Text(
                            name, style = styles.labelLarge, color = colors.primary,
                            maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                IconButton(onClick = close) {
                    Icon(Icons.Filled.Close, stringResource(R.string.display_close))
                }
            }
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(start = 20.dp, end = 20.dp, bottom = 20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                InputSetting(ui, viewOnly)
                ui.monitors?.let { MonitorPicker(it, selectMonitor) }
                if (support.available) Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (stream != null && stream.width > 0 && stream.height > 0) {
                        Text(
                            stringResource(R.string.display_sample, stream.width, stream.height, stream.fps),
                            style = styles.labelLarge, color = colors.primary,
                        )
                    }
                    Note(if (ui.savedDisplay != null) R.string.display_remember else R.string.display_hint)
                } else Note(R.string.display_unavailable)
                DisplayReset(ui, reset)
                if (support.picture) {
                    Choices(R.string.display_mode, PictureMode.entries, current.mode, change)
                    Choices(R.string.display_quality, PictureQuality.entries, current.quality, change)
                    Note(R.string.display_picture_hint)
                }
                if (support.fps) {
                    Choices(R.string.display_fps, FpsLimit.entries, current.fps, change)
                }
                if (support.resolution) {
                    Choices(R.string.display_resolution, ResolutionLimit.entries, current.resolution, change)
                    Note(R.string.display_resolution_hint)
                }
            }
        }
    }
}

@Composable
private fun DisplayReset(ui: UiState, reset: () -> Boolean) {
    if (ui.displaySupport?.available != true && !ui.hasDisplayChanges) return
    var failed by remember(ui.peer, ui.hasDisplayChanges) { mutableStateOf(false) }
    Column {
        TextButton(
            onClick = { failed = !reset() }, enabled = ui.hasDisplayChanges,
            modifier = Modifier.heightIn(min = 48.dp),
        ) {
            Text(stringResource(R.string.display_reset))
        }
        if (failed || ui.restoreIncomplete) {
            Text(
                stringResource(if (failed) R.string.display_failed else R.string.display_restore_failed),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

/** 仅主机明确允许时提供开关。限制提示不可点击，避免暗示能在本机解除。 */
@Composable
private fun InputSetting(ui: UiState, change: (Boolean) -> Boolean) {
    val colors = MaterialTheme.colorScheme
    var failed by remember(ui.hostViewOnly, ui.localViewOnly) { mutableStateOf(false) }
    val toggle = if (ui.hostViewOnly == false) {
        Modifier.toggleable(value = ui.localViewOnly, role = Role.Switch) { failed = !change(it) }
    } else Modifier
    val title = when (ui.hostViewOnly) {
        true -> R.string.view_only_host
        false -> R.string.view_only
        null -> R.string.view_only_pending
    }
    val hint = when (ui.hostViewOnly) {
        true -> R.string.view_only_restricted
        false -> R.string.view_only_hint
        null -> R.string.view_only_wait
    }
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp))
            .background(colors.surfaceVariant.copy(alpha = 0.55f)).then(toggle)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(stringResource(title), Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
            if (ui.hostViewOnly == false) {
                Switch(checked = ui.localViewOnly, onCheckedChange = null)
            } else {
                Icon(Icons.Filled.Lock, null, tint = colors.primary)
            }
        }
        Note(hint)
        if (failed) {
            Text(
                stringResource(R.string.view_only_failed),
                Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                color = colors.error, style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

@Composable
private fun Note(message: Int) {
    Text(stringResource(message), color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
}

/** 窄屏或大字号时自动缩减列数。末行平分余宽，不横向藏选项。 */
@Composable
private fun Choices(title: Int, options: List<DisplayChoice>, current: DisplayChoice, choose: (DisplayChoice) -> Boolean) {
    var failed by remember { mutableStateOf<DisplayChoice?>(null) }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(stringResource(title), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleSmall)
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val minWidth = if (current is ResolutionLimit || current is PictureMode) 120.dp else 88.dp
            val columns = (maxWidth / (minWidth * LocalDensity.current.fontScale)).toInt().coerceIn(1, 3)
            Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                for (line in options.chunked(columns)) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        for (option in line) {
                            ChoiceButton(option, current == option, Modifier.weight(1f)) {
                                failed = if (choose(option)) null else option
                            }
                        }
                    }
                    if (failed in line) {
                        Text(
                            stringResource(R.string.display_failed),
                            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                            color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ChoiceButton(option: DisplayChoice, active: Boolean, modifier: Modifier, select: () -> Unit) {
    val colors = MaterialTheme.colorScheme
    val ink = if (active) colors.onPrimaryContainer else colors.onSurface
    Row(
        modifier.clip(RoundedCornerShape(12.dp))
            .background(if (active) colors.primaryContainer else colors.surfaceVariant.copy(alpha = 0.55f))
            .selectable(active, role = Role.RadioButton) { if (!active) select() }
            .heightIn(min = 48.dp).padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (active) Icon(Icons.Filled.Check, null, Modifier.size(16.dp), tint = ink)
        Text(label(option), style = MaterialTheme.typography.labelLarge, color = ink, textAlign = TextAlign.Center)
    }
}

@Composable
private fun label(choice: DisplayChoice): String = when (choice) {
    FpsLimit.Auto, PictureQuality.Auto -> stringResource(R.string.display_auto)
    is FpsLimit -> choice.fps.toString()
    PictureMode.Everyday -> stringResource(R.string.display_everyday)
    PictureMode.Design -> stringResource(R.string.display_design)
    PictureQuality.Smooth -> stringResource(R.string.display_smooth)
    PictureQuality.Hd -> stringResource(R.string.display_hd)
    PictureQuality.Ultra -> stringResource(R.string.display_ultra)
    PictureQuality.Original -> stringResource(R.string.display_original)
    ResolutionLimit.Auto -> stringResource(R.string.display_fit)
    ResolutionLimit.Native -> stringResource(R.string.display_native)
    is ResolutionLimit -> stringResource(R.string.display_height, choice.value)
}
