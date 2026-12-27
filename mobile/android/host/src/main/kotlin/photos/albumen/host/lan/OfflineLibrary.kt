// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host.lan

import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.nio.file.Files
import java.security.MessageDigest

data class SavedLibrarySnapshot(
    val savedAtMs: Long,
    val libraryName: String,
    val deviceId: String,
    val hostId: String,
    val baseUrl: String,
    val catalog: String,
    val events: String,
    val albums: String,
    val smartAlbums: String,
    val places: String,
    val people: String,
    val annotations: String,
) {
    fun photos(): List<LibraryPhoto> = if (catalog.isBlank()) emptyList() else LanCodec.catalog(catalog)

    fun placeGroups(): List<PlaceGroup> = runCatching { if (places.isBlank()) emptyList() else LanCodec.places(places) }.getOrDefault(emptyList())

    fun personAlbums(): List<PersonAlbum> = runCatching { if (people.isBlank()) emptyList() else LanCodec.people(people) }.getOrDefault(emptyList())

    fun favoritePaths(): Set<String> = runCatching { if (annotations.isBlank()) emptySet() else LanCodec.favoritePaths(annotations) }.getOrDefault(emptySet())

    fun toJson(): JSONObject = JSONObject()
        .put("v", 1)
        .put("saved_at_ms", savedAtMs)
        .put("library_name", libraryName)
        .put("device_id", deviceId)
        .put("host_id", hostId)
        .put("base_url", baseUrl)
        .put("catalog", catalog)
        .put("events", events)
        .put("albums", albums)
        .put("smart_albums", smartAlbums)
        .put("places", places)
        .put("people", people)
        .put("annotations", annotations)

    companion object {
        fun fromJson(text: String): SavedLibrarySnapshot? {
            val objectJson = runCatching { JSONObject(text) }.getOrNull() ?: return null
            val catalog = objectJson.optString("catalog")
            if (catalog.isEmpty() && objectJson.optString("library_name").isEmpty()) return null
            return SavedLibrarySnapshot(
                objectJson.optLong("saved_at_ms"),
                objectJson.optString("library_name"),
                objectJson.optString("device_id"),
                objectJson.optString("host_id"),
                objectJson.optString("base_url"),
                catalog,
                objectJson.optString("events"),
                objectJson.optString("albums"),
                objectJson.optString("smart_albums"),
                objectJson.optString("places"),
                objectJson.optString("people"),
                objectJson.optString("annotations"),
            )
        }
    }
}

object LibrarySnapshotStore {
    const val FILE_NAME = "saved-library.json"

    fun save(directory: File, snapshot: SavedLibrarySnapshot) {
        directory.mkdirs()
        File(directory, FILE_NAME).writeText(snapshot.toJson().toString())
    }

    fun load(directory: File): SavedLibrarySnapshot? {
        val file = File(directory, FILE_NAME)
        if (!file.isFile) return null
        return SavedLibrarySnapshot.fromJson(file.readText())
    }

    fun remove(directory: File) {
        Files.deleteIfExists(File(directory, FILE_NAME).toPath())
    }
}

data class OfflineEdit(
    val kind: String,
    val key: String,
    val route: String,
    val body: String,
    val updatedAtMs: Long,
) {
    val id: String get() = "$kind|$key"

    companion object {
        fun annotation(path: String, favorite: Boolean?, rating: Int?, flagged: Boolean?, updatedAtMs: Long): OfflineEdit {
            val objectJson = JSONObject().put("path", path)
            if (favorite != null) objectJson.put("favorite", favorite)
            if (rating != null) objectJson.put("rating", rating)
            if (flagged != null) objectJson.put("flagged", flagged)
            return OfflineEdit("annotation", path, "/v1/annotations", objectJson.toString(), updatedAtMs)
        }
    }
}

class OfflineEditQueue(private val edits: MutableList<OfflineEdit> = mutableListOf()) {
    fun pending(): List<OfflineEdit> = edits.sortedWith(compareBy({ it.updatedAtMs }, { it.key }))

    fun enqueue(edit: OfflineEdit) {
        val index = edits.indexOfFirst { it.id == edit.id }
        if (index >= 0) {
            edits[index] = combine(edits[index], edit)
        } else {
            edits += edit
        }
    }

    fun acknowledge(id: String) {
        edits.removeAll { it.id == id }
    }

    fun plan(remoteUpdatedMs: Map<String, Long>): Pair<List<OfflineEdit>, List<String>> {
        val send = mutableListOf<OfflineEdit>()
        val drop = mutableListOf<String>()
        for (edit in pending()) {
            val remote = remoteUpdatedMs[edit.key]
            if (edit.kind == "annotation" && remote != null && edit.updatedAtMs < remote) {
                drop += edit.id
            } else {
                send += edit
            }
        }
        return send to drop
    }

