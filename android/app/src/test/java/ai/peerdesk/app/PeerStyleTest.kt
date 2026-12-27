package ai.peerdesk.app

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertTrue
import org.junit.Test

class PeerStyleTest {
    private fun contrast(label: String, ink: Color, canvas: Color, minimum: Float = 4.5f) {
        val foreground = ink.luminance()
        val background = canvas.luminance()
        val ratio = (maxOf(foreground, background) + .05f) / (minOf(foreground, background) + .05f)
        assertTrue("$label has contrast $ratio, expected $minimum", ratio >= minimum)
    }

    @Test fun statusActionAndFieldContrastAcrossAppearanceModes() {
        for (scheme in listOf(PeerDeskLightColors, PeerDeskDarkColors)) with(scheme) {
            for (base in listOf(background, surface, surfaceContainerLow, surfaceVariant)) {
                contrast("Main label", onSurface, base)
                contrast("Secondary label", onSurfaceVariant, base)
                contrast("Action", primary, base)
                contrast("Connected", connected, base)
                contrast("Warning", tertiary, base)
                contrast("Error", error, base)
                contrast("Field edge", outline, base, 3f)
            }
            contrast("Primary action", onPrimary, primary)
            contrast("Selected tool", onPrimaryContainer, primaryContainer)
            contrast("Connected action", onSecondaryContainer, secondaryContainer)
            contrast("Error banner", onErrorContainer, errorContainer)
            contrast("Destructive action", onError, error)
        }
    }
}
