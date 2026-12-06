// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import photos.albumen.backup.Pairing
import photos.albumen.backup.PairingException

/**
 * Turns a pairing code into the receiver the backup worker already uses.
 * The certificate fingerprint has to match before the copy can start.
 * The password stays in this result until the worker stores it in the
 * Keystore. It is not written into the library address.
 */
sealed class PairResult {
    data class Ready(
        val endpoint: String,
        val user: String,
        val password: String,
        val memberId: String,
    ) : PairResult()

    data class Refused(val message: String) : PairResult()
}

object BackupLaunch {
    /** The receiver user printed beside the pairing code. It is not an account. */
    const val RECEIVER_USER = "camera"

    const val INTRO =
        "Copies originals to your receiver. Photos stay on this phone. A copy counts when the receiver's SHA-256 matches the bytes copied from the camera roll."

    const val NOTIFICATION_DENIED =
        "Notification permission was denied. Backup failures stay on this screen."

    fun pair(uri: String, presentedFingerprint: String): PairResult {
        val code = try {
            Pairing.parse(uri)
        } catch (error: PairingException) {
            return PairResult.Refused(
                error.message ?: "The pairing code is not an albumen-pair v1 URI. The copy did not start.",
            )
        }
        val mismatch = Pairing.pin(code.fingerprint, presentedFingerprint)
        if (mismatch != null) return PairResult.Refused(mismatch)
        return PairResult.Ready(
            endpoint = code.endpoint,
            user = RECEIVER_USER,
            password = code.token,
            memberId = code.member.orEmpty(),
        )
    }
}
