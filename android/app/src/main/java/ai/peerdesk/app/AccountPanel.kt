package ai.peerdesk.app

import android.content.Intent
import androidx.core.net.toUri
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Person
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.password
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp

@Composable
internal fun AccountCard(model: AccountModel) {
    val context = LocalContext.current
    key(model.pending) {
        AccountPanel(
            name = model.owner?.let { it.name.ifBlank { it.id } },
            prefix = model.pending?.prefix, methods = model.methods, busy = model.busy, issue = model.issue,
            discover = model::discover, cancel = model::cancel, login = model::login, logout = model::logout,
            start = { model.start { context.startActivity(Intent(Intent.ACTION_VIEW, it.toUri())) } },
        )
    }
}

@Composable
internal fun AccountPanel(
    name: String?, prefix: String?, methods: Methods?, busy: Boolean, issue: Int?,
    discover: () -> Unit, start: () -> Unit, cancel: () -> Unit, login: (String) -> Unit, logout: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val action = Modifier.heightIn(min = 48.dp)
    val signedOut = name == null && prefix == null
    val discoverable = signedOut && methods == null
    @Composable fun discoverButton(modifier: Modifier = Modifier) {
        FilledTonalButton(discover, enabled = !busy, shape = ControlShape, modifier = modifier.then(action),
            contentPadding = PaddingValues(horizontal = 17.dp, vertical = 8.dp)) {
            Text(stringResource(if (issue == null) R.string.account_login else R.string.action_retry))
        }
    }
    @Composable fun errorMessage() {
        if (issue != null) Text(stringResource(issue), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            color = colors.error, style = MaterialTheme.typography.bodyMedium)
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val compact = maxWidth < 288.dp * LocalDensity.current.fontScale
        Column(Modifier.fillMaxWidth().padding(vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Box(Modifier.size(40.dp).background(colors.primaryContainer, CircleShape), contentAlignment = Alignment.Center) {
                    Icon(Icons.Default.Person, null, Modifier.size(22.dp), tint = colors.onPrimaryContainer)
                }
                Column(Modifier.weight(1f)) {
                    Text(stringResource(R.string.account), Modifier.semantics { heading() },
                        style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                    if (name != null) Text(name, style = MaterialTheme.typography.bodyMedium)
                    if (signedOut && !compact) Text(stringResource(R.string.account_note),
                        style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                }
                if (discoverable && !compact) discoverButton()
            }
            if (signedOut && compact) Text(stringResource(R.string.account_note),
                style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
            if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            if (prefix == null) errorMessage()
            if (discoverable && compact) discoverButton(Modifier.fillMaxWidth())
            when {
                name != null -> OutlinedButton(logout, action, enabled = !busy, shape = ControlShape) {
                    Text(stringResource(R.string.account_logout))
                }
                prefix != null -> {
                    // Keep this short-lived code only in the current challenge's composition.
                    var code by remember(prefix) { mutableStateOf("") }
                    val valid = !busy && code.length == 8
                    val focus = LocalFocusManager.current
                    fun confirm() {
                        if (valid) {
                            focus.clearFocus()
                            login(code)
                        }
                    }
                    Text(prefix, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.headlineMedium,
                        color = colors.primary)
                    Text(stringResource(R.string.account_prefix, prefix), style = MaterialTheme.typography.bodyMedium)
                    OutlinedTextField(code, { input ->
                        val digits = input.filterNot(Char::isWhitespace)
                        if (digits.length <= 8 && digits.all { it in '0'..'9' }) code = digits
                    }, Modifier.fillMaxWidth().semantics { password() }, enabled = !busy, singleLine = true,
                        shape = ControlShape, colors = workspaceFieldColors(), isError = issue != null,
                        label = { Text(stringResource(R.string.account_code)) },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { confirm() }),
                        visualTransformation = PasswordVisualTransformation())
                    errorMessage()
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(::confirm, action, enabled = valid, shape = ControlShape, colors = actionColors()) {
                            Text(stringResource(R.string.account_login))
                        }
                        TextButton(cancel, action, enabled = !busy) { Text(stringResource(R.string.mt_cancel)) }
                    }
                }
                methods != null -> {
                    val label = when {
                        methods.sms && methods.wechat -> R.string.account_both
                        methods.sms -> R.string.account_sms
                        methods.wechat -> R.string.account_wechat
                        else -> null
                    }
                    if (label == null) Text(stringResource(R.string.account_disabled))
                    else Button(start, Modifier.fillMaxWidth().then(action), enabled = !busy,
                        shape = ControlShape, colors = actionColors()) { Text(stringResource(label)) }
                    TextButton(discover, action, enabled = !busy) { Text(stringResource(R.string.account_refresh)) }
                }
            }
        }
    }
}
