// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale

data class PairOffer(
    val libraryName: String,
    val token: String,
    val baseUrl: String,
)

data class PairedLibrary(
    val baseUrl: String,
    val token: String,
    val deviceId: String,
    val libraryName: String,
    val deviceType: String,
    val hostId: String = "",
)

data class LibraryPhoto(
    val path: String,
    val name: String,
    val day: String,
    val kind: String,
    val mediaTypes: List<String>,
    val latitude: Double?,
    val longitude: Double?,
)

data class PlaceGroup(
    val title: String,
    val paths: List<String>,
)

data class PersonAlbum(
    val id: String,
    val kind: String,
    val name: String,
    val coverPath: String,
    val members: List<String>,
    val favorite: Boolean,
    val centroid: List<Double>,
)

data class MergeHint(
    val leftId: String,
    val rightId: String,
    val distance: Double,
)

data class DeviceCard(
    val id: String,
    val name: String,
    val type: String,
    val archive: Boolean,
    val source: Boolean,
    val viewer: Boolean,
    val isLocal: Boolean,
)

data class DeviceBoard(
    val host: DeviceCard,
    val paired: List<DeviceCard>,
)

data class StoredOriginal(
    val status: String,
    val sha256: String,
    val storedPath: String,
    val bytes: Int,
)

object LanCodec {
    const val SUGGEST_DISTANCE = 0.62

    fun parsePairLink(text: String): PairOffer? {
        val trimmed = text.trim()
        val query = when {
            trimmed.startsWith("albumen://pair?") -> trimmed.removePrefix("albumen://pair?")
            trimmed.contains("t=") && (trimmed.contains("u=") || trimmed.contains("url=")) -> {
                val mark = trimmed.indexOf('?')
                if (mark >= 0) trimmed.substring(mark + 1) else trimmed
            }
            else -> return null
        }
        val fields = queryFields(query)
        val token = fields["t"].orEmpty().ifEmpty { fields["token"].orEmpty() }
        val urls = fields.getAll("u").ifEmpty { fields.getAll("url") }
        if (token.isEmpty() || urls.isEmpty()) return null
        val name = fields["n"].orEmpty().ifEmpty { "Library" }
        return PairOffer(name, token, urls.first().trimEnd('/'))
    }

    fun manualOffer(host: String, port: Int, token: String): PairOffer? {
        val cleanedHost = host.trim()
        val code = token.trim()
        if (cleanedHost.isEmpty() || code.isEmpty() || port !in 1..65535) return null
        val base = if (cleanedHost.startsWith("http://") || cleanedHost.startsWith("https://")) {
            cleanedHost.trimEnd('/')
        } else {
            "http://$cleanedHost:$port"
        }
        return PairOffer("Library", code, base)
    }

    fun clientId(existing: String?): String {
        val trimmed = existing?.trim().orEmpty()
        if (trimmed.isNotEmpty()) return trimmed
        return java.util.UUID.randomUUID().toString().lowercase(Locale.US)
    }

    fun deviceName(model: String, edited: String): String {
        val chosen = edited.trim()
        if (chosen.isNotEmpty()) return chosen
        val hardware = model.trim()
        return if (hardware.isEmpty()) "Android" else hardware
    }

    fun pairBody(token: String, deviceName: String, clientId: String): String {
        return JSONObject()
            .put("token", token)
            .put("device_name", deviceName)
            .put("device_type", "android")
            .put("client_id", clientId)
            .put(
                "roles",
                JSONObject().put("archive", false).put("source", true).put("viewer", true),
            )
            .toString()
    }

    fun pairedLibrary(baseUrl: String, json: String): PairedLibrary? {
        val root = JSONObject(json)
        val token = root.optString("token")
        val deviceId = root.optString("device_id")
        if (token.isEmpty() || deviceId.isEmpty()) return null
        val name = root.optString("library_name").ifEmpty { "Library" }
        val type = root.optString("device_type").ifEmpty { "android" }
        return PairedLibrary(baseUrl.trimEnd('/'), token, deviceId, name, type, root.optString("host_id"))
    }

