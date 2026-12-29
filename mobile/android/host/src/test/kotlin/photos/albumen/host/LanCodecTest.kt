// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import photos.albumen.host.lan.LanCodec
import java.io.File
import java.security.MessageDigest

class LanCodecTest {
    @Test
    fun pairingLinkAndAndroidRegistration() {
        val offer = LanCodec.parsePairLink(
            "albumen://pair?v=1&n=Studio%20Mac&t=code-1&u=http%3A%2F%2F192.0.2.8%3A9",
        )
        assertEquals("Studio Mac", offer?.libraryName)
        assertEquals("code-1", offer?.token)
        assertEquals("http://192.0.2.8:9", offer?.baseUrl)
        val manual = LanCodec.manualOffer("192.0.2.8", 9, "123456")
        assertEquals("http://192.0.2.8:9", manual?.baseUrl)
        assertEquals("123456", manual?.token)
        assertEquals("SM-F926U", LanCodec.deviceName("SM-F926U", ""))
        assertEquals("Fold", LanCodec.deviceName("SM-F926U", "Fold"))
        val id = LanCodec.clientId("  Phone-1  ")
        assertEquals(id, LanCodec.clientId(id))
        val body = JSONObject(LanCodec.pairBody("code-1", "SM-F926U", "phone-1"))
        assertEquals("android", body.getString("device_type"))
        assertEquals("phone-1", body.getString("client_id"))
        assertEquals("SM-F926U", body.getString("device_name"))
        assertTrue(body.getJSONObject("roles").getBoolean("viewer"))
        val paired = LanCodec.pairedLibrary(
            "http://192.0.2.8:9",
            """{"device_id":"dev-1","token":"bearer","library_name":"Studio Mac","device_type":"android"}""",
        )
        assertEquals("dev-1", paired?.deviceId)
        assertEquals("bearer", paired?.token)
    }

    @Test
    fun photosMediaTypesPlacesPeopleAndDevices() {
        val catalog = LanCodec.catalog(
            """
            {"v":1,"count":2}
            {"path":"2020/a.jpg","name":"a.jpg","day":"2020-05-20"}
            {"path":"clip.mov","name":"clip.mov","day":"2020-05-21","kind":"video","media_types":["videos"]}
            """.trimIndent(),
        )
        assertEquals(2, catalog.size)
        assertEquals("photo", catalog[0].kind)
        assertEquals(listOf("videos"), catalog[1].mediaTypes)
        val page = LanCodec.photoPage(
            """{"media_type":"raw","count":1,"photos":[{"path":"shot.dng","name":"shot.dng","day":"2020-06-01","kind":"photo","media_types":["raw"]}]}""",
        )
        assertEquals("shot.dng", page.single().path)
        assertEquals(3, LanCodec.mediaCounts("""{"videos":3,"raw":0,"screenshots":1}""")["videos"])
        val places = LanCodec.places(
            """{"count":1,"places":[{"path":"2020/a.jpg","name":"Bay","latitude":37.5,"longitude":-122.2}]}""",
        )
        assertEquals("Bay", places.single().title)
        val people = LanCodec.people(
            """{"clusters":[{"id":"ada","kind":"person","name":"Ada","cover_path":"a.jpg","members":["a.jpg","b.jpg"],"favorite":true,"centroid":[1,0]}],"rejected_merge_pairs":["ada|sam"]}""",
        )
        assertEquals("Ada", people.single().name)
        assertTrue(people.single().favorite)
        assertEquals(setOf("ada|sam"), LanCodec.rejectedPairs("""{"rejected_merge_pairs":["ada|sam"]}"""))
        val hints = LanCodec.mergeHints(
            listOf(people.single(), people.single().copy(id = "again", name = "", centroid = listOf(0.9, 0.1))),
            emptySet(),
        )
        assertEquals("ada", hints.single().leftId)
        val board = LanCodec.devices(
            """{"device":{"device_id":"mac","device_name":"Studio Mac","device_type":"mac","roles":{"archive":true,"source":false,"viewer":true}},"devices":[{"device_id":"phone","device_name":"SM-F926U","device_type":"android","roles":{"archive":false,"source":true,"viewer":true}}]}""",
        )
        assertEquals("android", board?.paired?.single()?.type)
        assertTrue(board?.host?.archive == true)
        val check = JSONObject(LanCodec.originalsCheckBody(listOf("AbC")))
        assertEquals("abc", check.getJSONArray("sha256").getString(0))
        assertEquals(setOf("abc"), LanCodec.presentHashes("""{"present":["AbC"]}"""))
        assertEquals(
            setOf("2020/a.jpg"),
            LanCodec.favoritePaths("""{"items":{"2020/a.jpg":{"favorite":true,"rating":4},"2020/b.jpg":{"favorite":false}}}"""),
        )
        val roles = JSONObject(LanCodec.rolesBody("phone", false, true, true, "Fold"))
        assertEquals("android", roles.getString("device_type"))
        assertFalse(roles.getJSONObject("roles").getBoolean("archive"))
    }

