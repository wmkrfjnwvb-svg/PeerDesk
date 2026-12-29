package ai.peerdesk.app

import android.content.Intent
import android.os.SystemClock
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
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
internal fun AccountCard(model: AccountModel, selfHosted: () -> Unit) {
    val context = LocalContext.current
    key(model.pending) {
        AccountPanel(
            name = model.owner?.let { it.name.ifBlank { it.id } },
            prefix = model.pending?.prefix, methods = model.methods, busy = model.busy, issue = model.issue,
            discover = model::discover, cancel = model::cancel, login = model::login, logout = model::logout,
            signalUnavailable = model.owner?.signalCredential()?.isEmpty() == true,
            membership = model.owner?.membership, smsSent = model.sms != null,
            sendSms = model::sendSms, verifySms = model::verifySms, selfHosted = selfHosted,
            start = { model.start { context.startActivity(Intent(Intent.ACTION_VIEW, it.toUri())) } },
        )
    }
}

@Composable
internal fun AccountPanel(
    name: String?, prefix: String?, methods: Methods?, busy: Boolean, issue: Int?,
    discover: () -> Unit, start: () -> Unit, cancel: () -> Unit, login: (String) -> Unit, logout: () -> Unit,
    membership: Membership? = null, signalUnavailable: Boolean = false, smsSent: Boolean = false,
    sendSms: (String) -> Unit = {}, verifySms: (String) -> Unit = {}, selfHosted: () -> Unit = {},
) {
    val colors = MaterialTheme.colorScheme
    val action = Modifier.heightIn(min = 48.dp)
    val signedOut = name == null && prefix == null
    val discoverable = signedOut && methods == null
    @Composable fun discoverButton(modifier: Modifier = Modifier) {
        PhoneButton(discover, modifier, enabled = !busy, tone = PhoneButtonTone.Soft) {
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
                name != null -> {
                    if (signalUnavailable) Text(stringResource(R.string.signal_unavailable),
                        style = MaterialTheme.typography.bodyMedium, color = colors.error)
                    if (membership != null) {
                        val expiry = java.text.DateFormat.getDateInstance().format(java.util.Date(membership.expiresAt * 1000L))
                        Text(if (membership.vip) stringResource(R.string.account_vip, expiry)
                            else stringResource(R.string.account_free),
                            color = colors.primary, style = MaterialTheme.typography.titleSmall)
                        Text(if (membership.unlimited) stringResource(R.string.account_unlimited)
                            else stringResource(R.string.account_quota, membership.remainingBytes / 1000000000.0,
                                membership.monthlyBytes / 1000000000.0),
                            style = MaterialTheme.typography.bodyMedium)
                        Text(stringResource(R.string.account_p2p), style = MaterialTheme.typography.bodySmall,
                            color = colors.onSurfaceVariant)
                    }
                    PhoneButton(logout, enabled = !busy, tone = PhoneButtonTone.Outline) {
                        Text(stringResource(R.string.account_logout))
                    }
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
                        PhoneButton(::confirm, enabled = valid) {
                            Text(stringResource(R.string.account_login))
                        }
                        TextButton(cancel, action, enabled = !busy) { Text(stringResource(R.string.mt_cancel)) }
                    }
                }
                methods != null -> {
                    if (methods.sms) {
                        var phone by remember { mutableStateOf("") }
                        var code by remember(smsSent) { mutableStateOf("") }
                        val valid = !busy && code.length == 6
                        val focus = LocalFocusManager.current
                        if (smsSent) {
                            OutlinedTextField(code, { raw ->
                                val next = raw.filterNot(Char::isWhitespace)
                                if (next.length <= 6 && next.all { it in '0'..'9' }) code = next
                            }, Modifier.fillMaxWidth().semantics { password() }, enabled = !busy, singleLine = true,
                                shape = ControlShape, colors = workspaceFieldColors(), isError = issue != null,
                                label = { Text(stringResource(R.string.account_sms_code)) },
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Done),
                                keyboardActions = KeyboardActions(onDone = { if (valid) { focus.clearFocus(); verifySms(code) } }),
                                visualTransformation = PasswordVisualTransformation())
                            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                PhoneButton({ focus.clearFocus(); verifySms(code) }, enabled = valid) {
                                    Text(stringResource(R.string.account_login))
                                }
                                TextButton(cancel, action, enabled = !busy) { Text(stringResource(R.string.account_sms_again)) }
                            }
                        } else {
                            OutlinedTextField(phone, { raw ->
                                val next = raw.filterNot(Char::isWhitespace)
                                if (next.length <= 11 && next.all { it in '0'..'9' }) phone = next
                            }, Modifier.fillMaxWidth(), enabled = !busy, singleLine = true, shape = ControlShape,
                                colors = workspaceFieldColors(), keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Phone),
                                label = { Text(stringResource(R.string.account_phone)) })
                            PhoneButton({ focus.clearFocus(); sendSms(phone) }, enabled = !busy && phone.matches(phonePattern),
                                fullWidth = true) { Text(stringResource(R.string.account_send_sms)) }
                        }
                    }
                    if (methods.wechat && !smsSent) TextButton(start, action, enabled = !busy) {
                        Text(stringResource(R.string.account_wechat))
                    }
                    if (!methods.sms && !methods.wechat) Text(stringResource(R.string.account_disabled))
                    if (!smsSent) TextButton(discover, action, enabled = !busy) { Text(stringResource(R.string.account_refresh)) }
                }
            }
            if (signedOut) TextButton(selfHosted, action, enabled = !busy) {
                Text(stringResource(R.string.account_self_hosted))
            }
        }
    }
}

