// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import java.io.IOException
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.net.URLEncoder

data class LibraryResponse(
    val status: Int,
    val contentType: String,
    val body: ByteArray,
    val location: String? = null,
)

/**
 * One GET. The caller builds the URL. Redirects are the caller's to refuse.
 */
interface LibraryTransport {
    fun get(url: String, readTimeoutMs: Int): LibraryResponse
}

sealed class LibraryLoad {
    data class Ready(
        val origin: String,
        val events: List<LibraryEvent>,
        val nextCursor: String?,
    ) : LibraryLoad()

    data class Failed(val message: String) : LibraryLoad()
}

sealed class PreviewLoad {
    data class Bytes(val bytes: ByteArray, val contentType: String) : PreviewLoad()
    data class Failed(val message: String) : PreviewLoad()
}

/**
 * Reads one page of events, or one picture, from the address the person saved.
 *
 * The events page size is the server soft default. This client does not send
 * `limit` and does not stop after a fixed number of pages. A repeated cursor
 * stops the walk so a stuck page cannot spin. That is a bound on a bad
 * response, not a cap on the library. Picture bytes have no read timeout, so
 * a large original is not failed for its size. The request is a GET. Nothing
 * is written to the library.
 */
class LibraryClient(private val transport: LibraryTransport) {
    fun fetch(rawHost: String, cursor: String?): LibraryLoad {
        val decision = decideHost(rawHost)
        if (decision is HostDecision.Refused) return LibraryLoad.Failed(decision.message)
        val origin = (decision as HostDecision.Saved).origin
        val url = eventsUrl(origin, cursor?.takeIf { it.isNotEmpty() })
        val response = try {
            transport.get(url, JSON_READ_TIMEOUT_MS)
        } catch (error: IOException) {
            return LibraryLoad.Failed(UNREACHABLE)
        }
        if (response.status in 300..399) return LibraryLoad.Failed(REDIRECT)
        if (response.status == 404 && cursor.isNullOrEmpty()) return fetchHtml(origin)
        if (response.status != 200) return LibraryLoad.Failed(statusLine(response.status))
        val text = response.body.toString(Charsets.UTF_8)
        val parsed = if (response.contentType.contains("json", ignoreCase = true) || text.trimStart().startsWith("{")) {
            parseEventsJson(text)
        } else {
            parseEventsHtml(text)
        }
        return finish(origin, cursor, parsed)
    }

    fun preview(rawHost: String, relative: String): PreviewLoad {
        val decision = decideHost(rawHost)
        if (decision is HostDecision.Refused) return PreviewLoad.Failed(decision.message)
        val origin = (decision as HostDecision.Saved).origin
        val path = safeRelative(relative)
            ?: return PreviewLoad.Failed("That picture path stays inside the library.")
        val url = previewUrl(origin, path)
        if (!sameOrigin(origin, url)) {
            return PreviewLoad.Failed(REDIRECT)
        }
        val response = try {
            transport.get(url, PICTURE_READ_TIMEOUT_MS)
        } catch (error: IOException) {
            return PreviewLoad.Failed("The picture did not arrive. The file was not changed.")
        }
        if (response.status in 300..399) return PreviewLoad.Failed(REDIRECT)
        if (response.status != 200) {
            return PreviewLoad.Failed("The picture was not there. The file was not changed.")
        }
        val type = response.contentType.substringBefore(';').trim().lowercase()
        if (!type.startsWith("image/") || response.body.isEmpty()) {
            return PreviewLoad.Failed("The library did not return a picture.")
        }
        return PreviewLoad.Bytes(response.body, type)
    }

    private fun fetchHtml(origin: String): LibraryLoad {
        val response = try {
            transport.get("$origin/?view=events", JSON_READ_TIMEOUT_MS)
        } catch (error: IOException) {
            return LibraryLoad.Failed(UNREACHABLE)
        }
        if (response.status in 300..399) return LibraryLoad.Failed(REDIRECT)
        if (response.status != 200) return LibraryLoad.Failed(statusLine(response.status))
        return finish(origin, null, parseEventsHtml(response.body.toString(Charsets.UTF_8)))
    }

    private fun finish(origin: String, cursor: String?, parsed: ParseOutcome): LibraryLoad {
        return when (parsed) {
            is ParseOutcome.Failed -> LibraryLoad.Failed(parsed.message)
            is ParseOutcome.Page -> {
                if (!cursor.isNullOrEmpty() && parsed.nextCursor == cursor) {
                    LibraryLoad.Failed(
                        "The library repeated a page cursor. Albumen stopped after the events already read.",
                    )
                } else {
                    LibraryLoad.Ready(origin, parsed.events, parsed.nextCursor)
                }
            }
        }
    }

    companion object {
        const val JSON_READ_TIMEOUT_MS = 30_000

        /** No read timeout. A large original is not failed for its size. */
        const val PICTURE_READ_TIMEOUT_MS = 0
        const val UNREACHABLE = "The library did not answer. The address is still saved."
        const val REDIRECT = "The library address redirected. Albumen stays on the address you saved."

        fun eventsUrl(origin: String, cursor: String?): String {
            if (cursor.isNullOrEmpty()) return "$origin/api/events"
            return "$origin/api/events?cursor=${queryEncode(cursor)}"
        }

        fun previewUrl(origin: String, relative: String): String =
            "$origin/preview?library=1&stored=${encodePath(relative)}"

        fun sameOrigin(origin: String, url: String): Boolean {
            val base = URI(origin)
            val target = URI(url)
            return target.scheme.equals(base.scheme, ignoreCase = true) &&
                target.host.equals(base.host, ignoreCase = true) &&
                target.port == base.port
        }

        private fun queryEncode(text: String): String =
            URLEncoder.encode(text, "UTF-8").replace("+", "%20")

        private fun encodePath(path: String): String =
            path.split('/').joinToString("/") { segment ->
                URLEncoder.encode(segment, "UTF-8").replace("+", "%20")
            }

        private fun statusLine(status: Int): String =
            "The library answered $status. The files were not changed."
    }
}

/**
 * GET with the platform HTTP client. Redirects stay off so a response cannot
 * send the next request to another host. No cookie store is installed.
 */
class HttpLibraryTransport : LibraryTransport {
    override fun get(url: String, readTimeoutMs: Int): LibraryResponse {
        val connection = (URL(url).openConnection() as HttpURLConnection)
        try {
            connection.requestMethod = "GET"
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = readTimeoutMs
            connection.useCaches = false
            connection.setRequestProperty("Accept", "application/json, text/html, image/*")
            val status = connection.responseCode
            val stream = if (status in 200..299) connection.inputStream else connection.errorStream
            val body = stream?.use { it.readBytes() } ?: ByteArray(0)
            return LibraryResponse(
                status = status,
                contentType = connection.contentType.orEmpty(),
                body = body,
                location = connection.getHeaderField("Location"),
            )
        } finally {
            connection.disconnect()
        }
    }
}
