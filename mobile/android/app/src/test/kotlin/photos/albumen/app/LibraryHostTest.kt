// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class LibraryHostTest {
    @Test
    fun aLanAddressIsRememberedAsHttp() {
        val decision = decideHost("192.168.1.20:8734")
        assertEquals("http://192.168.1.20:8734", (decision as HostDecision.Saved).origin)
    }

    @Test
    fun loopbackAndPrivateRangesStay() {
        assertEquals("http://127.0.0.1:9", saved("http://127.0.0.1:9/"))
        assertEquals("http://10.0.2.2:8734", saved("10.0.2.2:8734"))
        assertEquals("http://172.16.0.1", saved("172.16.0.1"))
        assertEquals("http://169.254.1.1", saved("169.254.1.1"))
        assertEquals("http://localhost:8734", saved("http://localhost:8734"))
        assertEquals("http://[::1]:8734", saved("http://[::1]:8734"))
        assertEquals("http://nas", saved("nas"))
        assertEquals("http://library.local", saved("library.local"))
    }

    @Test
    fun aPublicHostIsRefusedBeforeAnyCall() {
        val decision = decideHost("https://example.com")
        assertTrue(decision is HostDecision.Refused)
        assertTrue((decision as HostDecision.Refused).message.contains("your own network"))
        assertTrue(decideHost("http://8.8.8.8") is HostDecision.Refused)
        assertTrue(decideHost("http://172.15.0.1") is HostDecision.Refused)
    }

    @Test
    fun theAddressIsOnlyTheOrigin() {
        assertTrue(decideHost("ftp://192.168.0.2") is HostDecision.Refused)
        assertTrue(decideHost("http://user:secret@192.168.0.2") is HostDecision.Refused)
        assertTrue(decideHost("http://192.168.0.2/library") is HostDecision.Refused)
        assertTrue(decideHost("") is HostDecision.Refused)
        assertTrue(decideHost("http://192.168.0.2?x=1") is HostDecision.Refused)
    }

    @Test
    fun sampleSizeFitsTheLongEdge() {
        assertEquals(1, sampleSize(100, 80, 256))
        assertEquals(8, sampleSize(4000, 3000, 256))
    }

    private fun saved(raw: String): String = (decideHost(raw) as HostDecision.Saved).origin
}
