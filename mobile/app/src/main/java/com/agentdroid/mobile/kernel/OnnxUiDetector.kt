package com.agentdroid.mobile.kernel

import ai.onnxruntime.OnnxTensor
import ai.onnxruntime.OrtEnvironment
import ai.onnxruntime.OrtSession
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import java.io.File
import java.nio.FloatBuffer
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Optional on-device YOLOv8 UI/icon detector via ONNX Runtime.
 *
 * The OmniParser `icon_detect` weights are AGPL-3.0 and are not bundled. Install
 * them explicitly with `mobile/scripts/fetch-icon-detect.sh`, or place an ONNX
 * model at `filesDir/models/icon_detect.onnx`. Without a model, tier 2 still
 * runs on-device OCR and simply reports `not_installed` for CNN icons.
 *
 * Uses 640x640 letterboxed RGB input matching standard YOLOv8 inference.
 */
object OnnxUiDetector {
    private const val MODEL_ASSET = "icon_detect.onnx"
    private const val MODEL_FILE = "models/icon_detect.onnx"
    private const val INPUT_SIZE = 640

    @Volatile
    private var env: OrtEnvironment? = null

    @Volatile
    private var session: OrtSession? = null

    @Volatile
    var lastStatus: String = "uninitialized"
        private set

    private fun loadModelBytes(context: Context): ByteArray? {
        val external = File(context.filesDir, MODEL_FILE)
        if (external.isFile) {
            return runCatching { external.readBytes() }.getOrNull()
        }
        return runCatching {
            context.assets.open(MODEL_ASSET).use { it.readBytes() }
        }.getOrNull()
    }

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
                try {
                    val modelBytes = loadModelBytes(context)
                    if (modelBytes == null) {
                        lastStatus = "not_installed"
                        return@synchronized null
                    }
                    val ortEnv = OrtEnvironment.getEnvironment()
                    val opts = OrtSession.SessionOptions().apply {
                        setIntraOpNumThreads(2)
                        setOptimizationLevel(OrtSession.SessionOptions.OptLevel.BASIC_OPT)
                    }
                    val ortSession = ortEnv.createSession(modelBytes, opts)
                    env = ortEnv
                    session = ortSession
                    lastStatus = "loaded(${modelBytes.size}B)"
                    ortEnv to ortSession
                } catch (t: Throwable) {
                    lastStatus = "load_err:${t.javaClass.simpleName}:${t.message}"
                    null
                }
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
        return try {
            val safeW = max(1, bmp.width)
            val safeH = max(1, bmp.height)
            val scale = min(INPUT_SIZE.toFloat() / safeW.toFloat(), INPUT_SIZE.toFloat() / safeH.toFloat())
            val newW = (safeW * scale).roundToInt().coerceIn(1, INPUT_SIZE)
            val newH = (safeH * scale).roundToInt().coerceIn(1, INPUT_SIZE)
            val padX = (INPUT_SIZE - newW) / 2f
            val padY = (INPUT_SIZE - newH) / 2f

            val letterbox = Bitmap.createBitmap(INPUT_SIZE, INPUT_SIZE, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(letterbox)
            canvas.drawColor(Color.rgb(114, 114, 114))
            val scaled = Bitmap.createScaledBitmap(bmp, newW, newH, true)
            canvas.drawBitmap(scaled, padX, padY, null)
            scaled.recycle()

            val pixels = IntArray(INPUT_SIZE * INPUT_SIZE)
            letterbox.getPixels(pixels, 0, INPUT_SIZE, 0, 0, INPUT_SIZE, INPUT_SIZE)
            letterbox.recycle()

            val planeSize = INPUT_SIZE * INPUT_SIZE
            val buf = FloatBuffer.allocate(3 * planeSize)
            val arr = buf.array()
            for (i in 0 until planeSize) {
                val c = pixels[i]
                arr[i] = ((c shr 16) and 0xFF) / 255.0f
                arr[planeSize + i] = ((c shr 8) and 0xFF) / 255.0f
                arr[2 * planeSize + i] = (c and 0xFF) / 255.0f
            }

            val inputName = ortSession.inputNames.firstOrNull() ?: return emptyList()
            val shape = longArrayOf(1L, 3L, INPUT_SIZE.toLong(), INPUT_SIZE.toLong())
            OnnxTensor.createTensor(ortEnv, buf, shape).use { tensor ->
                ortSession.run(mapOf(inputName to tensor)).use { results ->
                    val outTensor = results[0]
                    val outShape = (outTensor.info as? ai.onnxruntime.TensorInfo)?.shape?.joinToString("x") ?: "?"
                    val rawOut = outTensor.value
                    // Decode in letterbox 640x640 coordinates first, then unpad to screen coordinates
                    val letterboxNodes = Tier2VisionEngine.decodeYoloOutput(
                        rawOut = rawOut,
                        inputW = INPUT_SIZE,
                        inputH = INPUT_SIZE,
                        screenW = INPUT_SIZE,
                        screenH = INPUT_SIZE,
                        existingBoxes = emptyList(),
                        startId = startId,
                        maxIcons = maxIcons * 2,
                        confThreshold = 0.20f,
                    )
                    val mapped = letterboxNodes.mapNotNull { n ->
                        val l = (((n.bounds.left - padX) / newW.toFloat()) * screenW).toInt().coerceIn(0, screenW)
                        val t = (((n.bounds.top - padY) / newH.toFloat()) * screenH).toInt().coerceIn(0, screenH)
                        val r = (((n.bounds.right - padX) / newW.toFloat()) * screenW).toInt().coerceIn(l + 1, screenW)
                        val b = (((n.bounds.bottom - padY) / newH.toFloat()) * screenH).toInt().coerceIn(t + 1, screenH)
                        val bounds = NodeBounds(l, t, r, b)
                        if (bounds.width < 12 || bounds.height < 12) return@mapNotNull null
                        val overlaps = existingBoxes.any { ex ->
                            val ix = max(0, min(ex.right, bounds.right) - max(ex.left, bounds.left))
                            val iy = max(0, min(ex.bottom, bounds.bottom) - max(ex.top, bounds.top))
                            val inter = (ix * iy).toFloat()
                            val union = (ex.width * ex.height + bounds.width * bounds.height).toFloat() - inter
                            union > 0f && (inter / union) > 0.40f
                        }
                        if (overlaps) null else n.copy(bounds = bounds)
                    }.take(maxIcons)
                    lastStatus = "ok:out=$outShape,raw=${letterboxNodes.size},kept=${mapped.size}"
                    mapped
                }
            }
        } catch (t: Throwable) {
            lastStatus = "run_err:${t.javaClass.simpleName}:${t.message}"
            emptyList()
        }
    }
}
