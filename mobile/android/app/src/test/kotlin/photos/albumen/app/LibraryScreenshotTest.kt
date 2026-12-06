// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.graphics.Bitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onRoot
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [33], qualifiers = "w411dp-h800dp")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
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
                    EventGrid(
                        events = events,
                        imageFor = { image },
                        onOpen = {},
                        hasMore = false,
                        loading = false,
                        onNearEnd = {},
                    )
                }
            }
        }
        compose.waitForIdle()
        val shot = compose.onRoot().captureToImage()
        val pixels = shot.toPixelMap()
        var white = 0
        var grey = 0
        val argb = IntArray(pixels.width * pixels.height)
        var index = 0
        for (y in 0 until pixels.height) {
            for (x in 0 until pixels.width) {
                val color = pixels[x, y]
                val r = (color.red * 255).toInt().coerceIn(0, 255)
                val g = (color.green * 255).toInt().coerceIn(0, 255)
                val b = (color.blue * 255).toInt().coerceIn(0, 255)
                val a = (color.alpha * 255).toInt().coerceIn(0, 255)
                if (r > 230 && g > 230 && b > 230) white += 1
                if (r in 160..220 && g in 160..220 && b in 160..220) grey += 1
                argb[index++] = (a shl 24) or (r shl 16) or (g shl 8) or b
            }
        }
        assertTrue("white text pixels $white in ${pixels.width}x${pixels.height}", white > 20)
        assertTrue("grey thumbnail pixels $grey", grey > 20)
        val out = Bitmap.createBitmap(pixels.width, pixels.height, Bitmap.Config.ARGB_8888)
        out.setPixels(argb, 0, pixels.width, 0, 0, pixels.width, pixels.height)
        val file = File("/opt/cursor/artifacts/albumen-android-library.png")
        file.parentFile?.mkdirs()
        file.outputStream().use { out.compress(Bitmap.CompressFormat.PNG, 100, it) }
        assertTrue(file.isFile)
        assertTrue(file.length() > 1000)
    }
}
