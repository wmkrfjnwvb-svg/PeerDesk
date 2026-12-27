package ai.peerdesk.app

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy

/** Scroll the whole decision on a very short screen. Otherwise pin the two actions. */
@Composable
internal fun WorkspaceDialog(
    title: String,
    confirmLabel: String,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
    dismissLabel: String = stringResource(R.string.mt_cancel),
    onSecondary: () -> Unit = onDismiss,
    confirmEnabled: Boolean = true,
    destructive: Boolean = false,
    securePolicy: SecureFlagPolicy = SecureFlagPolicy.Inherit,
    body: (@Composable ColumnScope.() -> Unit)? = null,
) {
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(
        usePlatformDefaultWidth = false, securePolicy = securePolicy,
    )) {
        val colors = MaterialTheme.colorScheme
        BoxWithConstraints(Modifier.safeDrawingPadding().padding(horizontal = 12.dp, vertical = 8.dp)
            .widthIn(max = 536.dp)) {
            val scale = LocalDensity.current.fontScale
            val pin = maxHeight >= 264.dp * scale || maxHeight >= 264.dp && maxWidth >= 244.dp * scale
            val outer = rememberScrollState()
            val inner = rememberScrollState()
            val gutter = if (maxWidth < 320.dp) 12.dp else 20.dp
            Surface(Modifier.fillMaxWidth(), shape = RoundedCornerShape(12.dp), color = colors.surface) {
                Column(if (pin) Modifier else Modifier.verticalScroll(outer)) {
                    val content = if (pin) Modifier.weight(1f, fill = false).verticalScroll(inner) else Modifier
                    Column(content.fillMaxWidth().padding(horizontal = gutter, vertical = 16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text(title, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.SemiBold)
                        if (body != null) ProvideTextStyle(MaterialTheme.typography.bodyMedium) { body() }
                    }
                    HorizontalDivider(color = colors.outlineVariant)
                    FlowRow(Modifier.fillMaxWidth().padding(horizontal = gutter, vertical = 10.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp, androidx.compose.ui.Alignment.End),
                        verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        TextButton(onSecondary, Modifier.heightIn(min = 48.dp), shape = ControlShape) {
                            Text(dismissLabel)
                        }
                        Button(onConfirm, Modifier.heightIn(min = 48.dp), enabled = confirmEnabled,
                            shape = ControlShape, contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
                            colors = if (destructive) ButtonDefaults.buttonColors(
                                containerColor = colors.error, contentColor = colors.onError,
                            ) else actionColors()) {
                            Text(confirmLabel)
                        }
                    }
                }
            }
        }
    }
}
