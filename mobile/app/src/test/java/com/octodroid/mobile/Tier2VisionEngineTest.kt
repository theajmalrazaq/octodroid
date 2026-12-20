package com.octodroid.mobile

import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.ScreenSnapshot
import com.octodroid.mobile.kernel.Tier2VisionEngine
import com.octodroid.mobile.kernel.UiNode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class Tier2VisionEngineTest {
    @Test
    fun `isOpaqueOrSparse detects empty and webview-sparse screens`() {
        val empty = ScreenSnapshot("com.game.app", 0L, 1080, 2340, emptyList())
        assertTrue(Tier2VisionEngine.isOpaqueOrSparse(empty))

        val sparseWeb = ScreenSnapshot(
            "com.android.chrome",
            0L,
            1080,
            2340,
            listOf(
                UiNode(1, "android.webkit.WebView", "", "", "", NodeBounds(0, 200, 1080, 2200)),
                UiNode(2, "android.widget.EditText", "example.com", "", "url_bar", NodeBounds(150, 100, 700, 200), editable = true),
            ),
        )
        assertTrue(Tier2VisionEngine.isOpaqueOrSparse(sparseWeb))

        val busyWeb = ScreenSnapshot(
            "com.android.chrome",
            0L,
            1080,
            2340,
            listOf(UiNode(1, "android.webkit.WebView", "", "", "", NodeBounds(0, 200, 1080, 2200))) +
                (2..20).map { i ->
                    UiNode(i, "android.widget.TextView", "Web item $i", "", "", NodeBounds(0, i * 50, 500, i * 50 + 40))
                },
        )
        assertTrue(Tier2VisionEngine.isOpaqueOrSparse(busyWeb))

        val richNative = ScreenSnapshot(
            "com.android.settings",
            0L,
            1080,
            2340,
            (1..6).map { i ->
                UiNode(i, "android.widget.TextView", "Item $i", "", "", NodeBounds(0, i * 100, 500, i * 100 + 80))
            },
        )
        assertFalse(Tier2VisionEngine.isOpaqueOrSparse(richNative))
    }

    @Test
    fun `computeLumaDelta distinguishes identical and changed frames`() {
        val a = ByteArray(100) { 20 }
        val b = ByteArray(100) { 20 }
        val c = ByteArray(100) { 220.toByte() }
        assertEquals(0f, Tier2VisionEngine.computeLumaDelta(a, b), 0.0001f)
        assertTrue(Tier2VisionEngine.computeLumaDelta(a, c) > 0.7f)
    }

    @Test
    fun `extractVisualBoxesFromLuma finds high contrast button region`() {
        val w = 32
        val h = 32
        val luma = ByteArray(w * h) { 10 }
        // Draw a bright 10x8 rectangle in the middle
        for (y in 10 until 18) {
            for (x in 10 until 20) {
                luma[y * w + x] = 240.toByte()
            }
        }
        val boxes = Tier2VisionEngine.extractVisualBoxesFromLuma(
            luma = luma,
            gridW = w,
            gridH = h,
            screenW = 1080,
            screenH = 2340,
            existingBoxes = emptyList(),
            startId = 5,
        )
        assertTrue("Expected at least one detected visual box", boxes.isNotEmpty())
        assertEquals(5, boxes.first().id)
        assertEquals("VisualBox", boxes.first().cls)
    }

    @Test
    fun `decodeYoloOutput parses channels-first tensor, runs NMS, and filters overlap`() {
        // [1, 5, 3]: 2 overlapping boxes around (320, 320) + 1 box overlapping existing OCR
        val cx = floatArrayOf(320f, 325f, 100f)
        val cy = floatArrayOf(320f, 322f, 100f)
        val bw = floatArrayOf(64f, 60f, 50f)
        val bh = floatArrayOf(64f, 60f, 50f)
        val conf = floatArrayOf(0.85f, 0.65f, 0.90f)
        val raw = arrayOf(arrayOf(cx, cy, bw, bh, conf))
        val existing = listOf(NodeBounds(120, 270, 220, 460))
        val icons = Tier2VisionEngine.decodeYoloOutput(
            rawOut = raw,
            inputW = 640,
            inputH = 640,
            screenW = 1080,
            screenH = 2340,
            existingBoxes = existing,
            startId = 10,
        )
        assertEquals(1, icons.size)
        assertEquals(10, icons[0].id)
        assertEquals("Icon", icons[0].cls)
        assertEquals("detector", icons[0].source)
        assertTrue((icons[0].confidence ?: 0f) > 0.8f)
        assertTrue(icons[0].desc.contains("85%"))
    }

    @Test
    fun `mergeVisionNodes drops synthetic overlaps and reassigns ids`() {
        val tree = listOf(
            UiNode(
                1,
                "android.widget.Button",
                "Real",
                bounds = NodeBounds(0, 0, 100, 100),
                clickable = true,
            ),
        )
        val ocr = listOf(
            UiNode(
                5,
                "OCR",
                "Overlap",
                bounds = NodeBounds(0, 0, 100, 100),
                clickable = true,
                source = "ocr",
                confidence = 0.9f,
            ),
            UiNode(
                6,
                "OCR",
                "Free text",
                bounds = NodeBounds(200, 0, 300, 100),
                clickable = true,
                source = "ocr",
                confidence = 0.8f,
            ),
        )
        val detector = listOf(
            UiNode(
                7,
                "Icon",
                desc = "UI icon",
                bounds = NodeBounds(10, 10, 100, 100),
                clickable = true,
                source = "detector",
                confidence = 0.85f,
            ),
            UiNode(
                8,
                "Icon",
                desc = "Free icon",
                bounds = NodeBounds(300, 0, 400, 100),
                clickable = true,
                source = "detector",
                confidence = 0.7f,
            ),
        )
        val merged = Tier2VisionEngine.mergeVisionNodes(tree, ocr, detector)
        assertEquals(listOf("android.widget.Button", "OCR", "Icon"), merged.map { it.cls })
        assertEquals(listOf(1, 2, 3), merged.map { it.id })
        assertEquals("ocr", merged[1].source)
        assertEquals(0.8f, merged[1].confidence ?: 0f, 0.001f)
        assertEquals("detector", merged[2].source)
        assertEquals(0.7f, merged[2].confidence ?: 0f, 0.001f)
    }

    @Test
    fun `hashBytes is stable and changes with frame bytes`() {
        val a = ByteArray(64) { 10 }
        val b = ByteArray(64) { 10 }
        val c = ByteArray(64) { 10 }.also { it[5] = 11 }
        assertEquals(Tier2VisionEngine.hashBytes(a), Tier2VisionEngine.hashBytes(b))
        assertTrue(Tier2VisionEngine.hashBytes(a) != Tier2VisionEngine.hashBytes(c))
    }
}
