package com.octodroid.mobile

import com.octodroid.mobile.kernel.EventDrivenSettler
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class EventDrivenSettlerTest {

    @Test
    fun doesNotMissEventArrivingBeforeAwaitSettle() = runBlocking {
        var now = 1000L
        val settler = EventDrivenSettler(clockMs = { now })
        val baseline = settler.currentSeq()

        // Simulate an accessibility event arriving after dispatch but before awaitSettle registers.
        now = 1010L
        settler.onAccessibilityEvent("com.android.contacts", "WINDOW_CHANGED")
        assertTrue(settler.currentSeq() > baseline)

        // Advance past quiet window.
        now = 1150L
        val result = settler.awaitSettle(quietWindowMs = 90L, maxWaitMs = 400L, baselineSeq = baseline)
        assertEquals("event:WINDOW_CHANGED", result)
    }

    @Test
    fun ignoresSystemUiContentChangedTicks() {
        val settler = EventDrivenSettler(clockMs = { 100L })
        val before = settler.currentSeq()
        settler.onAccessibilityEvent("com.android.systemui", "CONTENT_CHANGED")
        assertEquals(before, settler.currentSeq())
    }

    @Test
    fun returnsDeadlineWhenNoEventArrives() = runBlocking {
        val settler = EventDrivenSettler()
        val baseline = settler.currentSeq()
        val result = settler.awaitSettle(quietWindowMs = 30L, maxWaitMs = 60L, baselineSeq = baseline)
        assertEquals("deadline_no_event", result)
    }

    @Test
    fun actionAwareProfilesUseShorterWindowsForTextInput() {
        val fill = EventDrivenSettler.profileFor("fill")
        val launch = EventDrivenSettler.profileFor("launch")
        assertTrue(fill.quietWindowMs < launch.quietWindowMs)
        assertTrue(fill.maxWaitMs < launch.maxWaitMs)
    }

    @Test
    fun absoluteDeadlineDoesNotOvershootMaxWaitMs() = runBlocking {
        val settler = EventDrivenSettler()
        val baseline = settler.currentSeq()
        // Trigger an event immediately, then let the quiet window exceed maxWaitMs.
        settler.onAccessibilityEvent("com.example.app", "CONTENT_CHANGED")
        val t0 = System.nanoTime() / 1_000_000L
        val result = settler.awaitSettle(quietWindowMs = 800L, maxWaitMs = 50L, baselineSeq = baseline)
        val elapsed = (System.nanoTime() / 1_000_000L) - t0
        assertEquals("deadline_after:CONTENT_CHANGED", result)
        // Must finish near the 50ms deadline, not wait out the 800ms quiet window.
        // Leave scheduling headroom for loaded CI runners.
        assertTrue("Expected elapsed < 400ms, got ${elapsed}ms", elapsed < 400L)
    }
}
