// SPDX-License-Identifier: Apache-2.0

package photos.albumen.host

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import photos.albumen.host.lan.LanCodec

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
}
