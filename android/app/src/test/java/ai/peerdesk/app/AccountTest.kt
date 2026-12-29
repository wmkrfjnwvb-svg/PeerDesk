package ai.peerdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.IOException

class AccountTest {
    @Test fun cloudDirectoryMergesByCodeAndCarriesOnlyDeviceMetadata() {
        val mac = BookDevice("123456789","Alias",true,listOf("Work","Lab"))
        val contacts = readBook(writeBook(listOf(mac)))
        val peers = listOf(AccountPeer("Mac","macOS",mac.code,10),
            AccountPeer("Mac","macOS","123456780",10),AccountPeer("Mac","macOS","",1))
        val rows = contacts.withPeers(peers + peers)
        assertEquals(listOf(mac.code,"123456780"),rows.map { it.code })
        assertEquals(mac, rows.first())
        val groups = DeviceOrganization().applyPaths(contacts)
        assertEquals(mac.group, groups.pathNames(mac.code))
        assertEquals(setOf("name","favorite","group"),mac.body().keys().asSequence().toSet())
        assertTrue(groups.applyPaths(listOf(mac.copy(group=emptyList()))).members.isEmpty())
    }

    @Test fun fullBookCanBeReplacedAndEditedButNotExtended() {
        val devices = List(5000) { BookDevice(it.toString().padStart(9, '0'), "😀".repeat(40), false) }
        assertEquals(devices, readBook(writeBook(devices)))
        val extra = BookDevice("999999999", "New", true)
        val updated = devices.first().copy(name = "Changed", favorite = true)
        assertEquals(updated, devices.edited(updated, false).first())
        assertThrows(IllegalArgumentException::class.java) { devices.edited(extra, false) }
        assertThrows(IllegalArgumentException::class.java) { readBook(writeBook(devices + extra)) }
        assertEquals(5000, devices.edited(updated, true).edited(extra, false).size)
    }

    @Test fun customAccountReportsOnceThenPollsOnlyItsOwnDirectoryAndLogsOut() {
        val tokenV1 = "d".repeat(64)
        val routes = mutableListOf<String>()
        val auth = "s1." + "a".repeat(64)
        val transport = AccountTransport { custom, method, url, bearer, body ->
            assertTrue(custom)
            assertTrue(url.startsWith("https://local.example/api/"))
            val path = url.substringAfter("/api/")
            routes.add("$method $path")
            if (method == "PUT") assertEquals("Android", JSONObject(body).getString("platform"))
            if (path != "login") assertEquals(auth, bearer)
            val response = when (path) {
                "login" -> """{"token":"$auth","expires_in":3600}"""
                "device/peers" -> """{"devices":[],"book_version":"$tokenV1","book":[{"code":"000123456","name":"Office","favorite":true}]}"""
                "device/peers?book_version=$tokenV1" -> """{"devices":[{"name":"Laptop","platform":"Linux","code":"123456789","last_seen":100}],"book_version":"$tokenV1"}"""
                "logout" -> """{"ok":true}"""
                else -> error(path)
            }
            byteArrayOf(0, 200.toByte()) + response.toByteArray()
        }
        val client = AccountClient({ _, path, _, _ -> error(path) }, { error("official store") }, {}, { 0L }, transport)
        val owner = client.loginCustom("node.example", "https://local.example", "alex", "fixture")
        assertEquals(2000L, PEER_INTERVAL_MS)
        assertSame(owner, client.restore())
        assertTrue(owner.signalCredential().isEmpty())
        client.reloadProfile(owner)
        val reported = client.peers(owner, "Pixel")
        assertEquals(BookDevice("000123456", "Office", true), reported.book?.single())
        val result = client.peers(owner, version = reported.version)
        assertNull(result.book)
        assertEquals("Laptop", result.peers.single().name)
        client.peers(owner, "Pixel", version = result.version)
        client.logout(owner)
        assertNull(client.currentProfile())
        assertThrows(Unauthorized::class.java) { client.peers(owner) }
        assertEquals(listOf("POST login", "PUT device/peers", "GET device/peers?book_version=$tokenV1",
            "PUT device/peers?book_version=$tokenV1", "POST logout"), routes)
    }