@Composable
internal fun CustomSignIn(server: String, vm: PeerDeskViewModel) {
    val scope = rememberCoroutineScope()
    var address by remember(server) { mutableStateOf("") }
    var user by remember(server) { mutableStateOf("") }
    var password by remember(server) { mutableStateOf("") }
    var error by remember(server) { mutableStateOf<Int?>(null) }
    var busy by remember(server) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth().padding(bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(stringResource(R.string.account_custom), style = MaterialTheme.typography.titleMedium)
        if (!vm.customLogin?.credential(server, SystemClock.elapsedRealtime()).isNullOrEmpty()) {
            Text(stringResource(R.string.account_custom_ok), color = MaterialTheme.colorScheme.primary)
            PhoneButton({ vm.customAccount(server, null) }, tone = PhoneButtonTone.Outline) {
                Text(stringResource(R.string.account_logout))
            }
        } else {
            OutlinedTextField(address, { address = it }, Modifier.fillMaxWidth(), enabled = !busy, singleLine = true,
                shape = ControlShape, colors = workspaceFieldColors(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                label = { Text(stringResource(R.string.account_custom_url)) },
                placeholder = { Text("https://console.example.org") })
            OutlinedTextField(user, { user = it }, Modifier.fillMaxWidth(), enabled = !busy, singleLine = true,
                shape = ControlShape, colors = workspaceFieldColors(),
                label = { Text(stringResource(R.string.account_custom_user)) })
            OutlinedTextField(password, { password = it }, Modifier.fillMaxWidth().semantics { password() },
                enabled = !busy, singleLine = true, shape = ControlShape, colors = workspaceFieldColors(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                visualTransformation = PasswordVisualTransformation(),
                label = { Text(stringResource(R.string.account_custom_password)) })
            error?.let { Text(stringResource(it), color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall) }
            PhoneButton({
                error = null
                busy = true
                val secret = password
                password = ""
                scope.launch {
                    try {
                        val account = withContext(Dispatchers.IO) {
                            SelfHosted.login(server, address, user, secret, SystemClock.elapsedRealtime())
                        }
                        vm.customAccount(server, account)
                    } catch (e: kotlinx.coroutines.CancellationException) {
                        throw e
                    } catch (_: SecureConnectionFailed) {
                        error = R.string.account_secure_failed
                    } catch (_: Exception) {
                        error = R.string.account_custom_failed
                    } finally {
                        busy = false
                    }
                }
            }, enabled = !busy && address.isNotBlank() && user.isNotBlank() && password.isNotEmpty()) {
                Text(stringResource(R.string.account_login))
            }
        }
    }
}
