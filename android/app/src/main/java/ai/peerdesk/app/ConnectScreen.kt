package ai.peerdesk.app

import android.content.ClipData
import androidx.compose.ui.platform.testTag
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.*
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.background
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

/** 设备码输入框的显示：纯数字每三位加一个空格。 */
internal val CodeTransformation = VisualTransformation { text ->
    TransformedText(
        AnnotatedString(formatCode(text.text)),
        object : OffsetMapping {
            override fun originalToTransformed(offset: Int) = codeDisplayOffset(offset)
            override fun transformedToOriginal(offset: Int) = codeOriginalOffset(offset).coerceAtMost(text.length)
        },
    )
}

@Composable
fun ConnectScreen(
    ui: UiState,
    vm: PeerDeskViewModel,
    onAccount: (() -> Unit)? = null,
    onNetwork: () -> Unit = vm::openAdvanced,
    onAction: (DeviceAction) -> Unit = vm::launchAction,
    onPrompt: (DeviceAction) -> Unit = onAction,
    host: (@Composable () -> Unit)? = null,
    mode: MutableState<DeviceAction> = rememberSaveable(ui.profile) { mutableStateOf(DeviceAction.Control) },
) {
    val canConnect = canStartConnection(ui.code, ui.password)
    val scroll = rememberScrollState()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    BoxWithConstraints(
        modifier = Modifier.fillMaxSize().safeDrawingPadding().imePadding(),
        contentAlignment = Alignment.TopCenter,
    ) {
        val paired = host != null && maxWidth >= 666.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
        val low = maxHeight < 460.dp && LocalDensity.current.fontScale <= 1.1f
        Column(
            Modifier
                .widthIn(max = if (paired) 1060.dp else 640.dp)
                .fillMaxWidth()
                .verticalScroll(scroll)
                .padding(horizontal = 16.dp, vertical = if (low) 2.dp else 12.dp),
            verticalArrangement = Arrangement.spacedBy(if (low) 2.dp else 12.dp),
        ) {
            // 失败原因直接写在页面上，不弹窗
            ui.notice?.let { n ->
                ConnectionNotice(
                    n,
                    canRetry = canConnect,
                    onRetry = vm::connect,
                    onServerSettings = onNetwork,
                )
            }

            // Keep both children mounted when the window crosses the split threshold.
            // The code editor owns focus and the host owns Android's permission launcher.
            androidx.compose.ui.layout.Layout(
                modifier = Modifier.fillMaxWidth(),
                content = {
                    CredentialsCard(ui, vm, onPrompt, mode.value, { mode.value = it }, low)
                    if (host != null) Box { host() }
                },
            ) { children, bounds ->
                val gap = (if (paired) 28.dp else if (low) 2.dp else 12.dp).roundToPx()
                val width = bounds.maxWidth
                val left = if (paired) ((width - gap) * .535f).toInt() else width
                val right = if (paired) width - left - gap else width
                val editor = children.first().measure(bounds.copy(minWidth = left, maxWidth = left))
                val sharing = children.getOrNull(1)?.measure(bounds.copy(minWidth = right, maxWidth = right))
                val height = when {
                    sharing == null -> editor.height
                    paired -> maxOf(editor.height, sharing.height)
                    else -> editor.height + gap + sharing.height
                }
                layout(width, height) {
                    editor.placeRelative(0, 0)
                    if (paired) sharing?.placeRelative(left + gap, 0)
                    else sharing?.placeRelative(0, editor.height + gap)
                }
            }
            if (ui.recent.isNotEmpty()) {
                val focus = LocalFocusManager.current
                RecentDevicesView(ui.recent, { device ->
                    focus.clearFocus()
                    vm.chooseRecent(device)
                    scope.launch {
                        if (ui.reduceMotion || context.reducedMotion()) scroll.scrollTo(0) else scroll.animateScrollTo(0)

                    }
                }, vm::removeRecent, onAction = { device, action ->
                    vm.chooseRecent(device)
                    onAction(action)
                })
            }
            if (onAccount == null) ConnectionOptions(ui, vm)
            Text(
                stringResource(R.string.connect_background_note),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 4.dp),
            )

        }
    }
}

@Composable
internal fun thinBorder() = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant)