    @Test fun onlyDistinctValidSelfHostedEndpointsCanBeSaved() {
        assertFalse(officialServer("api.peerdesk.cn:4433"))
        assertTrue(invalidCustomAddress("signal.peerdesk.cn:4433"))
        for (address in listOf("", "signal.peerdesk.cn", "SIGNAL.PEERDESK.CN:443", "api.peerdesk.cn:4433",
            "signal。peerdesk.cn：４４３", "https://wrong.example", "bad port", "host:0", "host:65536")) {
            assertTrue(address, invalidCustomAddress(address))
        }
        for (address in listOf("localhost", "10.0.0.1:4433", "node.example.org", "[::1]:4433")) {
            assertFalse(address, invalidCustomAddress(address))
        }
    }

    @Test fun nativeCallsUseApiWhileApprovalsUseTheWebsite() {
        for (path in listOf("/auth/methods", "/auth/device/exchange", "/auth/device/refresh",
            "/auth/device/logout", "/device/me", "/device/book", "/device/book/123456789")) {
            assertEquals("https://api.peerdesk.cn/api/v1$path", PeerDeskSite.endpoint(path).toExternalForm())
        }
        assertTrue(Approval().url.startsWith("https://peerdesk.cn/#account/android/"))
    }

    @Test fun nativeHttpsPreservesUnicodeAndMapsErrorsBeforeDecodingJson() {
        val body = JSONObject().put("name", "工作室😀")
        var response: ByteArray? = byteArrayOf(0, 200.toByte()) + body.toString().toByteArray()
        var calls = 0
        val api = AccountTransport { custom, method, url, bearer, payload ->
            assertFalse(custom)
            calls++
            assertEquals("PUT", method)
            assertEquals("https://api.peerdesk.cn/api/v1/device/book/123456789", url)
            assertEquals("a.b.c", bearer)
            assertEquals(body.toString(), payload)
            response
        }
        fun send() = api.call("PUT", "/device/book/123456789", body, "a.b.c")
        assertEquals("工作室😀", send().getString("name"))
        response = byteArrayOf(1, 145.toByte())
        assertThrows(Unauthorized::class.java) { send() }
        response = byteArrayOf(1, 148.toByte())
        assertThrows(MissingPassword::class.java) { send() }
        response = byteArrayOf(1, 46) + "{}".toByteArray()
        assertThrows(IOException::class.java) { send() }
        response = byteArrayOf(1)
        assertThrows(IOException::class.java) { send() }
        response = null
        assertThrows(IOException::class.java) { send() }
        assertEquals(6, calls)
    }

    @Test fun customHttpsUsesOnlySelfHostedCredentialsAndTheSameErrorMapping() {
        val login = SelfHosted.endpoint("https://console.example.org:8443")
        val token = "s1." + "a".repeat(64)
        var calls = 0
        val api = AccountTransport { custom, method, url, bearer, body ->
            assertTrue(custom)
            calls++
            if (method == "POST") {
                assertEquals(login.toString(), url)
                assertTrue(bearer.isEmpty())
                assertEquals("alice", JSONObject(body).getString("username"))
                byteArrayOf(0, 200.toByte()) + "{}".toByteArray()
            } else {
                assertEquals("GET", method)
                assertEquals("https://console.example.org:8443/api/passwords/012345678", url)
                assertEquals(token, bearer)
                assertTrue(body.isEmpty())
                byteArrayOf(1, 148.toByte())
            }
        }
        api.loginCustom(login, "alice", "test")
        assertNull(api.customVault(login, token).read("012345678"))
        assertThrows(IllegalArgumentException::class.java) { api.customVault(login, "a.b.c").read("012345678") }
        assertEquals(2, calls)
    }

