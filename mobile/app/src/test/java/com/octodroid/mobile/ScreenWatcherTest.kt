package com.octodroid.mobile

import com.octodroid.mobile.kernel.NodeBounds
import com.octodroid.mobile.kernel.ScreenWatcherRegistry
import com.octodroid.mobile.kernel.UiNode
import com.octodroid.mobile.kernel.WatchObservation
import com.octodroid.mobile.kernel.WatchRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenWatcherTest {

    private fun textObs(pkg: String = "com.app", vararg texts: String, now: Long) =
        WatchObservation(pkg, "WINDOW_CHANGED", texts.toList(), emptyList(), now)

    @Test
    fun textWatcherMatchesCaseInsensitivelyAndRespectsCooldown() {
        val reg = ScreenWatcherRegistry()
        val rule = reg.register(WatchRequest(query = "done", maxEvents = 3, cooldownMs = 1000), 100)!!
        assertEquals("w1", rule.id)
        assertTrue(reg.hasActive(100))

        val first = reg.observe(textObs("com.app", "All DONE", now = 200))
        assertEquals(1, first.size)
        assertEquals("All DONE", first[0].matchedText)
        assertEquals(1, rule.hits)

        // Within cooldown -> suppressed.
        assertTrue(reg.observe(textObs("com.app", "Done again", now = 500)).isEmpty())
        // After cooldown -> matches again.
        val second = reg.observe(textObs("com.app", "Done", now = 1300))
        assertEquals(1, second.size)
        assertEquals(2, rule.hits)

        assertEquals(2, reg.eventsSince(0).size)
        assertEquals(1, reg.eventsSince(1).size)
        assertEquals(2, reg.lastSeq())
    }

    @Test
    fun maxEventsCompletesRuleAndTimeoutExpiresRule() {
        val reg = ScreenWatcherRegistry()
        val rule = reg.register(WatchRequest(query = "next", maxEvents = 2, cooldownMs = 0), 0)!!
        assertTrue(reg.observe(textObs("com.app", "Next", now = 10)).isNotEmpty())
        assertTrue(rule.active)
        assertTrue(reg.observe(textObs("com.app", "Next", now = 20)).isNotEmpty())
        assertEquals(2, rule.hits)
        assertFalse(rule.active)
        assertTrue(reg.observe(textObs("com.app", "Next", now = 30)).isEmpty())

        val timed = reg.register(WatchRequest(query = "late", timeoutMs = 1000, cooldownMs = 0), 0)!!
        assertTrue(timed.active)
        assertTrue(reg.hasActive(500))
        assertFalse(reg.hasActive(1000))
        assertFalse(timed.active)
        assertTrue(reg.observe(textObs("com.app", "late", now = 1100)).isEmpty())
    }

    @Test
    fun selectorWatcherUsesNodesWhenPresentAndFallsBackToEventText() {
        val reg = ScreenWatcherRegistry()
        reg.register(WatchRequest(query = "btn:Save", kind = "selector", cooldownMs = 0), 0)
        val nodes = listOf(
            UiNode(1, "android.widget.TextView", "Save draft", bounds = NodeBounds(0, 0, 100, 50)),
            UiNode(2, "android.widget.Button", "Save", bounds = NodeBounds(0, 100, 100, 150), clickable = true),
        )
        val obs = WatchObservation("com.app", "CONTENT_CHANGED", emptyList(), nodes, 10)
        val hits = reg.observe(obs)
        assertEquals(1, hits.size)
        assertEquals("Save", hits[0].matchedText)

        // When nodes are present but selector absent, event text should not produce a false hit.
        val missNodes = listOf(UiNode(1, "android.widget.TextView", "Other", bounds = NodeBounds(0, 0, 10, 10)))
        assertTrue(
            reg.observe(WatchObservation("com.app", "WINDOW_CHANGED", listOf("Save"), missNodes, 20)).isEmpty()
        )

        // Event-text fallback (e.g. toast) with no node snapshot.
        val toastReg = ScreenWatcherRegistry()
        toastReg.register(WatchRequest(query = "exact:Upload complete", kind = "selector", cooldownMs = 0), 0)
        val toastHits = toastReg.observe(WatchObservation("com.app", "OTHER", listOf("Upload complete"), emptyList(), 30))
        assertEquals(1, toastHits.size)
        assertEquals("Upload complete", toastHits[0].matchedText)
    }

    @Test
    fun packageWatcherAndCancelAndLimits() {
        val reg = ScreenWatcherRegistry(maxWatchers = 2, maxEvents = 3)
        val r1 = reg.register(WatchRequest(query = "com.android.settings", kind = "package", cooldownMs = 0), 0)
        assertNotNull(r1)
        assertTrue(reg.register(WatchRequest(query = "com.app", kind = "text"), 0) != null)
        // Limit reached with two active rules -> reject.
        assertNull(reg.register(WatchRequest(query = "third", kind = "text"), 0))

        val hits = reg.observe(textObs("com.android.settings", "Battery", now = 10))
        assertEquals(1, hits.size)
        assertEquals("com.android.settings", hits[0].packageName)

        assertEquals(1, reg.cancel(r1!!.id))
        assertEquals(1, reg.list(20).size)
        assertNotNull(reg.register(WatchRequest(query = "new", kind = "text"), 20))
        assertEquals(2, reg.cancel(null))
        assertTrue(reg.list(30).isEmpty())

        assertNull(reg.register(WatchRequest(query = " ", kind = "text"), 30))
        assertNull(reg.register(WatchRequest(query = "x", kind = "bogus"), 30))
    }

    @Test
    fun eventsAreBoundedAndFilterableByWatcher() {
        val reg = ScreenWatcherRegistry(maxEvents = 2)
        val a = reg.register(WatchRequest(query = "a", maxEvents = 50, cooldownMs = 0), 0)!!
        val b = reg.register(WatchRequest(query = "b", maxEvents = 50, cooldownMs = 0), 0)!!
        reg.observe(textObs("com.app", "a", now = 1))
        reg.observe(textObs("com.app", "b", now = 2))
        reg.observe(textObs("com.app", "a", now = 3))
        assertEquals(2, reg.eventsSince(0).size)
        assertEquals(1, reg.eventsSince(0, a.id).size)
        assertEquals(1, reg.eventsSince(0, b.id).size)
        assertEquals(1, reg.eventsSince(2).size)
    }
}
