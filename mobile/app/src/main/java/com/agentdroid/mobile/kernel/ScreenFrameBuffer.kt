package com.agentdroid.mobile.kernel

import android.graphics.Bitmap
import java.io.ByteArrayOutputStream
import java.util.concurrent.atomic.AtomicReference

/**
 * Thread-safe zero-cooldown ring buffer fed by LiveStreamService (MediaProjection).
 * When active, Tier 2 OCR/CNN and /screenshot read the latest frame in 0 ms without
 * hitting AccessibilityService.takeScreenshot() rate limits.
 */
object ScreenFrameBuffer {
    data class Frame(
        val bitmap: Bitmap,
        val timestampMs: Long,
        val screenWidth: Int,
        val screenHeight: Int,
    )

    private val latest = AtomicReference<Frame?>(null)

    @Volatile
    var isActive: Boolean = false

    fun update(bmp: Bitmap, screenW: Int, screenH: Int) {
        val copy = bmp.copy(Bitmap.Config.ARGB_8888, false) ?: return
        val prev = latest.getAndSet(Frame(copy, System.currentTimeMillis(), screenW, screenH))
        if (prev != null) {
            synchronized(prev) {
                if (!prev.bitmap.isRecycled) prev.bitmap.recycle()
            }
        }
    }

    fun clear() {
        isActive = false
        val prev = latest.getAndSet(null)
        if (prev != null) {
            synchronized(prev) {
                if (!prev.bitmap.isRecycled) prev.bitmap.recycle()
            }
        }
    }

    fun latestBitmap(maxWidth: Int = 720, mutable: Boolean = false, maxAgeMs: Long = 2000L): Bitmap? {
        if (!isActive) return null
        val f = latest.get() ?: return null
        if (System.currentTimeMillis() - f.timestampMs > maxAgeMs || f.bitmap.isRecycled) return null
        return synchronized(f) {
            if (f.bitmap.isRecycled) return null
            if (f.bitmap.width > maxWidth && maxWidth > 0) {
                val targetH = ((f.bitmap.height.toFloat() / f.bitmap.width.toFloat()) * maxWidth).toInt().coerceAtLeast(1)
                val scaled = Bitmap.createScaledBitmap(f.bitmap, maxWidth, targetH, true)
                if (mutable && !scaled.isMutable) {
                    scaled.copy(Bitmap.Config.ARGB_8888, true).also { scaled.recycle() }
                } else {
                    scaled
                }
            } else {
                f.bitmap.copy(Bitmap.Config.ARGB_8888, mutable)
            }
        }
    }

    fun latestJpeg(maxWidth: Int = 720, quality: Int = 70): Triple<ByteArray, Int, Int>? {
        if (!isActive) return null
        val f = latest.get() ?: return null
        if (f.bitmap.isRecycled) return null
        val bmp = latestBitmap(maxWidth = maxWidth, mutable = false) ?: return null
        return try {
            val out = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.JPEG, quality.coerceIn(30, 95), out)
            Triple(out.toByteArray(), f.screenWidth, f.screenHeight)
        } finally {
            bmp.recycle()
        }
    }
}
