package ai.peerdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.IOException

class AccountTest {
    @Test fun nativeCallsUseApiWhileApprovalsUseTheWebsite() {
        for (path in listOf("/auth/methods", "/auth/device/exchange", "/auth/device/refresh",
            "/auth/device/logout", "/device/me", "/device/book", "/device/book/123456789")) {
            assertEquals("https://api.peerdesk.cn/api/v1$path", PeerDeskSite.endpoint(path).toExternalForm())
        }
        assertTrue(Approval().url.startsWith("https://peerdesk.cn/#account/android/"))
    }

    @Test fun availableMethodsAreStrict() {
        assertEquals(Methods(true, false), Methods.parse(JSONObject("""{"sms":true,"wechat":false}""")))
        for (json in listOf("""{"sms":"true","wechat":true}""", """{"sms":true}""")) {
            assertThrows(Exception::class.java) { Methods.parse(JSONObject(json)) }
        }
    }

    @Test fun approvalUsesS256AndSeparateCode() {
        assertEquals("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"))
        val request = Approval()
        assertTrue(request.url.matches(Regex("https://peerdesk[.]cn/#account/android/[A-Za-z0-9_-]{43}")))
        assertThrows(Exception::class.java) { request.body("123456") }
        assertEquals("00123456", request.body("00123456").getString("code"))
        assertFalse(request.url.contains(request.body("00123456").getString("verifier")))
    }

    @Test fun deviceValidationAndRoundTrip() {
        val d = BookDevice("001234567", "😀".repeat(40), true)
        assertEquals(listOf(d), readBook(writeBook(listOf(d))))
        assertThrows(Exception::class.java) { d.copy(code = "１23456789") }
        assertThrows(Exception::class.java) { d.copy(name = "x\ny") }
        assertThrows(Exception::class.java) { d.copy(name = d.name + "x") }
        assertThrows(Exception::class.java) { readBook(writeBook(listOf(d, d))) }
        assertEquals(emptyList<BookDevice>(), listOf(d).edited(d, delete = true))
    }

    private var stored: String? = null
    private val token = "A".repeat(43)
    private fun client(api: AccountApi) = AccountClient(api, { stored }, { stored = it }, { 0L })

    @Test fun uncertainRefreshCannotBeReplayed() {
        stored = "abc.1.$token"
        var calls = 0
        val client = client { _, path, _, _ ->
            calls++
            assertEquals("/auth/device/refresh", path)
            assertNull(stored)
            throw IOException()
        }
        assertThrows(IOException::class.java) { client.restore() }
        assertNull(client.restore())
        assertEquals(1, calls)
    }

    @Test fun profileMustMatchSession() {
        val client = client { _, path, _, _ ->
            if (path == "/device/me") JSONObject("""{"id":"123","session":"def","name":"A"}""")
            else JSONObject("""{"access":"$token","refresh":"abc.1.$token","session":"abc","expires_in":600}""")
        }
        assertThrows(Exception::class.java) { client.login(Approval(), "12345678") }
        assertNull(stored)
    }

    @Test fun accountWritesSendOnlyBookFieldsAndRotateBeforeExpiry() {
        var clock = 0L
        var generation = 0
        var reads = 0
        val item = BookDevice("001234567", "Office", false)
        val api = AccountApi { method, path, body, bearer ->
            when (path) {
                "/auth/device/exchange", "/auth/device/refresh" -> {
                    assertNull(bearer)
                    if (generation > 0) assertEquals("abc.$generation.$token", body?.get("refresh"))
                    generation++
                    JSONObject("""{"access":"$token","refresh":"abc.$generation.$token","session":"abc","expires_in":600}""")
                }
                "/device/me" -> {
                    assertEquals(token, bearer)
                    JSONObject("""{"id":"A","session":"abc","name":"Ada"}""")
                }
                "/device/book" -> {
                    assertEquals(token, bearer)
                    reads++
                    writeBook(if (reads == 1) listOf(item) else emptyList())
                }
                "/device/book/001234567" -> {
                    assertEquals(token, bearer)
                    if (method == "PUT") {
                        assertEquals(2, body?.length())
                        assertEquals("Office", body?.get("name"))
                        assertEquals(false, body?.get("favorite"))
                    } else {
                        assertEquals("DELETE", method)
                        assertNull(body)
                    }
                    JSONObject("""{"ok":true}""")
                }
                "/auth/device/logout" -> {
                    assertEquals(token, bearer)
                    JSONObject("""{"ok":true}""")
                }
                else -> error(path)
            }
        }
        val client = AccountClient(api, { stored }, { stored = it }, { clock })
        val owner = client.login(Approval(), "00123456")
        assertEquals(listOf(item), client.book(owner, item))
        clock = 599000L
        assertTrue(client.book(owner, item, delete = true).isEmpty())
        assertEquals("abc.2.$token", stored)
        client.logout(owner)
        assertNull(stored)
        assertThrows(Unauthorized::class.java) { client.book(owner) }
        assertEquals(2, reads)
    }
}
