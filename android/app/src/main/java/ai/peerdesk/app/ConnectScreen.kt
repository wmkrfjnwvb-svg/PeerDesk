package ai.peerdesk.app

import android.content.ClipData
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.Checkbox
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.Button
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** 设备码输入框的显示：纯数字显示成 3-3-3。 */
private val CodeTransformation = VisualTransformation { text ->
    TransformedText(
        AnnotatedString(formatCode(text.text)),
        object : OffsetMapping {
            override fun originalToTransformed(offset: Int) = codeDisplayOffset(offset)
            override fun transformedToOriginal(offset: Int) = codeOriginalOffset(offset).coerceAtMost(text.length)
        },
    )
}

@Composable
fun ConnectScreen(ui: UiState, vm: PeerDeskViewModel, onAccount: (() -> Unit)? = null) {
    val canConnect = canStartConnection(ui.code, ui.password)
    val scroll = rememberScrollState()
    val passwordFocus = remember { FocusRequester() }
    // 诊断记录（核心日志加手势记录）在会话结束后导出：会话中弹出系统分享会把应用切到后台，会话就断了
    val ctx = LocalContext.current
    val hasTrace = vm.hasTrace()
    val available = remember(ui.phase, ui.notice, hasTrace) { diagAvailable(logNames(ctx), hasTrace) }
    val scope = rememberCoroutineScope()
    val shareTitle = stringResource(R.string.diag_share_title)
    val exportDiag: () -> Unit = {
        val text = if (hasTrace) vm.traceText() else null
        scope.launch {
            // 打 zip 在后台线程做
            val uri = withContext(Dispatchers.IO) { writeDiagZipFile(ctx, text) }
            ctx.startActivity(shareDiagIntent(uri, shareTitle))
        }
    }
    Box(
        modifier = Modifier.fillMaxSize().safeDrawingPadding().imePadding(),
        contentAlignment = Alignment.TopCenter,
    ) {
        Column(
            Modifier
                .widthIn(max = 540.dp)
                .fillMaxWidth()
                .verticalScroll(scroll)
                .padding(horizontal = 20.dp, vertical = 24.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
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
                    TextButton(onClick = onAccount) { Text(stringResource(R.string.account)) }
                }
            }

            // 失败原因直接写在页面上，不弹窗
            ui.notice?.let { n ->
                NoticeBlock(
                    n,
                    canRetry = canConnect,
                    canExport = ui.phase == Phase.Connect && available,
                    onRetry = vm::connect,
                    onServerSettings = vm::openAdvanced,
                    onExport = exportDiag,
                )
            }

            CredentialsCard(ui, vm, canConnect, passwordFocus)
            if (ui.recent.isNotEmpty()) {
                val focus = LocalFocusManager.current
                RecentDevicesView(ui.recent, { device ->
                    focus.clearFocus()
                    vm.chooseRecent(device)
                    scope.launch {
                        scroll.animateScrollTo(0)
                        if (vm.ui.value.password.isEmpty()) passwordFocus.requestFocus()
                    }
                }, vm::removeRecent)
            }
            ConnectionOptions(ui, vm)
            Text(
                stringResource(R.string.connect_background_note),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 4.dp),
            )

            // 失败提示里已经有“导出诊断记录”时不再重复
            val inNotice = (ui.notice as? EndNotice.ConnectFailed)?.reason?.actions?.contains(ReasonAction.Diagnostics) == true ||
                (ui.notice as? EndNotice.Ended)?.reason?.actions?.contains(ReasonAction.Diagnostics) == true
            if (ui.phase == Phase.Connect && available && !inNotice) {
                TextButton(onClick = exportDiag) { Text(stringResource(R.string.export_diagnostics)) }
            }
        }
    }
}

@Composable
internal fun thinBorder() = BorderStroke(1.dp, MaterialTheme.colorScheme.outline.copy(alpha = 0.22f))

@Composable
private fun CredentialsCard(ui: UiState, vm: PeerDeskViewModel, canConnect: Boolean, passwordFocus: FocusRequester) {
    val focusManager = LocalFocusManager.current
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(18.dp),
        color = MaterialTheme.colorScheme.surface,
        border = thinBorder(),
    ) {
        Column(
            modifier = Modifier.padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(stringResource(R.string.connect_title), Modifier.weight(1f),
                    style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
                Image(painterResource(R.drawable.ic_remote_pair), contentDescription = null,
                    modifier = Modifier.size(width = 86.dp, height = 64.dp))
            }
            var editingCode by remember { mutableStateOf(false) }
            val incomplete = !editingCode && ui.code.length in 1..8
            OutlinedTextField(
                value = ui.code,
                shape = RoundedCornerShape(12.dp),
                textStyle = MaterialTheme.typography.titleMedium.copy(letterSpacing = 1.5.sp),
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
            var showPassword by remember(ui.code, ui.server) { mutableStateOf(false) }
            OutlinedTextField(
                value = ui.password,
                shape = RoundedCornerShape(12.dp),
                onValueChange = vm::setPassword,
                label = { Text(stringResource(R.string.connect_password)) },
                singleLine = true,
                visualTransformation = if (showPassword) VisualTransformation.None else PasswordVisualTransformation(),
                trailingIcon = {
                    IconButton(onClick = { showPassword = !showPassword }) {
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
                    if (canConnect) vm.connect() else focusManager.clearFocus()
                }),
                supportingText = { Text(stringResource(R.string.connect_password_note)) },
                modifier = Modifier.fillMaxWidth().focusRequester(passwordFocus),
            )
            Row(
                Modifier.toggleable(value = ui.rememberPassword, role = Role.Checkbox, onValueChange = vm::rememberPassword)
                    .heightIn(min = 48.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Checkbox(checked = ui.rememberPassword, onCheckedChange = null)
                Text(stringResource(R.string.remember_password), style = MaterialTheme.typography.bodyMedium)
            }
            Button(
                onClick = vm::connect,
                enabled = canConnect,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
            ) {
                Icon(painterResource(R.drawable.ic_desktop), null, Modifier.size(20.dp))
                Text(stringResource(R.string.connect_button), Modifier.padding(start = 8.dp),
                    style = MaterialTheme.typography.titleMedium)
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
                    shape = RoundedCornerShape(12.dp),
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
    canExport: Boolean,
    onRetry: () -> Unit,
    onServerSettings: () -> Unit,
    onExport: () -> Unit,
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
                ReasonAction.Diagnostics -> canExport
            }
        }
        var open by rememberSaveable(n) { mutableStateOf(false) }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), itemVerticalAlignment = Alignment.CenterVertically) {
            actions.forEachIndexed { i, a ->
                val label = stringResource(
                    when (a) {
                        ReasonAction.Retry -> R.string.action_retry
                        ReasonAction.ServerSettings -> R.string.action_server_settings
                        ReasonAction.Diagnostics -> R.string.export_diagnostics
                    },
                )
                val click = when (a) {
                    ReasonAction.Retry -> onRetry
                    ReasonAction.ServerSettings -> onServerSettings
                    ReasonAction.Diagnostics -> onExport
                }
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
