// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.ServerSocket
import java.net.Socket

class LibraryClientTest {
    @Test
    fun jsonPagesStayOnTheSavedOrigin() {
        val transport = FakeTransport()
        transport.handler = { url ->
            if (url.endsWith("/api/events")) {
                json(
                    """
                    {"events":[{"id":"day:2018-05-06","name":"2018-05-06","start":"2018-05-06","end":"2018-05-06","count":2,"path":"early.jpg","photos":[{"sha256":"abc","path":"early.jpg"},{"sha256":"def","path":"later.jpg"},{"sha256":"nope","path":"../secret.jpg"}]}],"next_cursor":"day:2018-05-06"}
                    """.trimIndent(),
                )
            } else {
                json("""{"events":[{"id":"undated","name":"Undated","start":null,"end":null,"count":1,"photos":[{"sha256":"ghi","path":"plain.jpg"}]}],"next_cursor":null}""")
            }
        }
        val client = LibraryClient(transport)
        val first = client.fetch("http://127.0.0.1:8734", null) as LibraryLoad.Ready
        assertEquals("http://127.0.0.1:8734", first.origin)
        assertEquals(1, first.events.size)
        assertEquals(listOf("early.jpg", "later.jpg"), first.events[0].photos.map { it.path })
        assertEquals("abc", first.events[0].photos[0].sha256)
        assertEquals("2018-05-06", first.events[0].span)
        assertEquals("2 photos", first.events[0].countLabel)
        assertEquals("day:2018-05-06", first.nextCursor)
        val second = client.fetch(first.origin, first.nextCursor) as LibraryLoad.Ready
        assertEquals("Undated", second.events[0].name)
        assertEquals("plain.jpg", second.events[0].photos[0].path)
        assertEquals(null, second.nextCursor)
        assertTrue(transport.urls.all { it.startsWith("http://127.0.0.1:8734/") })
        assertTrue(transport.urls[1].contains("cursor="))
    }

    @Test
    fun aMissingJsonRouteReadsTheEventsPage() {
        val html = """
            <p class="state" id="state">Events</p>
            <article class="event" data-id="day:2018-05-06" data-name="2018-05-06">
            <img class="thumb" alt="" src="/preview?library=1&amp;stored=Album%2Fearly.jpg">
            <h2>2018-05-06</h2><p class="span">2018-05-06</p><p class="count">1 photo</p>
            </article>
        """.trimIndent()
        val transport = FakeTransport()
        transport.handler = { url ->
            if (url.contains("/api/events")) {
                LibraryResponse(404, "text/plain", "not found".toByteArray())
            } else {
                LibraryResponse(200, "text/html", html.toByteArray())
            }
        }
        val page = LibraryClient(transport).fetch("http://10.0.0.8:9", null) as LibraryLoad.Ready
        assertEquals("Album/early.jpg", page.events[0].photos[0].path)
        assertEquals("1 photo", page.events[0].countLabel)
        assertTrue(transport.urls[1].endsWith("/?view=events"))
    }

    @Test
    fun aRedirectIsNotFollowed() {
        val transport = FakeTransport()
        transport.handler = {
            LibraryResponse(302, "text/plain", ByteArray(0), location = "https://example.com/collect")
        }
        val failed = LibraryClient(transport).fetch("http://192.168.0.2", null) as LibraryLoad.Failed
        assertTrue(failed.message.contains("stays on the address"))
        assertEquals(1, transport.urls.size)
    }

    @Test
    fun aPublicHostMakesNoRequest() {
        val transport = FakeTransport()
        val failed = LibraryClient(transport).fetch("https://example.com", null) as LibraryLoad.Failed
        assertTrue(failed.message.contains("your own network"))
        assertTrue(transport.urls.isEmpty())
        val preview = LibraryClient(transport).preview("https://example.com", "a.jpg") as PreviewLoad.Failed
        assertTrue(transport.urls.isEmpty())
        assertTrue(preview.message.isNotBlank())
    }

    @Test
    fun aPictureStaysOnThatOrigin() {
        val transport = FakeTransport()
        transport.handler = { LibraryResponse(200, "image/jpeg", byteArrayOf(1, 2, 3)) }
        val bytes = LibraryClient(transport).preview("http://192.168.1.9:8734", "Album/early.jpg") as PreviewLoad.Bytes
        assertEquals(3, bytes.bytes.size)
        assertEquals(
            "http://192.168.1.9:8734/preview?library=1&stored=Album/early.jpg",
            transport.urls.single(),
        )
        val escaped = LibraryClient(transport).preview("http://192.168.1.9:8734", "../early.jpg")
        assertTrue(escaped is PreviewLoad.Failed)
        assertEquals(1, transport.urls.size)
    }

    @Test
    fun aRepeatedCursorStops() {
        val transport = FakeTransport()
        transport.handler = { json("""{"events":[],"next_cursor":"same"}""") }
        val failed = LibraryClient(transport).fetch("http://127.0.0.1:1", "same") as LibraryLoad.Failed
        assertTrue(failed.message.contains("repeated a page cursor"))
    }

    @Test
    fun theHttpClientLeavesARedirectAlone() {
        val server = ServerSocket(0)
        val port = server.localPort
        val thread = Thread {
            server.soTimeout = 8_000
            repeat(2) { respondOnce(server) }
        }
        thread.isDaemon = true
        thread.start()
        try {
            val transport = HttpLibraryTransport()
            val redirected = transport.get("http://127.0.0.1:$port/go", 5_000)
            assertEquals(302, redirected.status)
            assertEquals("http://example.com/", redirected.location)
            val page = LibraryClient(transport).fetch("http://127.0.0.1:$port", null) as LibraryLoad.Ready
            assertTrue(page.events.isEmpty())
            assertTrue(transport is HttpLibraryTransport)
        } finally {
            server.close()
            thread.join(2_000)
        }
    }

    private fun respondOnce(server: ServerSocket) {
        val socket = server.accept()
        socket.soTimeout = 5_000
        val request = readHeaders(socket)
        val path = request.lineSequence().firstOrNull().orEmpty().split(" ").getOrNull(1).orEmpty()
        val response = if (path.startsWith("/go")) {
            "HTTP/1.1 302 Found\r\nLocation: http://example.com/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        } else {
            val body = """{"events":[]}"""
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${body.toByteArray().size}\r\nConnection: close\r\n\r\n$body"
        }
        socket.getOutputStream().write(response.toByteArray())
        socket.close()
    }

    private fun readHeaders(socket: Socket): String {
        val input = socket.getInputStream()
        val buffer = StringBuilder()
        while (!buffer.contains("\r\n\r\n")) {
            val next = input.read()
            if (next < 0) break
            buffer.append(next.toChar())
        }
        return buffer.toString()
    }

    private fun json(text: String) = LibraryResponse(200, "application/json", text.toByteArray())
}

private class FakeTransport : LibraryTransport {
    val urls = mutableListOf<String>()
    var handler: (String) -> LibraryResponse = { LibraryResponse(500, "text/plain", ByteArray(0)) }

    override fun get(url: String, readTimeoutMs: Int): LibraryResponse {
        urls += url
        return handler(url)
    }
}