    @Test fun nativeHttpsDoesNotReplayRefreshWhenNoResponseArrives() {
        stored = "abc.0.tag"
        var requests = 0
        val transport = AccountTransport { custom, method, url, auth, body ->
            assertFalse(custom)
            requests++
            assertEquals("POST", method)
            assertEquals("https://api.peerdesk.cn/api/v1/auth/device/refresh", url)
            assertTrue(auth.isEmpty())
            assertEquals("abc.0.tag", JSONObject(body).getString("refresh"))
            null
        }
        val client = client(transport)
        assertThrows(SecureConnectionFailed::class.java) { client.restore() }
        assertNull(client.restore())
        assertEquals(1, requests)
    }

    @Test fun imageChallengeIsNotAnSmsAndRefreshNeverSubmitsTheLastAnswer() {
        val phone = "13800138000"
        val png = "iVBORw0KGgoAAAANSUhEUgAAAL4AAABACAAAAACBh5IoAAAAWklEQVR4nO3OQQ0AMAgAMfybnQVE7NGQXBV03mmjA3/qS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ov1ZfqS/Wl+lJ9qb5UX6ovLSyxWxVgyMh+AAAAAElFTkSuQmCC"
        fun image() = JSONObject().put("captcha_required", true).put("captcha_id", "opaque-id")
            .put("captcha_png", png).put("expires_in", 120).put("captcha_error", true)
        val initial = SmsRequest.send(phone)
        assertEquals(setOf("phone"), initial.body().keys().asSequence().toSet())
        val prompt = initial.decode(image(), 5) as ImageChallenge
        assertEquals(phone, prompt.phone)
        assertTrue(prompt.incorrect)
        assertEquals(120, prompt.remaining(999))
        assertEquals(0, prompt.remaining(120005))
        val refresh = SmsRequest.refresh(prompt)
        assertEquals(setOf("phone", "captcha_refresh"), refresh.body().keys().asSequence().toSet())
        assertTrue(refresh.body().getBoolean("captcha_refresh"))
        val submitted = SmsRequest.answer(prompt, "a3B8Z")
        val body = submitted.body()
        assertEquals("opaque-id", body.getString("captcha_id"))
        assertEquals("a3B8Z", body.getString("captcha_answer"))
        assertEquals(phone, body.getString("phone"))
        val sent = submitted.decode(JSONObject().put("challenge", "login"), 100) as SmsChallenge
        assertEquals("login", sent.challenge)
        assertEquals(10, sent.remaining(101))
        assertEquals(1, sent.remaining(10099))
        assertEquals(0, sent.remaining(10100))
        assertThrows(Exception::class.java) { refresh.decode(JSONObject().put("challenge", "unexpected"), 0) }
        for (bad in listOf("1234", "abc!?", "Ａ1234", " abcde", "123456")) {
            assertThrows(IllegalArgumentException::class.java) { SmsRequest.answer(prompt, bad) }
        }
        for (invalid in listOf(image().put("captcha_png", "***"), image().put("captcha_id", ""),
            image().put("challenge", "unexpected"), image().put("expires_in", -1))) {
            assertThrows(Exception::class.java) { initial.decode(invalid, 0) }
        }
        assertEquals(phone, normalizedPhone("+86 138-0013-8000"))
        assertNull(normalizedPhone("12345a67890"))
    }