    fun catalog(jsonl: String): List<LibraryPhoto> {
        val photos = ArrayList<LibraryPhoto>()
        for (line in jsonl.split('\n')) {
            val trimmed = line.trim()
            if (trimmed.isEmpty() || !trimmed.startsWith("{")) continue
            val row = JSONObject(trimmed)
            val path = row.optString("path")
            if (path.isEmpty()) continue
            photos += photo(row, path)
        }
        return photos
    }

    fun photoPage(json: String): List<LibraryPhoto> {
        val rows = JSONObject(json).optJSONArray("photos") ?: return emptyList()
        val photos = ArrayList<LibraryPhoto>(rows.length())
        for (index in 0 until rows.length()) {
            val row = rows.optJSONObject(index) ?: continue
            val path = row.optString("path")
            if (path.isEmpty()) continue
            photos += photo(row, path)
        }
        return photos
    }

    fun favoritePaths(json: String): Set<String> {
        val items = JSONObject(json).optJSONObject("items") ?: return emptySet()
        val paths = mutableSetOf<String>()
        val keys = items.keys()
        while (keys.hasNext()) {
            val path = keys.next()
            if (items.optJSONObject(path)?.optBoolean("favorite") == true) paths += path
        }
        return paths
    }

    fun mediaCounts(json: String): Map<String, Int> {
        val root = JSONObject(json)
        val counts = linkedMapOf<String, Int>()
        for (slug in MEDIA_TYPES) {
            counts[slug] = root.optInt(slug, 0)
        }
        return counts
    }

    fun places(json: String): List<PlaceGroup> {
        val rows = JSONObject(json).optJSONArray("places") ?: return emptyList()
        val groups = linkedMapOf<String, MutableList<String>>()
        for (index in 0 until rows.length()) {
            val row = rows.optJSONObject(index) ?: continue
            val path = row.optString("path")
            if (path.isEmpty()) continue
            val name = row.optString("name")
            val title = if (name.isNotEmpty()) {
                name
            } else {
                String.format(Locale.US, "%.2f, %.2f", row.optDouble("latitude"), row.optDouble("longitude"))
            }
            groups.getOrPut(title) { mutableListOf() }.add(path)
        }
        return groups.map { (title, paths) -> PlaceGroup(title, paths) }
    }

    fun people(json: String): List<PersonAlbum> {
        val rows = JSONObject(json).optJSONArray("clusters") ?: return emptyList()
        val albums = ArrayList<PersonAlbum>(rows.length())
        for (index in 0 until rows.length()) {
            val row = rows.optJSONObject(index) ?: continue
            val id = row.optString("id")
            if (id.isEmpty()) continue
            val members = stringList(row.optJSONArray("members"))
            val centroid = doubleList(row.optJSONArray("centroid"))
            albums += PersonAlbum(
                id = id,
                kind = row.optString("kind").ifEmpty { "person" },
                name = row.optString("name"),
                coverPath = row.optString("cover_path").ifEmpty { members.firstOrNull().orEmpty() },
                members = members,
                favorite = row.optBoolean("favorite", false),
                centroid = centroid,
            )
        }
        return albums
    }

    fun rejectedPairs(json: String): Set<String> {
        val rows = JSONObject(json).optJSONArray("rejected_merge_pairs") ?: return emptySet()
        return stringList(rows).toSet()
    }

    fun mergeHints(albums: List<PersonAlbum>, rejected: Set<String>): List<MergeHint> {
        val hints = ArrayList<MergeHint>()
        for (index in albums.indices) {
            if (albums[index].centroid.isEmpty()) continue
            for (other in index + 1 until albums.size) {
                if (albums[index].kind != albums[other].kind) continue
                if (albums[other].centroid.isEmpty()) continue
                val key = pairKey(albums[index].id, albums[other].id)
                if (key in rejected) continue
                val distance = cosineDistance(albums[index].centroid, albums[other].centroid)
                if (distance <= SUGGEST_DISTANCE) {
                    hints += MergeHint(albums[index].id, albums[other].id, distance)
                }
            }
        }
        return hints.sortedBy { it.distance }
    }

