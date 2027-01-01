package ai.peerdesk.app

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.semantics.Role
import androidx.core.content.FileProvider
import java.io.File
import java.util.UUID
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowForward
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

internal fun fileIntent(uri: Uri, type: String, share: Boolean, name: String? = uri.lastPathSegment) =
    Intent(if (share) Intent.ACTION_SEND else Intent.ACTION_VIEW).apply {
        require(uri.scheme == "content")
        if (share) {
            this.type = type
            putExtra(Intent.EXTRA_STREAM, uri)
            putExtra(Intent.EXTRA_TITLE, name)
            clipData = ClipData.newRawUri(name, uri)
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

// Some receiving apps use the last URI segment instead of querying DISPLAY_NAME.
// Give both the final local filename. Never expose a parent folder or a write grant.
internal fun Context.expireShares() {
    val cutoff = System.currentTimeMillis() - 24 * 60 * 60 * 1000L
    File(cacheDir, "outgoing").listFiles()?.forEach { folder ->
        if (folder.lastModified() in 1 until cutoff) folder.deleteRecursively()
    }
}

internal suspend fun Context.namedShare(uri: Uri, name: String): Uri = withContext(Dispatchers.IO) {
    require(uri.scheme == "content" && safeMobileName(name))
    expireShares()
    val folder = File(cacheDir, "outgoing/" + UUID.randomUUID())
    check(folder.mkdirs())
    try {
        val file = File(folder, name)
        requireNotNull(contentResolver.openInputStream(uri)).use { input ->
            file.outputStream().use { output -> copyDocument(input, output) }
        }
        // Start the lifetime when the share is ready, even after a slow cloud download.
        folder.setLastModified(System.currentTimeMillis())
        FileProvider.getUriForFile(this@namedShare, packageName + ".fileprovider", file)
    } catch (e: Exception) {
        folder.deleteRecursively()
        throw e
    }
}

private enum class FileAction { Open, OpenWith, Folder, Share }

@Composable
internal fun TransferActions(
    record: CompletedTransfer, remove: () -> Unit, content: @Composable RowScope.() -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val openWith = stringResource(R.string.transfer_open_with)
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
    fun openDocument(action: FileAction) {
        open = false
        if (busy || uri == null) return
        busy = true
        scope.launch {
            try {
                val type = context.readableType(uri, record.name)
                if (type == null) {
                    failure = R.string.transfer_unavailable
                    return@launch
                }
                when (action) {
                    FileAction.Open -> context.startActivity(fileIntent(uri, type, false))
                    FileAction.OpenWith -> context.startActivity(Intent.createChooser(fileIntent(uri, type, false), openWith))
                    FileAction.Folder -> browser.launch(locateTransfer(uri))
                    FileAction.Share -> {
                        val named = context.namedShare(uri, record.name)
                        context.startActivity(Intent.createChooser(fileIntent(named, type, true, record.name), shareTitle))
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: android.content.ActivityNotFoundException) {
                failure = R.string.transfer_no_app
            } catch (_: Exception) {
                failure = if (action == FileAction.Share) R.string.transfer_share_error else R.string.transfer_unavailable
            } finally {
                busy = false
            }
        }
    }
    val colors = MaterialTheme.colorScheme
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Row(Modifier.weight(1f).heightIn(min = 80.dp)
            .clickable(enabled = uri != null && !busy, role = Role.Button,
                onClickLabel = stringResource(R.string.transfer_open)) { openDocument(FileAction.Open) }
            .padding(vertical = 12.dp), verticalAlignment = Alignment.CenterVertically, content = content)
        Box {
            IconButton({ open = true }, Modifier.size(48.dp), enabled = !busy) {
                if (busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                else Icon(Icons.Default.MoreVert, stringResource(R.string.transfer_actions, record.name),
                    Modifier.size(21.dp), tint = colors.onSurfaceVariant)
            }
            DropdownMenu(open, onDismissRequest = { open = false }, shape = ControlShape,
                containerColor = colors.surface, modifier = Modifier.widthIn(min = 184.dp)) {
                DropdownMenuItem(
                    text = { Text(openWith) },
                    leadingIcon = { Icon(Icons.AutoMirrored.Filled.ArrowForward, null, Modifier.size(19.dp)) },
                    enabled = uri != null, onClick = { openDocument(FileAction.OpenWith) })
                if (folder) DropdownMenuItem(
                    text = { Text(stringResource(R.string.transfer_folder)) },
                    leadingIcon = { Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(19.dp)) },
                    onClick = { openDocument(FileAction.Folder) })
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.transfer_share)) },
                    leadingIcon = { Icon(Icons.Default.Share, null, Modifier.size(19.dp)) },
                    enabled = uri != null, onClick = { openDocument(FileAction.Share) })
                HorizontalDivider(color = colors.outlineVariant)
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.transfer_remove), color = colors.error) },
                    leadingIcon = { Icon(Icons.Default.Delete, null, Modifier.size(19.dp), tint = colors.error) },
                    onClick = { open = false; confirm = true })
            }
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