/** Modes must fit the form itself, including when a tablet shows two columns. */
@Composable
private fun ConnectionModes(selected: DeviceAction, choose: (DeviceAction) -> Unit) {
    val modes = connectionModes
    val colors = MaterialTheme.colorScheme
    BoxWithConstraints(Modifier.fillMaxWidth().selectableGroup()) {
        val scale = LocalDensity.current.fontScale.coerceAtLeast(1f)
        val stacked = maxWidth < 225.dp * scale
        val above = !stacked && maxWidth < 368.dp * scale
        @Composable fun mode(target: DeviceAction, modifier: Modifier) {
            val active = target == selected
            val ink = feedbackColor(if (active) colors.onPrimaryContainer else colors.onSurfaceVariant)
            val label = stringResource(target.title)
            val hit = modifier.heightIn(min = 48.dp)
                .background(feedbackColor(if (active) colors.primaryContainer else colors.surfaceContainerLow), ControlShape)
                .selectable(active, role = Role.Tab) { choose(target) }
                .padding(horizontal = if (stacked) 12.dp else 4.dp, vertical = 6.dp)
            @Composable fun symbol() = Icon(painterResource(target.icon), label, Modifier.size(20.dp), tint = ink)
            @Composable fun caption() = Text(label, Modifier.clearAndSetSemantics {}, color = ink,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center,
                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                style = MaterialTheme.typography.labelLarge)
            if (above) {
                Column(hit, horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically)) {
                    symbol()
                    caption()
                }
            } else {
                Row(hit, verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp, if (stacked) Alignment.Start else Alignment.CenterHorizontally)) {
                    symbol()
                    caption()
                }
            }
        }
        if (stacked) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                for (target in modes) mode(target, Modifier.fillMaxWidth())
            }
        } else {
            Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                for (target in modes) mode(target, Modifier.weight(if (target == DeviceAction.Control) 1.32f else 1f).fillMaxHeight())
            }
        }
    }
}

@Composable
private fun CredentialsCard(
    ui: UiState, vm: PeerDeskViewModel, onAction: (DeviceAction) -> Unit,
    action: DeviceAction, chooseMode: (DeviceAction) -> Unit, low: Boolean,
) {
    val focusManager = LocalFocusManager.current
    var attempted by remember(ui.code) { mutableStateOf(false) }
    fun ask() {
        focusManager.clearFocus()
        attempted = ui.code.length != 9
        if (!attempted) onAction(action)
    }
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(8.dp),
        color = MaterialTheme.colorScheme.workspaceCanvas,
    ) {
        Column(
            modifier = Modifier.padding(vertical = if (low) 4.dp else 8.dp),
            verticalArrangement = Arrangement.spacedBy(if (low) 6.dp else 12.dp),
        ) {
            Text(stringResource(R.string.connect_title), Modifier.semantics { heading() },
                style = if (low) MaterialTheme.typography.titleLarge else MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            ConnectionModes(action, chooseMode)
            var editingCode by remember { mutableStateOf(false) }
            val incomplete = !editingCode && (attempted || ui.code.length in 1..8)
            val clipboard = LocalClipboard.current
            val scope = rememberCoroutineScope()
            OutlinedTextField(
                value = ui.code,
                colors = workspaceFieldColors(),
                shape = ControlShape,
                textStyle = MaterialTheme.typography.titleMedium.copy(fontFamily = FontFamily.Monospace),
                onValueChange = vm::setCode,
                placeholder = {
                    val hint = if (LocalDensity.current.fontScale > 1.3f) R.string.connect_code else R.string.workspace_hint
                    Text(stringResource(hint), maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
                },
                singleLine = true,
                visualTransformation = CodeTransformation,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Next),
                keyboardActions = KeyboardActions(onNext = { ask() }),
                trailingIcon = {
                    if (ui.code.isNotEmpty()) IconButton({ vm.setCode("") }) {
                        Icon(Icons.Default.Close, stringResource(R.string.workspace_clear))
                    } else IconButton({
                        scope.launch {
                            val clip = clipboard.getClipEntry()?.clipData ?: return@launch
                            if (clip.itemCount > 0) {
                                val code = clip.getItemAt(0).text?.toString() ?: return@launch
                                if (code.count { it in '0'..'9' } in 1..9) vm.setCode(code)
                            }
                        }
                    }) {
                        Icon(painterResource(R.drawable.ic_paste_code), stringResource(R.string.workspace_paste))
                    }
                },
                isError = incomplete,
                supportingText = if (incomplete) {{ Text(stringResource(R.string.connect_bad_code)) }} else null,
                modifier = Modifier.fillMaxWidth().testTag("target-code").onFocusChanged { editingCode = it.isFocused },
            )
            Button(::ask, shape = ControlShape, colors = actionColors(),
                modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("request-password")) {
                Icon(painterResource(action.icon), null, Modifier.size(20.dp))
                val intent = when (action) {
                    DeviceAction.Control -> R.string.connect_button
                    DeviceAction.Files -> R.string.workspace_open_files
                    DeviceAction.Terminal -> R.string.workspace_open_terminal
                }
                Text(stringResource(intent), Modifier.padding(start = 8.dp))
            }
        }
    }
}

@Composable
internal fun PasswordPrompt(ui: UiState, vm: PeerDeskViewModel, action: DeviceAction, onDismiss: () -> Unit) {
    androidx.activity.compose.BackHandler(onBack = onDismiss)
    DeviceAuthorization(action, ui, vm, overlay = true, dismiss = onDismiss) {
        onDismiss()
        vm.launchAction(action)
    }
}

