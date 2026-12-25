package com.octodroid.mobile.kernel

import android.graphics.Bitmap
import android.util.Log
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
        if (hasCanvasOrWebView) return true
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
                    source = "detector",
                    confidence = 0.5f,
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
        maxNodes: Int = Int.MAX_VALUE,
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
                            source = "ocr",
                            confidence = 0.85f,
                        )
                    }
                    if (out.size >= maxNodes) break
                }
                Log.d("OctoOCR", "lines=${out.size} size=${bmp.width}x${bmp.height}")
                done.complete(out)
            }
            .addOnFailureListener { error ->
                Log.d("OctoOCR", "failed: ${error.message}")
                done.complete(emptyList())
            }
        val result = withTimeoutOrNull(10000L) { done.await() }
        if (result == null) {
            Log.d("OctoOCR", "timeout")
            return emptyList()
        }
        return result
    }

    /**
     * Pure JVM-testable YOLOv8 output decoder + IoU NMS for OmniParser icon_detect ONNX.
     * Supports [1, C, N] and [1, N, C] float tensor layouts and filters out boxes already
     * covered by A11y or OCR elements.
     */
    fun decodeYoloOutput(
        rawOut: Any?,
        inputW: Int,
        inputH: Int,
        screenW: Int,
        screenH: Int,
        existingBoxes: List<NodeBounds>,
        startId: Int,
        maxIcons: Int = 24,
        confThreshold: Float = 0.28f,
        iouThreshold: Float = 0.45f,
    ): List<UiNode> {
        val batch = (rawOut as? Array<*>)?.firstOrNull() as? Array<*> ?: return emptyList()
        val rows = batch.size
        if (rows < 5) return emptyList()
        val firstRow = batch[0] as? FloatArray ?: return emptyList()
        val cols = firstRow.size
        if (cols == 0) return emptyList()

        // YOLOv8 ONNX can be [C, N] (e.g. 5x8400) or [N, C] (e.g. 8400x5)
        val channelsFirst = (rows <= 64 && cols > rows) || (cols < 5 && rows >= 5)
        val numBoxes = if (channelsFirst) cols else rows
        val numChannels = if (channelsFirst) rows else cols
        if (numChannels < 5) return emptyList()

        fun getVal(boxIdx: Int, ch: Int): Float {
            return if (channelsFirst) {
                (batch[ch] as FloatArray)[boxIdx]
            } else {
                (batch[boxIdx] as FloatArray)[ch]
            }
        }

        val rawCandidates = mutableListOf<Pair<Float, NodeBounds>>()
        for (i in 0 until numBoxes) {
            var bestScore = 0f
            for (c in 4 until numChannels) {
                val s = getVal(i, c)
                if (s > bestScore) bestScore = s
            }
            if (bestScore < confThreshold) continue

            var cx = getVal(i, 0)
            var cy = getVal(i, 1)
            var bw = getVal(i, 2)
            var bh = getVal(i, 3)
            if (bw <= 0f || bh <= 0f) continue

            // Normalize if model outputs 0..1 instead of 0..inputW/H
            if (cx <= 1.5f && cy <= 1.5f && bw <= 1.5f && bh <= 1.5f) {
                cx *= inputW
                cy *= inputH
                bw *= inputW
                bh *= inputH
            }

            val sx = screenW.toFloat() / max(1, inputW).toFloat()
            val sy = screenH.toFloat() / max(1, inputH).toFloat()
            val left = ((cx - bw / 2f) * sx).toInt().coerceIn(0, screenW)
            val top = ((cy - bh / 2f) * sy).toInt().coerceIn(0, screenH)
            val right = ((cx + bw / 2f) * sx).toInt().coerceIn(left + 1, screenW)
            val bottom = ((cy + bh / 2f) * sy).toInt().coerceIn(top + 1, screenH)
            val bounds = NodeBounds(left, top, right, bottom)
            if (bounds.width < 12 || bounds.height < 12) continue
            if (bounds.width > screenW * 0.9f && bounds.height > screenH * 0.9f) continue
            rawCandidates += bestScore to bounds
        }

        val nmsKeep = applyNms(rawCandidates, iouThreshold)
        var nextId = startId
        val out = mutableListOf<UiNode>()
        for ((score, bounds) in nmsKeep) {
            if (out.size >= maxIcons) break
            val overlapsExisting = existingBoxes.any { ex ->
                iou(ex, bounds) > 0.50f
            }
            if (overlapsExisting) continue
            val pct = (score * 100).toInt()
            out += UiNode(
                id = nextId++,
                cls = "Icon",
                label = "",
                desc = "UI icon ($pct%)",
                resId = "",
                bounds = bounds,
                clickable = true,
                source = "detector",
                confidence = score,
            )
        }
        return out
    }

    fun mergeVisionNodes(
        tree: List<UiNode>,
        ocr: List<UiNode>,
        detector: List<UiNode>,
        threshold: Float = 0.5f,
    ): List<UiNode> {
        val treeBoxes = tree.map { it.bounds }
        val keptOcr = ocr.filter { node ->
            treeBoxes.none { box -> iou(box, node.bounds) > threshold }
        }
        val ocrBoxes = keptOcr.map { it.bounds }
        val keptDetector = detector.filter { node ->
            treeBoxes.none { box -> iou(box, node.bounds) > threshold } &&
                ocrBoxes.none { box -> iou(box, node.bounds) > threshold }
        }
        var nextId = (tree.maxOfOrNull { it.id } ?: 0) + 1
        val out = mutableListOf<UiNode>()
        out.addAll(tree)
        for (node in keptOcr) {
            out.add(node.copy(id = nextId++))
        }
        for (node in keptDetector) {
            out.add(node.copy(id = nextId++))
        }
        return out
    }

    fun hashBytes(bytes: ByteArray): Long {
        var hash = 1469598103934665603L
        for (byte in bytes) {
            hash = hash xor (byte.toLong() and 0xFF)
            hash *= 1099511628211L
        }
        return hash
    }

    fun frameHash(bmp: Bitmap): Long {
        val luma = downscaleLuma(bmp, 96, 96)
        return hashBytes(luma)
    }

    private fun applyNms(candidates: List<Pair<Float, NodeBounds>>, iouThreshold: Float): List<Pair<Float, NodeBounds>> {
        val sorted = candidates.sortedByDescending { it.first }
        val kept = mutableListOf<Pair<Float, NodeBounds>>()
        for (cand in sorted) {
            if (kept.none { iou(it.second, cand.second) > iouThreshold }) {
                kept += cand
            }
        }
        return kept
    }

    fun iou(a: NodeBounds, b: NodeBounds): Float {
        val ix = max(0, min(a.right, b.right) - max(a.left, b.left))
        val iy = max(0, min(a.bottom, b.bottom) - max(a.top, b.top))
        val inter = (ix * iy).toFloat()
        if (inter <= 0f) return 0f
        val union = (a.width * a.height + b.width * b.height).toFloat() - inter
        return if (union <= 0f) 0f else inter / union
    }
}
