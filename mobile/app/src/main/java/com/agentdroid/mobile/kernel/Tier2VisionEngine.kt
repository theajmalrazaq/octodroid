package com.agentdroid.mobile.kernel

import android.graphics.Bitmap
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * Tier 2 on-device vision perception:
 * - Decides when Tier 1 AccessibilityNodeInfo is sparse/opaque (games, Flutter, WebView/canvas).
 * - Runs fast on-device ML Kit OCR + lightweight gradient/connected-component region detection.
 * - Computes tiny grayscale frame deltas so <canvas> / WebView loads can settle visually.
 */
object Tier2VisionEngine {

    private val recognizer by lazy {
        TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS)
    }

    /**
     * Pure JVM-testable heuristic: returns true when Tier 1 A11y tree is missing actionable
     * content (e.g. games, custom canvas, Flutter, or unexposed WebView).
     */
    fun isOpaqueOrSparse(snapshot: ScreenSnapshot): Boolean {
        val nodes = snapshot.nodes
        if (nodes.isEmpty()) return true
        val contentNodes = nodes.count {
            (it.label.isNotBlank() || it.desc.isNotBlank() || it.editable) &&
                !it.resId.endsWith("clock") &&
                !it.resId.endsWith("network_speed_contentview")
        }
        val hasCanvasOrWebView = nodes.any {
            it.cls.contains("WebView", ignoreCase = true) ||
                it.cls.contains("SurfaceView", ignoreCase = true) ||
                it.cls.contains("GLSurfaceView", ignoreCase = true) ||
                it.cls.contains("FlutterView", ignoreCase = true)
        }
        if (hasCanvasOrWebView && contentNodes <= 6) return true
        return contentNodes <= 2
    }

    /**
     * Pure JVM-testable normalized L1 frame difference in [0.0, 1.0].
     */
    fun computeLumaDelta(prev: ByteArray, next: ByteArray): Float {
        val n = min(prev.size, next.size)
        if (n == 0) return 0f
        var diffSum = 0L
        for (i in 0 until n) {
            diffSum += abs((prev[i].toInt() and 0xFF) - (next[i].toInt() and 0xFF))
        }
        return diffSum.toFloat() / (n.toFloat() * 255f)
    }

    /**
     * Pure JVM-testable fast connected-component detector over an edge/contrast binary grid.
     * Finds prominent visual UI/icon regions not already covered by A11y or OCR boxes.
     */
    fun extractVisualBoxesFromLuma(
        luma: ByteArray,
        gridW: Int,
        gridH: Int,
        screenW: Int,
        screenH: Int,
        existingBoxes: List<NodeBounds>,
        startId: Int,
        maxBoxes: Int = 12,
    ): List<UiNode> {
        if (gridW < 8 || gridH < 8 || luma.size < gridW * gridH) return emptyList()
        val edge = BooleanArray(gridW * gridH)
        for (y in 1 until gridH - 1) {
            val row = y * gridW
            for (x in 1 until gridW - 1) {
                val idx = row + x
                val gx = abs((luma[idx + 1].toInt() and 0xFF) - (luma[idx - 1].toInt() and 0xFF))
                val gy = abs((luma[idx + gridW].toInt() and 0xFF) - (luma[idx - gridW].toInt() and 0xFF))
                if (gx + gy >= 48) {
                    edge[idx] = true
                }
            }
        }

        val visited = BooleanArray(gridW * gridH)
        val queue = IntArray(gridW * gridH)
        val candidates = mutableListOf<Pair<Int, NodeBounds>>()
        val sx = screenW.toFloat() / gridW.toFloat()
        val sy = screenH.toFloat() / gridH.toFloat()

        for (y in 2 until gridH - 2) {
            for (x in 2 until gridW - 2) {
                val start = y * gridW + x
                if (!edge[start] || visited[start]) continue
                var head = 0
                var tail = 0
                queue[tail++] = start
                visited[start] = true
                var minX = x
                var maxX = x
                var minY = y
                var maxY = y
                var count = 0

                while (head < tail) {
                    val cur = queue[head++]
                    val cx = cur % gridW
                    val cy = cur / gridW
                    count++
                    if (cx < minX) minX = cx
                    if (cx > maxX) maxX = cx
                    if (cy < minY) minY = cy
                    if (cy > maxY) maxY = cy

                    for (dy in -1..1) {
                        val ny = cy + dy
                        if (ny < 1 || ny >= gridH - 1) continue
                        for (dx in -1..1) {
                            val nx = cx + dx
                            if (nx < 1 || nx >= gridW - 1) continue
                            val nIdx = ny * gridW + nx
                            if (!visited[nIdx] && edge[nIdx]) {
                                visited[nIdx] = true
                                queue[tail++] = nIdx
                            }
                        }
                    }
                }

                val bw = maxX - minX + 1
                val bh = maxY - minY + 1
                if (count < 10 || bw < 4 || bh < 4) continue
                if (bw > gridW * 0.85f && bh > gridH * 0.85f) continue

                val bounds = NodeBounds(
                    left = (minX * sx).toInt(),
                    top = (minY * sy).toInt(),
                    right = ((maxX + 1) * sx).toInt(),
                    bottom = ((maxY + 1) * sy).toInt(),
                )
                val overlaps = existingBoxes.any { ex ->
                    val ix = max(0, min(ex.right, bounds.right) - max(ex.left, bounds.left))
                    val iy = max(0, min(ex.bottom, bounds.bottom) - max(ex.top, bounds.top))
                    val inter = ix * iy
                    val area = max(1, bounds.width * bounds.height)
                    inter > area * 0.45f
                }
                if (!overlaps) {
                    candidates += (bounds.width * bounds.height) to bounds
                }
            }
        }

        var nextId = startId
        return candidates
            .sortedByDescending { it.first }
            .take(maxBoxes)
            .map { (_, b) ->
                UiNode(
                    id = nextId++,
                    cls = "VisualBox",
                    label = "",
                    desc = "Visual region",
                    resId = "",
                    bounds = b,
                    clickable = true,
                )
            }
    }

    fun downscaleLuma(bmp: Bitmap, targetW: Int = 96, targetH: Int = 208): ByteArray {
        val small = Bitmap.createScaledBitmap(bmp, targetW, targetH, true)
        val pixels = IntArray(targetW * targetH)
        small.getPixels(pixels, 0, targetW, 0, 0, targetW, targetH)
        if (small !== bmp) small.recycle()
        val luma = ByteArray(pixels.size)
        for (i in pixels.indices) {
            val c = pixels[i]
            val r = (c shr 16) and 0xFF
            val g = (c shr 8) and 0xFF
            val b = c and 0xFF
            luma[i] = (((r * 77) + (g * 150) + (b * 29)) shr 8).toByte()
        }
        return luma
    }

    suspend fun recognizeTextNodes(
        bmp: Bitmap,
        screenW: Int,
        screenH: Int,
        startId: Int,
        maxNodes: Int = 40,
    ): List<UiNode> {
        val sx = screenW.toFloat() / max(1, bmp.width).toFloat()
        val sy = screenH.toFloat() / max(1, bmp.height).toFloat()
        val done = CompletableDeferred<List<UiNode>>()
        val image = InputImage.fromBitmap(bmp, 0)
        recognizer.process(image)
            .addOnSuccessListener { visionText ->
                var nextId = startId
                val out = mutableListOf<UiNode>()
                for (block in visionText.textBlocks) {
                    for (line in block.lines) {
                        if (out.size >= maxNodes) break
                        val txt = line.text.trim()
                        val box = line.boundingBox ?: continue
                        if (txt.isEmpty()) continue
                        out += UiNode(
                            id = nextId++,
                            cls = "OCR",
                            label = txt,
                            desc = "",
                            resId = "",
                            bounds = NodeBounds(
                                left = (box.left * sx).toInt(),
                                top = (box.top * sy).toInt(),
                                right = (box.right * sx).toInt(),
                                bottom = (box.bottom * sy).toInt(),
                            ),
                            clickable = true,
                        )
                    }
                    if (out.size >= maxNodes) break
                }
                done.complete(out)
            }
            .addOnFailureListener {
                done.complete(emptyList())
            }
        return withTimeoutOrNull(800L) { done.await() } ?: emptyList()
    }
}
