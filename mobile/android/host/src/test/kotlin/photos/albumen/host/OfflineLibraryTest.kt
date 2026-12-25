// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import photos.albumen.host.lan.ByteCountText
import photos.albumen.host.lan.ConnectionCopy
import photos.albumen.host.lan.LanDiscovery
import photos.albumen.host.lan.LibraryPresence
import photos.albumen.host.lan.LibrarySnapshotStore
import photos.albumen.host.lan.OfflineEdit
import photos.albumen.host.lan.OfflineEditQueue
import photos.albumen.host.lan.ReconnectMachine
import photos.albumen.host.lan.SavedLibrarySnapshot
import photos.albumen.host.lan.ThumbnailDiskCache
import java.io.File

class OfflineLibraryTest {
    @Test
    fun snapshotRoundTrip() {
        val directory = File(System.getProperty("java.io.tmpdir"), "albumen-snap-${System.nanoTime()}")
        directory.mkdirs()
        try {
            assertNull(LibrarySnapshotStore.load(directory))
            val snapshot = SavedLibrarySnapshot(
                1_700_000_000_000,
                "Raid",
                "phone-1",
                "mac-1",
                "http://198.51.100.8:9",
                "{\"v\":1}\n{\"path\":\"a.jpg\",\"name\":\"a.jpg\",\"day\":\"2020-01-02\"}\n",
                "{\"ops\":[]}",
                "{\"albums\":[{\"id\":\"album-1\",\"name\":\"Trip\"}]}",
                "{\"albums\":[]}",
                "{\"places\":[{\"path\":\"a.jpg\",\"name\":\"Bay\",\"latitude\":37.5,\"longitude\":-122.2}]}",
                "{\"clusters\":[{\"id\":\"ada\",\"kind\":\"person\",\"name\":\"Ada\",\"cover_path\":\"a.jpg\",\"members\":[\"a.jpg\"],\"favorite\":false,\"centroid\":[1]}]}",
                "{\"items\":{\"a.jpg\":{\"favorite\":true}}}",
            )
            LibrarySnapshotStore.save(directory, snapshot)
            assertEquals(snapshot, LibrarySnapshotStore.load(directory))
            assertEquals("a.jpg", snapshot.photos().single().path)
            LibrarySnapshotStore.remove(directory)
            assertNull(LibrarySnapshotStore.load(directory))
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test
    fun editQueueMergesAndStaysIdempotent() {
        val queue = OfflineEditQueue()
        queue.enqueue(OfflineEdit.annotation("a.jpg", true, null, null, 10))
        queue.enqueue(OfflineEdit.annotation("a.jpg", true, null, null, 10))
        assertEquals(1, queue.pending().size)

        queue.enqueue(OfflineEdit.annotation("a.jpg", null, 4, null, 20))
        val mark = JSONObject(queue.pending().single().body)
        assertTrue(mark.getBoolean("favorite"))
        assertEquals(4, mark.getInt("rating"))
        assertEquals(20, queue.pending().single().updatedAtMs)

        queue.enqueue(OfflineEdit.annotation("a.jpg", null, 1, null, 5))
        val kept = JSONObject(queue.pending().single().body)
        assertEquals(4, kept.getInt("rating"))
        assertTrue(kept.getBoolean("favorite"))

        queue.enqueue(OfflineEdit("albums", "albums:rename:album-1", "/v1/albums", JSONObject().put("op", "rename").put("id", "album-1").put("name", "First").toString(), 30))
        queue.enqueue(OfflineEdit("albums", "albums:rename:album-1", "/v1/albums", JSONObject().put("op", "rename").put("id", "album-1").put("name", "Later").toString(), 40))
        val rename = queue.pending().first { it.key == "albums:rename:album-1" }
        assertEquals("Later", JSONObject(rename.body).getString("name"))

        queue.enqueue(OfflineEdit("albums", "albums:add:album-1", "/v1/albums", JSONObject().put("op", "add").put("id", "album-1").put("paths", org.json.JSONArray().put("a.jpg")).toString(), 50))
        queue.enqueue(OfflineEdit("albums", "albums:add:album-1", "/v1/albums", JSONObject().put("op", "add").put("id", "album-1").put("paths", org.json.JSONArray().put("b.jpg")).toString(), 60))
        val paths = JSONObject(queue.pending().first { it.key == "albums:add:album-1" }.body).getJSONArray("paths")
        assertEquals("b.jpg", paths.getString(0))
        assertEquals("a.jpg", paths.getString(1))

        val merged = OfflineEditQueue.merge(queue, queue)
        assertEquals(queue.pending(), merged.pending())

        val directory = File(System.getProperty("java.io.tmpdir"), "albumen-edits-${System.nanoTime()}")
        directory.mkdirs()
        try {
            queue.save(directory)
            assertEquals(queue.pending(), OfflineEditQueue.load(directory).pending())
        } finally {
            directory.deleteRecursively()
        }

        val plan = queue.plan(mapOf("a.jpg" to 100L))
        assertFalse(plan.first.any { it.kind == "annotation" })
        assertEquals(listOf("annotation|a.jpg"), plan.second)
        for (id in plan.second) {
            queue.acknowledge(id)
            queue.acknowledge(id)
        }
        assertFalse(queue.pending().any { it.kind == "annotation" })
        assertTrue(queue.pending().any { it.key == "albums:add:album-1" })

        val newer = OfflineEditQueue()
        newer.enqueue(OfflineEdit.annotation("a.jpg", null, null, true, 150))
        val sent = newer.plan(mapOf("a.jpg" to 100L)).first
        assertEquals(1, sent.size)
        assertTrue(JSONObject(sent.single().body).getBoolean("flagged"))
    }

    @Test
    fun reconnectShowsTheSavedLibraryAndThenComesOnline() {
        val machine = ReconnectMachine()
        val launch = machine.launch(true, true)
        assertFalse(launch.showsBlockingError)
        assertEquals(LibraryPresence.ShowingCache, launch.presence)
        assertEquals(ConnectionCopy.connecting, launch.pill)
        assertEquals(0.0, launch.delaySeconds, 0.0)

        val offline = machine.unreachable()
        assertFalse(offline.showsBlockingError)
        assertEquals(LibraryPresence.ShowingCache, offline.presence)
        assertEquals(ConnectionCopy.offline, offline.pill)
        assertEquals(1.0, offline.delaySeconds, 0.0)

        val again = machine.unreachable()
        assertFalse(again.showsBlockingError)
        assertEquals(2.0, again.delaySeconds, 0.0)

        val wake = machine.wake()
        assertEquals(0.0, wake.delaySeconds, 0.0)
        assertFalse(wake.showsBlockingError)
        assertEquals(LibraryPresence.ShowingCache, wake.presence)

        val online = machine.reached()
        assertEquals(LibraryPresence.Online, online.presence)
        assertFalse(online.showsBlockingError)
        assertEquals("", online.pill)

        val first = ReconnectMachine()
        val welcome = first.launch(false, false)
        assertEquals(LibraryPresence.LocalPhotos, welcome.presence)
        assertFalse(welcome.showsBlockingError)
        assertEquals("", welcome.pill)

        val empty = ReconnectMachine()
        empty.launch(true, false)
        val looking = empty.unreachable()
        assertFalse(looking.showsBlockingError)
        assertEquals(LibraryPresence.Connecting, looking.presence)
        assertEquals(ConnectionCopy.looking, looking.pill)
    }

    @Test
    fun thumbnailCacheEvictsTheLeastRecentlyUsed() {
        val directory = File(System.getProperty("java.io.tmpdir"), "albumen-thumbs-${System.nanoTime()}")
        directory.mkdirs()
        try {
            val cache = ThumbnailDiskCache(10)
            cache.store("a", "aaaa".toByteArray(), 1, directory)
            cache.store("b", "bbbb".toByteArray(), 2, directory)
            cache.read("a", 3, directory)
            cache.store("c", "cccc".toByteArray(), 4, directory)
            assertTrue(cache.totalBytes <= 10)
            assertNull(cache.read("b", 5, directory))
            assertTrue(cache.read("a", 6, directory) != null)
            cache.store("full:a.jpg", "0123456789".toByteArray(), 7, directory)
            assertTrue(cache.originalIds().contains("a.jpg"))
            val loaded = ThumbnailDiskCache.load(directory, 10)
            assertEquals(cache.totalBytes, loaded.totalBytes)
            assertEquals("512 B", ByteCountText.line(512))
            assertTrue(ByteCountText.line(2048).contains("KB"))
        } finally {
            directory.deleteRecursively()
        }
    }

    @Test
    fun discoveryMatchesTheMac() {
        assertEquals("http://Mac.local:47821", LanDiscovery.baseUrl("Mac.local.", 47821))
        assertEquals("", LanDiscovery.baseUrl("", 9))
        assertTrue(LanDiscovery.accept("mac-1", "mac-1"))
        assertFalse(LanDiscovery.accept("other", "mac-1"))
        assertFalse(LanDiscovery.accept("", "mac-1"))
        assertEquals("_albumen._tcp", LanDiscovery.SERVICE_NAME)
    }
}
