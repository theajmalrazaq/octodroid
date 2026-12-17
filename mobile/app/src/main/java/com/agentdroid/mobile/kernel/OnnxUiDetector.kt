package com.agentdroid.mobile.kernel

import ai.onnxruntime.OnnxTensor
import ai.onnxruntime.OrtEnvironment
import ai.onnxruntime.OrtSession
import android.content.Context
import android.graphics.Bitmap
import java.nio.FloatBuffer
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * On-device YOLOv8 (OmniParser icon_detect INT8, 3.23 MB) UI/icon detector via ONNX Runtime.
 * Detects unlabeled buttons, icons, and interactive regions on games, Flutter, and <canvas>.
 */
object OnnxUiDetector {
    private const val MODEL_ASSET = "icon_detect_int8.onnx"
    private const val MAX_SIDE = 640
    private const val STRIDE = 16

    @Volatile
    private var env: OrtEnvironment? = null

    @Volatile
    private var session: OrtSession? = null

    private fun getOrLoadSession(context: Context): Pair<OrtEnvironment, OrtSession>? {
        val existingEnv = env
        val existingSession = session
        if (existingEnv != null && existingSession != null) {
            return existingEnv to existingSession
        }
        return synchronized(this) {
            if (env != null && session != null) {
                env!! to session!!
            } else {
                runCatching {
                    val ortEnv = OrtEnvironment.getEnvironment()
                    val modelBytes = context.assets.open(MODEL_ASSET).use { it.readBytes() }
                    val opts = OrtSession.SessionOptions().apply {
                        setIntraOpNumThreads(2)
                        setOptimizationLevel(OrtSession.SessionOptions.OptLevel.ALL_OPT)
                    }
                    val ortSession = ortEnv.createSession(modelBytes, opts)
                    env = ortEnv
                    session = ortSession
                    ortEnv to ortSession
                }.getOrNull()
            }
        }
    }

    fun detectIcons(
        context: Context,
        bmp: Bitmap,
        screenW: Int,
        screenH: Int,
        existingBoxes: List<NodeBounds>,
        startId: Int,
        maxIcons: Int = 24,
    ): List<UiNode> {
        val (ortEnv, ortSession) = getOrLoadSession(context) ?: return emptyList()
        val (inW, inH) = computeInputDims(bmp.width, bmp.height)
        val resized = if (bmp.width == inW && bmp.height == inH) {
            bmp
        } else {
            Bitmap.createScaledBitmap(bmp, inW, inH, true)
        }
        val pixels = IntArray(inW * inH)
        resized.getPixels(pixels, 0, inW, 0, 0, inW, inH)
        if (resized !== bmp) resized.recycle()

        val planeSize = inW * inH
        val buf = FloatBuffer.allocate(3 * planeSize)
        val arr = buf.array()
        for (i in 0 until planeSize) {
            val c = pixels[i]
            arr[i] = ((c shr 16) and 0xFF) / 255.0f
            arr[planeSize + i] = ((c shr 8) and 0xFF) / 255.0f
            arr[2 * planeSize + i] = (c and 0xFF) / 255.0f
        }

        val inputName = ortSession.inputNames.firstOrNull() ?: return emptyList()
        val shape = longArrayOf(1L, 3L, inH.toLong(), inW.toLong())
        return OnnxTensor.createTensor(ortEnv, buf, shape).use { tensor ->
            ortSession.run(mapOf(inputName to tensor)).use { results ->
                val rawOut = results[0].value
                Tier2VisionEngine.decodeYoloOutput(
                    rawOut = rawOut,
                    inputW = inW,
                    inputH = inH,
                    screenW = screenW,
                    screenH = screenH,
                    existingBoxes = existingBoxes,
                    startId = startId,
                    maxIcons = maxIcons,
                )
            }
        }
    }

    private fun computeInputDims(w: Int, h: Int): Pair<Int, Int> {
        val safeW = max(1, w)
        val safeH = max(1, h)
        val scale = MAX_SIDE.toFloat() / max(safeW, safeH).toFloat()
        val rw = (((safeW * scale) / STRIDE).roundToInt().coerceAtLeast(1)) * STRIDE
        val rh = (((safeH * scale) / STRIDE).roundToInt().coerceAtLeast(1)) * STRIDE
        return rw to rh
    }
}
