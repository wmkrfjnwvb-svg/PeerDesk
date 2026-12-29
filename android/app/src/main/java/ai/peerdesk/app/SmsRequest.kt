package ai.peerdesk.app

import org.json.JSONObject
import java.util.Base64

internal fun normalizedPhone(input: String): String? {
    val digits = input.filterNot { it.isWhitespace() || it == '-' }.removePrefix("+86")
    return digits.takeIf { it.length <= 11 && it.all { c -> c in '0'..'9' } }
}

internal val imageCodePattern = Regex("[a-zA-Z0-9]{5}")

// Monotonic deadlines survive rotation and backgrounding. Only an actual SMS
// starts the resend timer. An image has its own, independent expiry.
internal sealed class SmsPrompt(val phone: String, private val deadline: Long) {
    fun remaining(now: Long) = ((deadline - now).coerceAtLeast(0L) + 999L).div(1000L).toInt()
}

internal class SmsChallenge(phone: String, val challenge: String, deadline: Long) : SmsPrompt(phone, deadline)
internal class ImageChallenge(phone: String, val id: String, val png: ByteArray,
    val incorrect: Boolean, deadline: Long) : SmsPrompt(phone, deadline)

internal class SmsRequest private constructor(
    val phone: String, private val image: ImageChallenge?, private val answer: String?,
) {
    val refreshOnly get() = image != null && answer == null

    fun body(): JSONObject = JSONObject().put("phone", phone).also {
        if (refreshOnly) it.put("captcha_refresh", true)
        if (answer != null && image != null) it.put("captcha_id", image.id).put("captcha_answer", answer)
    }

    fun decode(json: JSONObject, now: Long): SmsPrompt {
        if (json.opt("captcha_required") == true) {
            require(!json.has("challenge"))
            val id = json.get("captcha_id") as String
            val ttl = json.get("expires_in") as Int
            val encoded = json.get("captcha_png") as String
            require(id.isNotBlank() && ttl in 1..120 && encoded.length <= 128 * 1024)
            val png = Base64.getDecoder().decode(encoded)
            // Bounded PNG dimensions before the UI hands untrusted bytes to a decoder.
            require(png.size > 32 && png.copyOfRange(0, pngHeader.size).contentEquals(pngHeader))
            return ImageChallenge(phone, id, png, json.get("captcha_error") as Boolean, now + ttl * 1000L)
        }
        require(!refreshOnly && (!json.has("captcha_required") || json.opt("captcha_required") == false))
        val challenge = json.get("challenge") as String
        require(challenge.isNotBlank())
        return SmsChallenge(phone, challenge, now + 10_000L)
    }

    companion object {
        // PNG signature, IHDR length/type and unsigned 190 × 64 dimensions.
        private val pngHeader = byteArrayOf(-119, 80, 78, 71, 13, 10, 26, 10,
            0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, -66, 0, 0, 0, 64)

        fun send(phone: String): SmsRequest {
            require(phone.matches(phonePattern))
            return SmsRequest(phone, null, null)
        }

        fun refresh(image: ImageChallenge) = SmsRequest(image.phone, image, null)

        fun answer(image: ImageChallenge, code: String): SmsRequest {
            require(code.matches(imageCodePattern))
            return SmsRequest(image.phone, image, code)
        }
    }
}
