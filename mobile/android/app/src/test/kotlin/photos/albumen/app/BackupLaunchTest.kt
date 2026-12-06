// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import photos.albumen.backup.Pairing
import java.io.File

class BackupLaunchTest {
    @Test
    fun aMatchingFingerprintIsReadyToCopy() {
        val code = Pairing.parse(Pairing.EXAMPLE_WITHOUT_MEMBER)
        val ready = BackupLaunch.pair(Pairing.EXAMPLE_WITHOUT_MEMBER, code.fingerprint) as PairResult.Ready
        assertEquals(code.endpoint, ready.endpoint)
        assertEquals(BackupLaunch.RECEIVER_USER, ready.user)
        assertEquals(code.token, ready.password)
        assertEquals("", ready.memberId)
    }

    @Test
    fun aDifferentFingerprintDoesNotStart() {
        val refused = BackupLaunch.pair(Pairing.EXAMPLE_WITHOUT_MEMBER, "0".repeat(64))
        assertTrue(refused is PairResult.Refused)
        assertTrue((refused as PairResult.Refused).message.contains("did not start"))
    }

    @Test
    fun theActivityUsesTheBackupWorkerAndReadsTheStatus() {
        val activity = File("src/main/kotlin/photos/albumen/app/MainActivity.kt").readText()
        assertTrue(activity.contains("CameraRollBackupWorker.enqueue"))
        assertTrue(activity.contains("HostSession.onPermissionResult"))
        assertTrue(activity.contains("BackupStatusStore.read"))
        assertTrue(activity.contains("CameraRoll.requiredPermissions()"))
        assertTrue(activity.contains("CameraRoll.requestedPermissions()"))
        assertTrue(activity.contains("requestPermissions.launch(permissions)"))
        assertTrue(activity.contains("BackupSchedule.FIRST_RUN_MESSAGE"))
        assertFalseMissing(activity, "workDataOf")
        assertFalseMissing(activity, "PickVisualMedia")
        val sources = File("src/main").walkTopDown().filter { it.isFile }.joinToString("\n") { it.readText() }
        assertFalseMissing(sources, "firebase")
        assertFalseMissing(sources, "crashlytics")
        assertFalseMissing(sources, "googleapis")
    }

    private fun assertFalseMissing(text: String, needle: String) {
        assertTrue("$needle is absent", !text.contains(needle))
    }
}
