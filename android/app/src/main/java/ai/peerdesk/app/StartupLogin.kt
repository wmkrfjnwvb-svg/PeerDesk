package ai.peerdesk.app

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp

@Composable
internal fun StartupLogin(account: AccountModel) {
    var privacy by rememberSaveable { mutableStateOf(false) }
    if (privacy) AccountPrivacy { privacy = false }
    LaunchedEffect(account.selfHosted, account.busy) {
        if (!account.selfHosted && account.methods == null && account.issue == null && !account.busy) account.discover()
    }
    Surface(Modifier.fillMaxSize()) {
        Box(Modifier.fillMaxSize().safeDrawingPadding().imePadding().verticalScroll(rememberScrollState()),
            contentAlignment = Alignment.Center) {
            Column(Modifier.widthIn(max = 440.dp).fillMaxWidth().padding(20.dp),
                horizontalAlignment = Alignment.CenterHorizontally) {
                if (account.selfHosted) {
                    CustomSignIn(account.server, account, editServer = true)
                    TextButton({ account.selectServer("") }, enabled = !account.busy) {
                        Text(stringResource(R.string.mobile_official_reset))
                    }
                } else AccountCard(account, account::beginSelfHosted)
                TextButton({ privacy = true }, Modifier.heightIn(min = 48.dp)) {
                    Text(stringResource(R.string.privacy_policy), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

@Composable
internal fun AccountPrivacy(dismiss: () -> Unit) {
    val ctx = LocalContext.current
    val activity = androidx.activity.compose.LocalActivity.current
    PrivacyDetails(onDismiss = dismiss, withdraw = {
        ctx.privacyChoices.edit().clear().putBoolean("accepted", false).apply()
        ShareService.end(ctx)
        activity?.finishAffinity()
    })
}

// Commit only a complete address. A temporary blank while editing must not switch accounts.
@Composable
internal fun ServerEditor(server: String, save: (String) -> Unit, enabled: Boolean = true) {
    var draft by rememberSaveable(server) { mutableStateOf(server) }
    val address = cleanServerInput(draft).trim()
    val allowed = !invalidCustomAddress(address) || officialServer(address)
    ServerAddress(draft, { draft = it }, enabled, allowed, false)
    if (address != server.trim()) {
        Spacer(Modifier.height(12.dp))
        PhoneButton({ save(address) }, Modifier.fillMaxWidth(), enabled = allowed && enabled) {
            Text(stringResource(R.string.book_save))
        }
    }
}

@Composable
internal fun ServerAddress(draft: String, change: (String) -> Unit, enabled: Boolean, allowed: Boolean, atLaunch: Boolean) {
    OutlinedTextField(draft, change, Modifier.fillMaxWidth(), enabled = enabled, singleLine = true,
        colors = workspaceFieldColors(), shape = ControlShape,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
        leadingIcon = { Icon(painterResource(R.drawable.ic_server), null, Modifier.size(20.dp)) },
        label = { Text(stringResource(R.string.connect_server)) },
        placeholder = { Text(if (atLaunch) "server.example.com:4433" else stringResource(R.string.official_signal_host)) },
        supportingText = { Text(stringResource(when {
            !allowed && draft.isNotBlank() -> R.string.server_address_invalid
            atLaunch -> R.string.server_custom_note
            else -> R.string.connect_server_note
        })) })
}