    fun save(directory: File) {
        directory.mkdirs()
        val rows = JSONArray()
        for (edit in edits) {
            rows.put(
                JSONObject()
                    .put("kind", edit.kind)
                    .put("key", edit.key)
                    .put("route", edit.route)
                    .put("body", edit.body)
                    .put("updated_at_ms", edit.updatedAtMs),
            )
        }
        File(directory, FILE_NAME).writeText(JSONObject().put("v", 1).put("edits", rows).toString())
    }

    companion object {
        const val FILE_NAME = "offline-edits.json"

        fun load(directory: File): OfflineEditQueue {
            val file = File(directory, FILE_NAME)
            if (!file.isFile) return OfflineEditQueue()
            val rows = runCatching { JSONObject(file.readText()).optJSONArray("edits") }.getOrNull() ?: return OfflineEditQueue()
            val edits = mutableListOf<OfflineEdit>()
            for (index in 0 until rows.length()) {
                val item = rows.optJSONObject(index) ?: continue
                val kind = item.optString("kind")
                val key = item.optString("key")
                if (kind.isEmpty() || key.isEmpty()) continue
                edits += OfflineEdit(kind, key, item.optString("route"), item.optString("body"), item.optLong("updated_at_ms"))
            }
            return OfflineEditQueue(edits)
        }

        fun remove(directory: File) {
            Files.deleteIfExists(File(directory, FILE_NAME).toPath())
        }

        fun merge(left: OfflineEditQueue, right: OfflineEditQueue): OfflineEditQueue {
            val out = OfflineEditQueue(left.edits.toMutableList())
            for (edit in right.edits) out.enqueue(edit)
            return out
        }

        private fun combine(existing: OfflineEdit, incoming: OfflineEdit): OfflineEdit {
            if (incoming.updatedAtMs == existing.updatedAtMs && incoming.body == existing.body) return existing
            return if (incoming.updatedAtMs < existing.updatedAtMs) {
                overlay(existing, incoming)
            } else {
                overlay(incoming, existing)
            }
        }

        private fun overlay(base: OfflineEdit, fill: OfflineEdit): OfflineEdit {
            val body = when {
                base.kind == "annotation" -> mergeObjects(base.body, fill.body)
                base.key.contains(":add:") || base.key.contains(":remove:") -> mergePaths(base.body, fill.body)
                else -> base.body
            }
            return OfflineEdit(
                base.kind,
                base.key,
                if (base.route.isEmpty()) fill.route else base.route,
                body,
                maxOf(base.updatedAtMs, fill.updatedAtMs),
            )
        }

        private fun mergeObjects(primary: String, secondary: String): String {
            val merged = jsonOrEmpty(secondary)
            val overlay = jsonOrEmpty(primary)
            val keys = overlay.keys()
            while (keys.hasNext()) {
                val key = keys.next()
                merged.put(key, overlay.get(key))
            }
            return merged.toString()
        }

        private fun mergePaths(primary: String, secondary: String): String {
            val merged = jsonOrEmpty(primary)
            val paths = JSONArray()
            val seen = linkedSetOf<String>()
            listOf(jsonOrEmpty(primary), jsonOrEmpty(secondary)).forEach { objectJson ->
                val rows = objectJson.optJSONArray("paths") ?: JSONArray()
                for (index in 0 until rows.length()) {
                    val path = rows.optString(index)
                    if (path.isNotEmpty() && seen.add(path)) paths.put(path)
                }
            }
            merged.put("paths", paths)
            return merged.toString()
        }

        private fun jsonOrEmpty(text: String): JSONObject = runCatching { JSONObject(text) }.getOrDefault(JSONObject())
    }
}

enum class LibraryPresence {
    Starting,
    LocalPhotos,
    ShowingCache,
    Connecting,
    Online,
    NeedsPairing,
}

data class ReconnectStep(
    val presence: LibraryPresence,
    val showsBlockingError: Boolean,
    val pill: String,
    val delaySeconds: Double,
)

class ReconnectMachine {
    var presence: LibraryPresence = LibraryPresence.Starting
    var hasCache: Boolean = false
    var paired: Boolean = false
    private var failures: Int = 0
    var delaySeconds: Double = 0.0

