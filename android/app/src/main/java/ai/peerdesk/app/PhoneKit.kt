package ai.peerdesk.app

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

internal val PanelCorner = RoundedCornerShape(16.dp)
internal val PhoneGutter = 20.dp

@Composable
internal fun PhoneTitle(id: Int, modifier: Modifier = Modifier) {
    Text(stringResource(id), modifier.semantics { heading() }, fontWeight = FontWeight.SemiBold,
        style = MaterialTheme.typography.headlineSmall.copy(letterSpacing = (-.35).sp))
}

@Composable
internal fun PhoneSection(id: Int, modifier: Modifier = Modifier) {
    Text(stringResource(id), modifier.semantics { heading() }, fontWeight = FontWeight.SemiBold,
        style = MaterialTheme.typography.titleMedium.copy(fontSize = 17.sp, letterSpacing = 0.sp))
}

// Same bundled illustrations as the desktop client. Never display captured remote content here.
@Composable
internal fun DesktopThumbnail(os: PeerOs, name: String, modifier: Modifier = Modifier) {
    val asset = when (os) {
        PeerOs.MacOs -> if (name.contains("book", true)) R.drawable.desk_laptop else R.drawable.desk_studio
        PeerOs.Windows -> R.drawable.desk_monitor
        PeerOs.Linux -> R.drawable.desk_server
        PeerOs.Unknown -> null
    }
    if (asset == null) DeviceBadge(os, modifier)
    else Image(painterResource(asset), null, modifier.size(54.dp, 44.dp))
}

@Composable
internal fun EmptyBookArt() {
    Box(Modifier.size(138.dp, 90.dp), contentAlignment = Alignment.Center) {
        Image(painterResource(R.drawable.desk_monitor), null,
            Modifier.size(106.dp, 85.dp).align(Alignment.TopStart))
        Image(painterResource(R.drawable.desk_laptop), null,
            Modifier.size(82.dp, 66.dp).align(Alignment.BottomEnd))
    }
}

// A pair of files crossing between peers. These shapes stay crisp at arbitrary display densities.
@Composable
internal fun TransferArt() {
    val colors = MaterialTheme.colorScheme
    Canvas(Modifier.size(132.dp, 94.dp)) {
        scale(size.width / 132f, pivot = Offset.Zero) {
            val ink = colors.primary
            drawOval(ink.copy(alpha = .07f), Offset(10f, 79f), Size(112f, 9f))
            drawRoundRect(ink.copy(alpha = .16f), Offset(24f, 14f), Size(56f, 65f), CornerRadius(8f))
            drawRoundRect(colors.surface, Offset(34f, 7f), Size(53f, 65f), CornerRadius(7f))
            drawRoundRect(ink.copy(alpha = .28f), Offset(34f, 7f), Size(53f, 65f), CornerRadius(7f), style = Stroke(1.5f))
            for (i in 0..2) {
                val y = 18f + 7f * i
                drawLine(ink.copy(alpha = .36f), Offset(43f, y), Offset(if (i == 2) 60f else 72f, y), 2.8f, StrokeCap.Round)
            }
            val folder = Path().apply {
                moveTo(14f, 39f); quadraticTo(14f, 33f, 20f, 33f)
                lineTo(44f, 33f); lineTo(52f, 41f); lineTo(96f, 41f)
                quadraticTo(102f, 41f, 101f, 48f); lineTo(98f, 75f)
                quadraticTo(97f, 82f, 91f, 82f); lineTo(24f, 82f)
                quadraticTo(18f, 82f, 17f, 75f); close()
            }
            drawPath(folder, Brush.verticalGradient(listOf(Color(0xFF94B9FF), Color(0xFF3065DB)), 30f, 82f))
            drawCircle(colors.surface, 21f, Offset(98f, 55f))
            drawCircle(Color(0xFF2357D7), 18.5f, Offset(98f, 55f))
            for (sign in listOf(-1f, 1f)) {
                val tip = Offset(98f + 4f * sign, 55f + 9f * sign)
                drawLine(Color.White, tip, tip - Offset(0f, 17f * sign), 2.4f, StrokeCap.Round)
                for (side in listOf(-1f, 1f)) drawLine(Color.White, tip,
                    tip - Offset(4f * side, 4f * sign), 2.4f, StrokeCap.Round)
            }
        }
    }
}

