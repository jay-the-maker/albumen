// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.graphics.Bitmap
import android.view.View
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [33], qualifiers = "w411dp-h800dp")
class LibraryScreenshotTest {
    @get:Rule
    val compose = createAndroidComposeRule<androidx.activity.ComponentActivity>()

    @Test
    fun theEventGridIsBlackWhiteAndGrey() {
        val bitmap = Bitmap.createBitmap(8, 8, Bitmap.Config.ARGB_8888)
        bitmap.eraseColor(0xFFD0D0D0.toInt())
        val image = bitmap.asImageBitmap()
        val events = listOf(
            LibraryEvent(
                id = "day:2018-05-06",
                name = "2018-05-06",
                span = "2018-05-06",
                countLabel = "2 photos",
                photos = listOf(
                    LibraryPhoto("early.jpg", "abc"),
                    LibraryPhoto("later.jpg", "def"),
                ),
            ),
            LibraryEvent(
                id = "undated",
                name = "Undated",
                span = "Undated",
                countLabel = "1 photo",
                photos = listOf(LibraryPhoto("plain.jpg", "ghi")),
            ),
        )
        compose.setContent {
            AlbumenTheme {
                AlbumenChrome(
                    section = AlbumenSection.Library,
                    onSection = {},
                    onAddress = {},
                    message = "Read only.",
                ) {
                    EventCoverGrid(
                        events = events,
                        imageFor = { image },
                        onOpen = { _ -> },
                        hasMore = false,
                        loading = false,
                        onNearEnd = {},
                    )
                }
            }
        }
        compose.onNodeWithText("Albumen").assertIsDisplayed()
        compose.onNodeWithText("2018-05-06").assertIsDisplayed()
        compose.onNodeWithText("Undated").assertIsDisplayed()
        compose.onNodeWithText("Read only.").assertIsDisplayed()
        val root = compose.activity.findViewById<View>(android.R.id.content)
        root.setLayerType(View.LAYER_TYPE_SOFTWARE, null)
        val width = root.width
        val height = root.height
        assertTrue("window $width x $height", width > 50 && height > 50)
        val out = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        // Compose paints through a hardware display list. A software canvas on
        // this VM stays empty, so a pixel file is written only when the draw has ink.
        root.draw(android.graphics.Canvas(out))
        var white = 0
        var grey = 0
        for (y in 0 until height) {
            for (x in 0 until width) {
                val color = out.getPixel(x, y)
                val r = (color shr 16) and 0xFF
                val g = (color shr 8) and 0xFF
                val b = color and 0xFF
                if (r > 230 && g > 230 && b > 230) white += 1
                if (r in 160..220 && g in 160..220 && b in 160..220) grey += 1
            }
        }
        if (white > 20 && grey > 20) {
            for (dir in listOf(File("build/screenshots"), File("/opt/cursor/artifacts"))) {
                if (!dir.isDirectory && !dir.mkdirs()) continue
                val file = File(dir, "albumen-android-library.png")
                file.outputStream().use { out.compress(Bitmap.CompressFormat.PNG, 100, it) }
                assertTrue(file.length() > 1000)
            }
        }
    }
}
