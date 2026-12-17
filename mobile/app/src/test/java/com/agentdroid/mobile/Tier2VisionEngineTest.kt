package com.agentdroid.mobile

import com.agentdroid.mobile.kernel.NodeBounds
import com.agentdroid.mobile.kernel.ScreenSnapshot
import com.agentdroid.mobile.kernel.Tier2VisionEngine
import com.agentdroid.mobile.kernel.UiNode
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
}
