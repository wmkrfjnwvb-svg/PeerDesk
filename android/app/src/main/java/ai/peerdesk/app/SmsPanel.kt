package ai.peerdesk.app

import android.graphics.BitmapFactory
import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

@Composable
internal fun SmsPanel(
    prompt: SmsPrompt?, busy: Boolean, issue: Int?, cancel: () -> Unit,
    sendSms: (SmsRequest) -> Unit, verifySms: (String) -> Unit,
) {
    val focus = LocalFocusManager.current
    val field = remember { FocusRequester() }
    val colors = MaterialTheme.colorScheme
    var phone by remember { mutableStateOf(prompt?.phone.orEmpty()) }
    var code by remember(prompt) { mutableStateOf("") }
    var edited by remember(prompt, issue, busy) { mutableStateOf(false) }
    var changing by remember { mutableStateOf(false) }
    val remaining by produceState(prompt?.remaining(SystemClock.elapsedRealtime()) ?: 0, prompt) {
        do {
            value = prompt?.remaining(SystemClock.elapsedRealtime()) ?: 0
            if (value > 0) delay(1000)
        } while (value > 0)
    }
    val image = prompt as? ImageChallenge
    val bitmap = remember(image) {
        image?.let { BitmapFactory.decodeByteArray(it.png, 0, it.png.size)?.asImageBitmap() }
    }
    val masked = prompt?.phone?.let { "+86 " + it.take(3) + " •••• " + it.takeLast(4) }
    fun changeNumber() {
        if (busy) return
        focus.clearFocus()
        changing = true
        phone = ""
        cancel()
    }
    BackHandler(enabled = prompt != null && !busy) { changeNumber() }
    val error = when {
        issue != null && !edited -> issue
        image != null && bitmap == null -> R.string.account_captcha_load_failed
        image != null && remaining == 0 -> R.string.account_captcha_expired
        image?.incorrect == true && code.isEmpty() -> R.string.account_captcha_invalid
        prompt == null && phone.length == 11 && !phone.matches(phonePattern) -> R.string.account_phone_invalid
        else -> null
    }
    val valid = !busy && when (prompt) {
        null -> phone.matches(phonePattern)
        is ImageChallenge -> bitmap != null && remaining > 0 && code.matches(imageCodePattern)
        is SmsChallenge -> code.length == 6
    }
    fun submit() {
        if (!valid) return
        focus.clearFocus()
        when (prompt) {
            null -> sendSms(SmsRequest.send(phone))
            is ImageChallenge -> if (prompt.remaining(SystemClock.elapsedRealtime()) > 0) {
                sendSms(SmsRequest.answer(prompt, code))
            }
            is SmsChallenge -> {
                verifySms(code)
                code = ""
            }
        }
    }
    val label = when (prompt) {
        null -> R.string.account_phone
        is ImageChallenge -> R.string.account_captcha_code
        is SmsChallenge -> R.string.account_sms_code
    }
    val action = when (prompt) {
        null -> R.string.account_send_sms
        is ImageChallenge -> R.string.account_captcha_submit
        is SmsChallenge -> R.string.account_login
    }
    if (prompt != null) {
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
            itemVerticalAlignment = Alignment.CenterVertically) {
            Text(masked.orEmpty(), color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
            TextButton(::changeNumber, enabled = !busy) { Text(stringResource(R.string.account_change_number)) }
        }
    }
    @Composable fun picture(modifier: Modifier) {
        Box(modifier.height(64.dp), contentAlignment = Alignment.CenterStart) {
            if (bitmap != null) Image(bitmap, stringResource(R.string.account_captcha_image),
                Modifier.widthIn(max = 190.dp).fillMaxSize().clip(RoundedCornerShape(6.dp)))
        }
    }
    @Composable fun refresh(current: ImageChallenge) {
        TextButton({ sendSms(SmsRequest.refresh(current)) }, enabled = !busy,
            modifier = Modifier.widthIn(max = 112.dp)) { Text(stringResource(R.string.account_captcha_refresh)) }
    }
    @Composable fun input(modifier: Modifier) {
        OutlinedTextField(if (prompt == null) phone else code, { raw ->
            edited = true
            val next = raw.filterNot(Char::isWhitespace)
            when (prompt) {
                null -> normalizedPhone(raw)?.let { phone = it }
                is ImageChallenge -> if (next.length <= 5 && next.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }) code = next
                is SmsChallenge -> if (next.length <= 6 && next.all { it in '0'..'9' }) code = next
            }
        }, modifier.focusRequester(field).semantics {
            when (prompt) {
                null -> contentType = ContentType.PhoneNumber
                is SmsChallenge -> { password(); contentType = ContentType.SmsOtpCode }
                is ImageChallenge -> Unit
            }
        }, enabled = !busy, singleLine = true, shape = ControlShape, colors = workspaceFieldColors(),
            isError = error != null, label = { Text(stringResource(label)) },
            visualTransformation = if (prompt is SmsChallenge) PasswordVisualTransformation() else VisualTransformation.None,
            keyboardOptions = KeyboardOptions(keyboardType = when (prompt) {
                null -> KeyboardType.Phone
                is ImageChallenge -> KeyboardType.Ascii
                is SmsChallenge -> KeyboardType.NumberPassword
            }, autoCorrectEnabled = false, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { submit() }))
    }
    @Composable fun primary(fullWidth: Boolean) {
        PhoneButton(::submit, enabled = valid, fullWidth = fullWidth) {
            Text(stringResource(action), fontWeight = FontWeight.SemiBold)
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val wide = maxWidth >= 420.dp * LocalDensity.current.fontScale
        val inlineAction = maxWidth >= 524.dp * LocalDensity.current.fontScale
        if (image != null) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (wide) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text(stringResource(R.string.account_captcha_hint), Modifier.weight(1f),
                            style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
                        refresh(image)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        picture(Modifier.width(if (inlineAction) 156.dp else 190.dp))
                        input(Modifier.weight(1f))
                        if (inlineAction) primary(false)
                    }
                } else {
                    Text(stringResource(R.string.account_captcha_hint), style = MaterialTheme.typography.bodySmall,
                        color = colors.onSurfaceVariant)
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        picture(Modifier.weight(1f))
                        refresh(image)
                    }
                    input(Modifier.fillMaxWidth())
                }
                if (!inlineAction) primary(true)
            }
        } else if (wide) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                input(Modifier.weight(1f))
                primary(false)
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                input(Modifier.fillMaxWidth())
                primary(true)
            }
        }
    }
    if (error != null) {
        Text(stringResource(error), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
            style = MaterialTheme.typography.bodyMedium, color = colors.error)
    }
    if (prompt is SmsChallenge) {
        if (remaining > 0) {
            Text(stringResource(R.string.account_sms_resend_wait, remaining),
                style = MaterialTheme.typography.bodyMedium.copy(fontFeatureSettings = "tnum"),
                color = colors.onSurfaceVariant)
        } else {
            TextButton({ sendSms(SmsRequest.send(prompt.phone)) }, enabled = !busy) {
                Text(stringResource(R.string.account_resend))
            }
        }
    }
    LaunchedEffect(prompt, busy) {
        if (!busy && (changing || prompt != null) && (image == null || bitmap != null)) {
            field.requestFocus()
            changing = false
        }
    }
}
