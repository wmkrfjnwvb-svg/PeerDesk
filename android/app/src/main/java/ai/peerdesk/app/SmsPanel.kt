package ai.peerdesk.app

import android.graphics.BitmapFactory
import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.Image
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.*
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.ui.unit.sp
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
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.Dp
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
            TextButton(::changeNumber, enabled = !busy, contentPadding = PaddingValues(horizontal = 4.dp)) {
                Text(stringResource(R.string.account_change_number))
            }
        }
    }

    val fieldName = stringResource(label)
    val hint = stringResource(when (prompt) {
        null -> R.string.account_phone_hint
        is ImageChallenge -> R.string.account_picture_hint
        is SmsChallenge -> R.string.account_code_hint
    })
    val current = if (prompt == null) phone else code
    var focused by remember { mutableStateOf(false) }
    val tint = when {
        error != null -> colors.error
        focused -> colors.primary
        else -> colors.outlineVariant
    }
    val entry = @Composable { modifier: Modifier ->
        BasicTextField(
            value = current,
            onValueChange = { raw ->
                edited = true
                val next = raw.filterNot(Char::isWhitespace)
                when (prompt) {
                    null -> normalizedPhone(raw)?.let { phone = it }
                    is ImageChallenge -> if (next.length <= 5 && next.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }) code = next
                    is SmsChallenge -> if (next.length <= 6 && next.all { it in '0'..'9' }) code = next
                }
            },
            modifier = modifier.focusRequester(field).onFocusChanged { focused = it.isFocused }
                .semantics {
                    contentDescription = fieldName
                    when (prompt) {
                        null -> contentType = ContentType.PhoneNumber
                        is SmsChallenge -> { password(); contentType = ContentType.SmsOtpCode }
                        is ImageChallenge -> Unit
                    }
                },
            enabled = !busy,
            singleLine = true,
            textStyle = MaterialTheme.typography.bodyLarge.copy(
                color = colors.onSurface, letterSpacing = if (prompt == null) 0.6.sp else 1.8.sp,
                fontFeatureSettings = "tnum", fontWeight = FontWeight.Medium),
            cursorBrush = SolidColor(colors.primary),
            visualTransformation = if (prompt is SmsChallenge) PasswordVisualTransformation() else VisualTransformation.None,
            keyboardOptions = KeyboardOptions(keyboardType = when (prompt) {
                null -> KeyboardType.Phone
                is ImageChallenge -> KeyboardType.Ascii
                is SmsChallenge -> KeyboardType.NumberPassword
            }, autoCorrectEnabled = false, imeAction = ImeAction.Done),
            keyboardActions = KeyboardActions(onDone = { submit() }),
            decorationBox = { editor ->
                Box(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 12.dp),
                    contentAlignment = Alignment.CenterStart) {
                    if (current.isEmpty()) Text(hint, Modifier.padding(start = if (focused) 3.dp else 0.dp), color = colors.onSurfaceVariant, maxLines = 1,
                        overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium)
                    editor()
                }
            },
        )
    }

    @Composable fun picture(currentImage: ImageChallenge, modifier: Modifier) {
        val night = colors.surface.luminance() < .4f
        val paper = if (night) Color(0xFF243040) else Color(0xFFF1F5FC)
        // Re-map the actual server image to the dark surface, keeping the same challenge.
        val filter = remember(night) {
            if (!night) null else ColorFilter.colorMatrix(ColorMatrix(floatArrayOf(
                -.70f, 0f, 0f, 0f, 205f,
                -.77f, 0f, 0f, 0f, 234f,
                -.90f, 0f, 0f, 0f, 281f,
                0f, 0f, 0f, 1f, 0f,
            )))
        }
        val change = stringResource(R.string.account_captcha_refresh)
        Row(modifier.heightIn(min = 48.dp).clip(RoundedCornerShape(5.dp)).background(paper)
            .clickable(!busy, onClickLabel = change, role = Role.Button) { sendSms(SmsRequest.refresh(currentImage)) }
            .semantics { contentDescription = change },
            verticalAlignment = Alignment.CenterVertically) {
            if (bitmap != null && remaining > 0) {
                Image(bitmap, null, Modifier.weight(1f).height(46.dp),
                    colorFilter = filter)
            } else {
                Text(change, Modifier.weight(1f), textAlign = TextAlign.Center, color = colors.primary)
            }
            Icon(Icons.Default.Refresh, null, Modifier.padding(start = 3.dp, end = 8.dp).size(17.dp),
                tint = colors.primary)
        }
    }
    @Composable fun resend() {
        if (prompt !is SmsChallenge) return
        TextButton({ sendSms(SmsRequest.send(prompt.phone)) }, enabled = !busy && remaining == 0,
            contentPadding = PaddingValues(horizontal = 10.dp),
            colors = ButtonDefaults.textButtonColors(disabledContentColor = colors.onSurfaceVariant)) {
            Text(if (remaining == 0) stringResource(R.string.account_resend)
                else stringResource(R.string.account_sms_resend_wait, remaining),
                style = MaterialTheme.typography.bodySmall.copy(fontFeatureSettings = "tnum"))
        }
    }
    @Composable fun controls(modifier: Modifier, separate: Boolean, pictureWidth: Dp) {
        Row(modifier.heightIn(min = 48.dp).border(1.dp, tint, ControlShape)
            .padding(end = if (image != null && !separate) 4.dp else 1.dp),
            verticalAlignment = Alignment.CenterVertically) {
            if (prompt == null) {
                Text("+86", Modifier.padding(horizontal = 12.dp), color = colors.onSurface,
                    style = MaterialTheme.typography.bodyMedium)
                VerticalDivider(Modifier.height(18.dp), color = colors.outlineVariant)
            }
            entry(Modifier.weight(1f))
            if (!separate && image != null) picture(image, Modifier.width(pictureWidth).padding(vertical = 4.dp))
            if (!separate && prompt is SmsChallenge) {
                VerticalDivider(Modifier.height(18.dp), color = colors.outlineVariant)
                resend()
            }
        }
    }
    @Composable fun primary(modifier: Modifier) {
        Button(::submit, enabled = valid, modifier = modifier.heightIn(min = 48.dp), shape = ControlShape,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
            colors = ButtonDefaults.buttonColors(disabledContainerColor = colors.surfaceVariant,
                disabledContentColor = colors.onSurfaceVariant)) {
            Text(stringResource(action), fontWeight = FontWeight.SemiBold)
        }
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val scale = LocalDensity.current.fontScale
        val separate = prompt != null && maxWidth < 274.dp * scale
        val inline = maxWidth >= 500.dp * scale
        val pictureWidth = (maxWidth * .53f).coerceAtMost(172.dp)
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(fieldName, Modifier.clearAndSetSemantics {}, style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium)
            if (separate && image != null) picture(image, Modifier.widthIn(max = 190.dp).fillMaxWidth())
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                controls(Modifier.weight(1f), separate, pictureWidth)
                if (inline) primary(Modifier)
            }
            val help = when (prompt) {
                null -> null
                is ImageChallenge -> R.string.account_captcha_hint
                is SmsChallenge -> R.string.account_sms_sent
            }
            if (error != null) {
                Text(stringResource(error), Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    style = MaterialTheme.typography.bodySmall, color = colors.error)
            } else if (help != null) {
                Text(stringResource(help), style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
            }
            if (separate && prompt is SmsChallenge) resend()
            if (!inline) primary(Modifier.padding(top = 8.dp).fillMaxWidth())
        }
    }
    LaunchedEffect(prompt, busy) {
        if (!busy && (changing || prompt != null) && (image == null || bitmap != null)) {
            field.requestFocus()
            changing = false
        }
    }
}
