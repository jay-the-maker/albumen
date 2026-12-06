// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import java.net.URI

/**
 * The address of the person's Albumen instance.
 *
 * Albumen calls this origin and no other. A public host is refused. The
 * 2048-character bound is on the address string, so a huge line cannot be
 * stored. It is not a limit on the library.
 */
sealed class HostDecision {
    data class Saved(val origin: String) : HostDecision()
    data class Refused(val message: String) : HostDecision()
}

fun decideHost(raw: String): HostDecision {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) {
        return HostDecision.Refused("Enter the address of your Albumen library.")
    }
    if (trimmed.length > 2048 || trimmed.any { it.isISOControl() || it == ' ' }) {
        return HostDecision.Refused("Enter the address of your Albumen library.")
    }
    val withScheme = if ("://" in trimmed) trimmed else "http://$trimmed"
    val uri = try {
        URI(withScheme)
    } catch (error: Exception) {
        return HostDecision.Refused("Enter the address of your Albumen library.")
    }
    val scheme = uri.scheme?.lowercase()
    if (scheme != "http" && scheme != "https") {
        return HostDecision.Refused("Albumen reads the library over http or https on your network.")
    }
    if (uri.userInfo != null) {
        return HostDecision.Refused("The library address does not take a username. Save the host.")
    }
    if (uri.rawQuery != null || uri.rawFragment != null) {
        return HostDecision.Refused("Save the host and port. Albumen adds the library path.")
    }
    val path = uri.path.orEmpty()
    if (path.isNotEmpty() && path != "/") {
        return HostDecision.Refused("Save the host and port. Albumen adds the library path.")
    }
    val host = uri.host?.trim().orEmpty().removePrefix("[").removeSuffix("]")
    if (host.isEmpty() || !lanHost(host)) {
        return HostDecision.Refused("Albumen calls the library on your own network. Save that address.")
    }
    val port = uri.port
    if (port == 0 || port > 65535) {
        return HostDecision.Refused("Enter the address of your Albumen library.")
    }
    return HostDecision.Saved(originOf(scheme, host, port))
}

internal fun originOf(scheme: String, host: String, port: Int): String {
    val shown = if (host.contains(':')) "[${host.lowercase()}]" else host
    return if (port == -1) "$scheme://$shown" else "$scheme://$shown:$port"
}

internal fun lanHost(host: String): Boolean {
    val lower = host.lowercase()
    if (lower == "localhost") return true
    if (looksLikeIpv4(lower)) return privateIpv4(lower)
    if (lower.contains(':')) return privateIpv6(lower)
    if (!lower.contains('.')) return singleLabel(lower)
    return lower.endsWith(".local") ||
        lower.endsWith(".lan") ||
        lower.endsWith(".home") ||
        lower.endsWith(".internal")
}

private fun looksLikeIpv4(host: String): Boolean {
    val parts = host.split('.')
    return parts.size == 4 && parts.all { part -> part.isNotEmpty() && part.all { it.isDigit() } }
}

private fun privateIpv4(host: String): Boolean {
    val parts = host.split('.').map { it.toIntOrNull() ?: return false }
    if (parts.any { it !in 0..255 }) return false
    val a = parts[0]
    val b = parts[1]
    return a == 10 ||
        a == 127 ||
        (a == 192 && b == 168) ||
        (a == 169 && b == 254) ||
        (a == 172 && b in 16..31)
}

private fun privateIpv6(host: String): Boolean {
    val lower = host.lowercase()
    return lower == "::1" ||
        lower == "0:0:0:0:0:0:0:1" ||
        lower.startsWith("fe80:") ||
        lower.startsWith("fc") ||
        lower.startsWith("fd")
}

private fun singleLabel(host: String): Boolean {
    if (host.length > 63) return false
    if (host.first().isDigit() && host.all { it.isDigit() }) return false
    val ok = host.all { it.isLetterOrDigit() || it == '-' }
    return ok && !host.startsWith('-') && !host.endsWith('-')
}
