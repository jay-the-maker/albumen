// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.content.Context

interface LibrarySettings {
    fun host(): String
    fun saveHost(host: String)
}

/**
 * Saves a host only when [decideHost] accepts it. A refusal leaves the
 * previous address in place.
 */
fun rememberHost(settings: LibrarySettings, raw: String): HostDecision {
    val decision = decideHost(raw)
    if (decision is HostDecision.Saved) settings.saveHost(decision.origin)
    return decision
}

class PreferenceLibrarySettings(context: Context) : LibrarySettings {
    private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)

    override fun host(): String = prefs.getString(KEY, "").orEmpty()

    override fun saveHost(host: String) {
        prefs.edit().putString(KEY, host).commit()
    }

    companion object {
        const val FILE = "albumen-library"
        const val KEY = "host"
    }
}
