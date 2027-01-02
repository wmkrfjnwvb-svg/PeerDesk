package ai.peerdesk.app

import android.content.Context
import android.os.PowerManager
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class PhoneWatchTest {
    @Test fun onlyChangesAreReportedAndStopEndsThem() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val power = shadowOf(context.getSystemService(PowerManager::class.java))
        val seen = ArrayList<String>()
        val watch = PhoneWatch(context) { kind, state -> seen += "$kind=$state" }
        watch.start()
        assertTrue(seen.toString(), seen.containsAll(listOf("power_save=off", "doze=off")))
        power.setCurrentThermalStatus(PowerManager.THERMAL_STATUS_SEVERE)
        power.setCurrentThermalStatus(PowerManager.THERMAL_STATUS_SEVERE)
        assertEquals(1, seen.count { it == "thermal=severe" })
        watch.app("paused")
        watch.app("resumed")
        assertTrue(seen.containsAll(listOf("app=paused", "app=resumed")))
        watch.stop()
        val before = seen.size
        power.setCurrentThermalStatus(PowerManager.THERMAL_STATUS_NONE)
        assertEquals(before, seen.size)
    }

    @Test fun unknownThermalLevelsKeepTheirNumber() {
        assertEquals("none", thermalName(0))
        assertEquals("level_99", thermalName(99))
    }
}