    fun devices(json: String): DeviceBoard? {
        val root = JSONObject(json)
        val host = card(root.optJSONObject("device"), local = true) ?: return null
        val rows = root.optJSONArray("devices") ?: JSONArray()
        val paired = ArrayList<DeviceCard>()
        for (index in 0 until rows.length()) {
            card(rows.optJSONObject(index), local = false)?.let { paired += it }
        }
        return DeviceBoard(host, paired)
    }

    fun rolesBody(deviceId: String, archive: Boolean, source: Boolean, viewer: Boolean, name: String): String {
        return JSONObject()
            .put("device_id", deviceId)
            .put("device_name", name)
            .put("device_type", "android")
            .put(
                "roles",
                JSONObject().put("archive", archive).put("source", source).put("viewer", viewer),
            )
            .toString()
    }

    fun originalsCheckBody(hashes: List<String>): String {
        val array = JSONArray()
        hashes.forEach { array.put(it.lowercase(Locale.US)) }
        return JSONObject().put("sha256", array).toString()
    }

    fun presentHashes(json: String): Set<String> {
        val rows = JSONObject(json).optJSONArray("present") ?: return emptySet()
        return stringList(rows).map { it.lowercase(Locale.US) }.toSet()
    }

    fun storedOriginal(json: String): StoredOriginal? {
        val root = JSONObject(json)
        val status = root.optString("status")
        val sha = root.optString("sha256")
        val path = root.optString("stored_path")
        if (status.isEmpty() || sha.isEmpty() || path.isEmpty()) return null
        return StoredOriginal(status, sha.lowercase(Locale.US), path, root.optInt("bytes"))
    }

    fun renameBody(id: String, name: String): String {
        return JSONObject().put("action", "rename").put("id", id).put("name", name).toString()
    }

    fun annotationBody(path: String, favorite: Boolean?, rating: Int?): String {
        val body = JSONObject().put("path", path)
        if (favorite != null) body.put("favorite", favorite)
        if (rating != null) body.put("rating", rating)
        return body.toString()
    }

    fun cosineDistance(left: List<Double>, right: List<Double>): Double {
        val count = minOf(left.size, right.size)
        if (count == 0) return 1.0
        var dot = 0.0
        var leftNorm = 0.0
        var rightNorm = 0.0
        for (index in 0 until count) {
            dot += left[index] * right[index]
            leftNorm += left[index] * left[index]
            rightNorm += right[index] * right[index]
        }
        val scale = kotlin.math.sqrt(leftNorm) * kotlin.math.sqrt(rightNorm)
        if (scale == 0.0) return 1.0
        return 1.0 - (dot / scale)
    }

    fun pairKey(left: String, right: String): String = if (left < right) "$left|$right" else "$right|$left"

    fun percentEncode(text: String): String {
        val bytes = text.toByteArray(Charsets.UTF_8)
        val out = StringBuilder()
        for (byte in bytes) {
            val value = byte.toInt() and 0xff
            if (value in 'A'.code..'Z'.code || value in 'a'.code..'z'.code || value in '0'.code..'9'.code ||
                value == '-'.code || value == '.'.code || value == '_'.code || value == '~'.code
            ) {
                out.append(value.toChar())
            } else {
                out.append('%')
                out.append(HEX[value shr 4])
                out.append(HEX[value and 0x0f])
            }
        }
        return out.toString()
    }

    private fun photo(row: JSONObject, path: String): LibraryPhoto {
        val name = row.optString("name").ifEmpty { path.substringAfterLast('/') }
        val types = stringList(row.optJSONArray("media_types"))
        val kind = row.optString("kind").ifEmpty { kindFor(name) }
        val latitude = if (row.has("latitude") && !row.isNull("latitude")) row.optDouble("latitude") else null
        val longitude = if (row.has("longitude") && !row.isNull("longitude")) row.optDouble("longitude") else null
        return LibraryPhoto(path, name, row.optString("day"), kind, types, latitude, longitude)
    }

