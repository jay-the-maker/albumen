// SPDX-License-Identifier: Apache-2.0

package photos.albumen.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import androidx.exifinterface.media.ExifInterface
import java.io.ByteArrayInputStream
import java.io.IOException

/**
 * Longest-edge sample for a display bitmap. The bytes on the library host
 * stay as they were. This bitmap is only for the screen.
 */
fun sampleSize(width: Int, height: Int, edge: Int): Int {
    if (width < 1 || height < 1 || edge < 1) return 1
    var sample = 1
    while (width / (sample * 2) >= edge && height / (sample * 2) >= edge) {
        sample *= 2
    }
    return sample
}

fun decodePreview(bytes: ByteArray, edge: Int): Bitmap? {
    if (bytes.isEmpty() || edge < 1) return null
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    val sample = if (bounds.outWidth > 0 && bounds.outHeight > 0) {
        sampleSize(bounds.outWidth, bounds.outHeight, edge)
    } else {
        1
    }
    val decoded = BitmapFactory.decodeByteArray(
        bytes,
        0,
        bytes.size,
        BitmapFactory.Options().apply { inSampleSize = sample },
    ) ?: return null
    val orientation = try {
        ExifInterface(ByteArrayInputStream(bytes)).getAttributeInt(
            ExifInterface.TAG_ORIENTATION,
            ExifInterface.ORIENTATION_NORMAL,
        )
    } catch (error: IOException) {
        ExifInterface.ORIENTATION_NORMAL
    }
    return orient(decoded, orientation)
}

fun orient(bitmap: Bitmap, orientation: Int): Bitmap {
    val matrix = Matrix()
    when (orientation) {
        ExifInterface.ORIENTATION_ROTATE_90 -> matrix.postRotate(90f)
        ExifInterface.ORIENTATION_ROTATE_180 -> matrix.postRotate(180f)
        ExifInterface.ORIENTATION_ROTATE_270 -> matrix.postRotate(270f)
        ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.preScale(-1f, 1f)
        ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.preScale(1f, -1f)
        ExifInterface.ORIENTATION_TRANSPOSE -> {
            matrix.postRotate(90f)
            matrix.preScale(-1f, 1f)
        }
        ExifInterface.ORIENTATION_TRANSVERSE -> {
            matrix.postRotate(270f)
            matrix.preScale(-1f, 1f)
        }
        else -> return bitmap
    }
    val turned = Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
    if (turned != bitmap) bitmap.recycle()
    return turned
}
