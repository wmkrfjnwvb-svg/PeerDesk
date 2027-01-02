package ai.peerdesk.app

import android.content.Context
import android.content.Intent
import androidx.core.net.toUri
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

internal val Context.privacyChoices
    get() = getSharedPreferences("privacy-v1", Context.MODE_PRIVATE)

internal val Context.hasConsent get() = privacyChoices.getBoolean("accepted", false)

@Composable
internal fun PrivacyWelcome(accept: () -> Unit) {
    val choices = LocalContext.current.privacyChoices
    var review by remember { mutableStateOf(!choices.contains("accepted")) }
    var details by remember { mutableStateOf(false) }
    fun decline() {
        choices.edit().putBoolean("accepted", false).apply()
        review = false
    }
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.safeDrawingPadding().verticalScroll(rememberScrollState()).padding(24.dp), verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally) {
            Image(painterResource(R.drawable.peerdesk_mark), null, Modifier.size(54.dp))
            Spacer(Modifier.height(12.dp))
            Text(stringResource(R.string.app_name), style = MaterialTheme.typography.titleLarge)
            if (!review) {
                Spacer(Modifier.height(20.dp))
                Text(stringResource(R.string.privacy_paused), color = MaterialTheme.colorScheme.onSurfaceVariant)
                Spacer(Modifier.height(16.dp))
                PhoneButton({ review = true }) { Text(stringResource(R.string.privacy_review)) }
                TextButton({ details = true }) { Text(stringResource(R.string.privacy_policy)) }
            }
        }
    }
    if (details) {
        PrivacyDetails(onDismiss = { details = false })
    } else if (review) {
        WorkspaceDialog(
            title = stringResource(R.string.privacy_welcome),
            confirmLabel = stringResource(R.string.privacy_accept),
            dismissLabel = stringResource(R.string.privacy_decline),
            onConfirm = accept, onDismiss = ::decline,
        ) {
            Text(stringResource(R.string.privacy_intro))
            Text(stringResource(R.string.privacy_optional))
            TextButton({ details = true }) { Text(stringResource(R.string.privacy_policy)) }
        }
    }
}

@Composable
internal fun PrivacyDetails(onDismiss: () -> Unit, withdraw: (() -> Unit)? = null) {
    val context = LocalContext.current
    var noBrowser by remember { mutableStateOf(false) }
    var confirming by remember { mutableStateOf(false) }
    if (confirming && withdraw != null) {
        WorkspaceDialog(
            title = stringResource(R.string.privacy_withdraw),
            confirmLabel = stringResource(R.string.privacy_stop),
            onConfirm = withdraw, onDismiss = { confirming = false }, destructive = true,
        ) { Text(stringResource(R.string.privacy_stop_hint)) }
        return
    }
    WorkspaceDialog(
        title = stringResource(R.string.privacy_policy),
        confirmLabel = stringResource(R.string.privacy_back),
        onConfirm = onDismiss, onDismiss = onDismiss,
        showSecondary = withdraw != null, dismissLabel = stringResource(R.string.privacy_withdraw),
        onSecondary = { confirming = true },
    ) {
        for ((title, text) in listOf(
            R.string.privacy_account to R.string.privacy_account_text,
            R.string.privacy_remote to R.string.privacy_remote_text,
            R.string.privacy_files to R.string.privacy_files_text,
            R.string.privacy_diagnostics to R.string.privacy_diagnostics_text,
            R.string.privacy_choice to R.string.privacy_choice_text,
        )) {
            Text(stringResource(title), fontWeight = FontWeight.SemiBold)
            Text(stringResource(text), color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        TextButton({
            noBrowser = runCatching {
                context.startActivity(Intent(Intent.ACTION_VIEW, "https://peerdesk.cn/privacy".toUri()))
            }.isFailure
        }) { Text(stringResource(R.string.privacy_online)) }
        if (noBrowser) Text(stringResource(R.string.privacy_unavailable))
    }
}

internal enum class DocumentUse(val message: Int) {
    Upload(R.string.privacy_upload), Select(R.string.privacy_select), Save(R.string.privacy_save),
}

private class DocumentRequest(val use: DocumentUse, val launch: () -> Unit)

/** Acknowledging the explanation only opens the system picker. Never persist a URI grant. */
@Composable
internal fun rememberDocumentNotice(model: MobileToolModel, path: String, staged: java.io.File?): (DocumentUse, () -> Unit) -> Unit {
    val choices = LocalContext.current.privacyChoices
    var pending by remember(model, path, staged) { mutableStateOf<DocumentRequest?>(null) }
    pending?.let { request ->
        WorkspaceDialog(
            title = stringResource(R.string.privacy_files),
            confirmLabel = stringResource(R.string.privacy_continue),
            onDismiss = { pending = null },
            onConfirm = {
                pending = null
                choices.edit().putBoolean(request.use.name, true).apply()
                request.launch()
            },
        ) { Text(stringResource(request.use.message)) }
    }
    return { use, launch ->
        if (choices.getBoolean(use.name, false)) launch()
        else pending = DocumentRequest(use, launch)
    }
}
