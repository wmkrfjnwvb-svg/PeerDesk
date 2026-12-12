package ai.peerdesk.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

/** 默认只显示当前屏幕，展开后按握手顺序列出，保持多屏时下方画质选项易于触达。 */
@Composable
internal fun MonitorPicker(list: CoreEvent.Monitors, select: (Long, Int) -> Boolean) {
    var expanded by remember(list.generation) { mutableStateOf(false) }
    var failed by remember(list.generation) { mutableStateOf<Int?>(null) }
    val colors = MaterialTheme.colorScheme
    val styles = MaterialTheme.typography
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp))
                .background(colors.surfaceVariant.copy(alpha = 0.55f))
                .clickable(
                    role = Role.Button,
                    onClickLabel = stringResource(if (expanded) R.string.option_collapse else R.string.option_expand),
                ) { expanded = !expanded }
                .heightIn(min = 52.dp).padding(horizontal = 14.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(painterResource(R.drawable.ic_desktop), null, tint = colors.primary)
            Text(
                stringResource(R.string.monitor_current, list.active + 1, list.screens.size),
                Modifier.weight(1f), style = styles.titleMedium,
            )
            Icon(if (expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown, null)
        }
        if (!expanded) return@Column
        Text(stringResource(R.string.monitor_hint), style = styles.bodySmall, color = colors.onSurfaceVariant)
        Column(Modifier.selectableGroup(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            list.screens.forEachIndexed { index, screen ->
                val selected = index == list.active
                val ink = if (selected) colors.onPrimaryContainer else colors.onSurface
                Row(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                        .background(if (selected) colors.primaryContainer else colors.surface)
                        .selectable(selected, role = Role.RadioButton) {
                            if (!selected) failed = if (select(list.generation, index)) null else index
                        }
                        .heightIn(min = 48.dp).padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Column(Modifier.weight(1f)) {
                        val title = if (index == 0) R.string.monitor_main else R.string.monitor_number
                        Text(stringResource(title, index + 1), color = ink, style = styles.labelLarge)
                        Text(
                            stringResource(R.string.monitor_detail, screen.width, screen.height, screen.x, screen.y),
                            color = if (selected) ink else colors.onSurfaceVariant, style = styles.bodySmall,
                        )
                    }
                    if (selected) Icon(Icons.Filled.Check, null, tint = ink)
                }
                if (failed == index) {
                    Text(
                        stringResource(R.string.monitor_failed),
                        Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                        color = colors.error, style = styles.bodyMedium,
                    )
                }
            }
        }
    }
}