    @Test fun tooManyRequestsIsNotTreatedAsInvalidCredentials() {
        val api = AccountTransport { _, _, _, _, _ -> byteArrayOf(1, 173.toByte()) }
        assertThrows(TooManyRequests::class.java) { api.call("POST", "/auth/sms/send", null, null) }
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

    @Test fun smsJwtRefreshRetriesOnceAndNeverPersistsRelayCredentials() {
        val jwt = "header.payload.signature"
        var clock = 0L
        var rotations = 0
        var denied = true
        var reads = 0
        val api = AccountApi { method, path, body, bearer ->
            when (path) {
                "/auth/sms/send" -> {
                    assertEquals("POST", method)
                    assertEquals("13800138000", body?.get("phone"))
                    assertNull(bearer)
                    JSONObject("""{"challenge":"request"}""")
                }
                "/auth/device/sms", "/auth/device/refresh" -> {
                    assertNull(bearer)
                    assertNull(stored)
                    if (path.endsWith("sms")) {
                        assertEquals("android", body?.get("platform"))
                        assertEquals("000014", body?.get("code"))
                        assertEquals("request", body?.get("challenge"))
                    } else {
                        assertEquals("abc.$rotations.tag", body?.get("refresh"))
                        rotations++
                    }
                    JSONObject("""{"access":"$jwt","refresh":"abc.$rotations.tag","session":"abc","expires_in":600}""")
                }
                "/device/me" -> {
                    assertEquals(jwt, bearer)
                    JSONObject("""{"id":"owner","name":"User","session":"abc","signal_pin":"${"ba".repeat(32)}","relay_token":"r1.${rotations.toString().repeat(43)}",
                        "membership":{"vip":${rotations == 0},"expires_at":0,"unlimited":false,
                        "monthly_bytes":5368709120,"remaining_bytes":3000000000}}""")
                }
                "/device/peers" -> {
                    assertEquals(jwt, bearer)
                    reads++
                    if (denied) {
                        denied = false
                        throw Unauthorized()
                    }
                    JSONObject("""{"devices":[],"book":[],"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}""")
                }
                "/auth/device/logout" -> JSONObject("""{"ok":true}""")
                else -> error(path)
            }
        }
        val client = AccountClient(api, { stored }, { stored = it }, { clock })
        assertThrows(IllegalArgumentException::class.java) { client.sendSms(SmsRequest.send("123")) }
        val sms = client.sendSms(SmsRequest.send("13800138000")) as SmsChallenge
        assertThrows(IllegalArgumentException::class.java) { client.loginSms(sms, "00123４") }
        val owner = client.loginSms(sms, "000014")
        assertEquals(true, owner.membership?.vip)
        assertEquals(3000000000L, owner.membership?.remainingBytes)
        assertEquals("r1." + "0".repeat(43), client.relayToken())
        assertEquals(client.relayToken() + "@" + "ba".repeat(32), owner.signalCredential())
        assertEquals("abc.0.tag", stored)
        client.peers(owner)
        assertEquals(1, rotations)
        assertEquals(2, reads)
        assertEquals("r1." + "1".repeat(43), client.relayToken())
        assertEquals(false, client.restore()?.membership?.vip)
        clock = 590000L
        client.restore()
        assertEquals(2, rotations)
        assertEquals("abc.2.tag", stored)
        client.logout(owner)
        assertEquals("", client.relayToken())
        assertNull(stored)
    }

    @Test fun repeatedUnauthorizedOnlyRetriesOnceAndClearsCredentials() {
        stored = "abc.0.tag"
        var count = 0
        val client = client { _, path, _, _ ->
            when (path) {
                "/auth/device/refresh" -> {
                    count++
                    JSONObject("""{"access":"h.p.s","refresh":"abc.$count.tag","session":"abc","expires_in":600}""")
                }
                "/device/me" -> JSONObject("""{"id":"a","name":"A","session":"abc","signal_pin":"${"ba".repeat(32)}","relay_token":"r1.$token"}""")
                "/device/peers" -> throw Unauthorized()
                else -> error(path)
            }
        }
        val owner = checkNotNull(client.restore())
        assertThrows(Unauthorized::class.java) { client.peers(owner) }
        assertEquals(2, count)
        assertNull(stored)
        assertTrue(client.relayToken().isEmpty())
    }

    @Test fun selfHostedLoginOnlyUsesAnExplicitHttpsOriginAndItsChosenServer() {
        assertEquals("https://console.example:9000/api/login",
            SelfHosted.endpoint("https://console.example:9000/").toExternalForm())
        for (bad in listOf("http://example", "https://user@host", "https://host/path",
            "https://host?arg", "https://host#f", "https://api.peerdesk.cn", "https://peerdesk.cn.")) {
            assertThrows(IllegalArgumentException::class.java) { SelfHosted.endpoint(bad) }
        }
        val token = "s1." + "a".repeat(64)
        val host = SelfHosted("node.example", token, 5000)
        assertEquals(token, host.credential("node.example", 1000))
        assertEquals("", host.credential("other.example", 1000))
        assertEquals("", host.credential("node.example", 5000))
        assertTrue(officialServer("signal.peerdesk.cn:443"))
        assertFalse(officialServer("API.PEERDESK.CN"))
        assertTrue(invalidCustomAddress("API.PEERDESK.CN"))
        assertFalse(officialServer("signal.peerdesk.cn.example"))
    }


    @Test fun sameAccountUsesPinnedTicketAndKeepsItOutOfSavedPasswords() {
        stored = "abc.0.tag"
        val grant = "p0." + "a".repeat(64)
        val other = "p1." + "b".repeat(64)
        val pin = "ba".repeat(32)
        val client = client { method, path, body, _ ->
            when (path) {
                "/auth/device/refresh" -> JSONObject("""{"access":"h.p.s","refresh":"abc.1.tag","session":"abc","expires_in":600}""")
                "/device/me" -> JSONObject("""{"id":"a","name":"A","session":"abc","signal_pin":"$pin","relay_token":"r1.$token"}""")
                "/device/peers" -> {
                    assertEquals("PUT", method)
                    assertEquals(pin, body?.get("fingerprint"))
                    JSONObject("""{"devices":[],"book":[],"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","host":{"tickets":["$grant","$other"],"remaining":30}}""")
                }
                "/device/peers/access" -> {
                    assertEquals("POST", method)
                    assertEquals(1, body?.length())
                    assertEquals("123456789", body?.get("code"))
                    JSONObject("""{"ticket":"$grant","fingerprint":"$pin"}""")
                }
                else -> error(path)
            }
        }
        val owner = checkNotNull(client.restore())
        val issued = client.peers(owner, "Phone", "123456781", pin).lease
        assertEquals(grant, issued?.current)
        val access = client.peerAccess(owner, "123456789")
        val state = UiState(code = access.code, peerAccess = access)
        assertEquals("", state.password)
        assertEquals(grant, state.connectionSecret)
        assertEquals(pin, state.connectionPin)
        assertFalse(state.toString().contains(grant))
        assertEquals("", state.editTarget(code = "000000001").connectionSecret)
        assertEquals("", state.editTarget(server = "private.local").connectionSecret)
        assertEquals("", state.returnToForm(null, false).connectionSecret)
        assertThrows(IllegalArgumentException::class.java) { CloudPassword(grant, pin) }
        assertThrows(IllegalArgumentException::class.java) { PeerAccess(owner.session, access.code, grant, "0".repeat(64)) }
        assertThrows(IllegalArgumentException::class.java) { PeerLease(grant, grant, 30) }
        assertThrows(IllegalArgumentException::class.java) { PeerLease(grant, other, 121) }
    }


    @Test fun peerUpdatesOnlySendNameAndOfficialCode() {
        stored = "abc.0.tag"
        val client = client { method, path, body, _ ->
            when (path) {
                "/auth/device/refresh" -> JSONObject("""{"access":"h.p.s","refresh":"abc.1.tag","session":"abc","expires_in":600}""")
                "/device/me" -> JSONObject("""{"id":"a","name":"A","session":"abc","signal_pin":"${"ba".repeat(32)}","relay_token":"r1.$token"}""")
                "/device/peers" -> {
                    assertEquals("PUT", method)
                    assertEquals(2, body?.length())
                    assertEquals("Phone", body?.get("name"))
                    assertEquals("123456789", body?.get("code"))
                    JSONObject("""{"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","book":[],"devices":[{"name":"Mac","platform":"macos","code":"000000002","last_seen":100},
                        {"name":"iPhone","platform":"ios","code":"","last_seen":101}]}""")
                }
                else -> error(path)
            }
        }
        val owner = checkNotNull(client.restore())
        val peers = client.peers(owner, "Phone", "123456789")
        assertEquals(listOf("000000002"), peers.peers.map { it.code })
    }

    @Test fun passwordVaultUsesVerifiedFingerprintsAndRejectsTemporaryPasswords() {
        val pin = "ac".repeat(32)
        assertThrows(IllegalArgumentException::class.java) { CloudPassword("abcdefgh", pin) }
        assertThrows(IllegalArgumentException::class.java) { CloudPassword("AB23CD78EF", pin) }
        assertThrows(IllegalArgumentException::class.java) { CloudPassword("long-lived!", "bad") }
        assertThrows(IllegalArgumentException::class.java) { CloudPassword("long-lived!", "0".repeat(64)) }
        var written: JSONObject? = null
        val vault = PasswordVault { method, code, body ->
            assertEquals("123456789", code)
            when (method) {
                "GET" -> written ?: throw MissingPassword()
                "PUT", "DELETE" -> {
                    written = body
                    JSONObject("""{"ok":true}""")
                }
                else -> error(method)
            }
        }
        assertNull(vault.read("123456789"))
        vault.write("123456789", CloudPassword("long-lived!", pin))
        assertEquals(pin, vault.read("123456789")?.fingerprint)
        assertFalse(vault.read("123456789").toString().contains("long-lived!"))
        vault.write("123456789", null)
        assertNull(vault.read("123456789"))
        assertThrows(IllegalArgumentException::class.java) { vault.read("../000000") }
    }

    @Test fun officialCredentialRequiresServerPin() {
        for (pin in listOf("", "ba", "0".repeat(64), "AB".repeat(32))) {
            assertTrue(Profile("a", "name", "s", null, "r1.$token", pin).signalCredential().isEmpty())
        }
    }

    @Test fun concurrentRefreshesUseOneStoredGeneration() {
        var generation = 0
        var clock = 0L
        val client = AccountClient({ _, path, _, _ ->
            when (path) {
                "/auth/device/refresh" -> {
                    generation++
                    JSONObject("""{"access":"h.p.s","refresh":"abc.$generation.tag","session":"abc","expires_in":600}""")
                }
                "/device/me" -> JSONObject("""{"id":"a","name":"A","session":"abc","relay_token":"r1.$token"}""")
                else -> error(path)
            }
        }, { stored }, { stored = it }, { clock })
        stored = "abc.0.tag"
        client.restore()
        clock = 580000
        val pool = java.util.concurrent.Executors.newFixedThreadPool(5)
        try {
            val requests = List(10) { pool.submit<String?> { client.restore()?.session } }
            requests.forEach { assertEquals("abc", it.get(5, java.util.concurrent.TimeUnit.SECONDS)) }
            assertEquals(2, generation)
            assertEquals("abc.2.tag", stored)
        } finally {
            pool.shutdownNow()
        }
    }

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
            else JSONObject("""{"access":"h.p.$token","refresh":"abc.1.$token","session":"abc","expires_in":600}""")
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
                    JSONObject("""{"access":"h.p.$token","refresh":"abc.$generation.$token","session":"abc","expires_in":600}""")
                }
                "/device/me" -> {
                    assertEquals("h.p.$token", bearer)
                    JSONObject("""{"id":"A","session":"abc","name":"Ada","signal_pin":"${"ba".repeat(32)}","relay_token":"r1.$token"}""")
                }
                "/device/peers" -> {
                    assertEquals("h.p.$token", bearer)
                    reads++
                    assertEquals("GET", method)
                    val entries = if (reads == 1) listOf(item) else emptyList()
                    JSONObject("""{"devices":[],"book_version":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}""").put("book", writeBook(entries).getJSONArray("devices"))
                }
                "/device/book/001234567" -> {
                    assertEquals("h.p.$token", bearer)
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
                    assertEquals("h.p.$token", bearer)
                    JSONObject("""{"ok":true}""")
                }
                else -> error(path)
            }
        }
        val client = AccountClient(api, { stored }, { stored = it }, { clock })
        val owner = client.login(Approval(), "00123456")
        client.updateBook(owner, item)
        assertEquals(listOf(item), client.peers(owner).book)
        clock = 599000L
        client.updateBook(owner, item, delete = true)
        assertEquals(emptyList<BookDevice>(), client.peers(owner).book)
        assertEquals("abc.2.$token", stored)
        client.logout(owner)
        assertNull(stored)
        assertThrows(Unauthorized::class.java) { client.peers(owner) }
        assertEquals(2, reads)
    }
}
