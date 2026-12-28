package ai.peerdesk.app

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private sealed interface GroupDialog {
    data class Edit(val parent: String?, val old: DeviceGroup? = null) : GroupDialog
    data class Delete(val group: DeviceGroup) : GroupDialog
}

/** A group picker doubles as the destination picker, so the two trees stay identical. */
@Composable
internal fun GroupPicker(
    layout: DeviceOrganization, selected: String?, moving: BookDevice? = null,
    save: (DeviceOrganization, String?) -> Unit, dismiss: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    var dialog by remember { mutableStateOf<GroupDialog?>(null) }
    var choice by remember(selected) { mutableStateOf(selected) }
    val current = layout.group(choice)
    val groups = remember(layout.groups) { layout.ordered() }
    val parent = current?.takeIf { layout.path(it.id).size < DeviceOrganization.MAX_DEPTH }
    when (val page = dialog) {
        is GroupDialog.Edit -> {
            var name by remember(page) { mutableStateOf(page.old?.name.orEmpty()) }
            val valid = layout.validName(name, page.parent, page.old?.id)
            val title = when {
                page.old != null -> R.string.org_rename
                page.parent != null -> R.string.org_child
                else -> R.string.org_create
            }
            WorkspaceDialog(stringResource(title), stringResource(R.string.book_save), confirmEnabled = valid,
                onDismiss = { dialog = null }, onConfirm = {
                    if (page.old != null) save(layout.rename(page.old.id, name), selected)
                    else {
                        val updated = layout.create(name, page.parent)
                        val id = updated.groups.last().id
                        save(if (moving != null) updated.move(moving.code, id) else updated, id)
                    }
                }) {
                if (page.parent != null) Text(layout.fullName(page.parent), color = colors.onSurfaceVariant)
                OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth().testTag("group-name"),
                    label = { Text(stringResource(R.string.org_name)) }, singleLine = true,
                    shape = ControlShape, colors = workspaceFieldColors(), isError = name.isNotEmpty() && !valid)
                if (!valid && name.isNotEmpty()) Text(stringResource(R.string.org_invalid), color = colors.error)
                if (moving != null) Text(moving.name + " · " + formatCode(moving.code), color = colors.onSurfaceVariant)
            }
        }
        is GroupDialog.Delete -> WorkspaceDialog(
            title = stringResource(R.string.org_remove), confirmLabel = stringResource(R.string.org_remove),
            onDismiss = { dialog = null }, destructive = true, onConfirm = {
                save(layout.remove(page.group.id), selected.takeUnless { it == page.group.id })
            },
        ) {
            Text(layout.fullName(page.group.id), fontWeight = FontWeight.SemiBold)
            Text(stringResource(R.string.org_remove_note), color = colors.onSurfaceVariant)
        }
        null -> WorkspaceDialog(
            title = stringResource(if (moving == null) R.string.org_groups else R.string.org_move),
            confirmLabel = stringResource(R.string.org_apply), onDismiss = dismiss,
            onConfirm = {
                val updated = if (moving == null) layout else layout.move(moving.code, current?.id)
                save(updated, choice)
            },
        ) {
            if (moving != null) Text(moving.name + " · " + formatCode(moving.code), fontWeight = FontWeight.SemiBold)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton({ dialog = GroupDialog.Edit(null) }, Modifier.heightIn(min = 48.dp)) {
                    Icon(Icons.Default.Add, null, Modifier.size(18.dp))
                    Text(stringResource(R.string.org_create), Modifier.padding(start = 4.dp))
                }
                if (parent != null) TextButton({ dialog = GroupDialog.Edit(parent.id) }, Modifier.heightIn(min = 48.dp)) {
                    Text(stringResource(R.string.org_child))
                }
            }
            Column(Modifier.selectableGroup()) {
                if (moving == null) ChoiceRow(stringResource(R.string.org_all), choice == null) { choice = null }
                ChoiceRow(stringResource(R.string.org_ungrouped), choice == "") { choice = "" }
                for (group in groups) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        val depth = layout.path(group.id).size - 1
                        ChoiceRow(group.name, choice == group.id, Modifier.weight(1f).padding(start = (depth * 14).dp)) {
                            choice = group.id
                        }
                        if (moving == null) Box {
                            var menu by remember(group.id) { mutableStateOf(false) }
                            IconButton({ menu = true }, Modifier.size(48.dp)) {
                                Icon(Icons.Default.MoreVert, stringResource(R.string.org_manage, layout.fullName(group.id)),
                                    Modifier.size(20.dp), tint = colors.onSurfaceVariant)
                            }
                            DropdownMenu(menu, { menu = false }, shape = ControlShape, containerColor = colors.surface) {
                                if (depth + 1 < DeviceOrganization.MAX_DEPTH) DropdownMenuItem(
                                    text = { Text(stringResource(R.string.org_child)) },
                                    onClick = { menu = false; dialog = GroupDialog.Edit(group.id) })
                                DropdownMenuItem(text = { Text(stringResource(R.string.org_rename)) },
                                    onClick = { menu = false; dialog = GroupDialog.Edit(group.parent, group) })
                                DropdownMenuItem(text = { Text(stringResource(R.string.org_remove), color = colors.error) },
                                    onClick = { menu = false; dialog = GroupDialog.Delete(group) })
                            }
                        }
                    }
                }
            }
            Text(stringResource(R.string.org_local), style = MaterialTheme.typography.bodySmall,
                color = colors.onSurfaceVariant)
        }
    }
}

