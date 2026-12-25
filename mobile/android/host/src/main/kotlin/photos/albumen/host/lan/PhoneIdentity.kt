// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import android.content.Context
import android.os.Build

/** This phone's stable id and the name it shows on the Mac. */
object PhoneIdentity {
    private const val PREFS = "albumen.device"
    private const val CLIENT = "client_id"
    private const val NAME = "device_name"

    fun clientId(context: Context): String {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val existing = prefs.getString(CLIENT, null)
        val id = LanCodec.clientId(existing)
        if (existing != id) prefs.edit().putString(CLIENT, id).apply()
        return id
    }

    fun deviceName(context: Context): String {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        return LanCodec.deviceName(Build.MODEL ?: "", prefs.getString(NAME, "").orEmpty())
    }

    fun saveName(context: Context, name: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(NAME, name.trim()).apply()
    }
}
