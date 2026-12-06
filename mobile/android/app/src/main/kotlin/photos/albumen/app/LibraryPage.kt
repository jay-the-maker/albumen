// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import org.json.JSONObject

data class LibraryPhoto(val path: String, val sha256: String)

data class LibraryEvent(
    val id: String,
    val name: String,
    val span: String,
    val countLabel: String,
    val photos: List<LibraryPhoto>,
)

sealed class ParseOutcome {
    data class Page(val events: List<LibraryEvent>, val nextCursor: String?) : ParseOutcome()
    data class Failed(val message: String) : ParseOutcome()
}

fun parseEventsJson(text: String): ParseOutcome {
    val root = try {
        JSONObject(text)
    } catch (error: Exception) {
        return ParseOutcome.Failed("The library page was not events.")
    }
    val error = if (root.has("error") && !root.isNull("error")) root.optString("error") else ""
    if (error.isNotEmpty()) return ParseOutcome.Failed(error)
    val array = root.optJSONArray("events") ?: return ParseOutcome.Failed("The library page was not events.")
    val events = ArrayList<LibraryEvent>(array.length())
    for (index in 0 until array.length()) {
        val item = array.optJSONObject(index) ?: continue
        events.add(eventFromJson(item))
    }
    val cursor = if (!root.has("next_cursor") || root.isNull("next_cursor")) {
        null
    } else {
        root.optString("next_cursor").ifBlank { null }
    }
    return ParseOutcome.Page(events, cursor)
}

fun parseEventsHtml(text: String): ParseOutcome {
    val eventsPage = text.contains("class=\"event\"") ||
        text.contains(">Events</p>") ||
        text.contains("no pictures yet")
    if (!eventsPage) return ParseOutcome.Failed("The library page was not events.")
    val events = ArrayList<LibraryEvent>()
    val marker = "<article class=\"event\""
    var search = 0
    while (true) {
        val start = text.indexOf(marker, search)
        if (start < 0) break
        val end = text.indexOf("</article>", start)
        if (end < 0) break
        events.add(eventFromHtml(text.substring(start, end)))
        search = end + "</article>".length
    }
    return ParseOutcome.Page(events, null)
}

internal fun eventFromJson(item: JSONObject): LibraryEvent {
    val id = item.optString("id")
    val name = item.optString("name").ifBlank { id.ifBlank { "Event" } }
    val start = nullableText(item, "start")
    val end = nullableText(item, "end")
    val photos = photosFrom(item)
    val count = if (item.has("count") && !item.isNull("count")) item.optInt("count") else photos.size
    return LibraryEvent(
        id = id.ifBlank { name },
        name = name,
        span = spanText(start, end),
        countLabel = countLabel(count),
        photos = photos,
    )
}

private fun photosFrom(item: JSONObject): List<LibraryPhoto> {
    val photos = ArrayList<LibraryPhoto>()
    val array = item.optJSONArray("photos")
    if (array != null) {
        for (index in 0 until array.length()) {
            val photo = array.optJSONObject(index) ?: continue
            val path = safeRelative(photo.optString("path")) ?: continue
            photos.add(LibraryPhoto(path, photo.optString("sha256")))
        }
    }
    if (photos.isEmpty()) {
        val path = safeRelative(item.optString("path"))
        if (path != null) photos.add(LibraryPhoto(path, ""))
    }
    return photos
}

internal fun eventFromHtml(block: String): LibraryEvent {
    val id = attr(block, "data-id").orEmpty()
    val name = elementText(block, "<h2>").ifBlank {
        unescape(attr(block, "data-name").orEmpty())
    }.ifBlank { "Event" }
    val span = elementText(block, "<p class=\"span\">").ifBlank { "Undated" }
    val count = elementText(block, "<p class=\"count\">")
    val stored = storedPath(block)
    val photos = if (stored == null) emptyList() else listOf(LibraryPhoto(stored, ""))
    return LibraryEvent(
        id = id.ifBlank { name },
        name = name,
        span = span,
        countLabel = count.ifBlank { countLabel(photos.size) },
        photos = photos,
    )
}

internal fun spanText(start: String?, end: String?): String {
    if (start.isNullOrEmpty()) return "Undated"
    if (end.isNullOrEmpty() || start == end) return start
    return "$start – $end"
}

internal fun countLabel(count: Int): String = if (count == 1) "1 photo" else "$count photos"

/**
 * A library-relative path. `..`, an empty segment, and an absolute path are
 * refused so a preview URL stays inside the library the person named.
 */
fun safeRelative(path: String): String? {
    if (path.isEmpty() || path.startsWith("/") || path.startsWith("\\")) return null
    if (path.any { it == '\\' || it == '\u0000' || it.isISOControl() }) return null
    val parts = path.split('/')
    if (parts.any { it.isEmpty() || it == "." || it == ".." }) return null
    return path
}

private fun nullableText(item: JSONObject, key: String): String? {
    if (!item.has(key) || item.isNull(key)) return null
    return item.optString(key).ifBlank { null }
}

private fun attr(block: String, name: String): String? {
    val key = "$name=\""
    val start = block.indexOf(key)
    if (start < 0) return null
    val from = start + key.length
    val end = block.indexOf('"', from)
    if (end < 0) return null
    return unescape(block.substring(from, end))
}

private fun elementText(block: String, open: String): String {
    val start = block.indexOf(open)
    if (start < 0) return ""
    val from = block.indexOf('>', start)
    if (from < 0) return ""
    val end = block.indexOf('<', from + 1)
    if (end < 0) return ""
    return unescape(block.substring(from + 1, end)).trim()
}

private fun storedPath(block: String): String? {
    val key = "stored="
    val start = block.indexOf(key)
    if (start < 0) return null
    val from = start + key.length
    val quote = block.indexOf('"', from)
    val end = if (quote < 0) block.length else quote
    val raw = unescape(block.substring(from, end)).substringBefore('&')
    return safeRelative(percentDecode(raw))
}

internal fun unescape(text: String): String =
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")

internal fun percentDecode(text: String): String {
    val bytes = ArrayList<Byte>(text.length)
    var index = 0
    while (index < text.length) {
        val char = text[index]
        if (char == '%' && index + 2 < text.length) {
            val value = text.substring(index + 1, index + 3).toIntOrNull(16)
            if (value != null) {
                bytes.add(value.toByte())
                index += 3
                continue
            }
        }
        val piece = (if (char == '+') " " else char.toString()).toByteArray(Charsets.UTF_8)
        bytes.addAll(piece.toList())
        index += 1
    }
    return bytes.toByteArray().toString(Charsets.UTF_8)
}
