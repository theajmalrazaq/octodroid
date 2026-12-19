package com.octodroid.mobile

import com.octodroid.mobile.kernel.GrayImage
import com.octodroid.mobile.kernel.TemplateMatcher
import com.octodroid.mobile.kernel.TemplateStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.file.Files

class TemplateMatcherTest {

    private fun frameWithPatch(): GrayImage {
        val w = 40
        val h = 30
        val px = ByteArray(w * h) { 20 }
        for (y in 10..15) {
            for (x in 12..19) {
                px[y * w + x] = 230.toByte()
            }
        }
        return GrayImage(w, h, px)
    }

    @Test
    fun cropsTemplateAndFindsItInFrame() {
        val frame = frameWithPatch()
        val tpl = TemplateMatcher.cropGray(frame, 11, 9, 21, 17)
        assertNotNull(tpl)
        assertEquals(10, tpl!!.width)
        assertEquals(8, tpl.height)

        val hit = TemplateMatcher.findBest(tpl, frame)
        assertNotNull(hit)
        assertEquals(11, hit!!.x)
        assertEquals(9, hit.y)
        assertTrue(hit.score > 0.99)

        // A different screen should not match.
        val blank = GrayImage(40, 30, ByteArray(40 * 30) { 20 })
        assertNull(TemplateMatcher.findBest(tpl, blank, minScore = 0.9))
        assertNull(TemplateMatcher.findBest(GrayImage(50, 50, ByteArray(2500)), frame))
    }

    @Test
    fun storeSavesLoadsListsAndDeletesPerApp() {
        val dir = Files.createTempDirectory("octo-tpl-test").toFile()
        try {
            val store = TemplateStore(dir)
            val gray = GrayImage(2, 2, byteArrayOf(1, 2, 3, 4))
            assertTrue(store.save("com.game", "attack!", gray))
            assertTrue(store.save("com.other", "play", gray))
            assertTrue(store.save("com.game", "victory", gray))

            val loaded = store.load("com.game", "attack!")
            assertNotNull(loaded)
            assertEquals(3, loaded!!.pixels[2].toInt())

            val forGame = store.loadForApp("com.game")
            assertEquals(listOf("attack", "victory"), forGame.map { it.first })
            assertEquals(3, store.list().size)

            assertEquals(1, store.delete("com.game", "attack"))
            assertEquals(1, store.loadForApp("com.game").size)
            assertEquals(1, store.delete("com.other", null))
            assertEquals(1, store.delete(null, null))
            assertTrue(store.list().isEmpty())
        } finally {
            dir.deleteRecursively()
        }
    }
}
