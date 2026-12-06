// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.app.Application
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [33])
class LibrarySettingsTest {
    @Test
    fun theAddressIsStillThereAfterANewStore() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val first = PreferenceLibrarySettings(context)
        val decision = rememberHost(first, "192.168.1.20:8734")
        assertEquals("http://192.168.1.20:8734", (decision as HostDecision.Saved).origin)
        val second = PreferenceLibrarySettings(context)
        assertEquals("http://192.168.1.20:8734", second.host())
    }

    @Test
    fun aPublicAddressLeavesTheSavedHost() {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val settings = PreferenceLibrarySettings(context)
        rememberHost(settings, "http://192.168.0.2:9")
        val decision = rememberHost(settings, "https://example.com")
        assertTrue(decision is HostDecision.Refused)
        assertEquals("http://192.168.0.2:9", settings.host())
    }
}
