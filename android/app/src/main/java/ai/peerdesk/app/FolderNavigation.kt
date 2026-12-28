package ai.peerdesk.app

import android.icu.text.Collator
import android.icu.text.RuleBasedCollator
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.util.Locale

internal enum class FolderOrder(val label: Int) {
    Name(R.string.workspace_order_name),
    Modified(R.string.workspace_order_modified),
    Size(R.string.workspace_order_size),
}

/** A listing may be truncated, so order and search only the names already returned by the peer. */
internal fun List<MobileEntry>.orderedBy(order: FolderOrder, locale: Locale): List<MobileEntry> {
    if (size < 2) return this
    val names = Collator.getInstance(locale).apply {
        strength = Collator.SECONDARY
        if (this is RuleBasedCollator) setNumericCollation(true)
    }
    val foldersFirst = compareByDescending<MobileEntry> { it.folder }
    val fields = when (order) {
        FolderOrder.Name -> foldersFirst
        FolderOrder.Modified -> foldersFirst.thenByDescending {
            it.modified.takeIf { seconds -> seconds in 1..253402300799L } ?: Long.MIN_VALUE
        }
        FolderOrder.Size -> foldersFirst.thenByDescending { if (it.folder) 0L else it.size }
    }
    return sortedWith(fields.thenComparator { left, right -> names.compare(left.name, right.name) }
        .thenBy { it.name })
}

/** Only show locations the connected peer returned. Search never becomes a remote path. */
@Composable
internal fun FolderNavigation(
    model: MobileToolModel, compact: Boolean, paired: Boolean,
    order: FolderOrder, setOrder: (FolderOrder) -> Unit,
    query: String?, search: (String?) -> Unit, allowBack: Boolean, upload: () -> Unit, create: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val path = model.path
    val focus = LocalFocusManager.current
    if (query != null) {
        val request = remember { FocusRequester() }
        fun closeSearch() {
            focus.clearFocus()
            search(null)
        }
        BackHandler(enabled = allowBack, onBack = ::closeSearch)
        Row(Modifier.fillMaxWidth().padding(end = 8.dp, top = 4.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically) {
            IconButton(::closeSearch, Modifier.size(48.dp)) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.workspace_close_file_search))
            }
            OutlinedTextField(query, { search(it.take(256)) }, Modifier.weight(1f).focusRequester(request),
                singleLine = true, colors = workspaceFieldColors(), shape = ControlShape,
                placeholder = { Text(stringResource(R.string.workspace_find_files),
                    maxLines = 1, overflow = TextOverflow.Ellipsis) },
                keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { focus.clearFocus() }),
                trailingIcon = if (query.isEmpty()) null else {{
                    IconButton({ search("") }, Modifier.size(48.dp)) {
                        Icon(Icons.Default.Close, stringResource(R.string.device_clear_search))
                    }
                }})
        }
        LaunchedEffect(request) { request.requestFocus() }
        return
    }
    val bottom = !paired && !compact
    BoxWithConstraints(Modifier.fillMaxWidth().background(colors.surface)) {
        val scale = LocalDensity.current.fontScale
        val full = maxWidth >= 388.dp * scale
        val label = full || (!compact && maxWidth >= 300.dp && scale <= 1.3f)
        val small = maxWidth < 282.dp
        val busy = model.transfer != null || model.toSave != null
        val directoryOnly = busy && compact && maxWidth < 360.dp * scale
        Row(Modifier.fillMaxWidth().padding(horizontal = if (small) 0.dp else 8.dp,
            vertical = if (compact) 3.dp else 6.dp), verticalAlignment = Alignment.CenterVertically) {
            if (path.isNotEmpty() && !small && !directoryOnly) IconButton(model::back, Modifier.size(48.dp), enabled = model.canGoBack) {
                Icon(Icons.Default.KeyboardArrowUp, stringResource(R.string.mt_up))
            } else Spacer(Modifier.width(8.dp))
            Box(Modifier.weight(1f)) {
                FolderPath(model, compact, paired, small, order, setOrder, create)
            }
            if (directoryOnly) return@Row
            if (path.isNotEmpty()) IconButton({ search("") }, Modifier.size(48.dp), enabled = model.idle) {
                Icon(Icons.Default.Search, stringResource(R.string.workspace_find_files))
            }
            IconButton(model::refresh, Modifier.size(48.dp), enabled = model.idle) {
                Icon(Icons.Default.Refresh, stringResource(R.string.mt_refresh))
            }
            if (path.isNotEmpty() && !busy && !bottom) {
                if (label) {
                    Button(upload, Modifier.heightIn(min = 48.dp), enabled = model.idle,
                        colors = actionColors(), shape = ControlShape,
                        contentPadding = PaddingValues(horizontal = if (full) 14.dp else 8.dp)) {
                        if (full) {
                            Icon(painterResource(R.drawable.ic_tool_upload), null, Modifier.size(20.dp))
                            Spacer(Modifier.width(6.dp))
                        }
                        Text(stringResource(R.string.mt_upload))
                    }
                } else FilledIconButton(upload, enabled = model.idle, shape = ControlShape, modifier = Modifier.size(48.dp)) {
                    Icon(painterResource(R.drawable.ic_tool_upload), stringResource(R.string.mt_upload))
                }
            }
        }
    }
}

