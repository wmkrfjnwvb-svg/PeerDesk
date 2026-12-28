package ai.peerdesk.app

import android.animation.ValueAnimator
import android.content.Context
import android.os.PowerManager
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp

internal val ColorScheme.connected: Color
    get() = if (surface.luminance() < .5f) Color(0xFF68CD89) else Color(0xFF137542)

internal val LocalReduceMotion = androidx.compose.runtime.compositionLocalOf { false }

internal val ControlShape = RoundedCornerShape(8.dp)

@Composable
internal fun actionColors() = ButtonDefaults.buttonColors(
    containerColor = MaterialTheme.colorScheme.primary, contentColor = MaterialTheme.colorScheme.onPrimary,
    disabledContainerColor = MaterialTheme.colorScheme.surfaceVariant,
    disabledContentColor = MaterialTheme.colorScheme.onSurfaceVariant,
)

internal fun Context.reducedMotion() = !ValueAnimator.areAnimatorsEnabled() ||
    getSystemService(PowerManager::class.java)?.isPowerSaveMode == true

// Only animate the response to a changed state. Compose also applies Android's duration scale.
@Composable
internal fun feedbackColor(target: Color): Color {
    val context = LocalContext.current
    val reduce = LocalReduceMotion.current || remember(context, target) { context.reducedMotion() }
    if (reduce) return target
    return animateColorAsState(target, tween(130), label = "Control state").value
}

@Composable
internal fun ConnectionLabel(label: String, color: Color) {
    Row(Modifier.semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite },
        horizontalArrangement = Arrangement.spacedBy(7.dp), verticalAlignment = Alignment.CenterVertically) {
        Spacer(Modifier.size(7.dp).background(feedbackColor(color), CircleShape))
        Text(label, style = MaterialTheme.typography.labelLarge, color = color)
    }
}