    @Test
    fun sharedLanContractFixtures() {
        val root = File(System.getProperty("albumen.lan.contract") ?: error("albumen.lan.contract is unset"))
        fun text(name: String) = File(root, name).readText()
        fun bytes(name: String) = File(root, name).readBytes()

        val page = LanCodec.photoPage(text("photos.raw.response.json"))
        assertEquals("shot.dng", page.single().path)
        assertEquals("photo", page.single().kind)
        assertEquals(listOf("raw"), page.single().mediaTypes)

        val places = LanCodec.places(text("places.response.json"))
        assertEquals(listOf("a.jpg", "shot.dng"), places.map { it.title })
        assertEquals(listOf("2020/a.jpg", "shot.dng"), places.map { it.paths.single() })

        val people = LanCodec.people(text("people.response.json"))
        assertEquals("Ada", people.single().name)
        assertTrue(people.single().favorite)
        assertEquals(listOf("2020/a.jpg", "shot.dng"), people.single().members)
        assertEquals(setOf("ada|sam"), LanCodec.rejectedPairs(text("people.response.json")))

        val counts = LanCodec.mediaCounts(text("media-types.response.json"))
        assertEquals(1, counts["raw"])
        assertEquals(1, counts["videos"])
        assertEquals(0, counts["panoramas"])
        assertEquals(0, counts["spatial"])
        assertEquals(9, counts.size)
        assertEquals("Spatial", LanCodec.mediaTitle("spatial"))

        assertEquals(
            setOf("2020/a.jpg"),
            LanCodec.favoritePaths(text("annotations.response.json")),
        )
        val mark = JSONObject(text("annotations.request.json"))
        assertEquals("clip.mov", mark.getString("path"))
        assertEquals(5, mark.getInt("rating"))

        val stored = LanCodec.storedOriginal(text("originals.response.json"))
        assertEquals("stored", stored?.status)
        assertEquals("undated/note.bin", stored?.storedPath)
        assertEquals(27, stored?.bytes)
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes("original.bin"))
        val hex = digest.joinToString("") { "%02x".format(it) }
        assertEquals(hex, stored?.sha256)
        assertEquals(setOf(hex), LanCodec.presentHashes(text("originals-check.response.json")))

        val paired = LanCodec.pairedLibrary("http://192.0.2.8:9", text("pair.response.json"))
        assertEquals("Family", paired?.libraryName)
        assertEquals("dev-contract", paired?.deviceId)
        assertEquals("bearer-contract", paired?.token)
        assertEquals("android", paired?.deviceType)
        assertEquals("studio-mac", paired?.hostId)

        val board = LanCodec.devices(text("devices.response.json"))
        assertEquals("Studio", board?.host?.name)
        assertEquals("mac", board?.host?.type)
        assertTrue(board?.host?.archive == true)
        assertEquals("Pixel Fold", board?.paired?.single()?.name)
        assertEquals("android", board?.paired?.single()?.type)
        assertTrue(board?.paired?.single()?.source == true)
    }
}