@Composable
internal fun EmptyWorkspace(title: Int, note: Int, compact: Boolean,
    art: @Composable () -> Unit, action: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(vertical = if (compact) 12.dp else 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally) {
        if (!compact) {
            art()
            Spacer(Modifier.height(18.dp))
        }
        PhoneSection(title)
        Spacer(Modifier.height(6.dp))
        Text(stringResource(note), Modifier.widthIn(max = 286.dp), textAlign = TextAlign.Center,
            color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
        Spacer(Modifier.height(18.dp))
        action()
    }
}

internal enum class PhoneButtonTone { Primary, Soft, Outline, Danger }

/** Keep a 48 dp hit target around a lighter 38 dp control. Text may grow with the system font. */
@Composable
internal fun PhoneButton(
    onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, fullWidth: Boolean = false,
    tone: PhoneButtonTone = PhoneButtonTone.Primary, content: @Composable RowScope.() -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val (fill, ink) = if (!enabled) colors.surfaceVariant to colors.onSurfaceVariant else when (tone) {
        PhoneButtonTone.Primary -> colors.primary to colors.onPrimary
        PhoneButtonTone.Soft -> colors.primaryContainer to colors.onPrimaryContainer
        PhoneButtonTone.Outline -> colors.surface to colors.onSurface
        PhoneButtonTone.Danger -> colors.error to colors.onError
    }
    val outlined = tone == PhoneButtonTone.Outline
    val shape = RoundedCornerShape(9.dp)
    val width = if (fullWidth) Modifier.fillMaxWidth() else Modifier
    Box(modifier.then(width).sizeIn(minHeight = 48.dp, minWidth = 48.dp)
        .clip(shape).clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center) {
        Row(width.heightIn(min = 38.dp).background(feedbackColor(fill), shape)
            .then(if (outlined) Modifier.border(1.dp, colors.outlineVariant, shape) else Modifier)
            .padding(horizontal = if (outlined) 11.dp else 14.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
            CompositionLocalProvider(LocalContentColor provides ink) {
                ProvideTextStyle(MaterialTheme.typography.labelLarge.copy(fontSize = 14.sp, letterSpacing = 0.sp)) {
                    content()
                }
            }
        }
    }
}

@Composable
internal fun PhoneAction(title: Int, icon: Int, onClick: () -> Unit) {
    PhoneButton(onClick) {
        Icon(painterResource(icon), null, Modifier.size(17.dp))
        Spacer(Modifier.width(6.dp))
        Text(stringResource(title), textAlign = TextAlign.Center, fontWeight = FontWeight.Medium)
    }
}

// A recognizable folder silhouette and a folded page keep types distinguishable
// without color. Leave the filename column untouched in very short windows.
@Composable
internal fun FileGlyph(folder: Boolean, symbol: Int, tone: Color, compact: Boolean) {
    val side = if (compact) 26.dp else 32.dp
    Box(Modifier.size(side), contentAlignment = Alignment.Center) {
        Canvas(Modifier.fillMaxSize()) {
            scale(size.width / 32f, pivot = Offset.Zero) {
                if (folder) {
                    val tab = Path().apply {
                        moveTo(2f, 8f)
                        quadraticTo(2f, 5f, 5f, 5f)
                        lineTo(12f, 5f)
                        lineTo(16f, 9f)
                        lineTo(27f, 9f)
                        quadraticTo(30f, 9f, 30f, 12f)
                        lineTo(30f, 23f)
                        lineTo(2f, 23f)
                        close()
                    }
                    drawPath(tab, Color(0xFF3568CD))
                    drawRoundRect(Color(0xFFDCEAFF), Offset(4f, 10.5f), Size(24f, 9f), CornerRadius(1.5f))
                    drawRoundRect(Brush.verticalGradient(listOf(Color(0xFF8DB7FF), Color(0xFF4178DF)), 12f, 27f),
                        Offset(1.5f, 12f), Size(29f, 15f), CornerRadius(3f))
                } else {
                    val paper = Path().apply {
                        moveTo(5f, 5f)
                        quadraticTo(5f, 2f, 8f, 2f)
                        lineTo(20f, 2f)
                        lineTo(27f, 9f)
                        lineTo(27f, 27f)
                        quadraticTo(27f, 30f, 24f, 30f)
                        lineTo(8f, 30f)
                        quadraticTo(5f, 30f, 5f, 27f)
                        close()
                    }
                    drawPath(paper, tone.copy(alpha = .13f))
                    drawPath(paper, tone.copy(alpha = .42f), style = Stroke(1f))
                    val fold = Path().apply {
                        moveTo(20f, 2f)
                        lineTo(20f, 9f)
                        lineTo(27f, 9f)
                        close()
                    }
                    drawPath(fold, tone.copy(alpha = .48f))
                    if (symbol == R.drawable.ic_tool_document) {
                        for (y in listOf(14f, 18f, 22f)) {
                            drawLine(tone, Offset(10.5f, y), Offset(if (y == 22f) 17f else 21.5f, y), 1.6f, StrokeCap.Round)
                        }
                    }
                }
            }
        }
        if (!folder && symbol != R.drawable.ic_tool_document) {
            Icon(painterResource(symbol), null, Modifier.offset(y = 2.dp).size(side * .48f), tint = tone)
        }
    }
}