    fun launch(paired: Boolean, hasCache: Boolean): ReconnectStep {
        this.paired = paired
        this.hasCache = hasCache
        failures = 0
        delaySeconds = 0.0
        if (!paired && !hasCache) {
            presence = LibraryPresence.LocalPhotos
            return step("")
        }
        if (hasCache) {
            presence = LibraryPresence.ShowingCache
            return step(ConnectionCopy.connecting)
        }
        presence = LibraryPresence.Connecting
        return step(ConnectionCopy.looking)
    }

    fun unreachable(): ReconnectStep {
        failures += 1
        val exponent = minOf(failures - 1, 5)
        delaySeconds = minOf(Math.pow(2.0, exponent.toDouble()), 30.0)
        if (hasCache) {
            presence = LibraryPresence.ShowingCache
            return step(ConnectionCopy.offline)
        }
        presence = if (paired) LibraryPresence.Connecting else LibraryPresence.LocalPhotos
        return step(if (paired) ConnectionCopy.looking else "")
    }

    fun reached(): ReconnectStep {
        failures = 0
        delaySeconds = 15.0
        hasCache = true
        presence = LibraryPresence.Online
        return step("")
    }

    fun unauthorized(): ReconnectStep {
        failures = 0
        delaySeconds = 30.0
        presence = LibraryPresence.NeedsPairing
        return step(ConnectionCopy.pairing)
    }

    fun wake(): ReconnectStep {
        failures = 0
        delaySeconds = 0.0
        val pill = when (presence) {
            LibraryPresence.Online -> ""
            LibraryPresence.ShowingCache -> ConnectionCopy.connecting
            LibraryPresence.NeedsPairing -> ConnectionCopy.pairing
            LibraryPresence.LocalPhotos -> ""
            LibraryPresence.Starting, LibraryPresence.Connecting ->
                if (hasCache) ConnectionCopy.connecting else if (paired) ConnectionCopy.looking else ""
        }
        return step(pill)
    }

    private fun step(pill: String) = ReconnectStep(presence, false, pill, delaySeconds)
}

object ConnectionCopy {
    const val offline = "Your library computer offline · showing saved library"
    const val connecting = "Connecting to your library computer · showing saved library"
    const val looking = "Looking for your library computer"
    const val pairing = "Scan the code on your library computer to pair this phone again."
    const val detail = "Albumen is showing the library it last saved on this phone. It reconnects when your library computer is on the same Wi-Fi with Albumen open. Favorites, flags, ratings, and album edits wait here and sync when the connection returns."
    const val originalInline = "This is the saved preview. The full photo is on your library computer."
    const val editSaved = "Saved on this phone. It will sync when your library computer is available."
    const val connectAffordance = "Connect to your library computer"
    const val cacheSizeTitle = "Saved previews"
}

object ByteCountText {
    fun line(bytes: Int): String {
        val safe = maxOf(bytes, 0)
        if (safe < 1024) return "$safe B"
        if (safe < 1024 * 1024) return String.format("%.1f KB", safe / 1024.0)
        return String.format("%.1f MB", safe / 1024.0 / 1024.0)
    }
}

