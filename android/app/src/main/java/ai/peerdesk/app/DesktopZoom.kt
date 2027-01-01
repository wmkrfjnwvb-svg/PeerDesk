package ai.peerdesk.app

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import java.text.NumberFormat

private val zoomSteps = listOf(MIN_ZOOM, 1.25f, 1.5f, 1.75f, 2f, 2.5f, 3f, 4f, MAX_ZOOM)

/** Use the visible typing target if possible, otherwise zoom around the visible desktop center. */
internal fun UiState.zoomStep(increase: Boolean): UiState {
    val target = if (increase) zoomSteps.firstOrNull { it > view.zoom + .001f }
        else zoomSteps.lastOrNull { it < view.zoom - .001f }
    if (target == null || containerW <= 0f || containerH <= 0f) return this
    val shown = shownRect
    val left = maxOf(insets.left, shown.left)
    val top = maxOf(insets.top, shown.top)
    val right = minOf(containerW - insets.right, shown.left + shown.width)
    val bottom = minOf(containerH - insets.bottom, shown.top + shown.height, imeVisibleBottom ?: containerH)
    if (left >= right || top >= bottom) return this
    val typing = inputPoint.takeIf { imeVisibleBottom != null }
    val x = typing?.let { shown.left + shown.width * it.first }?.takeIf { it in left..right } ?: (left + right) / 2f
    val y = typing?.let { shown.top + shown.height * it.second }?.takeIf { it in top..bottom } ?: (top + bottom) / 2f
    return copy(view = applyZoom(view, target / view.zoom, x, y + imeShift,
        containerW, containerH, aspect, insets))
}

/** Offer the same local zoom as pinching to users operating with a single tap or TalkBack. */
@Composable
internal fun DesktopZoom(
    view: ViewState, zoom: (Boolean) -> Unit, fit: (() -> Unit)?,
    trigger: @Composable (() -> Unit) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        trigger { expanded = true }
        DropdownMenu(expanded, onDismissRequest = { expanded = false }, shape = ControlShape) {
            Row(Modifier.width(232.dp).padding(horizontal = 8.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
                @Composable fun step(up: Boolean) {
                    val label = stringResource(if (up) R.string.workspace_zoom_in else R.string.workspace_zoom_out)
                    FilledTonalButton({ zoom(up) },
                        Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp).semantics { contentDescription = label },
                        enabled = if (up) view.zoom < MAX_ZOOM - .001f else isZoomed(view),
                        shape = ControlShape, contentPadding = PaddingValues(horizontal = 4.dp)) {
                        Text(if (up) "+" else "−", style = MaterialTheme.typography.titleLarge)
                    }
                }
                step(false)
                Text(NumberFormat.getPercentInstance().format(view.zoom), Modifier.weight(1f),
                    textAlign = androidx.compose.ui.text.style.TextAlign.Center, fontWeight = FontWeight.Medium)
                step(true)
            }
            if (fit != null) DropdownMenuItem(
                text = { Text(stringResource(R.string.workspace_fit_desktop)) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_fit_desktop), null) },
                onClick = { expanded = false; fit() },
            )
        }
    }
}
