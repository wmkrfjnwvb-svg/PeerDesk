package ai.peerdesk.app

import android.app.Application
import android.content.Context
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class ServerSettingsTest {
    private val app: Application get() = RuntimeEnvironment.getApplication()
    private val local = profileKey(null)

    private fun restart(profile: String = local) = PeerDeskViewModel(app).apply { bindProfile(profile) }

    @Test fun allAccountHttpsIsRejectedOnTheMainThreadBeforeNativeIo() {
        assertTrue(app.mainLooper.isCurrentThread)
        assertThrows(IllegalStateException::class.java) {
            PeerDeskSite.call("GET", "/auth/methods", null, null)
        }
        assertThrows(IllegalStateException::class.java) {
            SelfHosted.login("relay.example.org", "https://console.example.org", "user", "test", 0)
        }
    }

    @Test fun settingsSurviveBeforeAnyConnectionAndAfterAnUnverifiedAttempt() {
        val vm = restart()
        assertEquals("", vm.ui.value.server)
        vm.setServer(" \ufeff8。152.205．33：４４３３\u200b ")
        assertEquals("8.152.205.33:4433", restart().ui.value.server)

        vm.setServer("offline.invalid:9000")
        vm.setCode("123456789")
        vm.setPassword("temporary")
        vm.connect()
        vm.disconnect() // 未收到 Peer 就结束，不启动 JNI 或真实网络。
        vm.onBackground()
        val restored = restart().ui.value
        assertEquals("offline.invalid:9000", restored.server)
        assertEquals("", restored.code)
        assertEquals("", restored.password)
        assertTrue(restored.recent.isEmpty())
    }

    @Test fun changingAndClearingTheServerNeverRebindsTheLastVerifiedDevice() {
        // 模拟升级前只有上一次认证目标的本地配置。
        val prefs = app.getSharedPreferences("peerdesk", Context.MODE_PRIVATE)
        prefs.edit().putString("server", "old.example").putString("code", "123456789").apply()
        val vm = restart()
        assertEquals("old.example", vm.ui.value.server)
        assertEquals("123456789", vm.ui.value.code)
        vm.setPassword("temporary")
        vm.setServer("new.example")
        assertEquals("", vm.ui.value.password)
        val other = restart()
        assertEquals("new.example", other.ui.value.server)
        assertEquals("", other.ui.value.code)
        assertEquals("", other.ui.value.password)
        assertFalse(other.ui.value.rememberPassword)

        other.setServer("\u200b")
        assertEquals("\u200b", restart().ui.value.server)
        other.setServer("   ")
        val official = restart()
        assertEquals("", official.ui.value.server)
        assertEquals("", official.ui.value.code)
        official.setServer("old.example")
        assertEquals("123456789", restart().ui.value.code)
    }

    @Test fun serverIsScopedToTheProfileAndIndependentOfRecentDeviceRemoval() {
        val owner = profileKey("owner")
        val vm = restart()
        vm.setServer("local.example")
        vm.bindProfile(owner)
        assertEquals("", vm.ui.value.server)
        vm.setServer("owner.example")
        vm.setCode("123456789")
        vm.setPassword("temporary")
        vm.launchAction(DeviceAction.Files)
        val tool = requireNotNull(vm.ui.value.tool)
        vm.toolReady(tool)
        vm.closeTool(tool)
        val restored = restart(owner)
        assertEquals("123456789", restored.ui.value.code)
        restored.removeRecent(restored.ui.value.recent.single())
        assertEquals("owner.example", restart(owner).ui.value.server)
        assertEquals("", restart(owner).ui.value.code)
        assertEquals("local.example", restart().ui.value.server)
        assertEquals("", restart(profileKey("other")).ui.value.server)
    }
}
