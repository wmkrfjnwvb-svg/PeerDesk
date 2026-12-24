package ai.peerdesk.app

import android.content.ClipData
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Spacer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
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
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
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
    host: (@Composable () -> Unit)? = null,
) {
    val canConnect = canStartConnection(ui.code, ui.password)
    val scroll = rememberScrollState()
    val context = LocalContext.current
    val passwordFocus = remember { FocusRequester() }
    val scope = rememberCoroutineScope()
    BoxWithConstraints(
        modifier = Modifier.fillMaxSize().safeDrawingPadding().imePadding(),
        contentAlignment = Alignment.TopCenter,
    ) {
        val paired = host != null && maxWidth >= 718.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)
        val low = paired && maxHeight < 460.dp && LocalDensity.current.fontScale <= 1.1f
        Column(
            Modifier
                .widthIn(max = if (paired) 1060.dp else 640.dp)
                .fillMaxWidth()
                .verticalScroll(scroll)
                .padding(horizontal = 16.dp, vertical = if (low) 2.dp else 12.dp),
            verticalArrangement = Arrangement.spacedBy(if (low) 2.dp else 12.dp),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Image(painterResource(R.drawable.peerdesk_mark), contentDescription = null, modifier = Modifier.size(28.dp))
                Text(
                    stringResource(R.string.app_name),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.SemiBold,
                )
                if (onAccount != null) {
                    androidx.compose.foundation.layout.Spacer(Modifier.weight(1f))
                    TextButton(onClick = onAccount) {
                        Icon(Icons.Filled.Person, null, Modifier.size(18.dp))
                        Text(stringResource(R.string.account), Modifier.padding(start = 6.dp))
                    }
                }
            }

            // 失败原因直接写在页面上，不弹窗
            ui.notice?.let { n ->
                NoticeBlock(
                    n,
                    canRetry = canConnect,
                    onRetry = vm::connect,
                    onServerSettings = onNetwork,
                )
            }

            if (paired) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(28.dp)) {
                    Box(Modifier.weight(1.15f)) { CredentialsCard(ui, vm, canConnect, passwordFocus, onAction, low) }
                    Box(Modifier.weight(1f)) { host.invoke() }
                }
            } else {
                CredentialsCard(ui, vm, canConnect, passwordFocus, onAction)
                host?.invoke()
            }
            if (ui.recent.isNotEmpty()) {
                val focus = LocalFocusManager.current
                RecentDevicesView(ui.recent, { device ->
                    focus.clearFocus()
                    vm.chooseRecent(device)
                    scope.launch {
                        if (context.reducedMotion()) scroll.scrollTo(0) else scroll.animateScrollTo(0)
                        if (vm.ui.value.password.isEmpty()) passwordFocus.requestFocus()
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

@Composable
private fun CredentialsCard(ui: UiState, vm: PeerDeskViewModel, canConnect: Boolean, passwordFocus: FocusRequester, onAction: (DeviceAction) -> Unit, low: Boolean = false) {
    val focusManager = LocalFocusManager.current
    var action by rememberSaveable(ui.profile) { mutableStateOf(DeviceAction.Control) }
    val canLaunch = canConnect || action != DeviceAction.Control && ui.code.length == 9
    fun submit() { if (canLaunch) onAction(action) else focusManager.clearFocus() }
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surface,
    ) {
        Column(
            modifier = Modifier.padding(vertical = if (low) 0.dp else 8.dp),
            verticalArrangement = Arrangement.spacedBy(if (low) 3.dp else 10.dp),
        ) {
            if (!low) Text(stringResource(R.string.connect_title), Modifier.semantics { heading() },
                style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                for (target in listOf(DeviceAction.Control, DeviceAction.Files, DeviceAction.Terminal)) {
                    val active = target == action
                    val ink = feedbackColor(if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                    val label = stringResource(target.title)
                    Column(Modifier.selectable(active, role = Role.Tab) { action = target }) {
                        Row(Modifier.heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                            Icon(painterResource(target.icon), label, Modifier.size(18.dp), tint = ink)
                            Text(label, Modifier.padding(start = 5.dp).clearAndSetSemantics {},
                                color = ink, style = MaterialTheme.typography.labelLarge)
                        }
                        Spacer(Modifier.size(36.dp, 2.dp).background(if (active) ink else androidx.compose.ui.graphics.Color.Transparent))
                    }
                }
            }
            var editingCode by remember { mutableStateOf(false) }
            val incomplete = !editingCode && ui.code.length in 1..8
            val largeType = LocalDensity.current.fontScale > 1.3f
            OutlinedTextField(
                value = ui.code,
                shape = ControlShape,
                textStyle = (if (largeType) MaterialTheme.typography.titleMedium else MaterialTheme.typography.titleLarge)
                    .copy(letterSpacing = 1.sp, fontFamily = FontFamily.Monospace),
                leadingIcon = if (largeType) null else {{ Icon(painterResource(R.drawable.ic_desktop), null, Modifier.size(21.dp)) }},
                onValueChange = vm::setCode,
                label = { Text(stringResource(R.string.connect_code)) },
                singleLine = true,
                visualTransformation = CodeTransformation,
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.NumberPassword,
                    imeAction = ImeAction.Next,
                ),
                keyboardActions = KeyboardActions(onNext = { focusManager.moveFocus(FocusDirection.Down) }),
                isError = incomplete,
                supportingText = if (incomplete) {
                    { Text(stringResource(R.string.connect_bad_code)) }
                } else null,
                modifier = Modifier.fillMaxWidth().onFocusChanged { editingCode = it.isFocused },
            )
            var showPassword by remember(ui.profile, ui.code, ui.server) { mutableStateOf(false) }
            androidx.lifecycle.compose.LifecycleEventEffect(androidx.lifecycle.Lifecycle.Event.ON_PAUSE) {
                showPassword = false
            }
            OutlinedTextField(
                value = ui.password,
                shape = ControlShape,
                onValueChange = vm::setPassword,
                leadingIcon = if (largeType) null else {{ Icon(painterResource(R.drawable.ic_privacy_lock), null, Modifier.size(21.dp)) }},
                label = { Text(stringResource(R.string.connect_password)) },
                singleLine = true,
                visualTransformation = if (showPassword) VisualTransformation.None else PasswordVisualTransformation(),
                trailingIcon = {
                    IconButton(onClick = { showPassword = !showPassword }, modifier = Modifier.size(48.dp)) {
                        Icon(
                            painter = painterResource(if (showPassword) R.drawable.ic_eye_off else R.drawable.ic_eye),
                            contentDescription = stringResource(
                                if (showPassword) R.string.connect_hide_password else R.string.connect_show_password,
                            ),
                        )
                    }
                },
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Password,
                    imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = {
                    submit()
                }),
                supportingText = { Text(stringResource(R.string.connect_password_note), style = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp)) },
                modifier = Modifier.fillMaxWidth().focusRequester(passwordFocus),
            )
            @Composable fun launchButton(modifier: Modifier) {
                androidx.compose.material3.Button(onClick = ::submit, enabled = canLaunch, shape = ControlShape,
                    colors = actionColors(), modifier = modifier.heightIn(min = 50.dp)) {
                    Text(stringResource(action.title), fontWeight = FontWeight.SemiBold)
                }
            }
            if (low) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Column(Modifier.weight(1f)) { RememberChoice(ui, vm) }
                    launchButton(Modifier.weight(1f))
                }
            } else {
                RememberChoice(ui, vm)
                launchButton(Modifier.fillMaxWidth())
            }
        }
    }
}

@Composable
internal fun ConnectionOptions(ui: UiState, vm: PeerDeskViewModel) {
    var gestures by rememberSaveable { mutableStateOf(false) }
    Surface(
        shape = RoundedCornerShape(16.dp),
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
private fun NoticeBlock(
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
    Column(verticalArrangement = Arrangement.spacedBy(6.dp), modifier = live) {
        Text(
            stringResource(reason.cause),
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
                if (i == 0) OutlinedButton(onClick = click) { Text(label) } else TextButton(onClick = click) { Text(label) }
            }
            if (details.isNotBlank()) {
                TextButton(onClick = { open = !open }) {
                    Text(stringResource(if (open) R.string.details_hide else R.string.details_show))
                }
            }
        }
        if (open && details.isNotBlank()) {
            val clipboard = LocalClipboard.current
            val scope = rememberCoroutineScope()
            Text(details, color = muted, style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace))
            TextButton(onClick = {
                scope.launch { clipboard.setClipEntry(ClipEntry(ClipData.newPlainText("PeerDesk", details))) }
            }) {
                Text(stringResource(R.string.details_copy))
            }
        }
    }
}
