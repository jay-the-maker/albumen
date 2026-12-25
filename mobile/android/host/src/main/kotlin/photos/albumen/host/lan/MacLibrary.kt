// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

class MacLibrary(private val session: PairedLibrary) {
    fun catalog(): List<LibraryPhoto> = LanCodec.catalog(get("/v1/catalog"))

    fun favorites(): Set<String> = try {
        LanCodec.favoritePaths(get("/v1/annotations"))
    } catch (_: Exception) {
        emptySet()
    }

    fun mediaCounts(): Map<String, Int> = LanCodec.mediaCounts(get("/v1/media-types"))

    fun photos(mediaType: String): List<LibraryPhoto> {
        return LanCodec.photoPage(get("/v1/photos?media_type=${LanCodec.percentEncode(mediaType)}"))
    }

    fun places(): List<PlaceGroup> = LanCodec.places(get("/v1/places"))

    fun people(): List<PersonAlbum> = LanCodec.people(get("/v1/people"))

    fun rejectedPairs(): Set<String> = LanCodec.rejectedPairs(get("/v1/people"))

    fun devices(): DeviceBoard? = LanCodec.devices(get("/v1/devices"))

    fun sidecars(path: String): String = get("/v1/sidecars?path=${LanCodec.percentEncode(path)}")

    fun updateRoles(deviceId: String, archive: Boolean, source: Boolean, viewer: Boolean, name: String) {
        post(
            "/v1/devices/roles",
            LanCodec.rolesBody(deviceId, archive, source, viewer, name),
        )
    }

    fun renamePerson(id: String, name: String) {
        post("/v1/people", LanCodec.renameBody(id, name))
    }

    fun annotate(path: String, favorite: Boolean?, rating: Int?) {
        post("/v1/annotations", LanCodec.annotationBody(path, favorite, rating))
    }

    fun document(path: String): String = get(path)

    fun postDocument(path: String, body: String) {
        post(path, body)
    }

    fun present(hashes: List<String>): Set<String> {
        val body = post("/v1/originals/check", LanCodec.originalsCheckBody(hashes))
        return LanCodec.presentHashes(body)
    }

    fun uploadOriginal(filename: String, sha256: String, bytes: ByteArray): Int {
        val connection = open("POST", "/v1/originals")
        connection.setRequestProperty("X-Albumen-Filename", filename)
        connection.setRequestProperty("X-Albumen-Sha256", sha256.lowercase())
        connection.doOutput = true
        connection.outputStream.use { it.write(bytes) }
        return connection.responseCode
    }

    fun bearer(): String = session.token

    fun mediaUrl(path: String): String = session.baseUrl + "/v1/media?path=" + LanCodec.percentEncode(path)

    fun bytes(path: String, thumb: Boolean): ByteArray {
        val route = if (thumb) "/v1/thumb" else "/v1/media"
        val connection = open("GET", "$route?path=${LanCodec.percentEncode(path)}")
        val stream = if (connection.responseCode in 200..299) connection.inputStream else connection.errorStream
        return stream.use { input ->
            val buffer = ByteArrayOutputStream()
            input.copyTo(buffer)
            buffer.toByteArray()
        }
    }

    private fun get(path: String): String {
        val connection = open("GET", path)
        return read(connection)
    }

    private fun post(path: String, body: String): String {
        val connection = open("POST", path)
        connection.doOutput = true
        connection.setRequestProperty("Content-Type", "application/json")
        connection.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
        return read(connection)
    }

    private fun open(method: String, path: String): HttpURLConnection {
        val connection = URL(session.baseUrl + path).openConnection() as HttpURLConnection
        connection.requestMethod = method
        connection.connectTimeout = 8_000
        connection.readTimeout = 30_000
        connection.setRequestProperty("Authorization", "Bearer ${session.token}")
        return connection
    }

    private fun read(connection: HttpURLConnection): String {
        val stream = if (connection.responseCode in 200..299) connection.inputStream else connection.errorStream
        val text = stream?.bufferedReader()?.use { it.readText() }.orEmpty()
        if (connection.responseCode !in 200..299) {
            error("Albumen could not read the library (${connection.responseCode}).")
        }
        return text
    }

    companion object {
        fun pair(offer: PairOffer, deviceName: String, clientId: String): PairedLibrary {
            val connection = URL(offer.baseUrl + "/v1/pair").openConnection() as HttpURLConnection
            connection.requestMethod = "POST"
            connection.connectTimeout = 8_000
            connection.readTimeout = 8_000
            connection.doOutput = true
            connection.setRequestProperty("Content-Type", "application/json")
            val body = LanCodec.pairBody(offer.token, deviceName, clientId)
            connection.outputStream.use { it.write(body.toByteArray(Charsets.UTF_8)) }
            val text = connection.inputStream.bufferedReader().use { it.readText() }
            if (connection.responseCode !in 200..299) {
                error("That pairing code was not accepted.")
            }
            return LanCodec.pairedLibrary(offer.baseUrl, text)
                ?: error("The Mac did not return a library token.")
        }

        fun sha256(bytes: ByteArray): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
            return digest.joinToString("") { "%02x".format(it) }
        }
    }
}