@Composable
private fun FolderPath(
    model: MobileToolModel, compact: Boolean, paired: Boolean, small: Boolean,
    order: FolderOrder, setOrder: (FolderOrder) -> Unit, create: () -> Unit,
) {
    val path = model.path
    val leaf = path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\')
    val name = (if (compact) path else leaf.ifEmpty { path }).ifBlank { stringResource(R.string.mt_locations) }
    var open by remember(path) { mutableStateOf(false) }
    val sort = stringResource(order.label)
    val hit = if (path.isEmpty()) Modifier else Modifier.semantics { stateDescription = sort }
        .clickable(enabled = model.canGoBack, role = Role.Button) { open = true }
    Row(hit.sizeIn(minWidth = 48.dp, minHeight = 48.dp), verticalAlignment = Alignment.CenterVertically) {
        if (!small && !compact) Icon(painterResource(R.drawable.ic_folder_outline), null,
            Modifier.padding(end = 8.dp).size(19.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
        Column(Modifier.weight(1f, fill = false)) {
            Text(if (paired) stringResource(R.string.workspace_remote) + "  ·  " + name else name,
                Modifier.semantics { heading() }, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.titleSmall)
            if (!compact && leaf.isNotEmpty() && path.trim('/', '\\') != leaf) {
                Text(path, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (model.canGoBack) Icon(Icons.Default.KeyboardArrowDown, stringResource(R.string.workspace_path),
            Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    if (path.isEmpty()) return
    DropdownMenu(open, onDismissRequest = { open = false }, modifier = Modifier.widthIn(min = 216.dp, max = 354.dp),
        shape = ControlShape, containerColor = MaterialTheme.colorScheme.surface) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
            Text(stringResource(R.string.workspace_current_folder), style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            SelectionContainer { Text(path, style = MaterialTheme.typography.bodyMedium) }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        if (compact || paired) DropdownMenuItem(
            text = { Text(stringResource(R.string.cloud_folder)) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_new_folder), null) },
            onClick = { open = false; create() }, enabled = model.idle,
        )
        if (small) DropdownMenuItem(
            text = { Text(stringResource(R.string.mt_up)) },
            leadingIcon = { Icon(Icons.Default.KeyboardArrowUp, null) },
            onClick = { open = false; model.back() }, enabled = model.canGoBack,
        )
        DropdownMenuItem(text = { Text(stringResource(R.string.mt_locations)) },
            leadingIcon = { Icon(painterResource(R.drawable.ic_desktop), null) },
            onClick = { open = false; model.locations() }, enabled = model.canGoBack)
        model.ancestors.forEachIndexed { index, parent ->
            DropdownMenuItem(text = { Text(parent, maxLines = 2, overflow = TextOverflow.MiddleEllipsis) },
                leadingIcon = { Icon(painterResource(R.drawable.ic_folder_outline), null) },
                onClick = { open = false; model.backTo(index) }, enabled = model.canGoBack)
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        Text(stringResource(R.string.workspace_order), Modifier.padding(horizontal = 16.dp, vertical = 8.dp)
            .semantics { heading() }, style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        for (option in FolderOrder.entries) {
            DropdownMenuItem(
                text = { Text(stringResource(option.label)) },
                modifier = Modifier.heightIn(min = 48.dp).semantics { selected = order == option },
                trailingIcon = if (order == option) {{ Icon(Icons.Default.Check, null) }} else null,
                onClick = { open = false; setOrder(option) },
            )
        }
    }
}