class ThumbnailDiskCache(
    var capBytes: Int,
    val items: MutableList<Item> = mutableListOf(),
) {
    data class Item(val id: String, var bytes: Int, var usedAtMs: Long)

    val totalBytes: Int get() = items.sumOf { it.bytes }

    fun store(id: String, data: ByteArray, nowMs: Long, directory: File) {
        if (id.isEmpty() || data.isEmpty() || data.size > capBytes) return
        directory.mkdirs()
        File(directory, fileName(id)).writeBytes(data)
        items.removeAll { it.id == id }
        items += Item(id, data.size, nowMs)
        evict(directory, id)
        save(directory)
    }

    fun read(id: String, nowMs: Long, directory: File): ByteArray? {
        val index = items.indexOfFirst { it.id == id }
        if (index < 0) return null
        val file = File(directory, fileName(id))
        if (!file.isFile) {
            items.removeAt(index)
            save(directory)
            return null
        }
        val data = file.readBytes()
        items[index].usedAtMs = nowMs
        items[index].bytes = data.size
        save(directory)
        return data
    }

    fun originalIds(): Set<String> = items.map { it.id }.filter { it.startsWith(FULL_PREFIX) }.map { it.removePrefix(FULL_PREFIX) }.toSet()

    fun save(directory: File) {
        val rows = JSONArray()
        for (item in items) {
            rows.put(JSONObject().put("id", item.id).put("bytes", item.bytes).put("used", item.usedAtMs))
        }
        File(directory, "index.json").writeText(JSONObject().put("v", 1).put("cap", capBytes).put("items", rows).toString())
    }

    private fun evict(directory: File, keeping: String) {
        while (totalBytes > capBytes && items.isNotEmpty()) {
            val victim = items.filter { it.id != keeping }.minWithOrNull(compareBy({ it.usedAtMs }, { it.id }))
                ?: items.minWithOrNull(compareBy({ it.usedAtMs }, { it.id }))
                ?: return
            Files.deleteIfExists(File(directory, fileName(victim.id)).toPath())
            items.removeAll { it.id == victim.id }
        }
    }

    companion object {
        const val DEFAULT_CAP = 512 * 1024 * 1024
        const val FULL_PREFIX = "full:"

        fun load(directory: File, capBytes: Int = DEFAULT_CAP): ThumbnailDiskCache {
            val file = File(directory, "index.json")
            if (!file.isFile) return ThumbnailDiskCache(capBytes)
            val objectJson = runCatching { JSONObject(file.readText()) }.getOrNull() ?: return ThumbnailDiskCache(capBytes)
            val rows = objectJson.optJSONArray("items") ?: JSONArray()
            val items = mutableListOf<Item>()
            for (index in 0 until rows.length()) {
                val item = rows.optJSONObject(index) ?: continue
                val id = item.optString("id")
                if (id.isEmpty()) continue
                items += Item(id, item.optInt("bytes"), item.optLong("used"))
            }
            val savedCap = objectJson.optInt("cap", capBytes)
            return ThumbnailDiskCache(if (savedCap > 0) savedCap else capBytes, items)
        }

        fun fileName(id: String): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(id.toByteArray(Charsets.UTF_8))
            return digest.joinToString("") { "%02x".format(it) } + ".bin"
        }
    }
}

object LibrarySync {
    fun refresh(library: MacLibrary, session: PairedLibrary, directory: File): String {
        val info = library.document("/v1/library")
        val host = runCatching { JSONObject(info).optString("host_id") }.getOrDefault("")
        flush(library, directory)
        val catalog = library.document("/v1/catalog")
        capture(library, session, directory, catalog)
        return host
    }

    fun capture(library: MacLibrary, session: PairedLibrary, directory: File, catalog: String) {
        fun read(path: String) = runCatching { library.document(path) }.getOrDefault("")
        LibrarySnapshotStore.save(
            directory,
            SavedLibrarySnapshot(
                System.currentTimeMillis(),
                session.libraryName,
                session.deviceId,
                session.hostId,
                session.baseUrl,
                catalog,
                read("/v1/events"),
                read("/v1/albums"),
                read("/v1/smart-albums"),
                read("/v1/places"),
                read("/v1/people"),
                read("/v1/annotations"),
            ),
        )
    }

    fun flush(library: MacLibrary, directory: File) {
        val queue = OfflineEditQueue.load(directory)
        val remote = mutableMapOf<String, Long>()
        val marks = runCatching { library.document("/v1/annotations") }.getOrNull()
        if (marks != null) {
            val items = runCatching { JSONObject(marks).optJSONObject("items") }.getOrNull()
            if (items != null) {
                val keys = items.keys()
                while (keys.hasNext()) {
                    val path = keys.next()
                    val updated = items.optJSONObject(path)?.optString("updated").orEmpty()
                    val millis = runCatching { java.time.Instant.parse(updated).toEpochMilli() }.getOrNull()
                    if (millis != null) remote[path] = millis
                }
            }
        }
        val plan = queue.plan(remote)
        for (id in plan.second) queue.acknowledge(id)
        for (edit in plan.first) {
            val sent = runCatching { library.postDocument(edit.route, edit.body) }.isSuccess
            if (sent) queue.acknowledge(edit.id)
        }
        queue.save(directory)
    }

    fun enqueueAnnotation(directory: File, path: String, favorite: Boolean?, rating: Int?) {
        val queue = OfflineEditQueue.load(directory)
        queue.enqueue(OfflineEdit.annotation(path, favorite, rating, null, System.currentTimeMillis()))
        queue.save(directory)
    }
}

object LanDiscovery {
    const val SERVICE_TYPE = "_albumen._tcp."
    const val SERVICE_NAME = "_albumen._tcp"

    fun baseUrl(host: String, port: Int): String {
        var name = host.trim()
        while (name.endsWith(".")) name = name.dropLast(1)
        if (name.isEmpty() || port <= 0) return ""
        return "http://$name:$port"
    }

    fun accept(advertisedHostId: String, savedHostId: String): Boolean {
        return savedHostId.isNotEmpty() && advertisedHostId.isNotEmpty() && advertisedHostId == savedHostId
    }
}
