package com.octodroid.mobile.kernel

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/**
 * Action-aware settling window parameters (quiet period + hard deadline).
 */
data class SettleProfile(
    val quietWindowMs: Long,
    val maxWaitMs: Long,
)

/**
 * Event-driven UI settle waiter backed by AccessibilityEvents.
 *
 * Uses a monotonic event sequence number and monotonic clock so events arriving
 * between action dispatch and waiter registration can never be missed.
 */
class EventDrivenSettler(
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {

    private val eventSeq = AtomicLong(0L)
    private val lastEventMs = AtomicLong(0L)
    private val lastEventType = AtomicReference("")
    private val waiter = AtomicReference<CompletableDeferred<String>?>(null)

    fun onAccessibilityEvent(packageName: String?, eventTypeName: String) {
        // Ignore noisy SystemUI clock/battery ticks unless we are actively waiting on SystemUI.
        if (packageName == "com.android.systemui" && eventTypeName == "CONTENT_CHANGED") {
            return
        }
        lastEventMs.set(clockMs())
        lastEventType.set(eventTypeName)
        eventSeq.incrementAndGet()
        waiter.getAndSet(null)?.complete(eventTypeName)
    }

    /** Current monotonic accessibility event sequence number. */
    fun currentSeq(): Long = eventSeq.get()

    fun lastEventAt(): Long = lastEventMs.get()

    /**
     * Wait for at least one UI event after [baselineSeq] followed by [quietWindowMs] of
     * quiescence, strictly bounded by a single absolute monotonic deadline (`start + maxWaitMs`).
     */
    suspend fun awaitSettle(
        quietWindowMs: Long = 100L,
        maxWaitMs: Long = 400L,
        baselineSeq: Long = currentSeq(),
    ): String {
        val start = clockMs()
        val budgetMs = maxWaitMs.coerceAtLeast(20L)
        val deadline = start + budgetMs

        val firstEvent: String = if (eventSeq.get() > baselineSeq) {
            // An event already arrived after the baseline captured before dispatch.
            lastEventType.get().ifBlank { "EVENT" }
        } else {
            val remaining = deadline - clockMs()
            if (remaining <= 0L) {
                return "deadline_no_event"
            }
            val deferred = CompletableDeferred<String>()
            waiter.set(deferred)
            // Re-check after registering the waiter to close the dispatch/register race window.
            if (eventSeq.get() > baselineSeq) {
                waiter.compareAndSet(deferred, null)
                lastEventType.get().ifBlank { "EVENT" }
            } else {
                val got = withTimeoutOrNull(remaining) {
                    deferred.await()
                }
                if (got == null) {
                    waiter.compareAndSet(deferred, null)
                    return "deadline_no_event"
                }
                got
            }
        }

        // Wait for quiescence (no further structural events for quietWindowMs),
        // bounding every wait strictly by the remaining absolute deadline.
        while (true) {
            val now = clockMs()
            val remainingDeadline = deadline - now
            if (remainingDeadline <= 0L) {
                return "deadline_after:$firstEvent"
            }
            val sinceLast = now - lastEventMs.get()
            if (sinceLast >= quietWindowMs) {
                return "event:$firstEvent"
            }
            val seqBeforeWait = eventSeq.get()
            val next = CompletableDeferred<String>()
            waiter.set(next)
            if (eventSeq.get() > seqBeforeWait) {
                waiter.compareAndSet(next, null)
                continue
            }
            val waitMs = minOf((quietWindowMs - sinceLast).coerceAtLeast(1L), remainingDeadline)
            val gotMore = withTimeoutOrNull(waitMs) { next.await() }
            if (gotMore == null) {
                waiter.compareAndSet(next, null)
                return if (clockMs() >= deadline) {
                    "deadline_after:$firstEvent"
                } else {
                    "event:$firstEvent"
                }
            }
        }
    }

    companion object {
        /** Action-aware settling profile avoiding a single expensive delay for every action. */
        fun profileFor(actionType: String): SettleProfile = when (actionType.trim().lowercase()) {
            "fill", "type", "clear", "set_text" -> SettleProfile(quietWindowMs = 60L, maxWaitMs = 260L)
            "click", "tap", "long_click", "double_tap" -> SettleProfile(quietWindowMs = 90L, maxWaitMs = 400L)
            "scroll", "swipe" -> SettleProfile(quietWindowMs = 100L, maxWaitMs = 450L)
            "back", "home", "recents", "launch", "open_app", "open_url" -> SettleProfile(quietWindowMs = 140L, maxWaitMs = 700L)
            else -> SettleProfile(quietWindowMs = 100L, maxWaitMs = 400L)
        }
    }
}