    private fun kindFor(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase(Locale.US)
        return when (ext) {
            "mov", "mp4", "m4v", "avi", "mkv", "3gp", "mts", "m2ts", "webm", "wmv", "insv" -> "video"
            "usdz", "usd", "usda", "usdc", "glb", "gltf", "ply", "splat", "obj", "stl", "3mf", "insp" -> "model3d"
            else -> "photo"
        }
    }

    private fun card(row: JSONObject?, local: Boolean): DeviceCard? {
        if (row == null) return null
        val id = row.optString("device_id")
        if (id.isEmpty()) return null
        val roles = row.optJSONObject("roles")
        return DeviceCard(
            id = id,
            name = row.optString("device_name").ifEmpty { row.optString("name").ifEmpty { "Device" } },
            type = row.optString("device_type").ifEmpty { "device" },
            archive = roles?.optBoolean("archive") ?: false,
            source = roles?.optBoolean("source") ?: false,
            viewer = roles?.optBoolean("viewer") ?: true,
            isLocal = local,
        )
    }

    private fun stringList(array: JSONArray?): List<String> {
        if (array == null) return emptyList()
        val values = ArrayList<String>(array.length())
        for (index in 0 until array.length()) {
            val text = array.optString(index)
            if (text.isNotEmpty()) values += text
        }
        return values
    }

    private fun doubleList(array: JSONArray?): List<Double> {
        if (array == null) return emptyList()
        val values = ArrayList<Double>(array.length())
        for (index in 0 until array.length()) values += array.optDouble(index)
        return values
    }

    private fun queryFields(query: String): MultiMap {
        val map = MultiMap()
        for (part in query.split('&')) {
            if (part.isEmpty()) continue
            val cut = part.indexOf('=')
            val key = percentDecode(if (cut >= 0) part.substring(0, cut) else part)
            val value = percentDecode(if (cut >= 0) part.substring(cut + 1) else "")
            map.add(key, value)
        }
        return map
    }

    private fun percentDecode(text: String): String {
        val bytes = ArrayList<Byte>()
        var index = 0
        val raw = text.toByteArray(Charsets.UTF_8)
        while (index < raw.size) {
            if (raw[index] == '%'.code.toByte() && index + 2 < raw.size) {
                val high = hex(raw[index + 1])
                val low = hex(raw[index + 2])
                if (high != null && low != null) {
                    bytes += ((high shl 4) or low).toByte()
                    index += 3
                    continue
                }
            }
            bytes += raw[index]
            index += 1
        }
        return String(bytes.toByteArray(), Charsets.UTF_8)
    }

    private fun hex(byte: Byte): Int? {
        return when (val value = byte.toInt().toChar()) {
            in '0'..'9' -> value.code - '0'.code
            in 'a'..'f' -> value.code - 'a'.code + 10
            in 'A'..'F' -> value.code - 'A'.code + 10
            else -> null
        }
    }

    private class MultiMap {
        private val values = linkedMapOf<String, MutableList<String>>()
        fun add(key: String, value: String) {
            values.getOrPut(key) { mutableListOf() }.add(value)
        }
        operator fun get(key: String): String? = values[key]?.firstOrNull()
        fun getAll(key: String): List<String> = values[key].orEmpty()
    }

    val MEDIA_TYPES = listOf(
        "videos",
        "panoramas",
        "slomo",
        "live_photos",
        "spatial",
        "spatial_3d",
        "raw",
        "screenshots",
        "animated",
    )

    fun mediaTitle(slug: String): String = when (slug) {
        "videos" -> "Videos"
        "panoramas" -> "Panoramas"
        "slomo" -> "Slo-mo"
        "live_photos" -> "Live Photos"
        "spatial" -> "Spatial"
        "spatial_3d" -> "3D & Spatial"
        "raw" -> "RAW"
        "screenshots" -> "Screenshots"
        "animated" -> "Animated"
        else -> slug
    }

    private val HEX = "0123456789ABCDEF".toCharArray()
}
