package com.agentdroid.mobile.kernel

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/**
 * Event-driven UI settle waiter backed by AccessibilityEvents.
 * Replaces polling loops: waits for at least one UI event followed by a short
 * quiescence window, bounded by a hard deadline.
 */
class EventDrivenSettler {

    private val lastEventMs = AtomicLong(0L)
    private val waiter = AtomicReference<CompletableDeferred<String>?>(null)

    fun onAccessibilityEvent(packageName: String?, eventTypeName: String) {
        // Ignore noisy SystemUI clock/battery ticks unless we are actively waiting on SystemUI.
        if (packageName == "com.android.systemui" && eventTypeName == "CONTENT_CHANGED") {
            return
        }
        lastEventMs.set(System.currentTimeMillis())
        waiter.getAndSet(null)?.complete(eventTypeName)
    }

    fun lastEventAt(): Long = lastEventMs.get()

    suspend fun awaitSettle(
        quietWindowMs: Long = 120L,
        maxWaitMs: Long = 1200L,
    ): String {
        val start = System.currentTimeMillis()
        val deferred = CompletableDeferred<String>()
        waiter.set(deferred)

        val firstEvent = withTimeoutOrNull(maxWaitMs.coerceAtMost(450L)) {
            deferred.await()
        } ?: run {
            waiter.compareAndSet(deferred, null)
            return "deadline_no_event"
        }

        // Wait for quiescence (no further structural events for quietWindowMs) up to maxWaitMs.
        while (System.currentTimeMillis() - start < maxWaitMs) {
            val sinceLast = System.currentTimeMillis() - lastEventMs.get()
            if (sinceLast >= quietWindowMs) {
                return "event:$firstEvent"
            }
            val next = CompletableDeferred<String>()
            waiter.set(next)
            val remaining = (quietWindowMs - sinceLast).coerceAtLeast(20L)
            val gotMore = withTimeoutOrNull(remaining) { next.await() }
            if (gotMore == null) {
                waiter.compareAndSet(next, null)
                return "event:$firstEvent"
            }
        }
        return "deadline_after:$firstEvent"
    }
}