@Composable
private fun ChoiceRow(label: String, checked: Boolean, modifier: Modifier = Modifier, choose: () -> Unit) {
    Row(modifier.fillMaxWidth().heightIn(min = 48.dp).selectable(checked, role = Role.RadioButton, onClick = choose)
        .padding(horizontal = 6.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        RadioButton(checked, onClick = null)
        Text(label, style = MaterialTheme.typography.bodyMedium,
            fontWeight = if (checked) FontWeight.SemiBold else FontWeight.Normal)
    }
}

@Composable
internal fun RowScope.OrganizationControls(
    layout: DeviceOrganization, selected: String?, filter: BookFilter, enabled: Boolean,
    onGroups: () -> Unit, apply: (DeviceOrganization, BookFilter) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    var sorting by remember { mutableStateOf(false) }
    val active = filter != BookFilter.All || layout.order != BookOrder.Favorites
    val label = when (selected) {
        null -> stringResource(R.string.org_groups)
        "" -> stringResource(R.string.org_ungrouped)
        else -> layout.fullName(selected)
    }
    Row(Modifier.weight(1f, fill = false).widthIn(min = 48.dp, max = 196.dp).heightIn(min = 48.dp)
        .clickable(enabled = enabled, role = Role.Button, onClickLabel = stringResource(R.string.org_groups), onClick = onGroups)
        .padding(horizontal = 5.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        val tint = if (selected == null) colors.onSurfaceVariant else colors.primary
        Icon(painterResource(R.drawable.ic_folder_outline), null, Modifier.size(17.dp), tint = tint)
        Text(label, style = MaterialTheme.typography.titleSmall, maxLines = 1,
            overflow = TextOverflow.Ellipsis, color = tint)
    }
    IconButton({ sorting = true }, Modifier.size(48.dp), enabled = enabled) {
        BadgedBox(badge = { if (active) Badge(containerColor = colors.primary) }) {
            Icon(painterResource(R.drawable.ic_filter_devices), stringResource(R.string.org_sort),
                Modifier.size(20.dp), tint = if (active) colors.primary else colors.onSurfaceVariant)
        }
    }
    if (sorting) {
        var sort by remember { mutableStateOf(layout.order) }
        var reversed by remember { mutableStateOf(layout.descending) }
        var platform by remember { mutableStateOf(filter) }
        WorkspaceDialog(stringResource(R.string.org_sort), stringResource(R.string.org_apply),
            dismissLabel = stringResource(R.string.org_reset), onDismiss = { sorting = false },
            onSecondary = { sort = BookOrder.Favorites; reversed = false; platform = BookFilter.All },
            onConfirm = { apply(layout.copy(order = sort, descending = reversed), platform); sorting = false }) {
            Text(stringResource(R.string.org_filter), fontWeight = FontWeight.SemiBold)
            FlowRow(Modifier.selectableGroup(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (item in BookFilter.entries) FilterChip(platform == item, { platform = item },
                    label = { Text(stringResource(item.title)) })
            }
            HorizontalDivider(color = colors.outlineVariant)
            Text(stringResource(R.string.workspace_order), fontWeight = FontWeight.SemiBold)
            Column(Modifier.selectableGroup()) {
                for (option in BookOrder.entries) ChoiceRow(stringResource(option.title), sort == option) {
                    sort = option
                    reversed = false
                }
            }
            if (sort != BookOrder.Favorites) {
                val labels = if (sort == BookOrder.Recent) listOf(R.string.org_newest, R.string.org_oldest)
                    else listOf(R.string.org_ascending, R.string.org_descending)
                SectionTabs(labels, if (reversed) 1 else 0) { reversed = it == 1 }
            }
        }
    }
}