@Composable
internal fun ConnectionOptions(ui: UiState, vm: PeerDeskViewModel) {
    var gestures by rememberSaveable { mutableStateOf(false) }
    Surface(
        shape = RoundedCornerShape(8.dp),
        border = thinBorder(),
        color = MaterialTheme.colorScheme.surface,
    ) {
        Column {
            val custom = ui.server.trim()
            OptionRow(
                icon = R.drawable.ic_server,
                title = if (custom.isEmpty()) stringResource(R.string.connect_server_official)
                    else stringResource(R.string.connect_server_custom, custom),
                expanded = ui.advancedOpen,
                onToggle = vm::toggleAdvanced,
            )
            if (ui.advancedOpen) {
                OutlinedTextField(
                    value = ui.server,
                    onValueChange = vm::setServer,
                    shape = ControlShape,
                    label = { Text(stringResource(R.string.connect_server)) },
                    placeholder = { Text(stringResource(R.string.connect_server_hint)) },
                    supportingText = { Text(stringResource(R.string.connect_server_note)) },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                    modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
                )
            }
            HorizontalDivider(Modifier.padding(start = 52.dp), color = MaterialTheme.colorScheme.outline.copy(alpha = 0.16f))
            OptionRow(
                icon = R.drawable.ic_gestures,
                title = stringResource(R.string.gesture_help),
                expanded = gestures,
                onToggle = { gestures = !gestures },
            )
            if (gestures) {
                Text(
                    stringResource(R.string.connect_gestures),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(start = 20.dp, end = 20.dp, bottom = 16.dp),
                )
            }
        }
    }
}

@Composable
private fun OptionRow(icon: Int, title: String, expanded: Boolean, onToggle: () -> Unit) {
    val toggle = stringResource(if (expanded) R.string.option_collapse else R.string.option_expand)
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = toggle, onClick = onToggle)
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(painterResource(icon), contentDescription = null, tint = MaterialTheme.colorScheme.primary)
        Text(title, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
        Icon(
            if (expanded) Icons.Filled.KeyboardArrowUp else Icons.Filled.KeyboardArrowDown,
            contentDescription = null,
            modifier = Modifier.size(20.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/**
 * 上次为什么结束：一句原因、一句办法、最多两个按钮；核心的原文收在“详情”里，可以复制。
 * 切后台、显示面不可用这两种是界面自己的原因，只有一句话。
 */
@Composable
internal fun ConnectionNotice(
    n: EndNotice,
    canRetry: Boolean,
    onRetry: () -> Unit,
    onServerSettings: () -> Unit,
) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val live = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
    val (reason, details) = when (n) {
        is EndNotice.ConnectFailed -> n.reason to n.details
        is EndNotice.Ended -> n.reason to n.details
        EndNotice.Background -> {
            Text(stringResource(R.string.connect_ended_background), color = muted, style = MaterialTheme.typography.bodyMedium, modifier = live)
            return
        }
        EndNotice.NoSurface -> {
            Text(stringResource(R.string.connect_no_surface), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium, modifier = live)
            return
        }
    }
    val colors = MaterialTheme.colorScheme
    val notice = if (reason.calm) colors.surfaceContainerLow else colors.errorContainer.copy(alpha = .48f)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = live.fillMaxWidth().background(notice, ControlShape).padding(12.dp)) {
        Text(
            stringResource(reason.cause), Modifier.semantics { heading() }, fontWeight = FontWeight.SemiBold,
            color = if (reason.calm) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.error,
            style = MaterialTheme.typography.titleSmall,
        )
        Text(stringResource(reason.fix), color = muted, style = MaterialTheme.typography.bodyMedium)
        val actions = reason.actions.filter {
            when (it) {
                ReasonAction.Retry -> canRetry
                ReasonAction.ServerSettings -> true
                ReasonAction.Diagnostics -> false
            }
        }
        var open by rememberSaveable(n) { mutableStateOf(false) }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            actions.forEachIndexed { i, a ->
                val (labelRes, click) = when (a) {
                    ReasonAction.Retry -> R.string.action_retry to onRetry
                    ReasonAction.ServerSettings -> R.string.action_server_settings to onServerSettings
                    ReasonAction.Diagnostics -> return@forEachIndexed
                }
                val label = stringResource(labelRes)
                // 第一个是主要的
                if (i == 0) OutlinedButton(onClick = click, modifier = Modifier.heightIn(min = 48.dp),
                    shape = ControlShape) { Text(label) }
                else TextButton(onClick = click, modifier = Modifier.heightIn(min = 48.dp)) { Text(label) }
            }
            if (details.isNotBlank()) {
                TextButton(onClick = { open = !open }, modifier = Modifier.heightIn(min = 48.dp)) {
                    Text(stringResource(if (open) R.string.details_hide else R.string.details_show))
                }
            }
        }
        if (open && details.isNotBlank()) {
            val clipboard = LocalClipboard.current
            val scope = rememberCoroutineScope()
            androidx.compose.foundation.text.selection.SelectionContainer {
                Text(details, color = muted,
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace))
            }
            TextButton(modifier = Modifier.heightIn(min = 48.dp), onClick = {
                scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("PeerDesk", details))) }
            }) {
                Text(stringResource(R.string.details_copy))
            }
        }
    }
}
