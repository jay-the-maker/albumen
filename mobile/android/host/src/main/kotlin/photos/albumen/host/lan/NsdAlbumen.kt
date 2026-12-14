// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo

/** Browses `_albumen._tcp` and reports the host, port, and device id. */
class NsdAlbumen(
    context: Context,
    private val onFound: (host: String, port: Int, deviceId: String) -> Unit,
) {
    private val manager = context.getSystemService(NsdManager::class.java)
    private var discovery: NsdManager.DiscoveryListener? = null

    fun start() {
        val nsd = manager ?: return
        val listener = object : NsdManager.DiscoveryListener {
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
            override fun onDiscoveryStarted(serviceType: String) = Unit
            override fun onDiscoveryStopped(serviceType: String) = Unit
            override fun onServiceLost(serviceInfo: NsdServiceInfo) = Unit
            override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                @Suppress("DEPRECATION")
                nsd.resolveService(
                    serviceInfo,
                    object : NsdManager.ResolveListener {
                        override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) = Unit
                        override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                            val host = serviceInfo.host?.hostAddress ?: return
                            val id = serviceInfo.attributes?.get("id")?.toString(Charsets.UTF_8).orEmpty()
                            if (serviceInfo.port > 0) onFound(host, serviceInfo.port, id)
                        }
                    },
                )
            }
        }
        discovery = listener
        try {
            nsd.discoverServices(LanDiscovery.SERVICE_NAME, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (_: Exception) {
            discovery = null
        }
    }

    fun stop() {
        val listener = discovery ?: return
        discovery = null
        val nsd = manager ?: return
        try {
            nsd.stopServiceDiscovery(listener)
        } catch (_: Exception) {
        }
    }
}
