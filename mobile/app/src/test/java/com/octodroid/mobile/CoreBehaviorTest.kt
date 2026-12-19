package com.octodroid.mobile

import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.ScreenSnapshot
import com.octodroid.mobile.kernel.SelectorResolver
import com.octodroid.mobile.kernel.UiNode
import com.octodroid.mobile.tokens.ScreenDiffEngine
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CoreBehaviorTest {

    private fun sampleNodes(): List<UiNode> = listOf(
        UiNode(1, "android.widget.TextView", "Email", bounds = NodeBounds(40, 100, 300, 160)),
        UiNode(2, "android.widget.EditText", "Email", resId = "com.app:id/email_input", bounds = NodeBounds(40, 170, 900, 270), editable = true),
        UiNode(3, "android.widget.EditText", "Phone", resId = "com.app:id/phone_input", bounds = NodeBounds(40, 310, 900, 400), editable = true),
        UiNode(4, "android.widget.Button", "Save", resId = "com.app:id/save_a", bounds = NodeBounds(40, 500, 300, 580), clickable = true),
        UiNode(5, "android.widget.Button", "Save", resId = "com.app:id/save_b", bounds = NodeBounds(600, 500, 900, 580), clickable = true),
        UiNode(6, "android.widget.Button", "Continue", desc = "I accept the terms", bounds = NodeBounds(40, 700, 900, 780), clickable = true),
    )

    @Test
    fun selectorResolvesIndexResourceIdAndRole() {
        val nodes = sampleNodes()
        assertEquals(1, SelectorResolver.resolve("#1", nodes)?.id)
        assertEquals(2, SelectorResolver.resolve("#email_input", nodes)?.id)
        assertEquals(3, SelectorResolver.resolve("id:phone_input", nodes)?.id)
        assertEquals(2, SelectorResolver.resolve("edit:Email", nodes)?.id)
        assertEquals(6, SelectorResolver.resolve("btn:Continue", nodes)?.id)
        assertEquals(6, SelectorResolver.resolve("I accept the terms", nodes)?.id)
        assertNull(SelectorResolver.resolve("", nodes))
        assertNull(SelectorResolver.resolve("btn:Missing", nodes))
        assertNull(SelectorResolver.resolve("#999", nodes))
    }

    @Test
    fun selectorPrefersExactAndInteractiveMatches() {
        val nodes = listOf(
            UiNode(1, "android.widget.TextView", "Save draft", bounds = NodeBounds(0, 0, 100, 50)),
            UiNode(2, "android.widget.Button", "Save", bounds = NodeBounds(0, 100, 100, 150), clickable = true),
            UiNode(3, "android.widget.TextView", "Save", bounds = NodeBounds(0, 200, 100, 250)),
        )
        assertEquals(2, SelectorResolver.resolve("Save", nodes)?.id)
        assertEquals(1, SelectorResolver.resolve("exact:Save draft", nodes)?.id)
        assertNull(SelectorResolver.resolve("exact:Save", listOf(nodes[0])))
    }

    @Test
    fun spatialSelectorsFindNearestCandidateAndFilterByRole() {
        val nodes = sampleNodes()
        assertEquals(2, SelectorResolver.resolve("edit:below:Email", nodes)?.id)
        assertEquals(2, SelectorResolver.resolve("above:Phone", nodes)?.id)
        assertEquals(4, SelectorResolver.resolve("btn:below:Email", nodes)?.id)
        assertEquals(5, SelectorResolver.resolve("btn:right-of:Continue", nodes)?.id)
        assertEquals(4, SelectorResolver.resolve("btn:left-of:Continue", nodes)?.id)
        assertNull(SelectorResolver.resolve("btn:below:Continue", nodes))
        assertNull(SelectorResolver.resolve("edit:below:Missing", nodes))
    }

    @Test
    fun ambiguousLabelsOnlyCountInteractiveNonBlankNodes() {
        val nodes = sampleNodes()
        val ambiguous = SelectorResolver.findAmbiguousLabels(nodes)
        assertTrue("Save" in ambiguous)
        assertFalse("Email" in ambiguous)

        val duplicates = listOf(
            UiNode(1, "android.widget.Button", "Retry", bounds = NodeBounds(0, 0, 10, 10), clickable = true),
            UiNode(2, "android.widget.EditText", "Retry", bounds = NodeBounds(0, 20, 10, 30), editable = true),
            UiNode(3, "android.widget.TextView", "", bounds = NodeBounds(0, 40, 10, 50)),
        )
        assertTrue("Retry" in SelectorResolver.findAmbiguousLabels(duplicates))
        assertTrue(SelectorResolver.findAmbiguousLabels(duplicates).size == 1)
    }

    @Test
    fun diffEngineFirstObservationIsFullAndUnchangedIsHeartbeat() {
        val engine = ScreenDiffEngine()
        val nodes = sampleNodes()
        val snap = ScreenSnapshot("com.app", 1L, 1080, 2400, nodes)
        val full = engine.formatObservation(snap)
        assertTrue(full.contains("pkg=com.app nodes=6"))
        assertTrue(full.contains("Save"))
        assertTrue(full.contains("@170,540"))

        assertEquals("pkg=com.app unchanged=6", engine.formatObservation(snap.copy(timestampMs = 2L)))
    }

    @Test
    fun diffEngineReportsAddedRemovedAndChanged() {
        val engine = ScreenDiffEngine()
        val nodes = sampleNodes()
        engine.formatObservation(ScreenSnapshot("com.app", 1L, 1080, 2400, nodes))

        val updated = nodes.drop(1).map {
            if (it.id == 6) it.copy(label = "Agree") else it
        } + UiNode(7, "android.widget.Button", "Done", bounds = NodeBounds(40, 900, 300, 980), clickable = true)
        val diff = engine.formatObservation(ScreenSnapshot("com.app", 2L, 1080, 2400, updated))
        assertTrue(diff, diff.contains("diff (+1 ~1 -1 =4)"))
        assertTrue(diff.contains("Agree"))
        assertTrue(diff.contains("Done"))
    }

    @Test
    fun diffEngineFallsBackToFullOnPackageChangeOrLargeDelta() {
        val engine = ScreenDiffEngine()
        val nodes = sampleNodes()
        engine.formatObservation(ScreenSnapshot("com.other", 1L, 1080, 2400, nodes.take(2)))
        val other = engine.formatObservation(ScreenSnapshot("com.app", 2L, 1080, 2400, nodes))
        assertTrue(other.contains("nodes=6"))
        assertFalse(other.contains("diff ("))

        val many = (1..10).map { i ->
            UiNode(i, "android.widget.TextView", "Row $i", bounds = NodeBounds(0, i * 50, 500, i * 50 + 40))
        }
        engine.formatObservation(ScreenSnapshot("com.app", 3L, 1080, 2400, many))
        val replaced = many.map { it.copy(label = "New ${it.label}") }
        val full = engine.formatObservation(ScreenSnapshot("com.app", 4L, 1080, 2400, replaced))
        assertTrue(full.contains("nodes=10"))
        assertFalse(full.contains("diff ("))
    }

    @Test
    fun diffEngineTruncatesLargeNodeLists() {
        val engine = ScreenDiffEngine(maxNodes = 2)
        val nodes = (1..5).map { i ->
            UiNode(i, "android.widget.TextView", "Row $i", bounds = NodeBounds(0, i * 50, 500, i * 50 + 40))
        }
        val out = engine.formatObservation(ScreenSnapshot("com.app", 1L, 1080, 2400, nodes))
        assertTrue(out.contains("nodes=5"))
        assertTrue(out.contains("truncated: 3"))
    }
}
