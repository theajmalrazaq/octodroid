package com.octodroid.mobile.kernel

import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/**
 * Grayscale image used for fast on-device template matching. Kept free of
 * Android classes so matching and the template store are JVM-testable.
 */
data class GrayImage(val width: Int, val height: Int, val pixels: ByteArray) {
    init {
        require(width > 0 && height > 0) { "GrayImage dimensions must be positive" }
        require(pixels.size == width * height) { "GrayImage pixel count mismatch" }
    }
}

data class TemplateMatch(val x: Int, val y: Int, val score: Double)

object TemplateMatcher {
    fun cropGray(frame: GrayImage, left: Int, top: Int, right: Int, bottom: Int): GrayImage? {
        val l = left.coerceIn(0, frame.width)
        val t = top.coerceIn(0, frame.height)
        val r = right.coerceIn(l + 1, frame.width)
        val b = bottom.coerceIn(t + 1, frame.height)
        if (r <= l || b <= t) return null
        val w = r - l
        val h = b - t
        val out = ByteArray(w * h)
        for (y in 0 until h) {
            val fi = (t + y) * frame.width + l
            val ti = y * w
            System.arraycopy(frame.pixels, fi, out, ti, w)
        }
        return GrayImage(w, h, out)
    }

    /** Normalized similarity in [0, 1] (1 = identical pixels). */
    fun matchScore(template: GrayImage, frame: GrayImage, ox: Int, oy: Int): Double {
        if (ox < 0 || oy < 0) return 0.0
        if (ox + template.width > frame.width || oy + template.height > frame.height) return 0.0
        var sum = 0L
        val tw = template.width
        val th = template.height
        for (y in 0 until th) {
            val ti = y * tw
            val fi = (oy + y) * frame.width + ox
            for (x in 0 until tw) {
                val a = template.pixels[ti + x].toInt() and 0xFF
                val b = frame.pixels[fi + x].toInt() and 0xFF
                sum += abs(a - b)
            }
        }
        return 1.0 - sum.toDouble() / (tw.toDouble() * th.toDouble() * 255.0)
    }

    fun findBest(
        template: GrayImage,
        frame: GrayImage,
        minScore: Double = 0.82,
        step: Int = 4,
    ): TemplateMatch? {
        if (template.width > frame.width || template.height > frame.height) return null
        val maxX = frame.width - template.width
        val maxY = frame.height - template.height
        val coarseStep = step.coerceAtLeast(1)
        var best = TemplateMatch(0, 0, -1.0)
        var y = 0
        while (y <= maxY) {
            var x = 0
            while (x <= maxX) {
                val s = matchScore(template, frame, x, y)
                if (s > best.score) best = TemplateMatch(x, y, s)
                x += coarseStep
            }
            if (maxX % coarseStep != 0) {
                val s = matchScore(template, frame, maxX, y)
                if (s > best.score) best = TemplateMatch(maxX, y, s)
            }
            y += coarseStep
        }
        if (maxY % coarseStep != 0) {
            var x = 0
            while (x <= maxX) {
                val s = matchScore(template, frame, x, maxY)
                if (s > best.score) best = TemplateMatch(x, maxY, s)
                x += coarseStep
            }
        }
        val cx = best.x
        val cy = best.y
        val x0 = max(0, cx - coarseStep)
        val x1 = min(maxX, cx + coarseStep)
        val y0 = max(0, cy - coarseStep)
        val y1 = min(maxY, cy + coarseStep)
        for (ry in y0..y1) {
            for (rx in x0..x1) {
                val s = matchScore(template, frame, rx, ry)
                if (s > best.score) best = TemplateMatch(rx, ry, s)
            }
        }
        return if (best.score >= minScore) best else null
    }
}

/**
 * Tiny persistent per-app template store. Files live as `<app>__<name>.tpl`
 * with a small binary header (width, height, raw grayscale bytes).
 */
class TemplateStore(private val dir: File) {
    fun sanitize(value: String): String =
        value.lowercase().filter { it.isLetterOrDigit() || it == '-' || it == '_' }.take(64).ifEmpty { "x" }

    fun pathFor(app: String, name: String): File =
        File(dir, "${sanitize(app)}__${sanitize(name)}.tpl")

    fun save(app: String, name: String, gray: GrayImage): Boolean = runCatching {
        if (!dir.exists()) dir.mkdirs()
        DataOutputStream(pathFor(app, name).outputStream().buffered()).use { out ->
            out.writeInt(gray.width)
            out.writeInt(gray.height)
            out.write(gray.pixels)
        }
        true
    }.getOrDefault(false)

    fun loadFile(file: File): GrayImage? = runCatching {
        DataInputStream(file.inputStream().buffered()).use { input ->
            val w = input.readInt()
            val h = input.readInt()
            if (w <= 0 || h <= 0 || w > 1024 || h > 1024) return@use null
            val bytes = ByteArray(w * h)
            input.readFully(bytes)
            GrayImage(w, h, bytes)
        }
    }.getOrNull()

    fun load(app: String, name: String): GrayImage? {
        val file = pathFor(app, name)
        return if (file.exists()) loadFile(file) else null
    }

    fun loadForApp(app: String): List<Pair<String, GrayImage>> {
        if (!dir.exists()) return emptyList()
        val prefix = sanitize(app) + "__"
        val files = dir.listFiles { f -> f.isFile && f.name.startsWith(prefix) && f.name.endsWith(".tpl") }
            ?: return emptyList()
        return files.sortedBy { it.name }.mapNotNull { file ->
            val rawName = file.name.removePrefix(prefix).removeSuffix(".tpl")
            val gray = loadFile(file) ?: return@mapNotNull null
            rawName to gray
        }
    }

    fun list(): List<String> {
        if (!dir.exists()) return emptyList()
        val files = dir.listFiles { f -> f.isFile && f.name.endsWith(".tpl") } ?: return emptyList()
        return files.sortedBy { it.name }.map { it.name.removeSuffix(".tpl") }
    }

    fun delete(app: String? = null, name: String? = null): Int {
        if (!dir.exists()) return 0
        if (app != null && name != null) {
            val file = pathFor(app, name)
            return if (file.exists() && file.delete()) 1 else 0
        }
        val prefix = app?.let { sanitize(it) + "__" }
        val files = dir.listFiles { f -> f.isFile && f.name.endsWith(".tpl") } ?: return 0
        var removed = 0
        for (file in files) {
            if (prefix == null || file.name.startsWith(prefix)) {
                if (file.delete()) removed++
            }
        }
        return removed
    }
}
