package ai.peerdesk.app

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

// DocumentsUI accepts a file as the initial URI and shows its containing directory.
// Document IDs can be opaque. Never infer a path, request tree access or grant a parent.
internal fun locateTransfer(uri: Uri) = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
    addCategory(Intent.CATEGORY_OPENABLE)
    type = "*/*"
    putExtra(DocumentsContract.EXTRA_INITIAL_URI, uri)
}

internal fun fileIntent(uri: Uri, type: String, share: Boolean) =
    Intent(if (share) Intent.ACTION_SEND else Intent.ACTION_VIEW).apply {
        require(uri.scheme == "content")
        if (share) {
            this.type = type
            putExtra(Intent.EXTRA_STREAM, uri)
            clipData = ClipData.newRawUri(null, uri)
        } else setDataAndType(uri, type)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }

private suspend fun Context.readableType(uri: Uri, name: String): String? = withContext(Dispatchers.IO) {
    try {
        contentResolver.openAssetFileDescriptor(uri, "r")?.use { } ?: return@withContext null
        contentResolver.getType(uri)?.takeIf { it.isNotBlank() && it != "application/octet-stream" }
            ?: MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
            ?: "application/octet-stream"
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }
}

@Composable
internal fun TransferActions(record: CompletedTransfer, remove: () -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val shareTitle = stringResource(R.string.transfer_share)
    var failure by remember { mutableIntStateOf(0) }
    val uri = record.document
    val folder = remember(uri) {
        uri != null && (DocumentsContract.isDocumentUri(context, uri) ||
            // OEMs can limit provider discovery. Standard SAF document IDs are still valid.
            (uri.pathSegments.size == 2 && uri.pathSegments.first() == "document"))
    }
    // The user may close the system browser or tap another file. Neither
    // outcome is an upload and we deliberately ignore the returned selection.
    val browser = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {}
    var open by remember { mutableStateOf(false) }
    var confirm by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    fun openDocument(share: Boolean) {
        open = false
        if (busy || uri == null) return
        busy = true
        scope.launch {
            val type = context.readableType(uri, record.name)
            busy = false
            if (type == null) {
                failure = R.string.transfer_unavailable
                return@launch
            }
            val action = when {
                share -> Intent.createChooser(fileIntent(uri, type, true), shareTitle)
                folder -> locateTransfer(uri)
                else -> fileIntent(uri, type, false)
            }
            try {
                if (folder && !share) browser.launch(action) else context.startActivity(action)
            } catch (_: android.content.ActivityNotFoundException) {
                failure = R.string.transfer_no_app
            } catch (_: SecurityException) {
                failure = R.string.transfer_unavailable
            }
        }
    }
    val colors = MaterialTheme.colorScheme
    Box {
        IconButton({ open = true }, Modifier.size(48.dp), enabled = !busy) {
            if (busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            else Icon(Icons.Default.MoreVert, stringResource(R.string.transfer_actions, record.name),
                Modifier.size(21.dp), tint = colors.onSurfaceVariant)
        }
        DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape,
            containerColor = colors.surface, modifier = Modifier.widthIn(min = 184.dp)) {
            DropdownMenuItem(
                text = { Text(stringResource(if (folder) R.string.transfer_folder else R.string.transfer_open)) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(19.dp)) },
                enabled = uri != null, onClick = { openDocument(false) })
            DropdownMenuItem(
                text = { Text(stringResource(R.string.transfer_share)) },
                leadingIcon = { Icon(Icons.Default.Share, null, Modifier.size(19.dp)) },
                enabled = uri != null, onClick = { openDocument(true) })
            HorizontalDivider(color = colors.outlineVariant)
            DropdownMenuItem(
                text = { Text(stringResource(R.string.transfer_remove), color = colors.error) },
                leadingIcon = { Icon(Icons.Default.Delete, null, Modifier.size(19.dp), tint = colors.error) },
                onClick = { open = false; confirm = true })
        }
    }
    if (failure != 0) AlertDialog(
        onDismissRequest = { failure = 0 },
        confirmButton = { TextButton({ failure = 0 }) { Text(stringResource(R.string.mt_close)) } },
        text = { Text(stringResource(failure)) },
        shape = ControlShape,
        containerColor = colors.surface,
    )
    if (confirm) WorkspaceDialog(
        title = record.name,
        confirmLabel = stringResource(R.string.transfer_remove),
        onDismiss = { confirm = false },
        onConfirm = { confirm = false; remove() },
        destructive = true,
    ) { Text(stringResource(R.string.transfer_remove_note)) }
}
