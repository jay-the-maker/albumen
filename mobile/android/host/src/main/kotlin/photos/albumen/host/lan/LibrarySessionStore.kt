// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import android.content.Context

object LibrarySessionStore {
    private const val PREFS = "albumen.library"
    private const val BASE = "base"
    private const val TOKEN = "token"
    private const val DEVICE = "device"
    private const val NAME = "name"
    private const val HOST = "host"
    private const val WIFI = "wifi_backup"

    fun load(context: Context): PairedLibrary? {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val base = prefs.getString(BASE, "").orEmpty()
        val token = prefs.getString(TOKEN, "").orEmpty()
        val device = prefs.getString(DEVICE, "").orEmpty()
        if (base.isEmpty() || token.isEmpty() || device.isEmpty()) return null
        return PairedLibrary(
            base,
            token,
            device,
            prefs.getString(NAME, "Library").orEmpty(),
            "android",
            prefs.getString(HOST, "").orEmpty(),
        )
    }

    fun save(context: Context, session: PairedLibrary) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString(BASE, session.baseUrl)
            .putString(TOKEN, session.token)
            .putString(DEVICE, session.deviceId)
            .putString(NAME, session.libraryName)
            .putString(HOST, session.hostId)
            .apply()
    }

    fun clear(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().clear().apply()
    }

    fun wifiBackup(context: Context): Boolean {
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(WIFI, false)
    }

    fun setWifiBackup(context: Context, enabled: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(WIFI, enabled).apply()
    }
}
