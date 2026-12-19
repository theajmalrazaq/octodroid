package com.octodroid.mobile.kernel

import java.util.ArrayDeque

/**
 * Sliding-window rate limiter keyed by token id / request class.
 * Uses an injectable clock so tests do not need sleeps.
 */
class RateLimiter(
    private val maxEvents: Int,
    private val windowMs: Long,
    private val clock: () -> Long = { System.currentTimeMillis() },
) {
    data class Decision(
        val allowed: Boolean,
        val retryAfterMs: Long = 0L,
        val remaining: Int = 0,
    )

    private val events = HashMap<String, ArrayDeque<Long>>()

    @Synchronized
    fun check(key: String, count: Int = 1): Decision = checkInternal(key, count.coerceAtLeast(1))

    private fun checkInternal(key: String, count: Int): Decision {
        val now = clock()
        val queue = events.getOrPut(key) { ArrayDeque() }
        while (queue.isNotEmpty() && now - queue.first() >= windowMs) {
            queue.removeFirst()
        }
        if (queue.size + count > maxEvents) {
            val oldest = queue.firstOrNull()
            val retry = if (oldest == null) 1L else (windowMs - (now - oldest)).coerceAtLeast(1L)
            return Decision(false, retry, 0)
        }
        repeat(count) { queue.addLast(now) }
        if (events.size > 64) {
            // Drop idle buckets so memory stays bounded when tokens rotate.
            val iterator = events.entries.iterator()
            while (iterator.hasNext()) {
                val entry = iterator.next()
                if (entry.key != key && entry.value.isNotEmpty() && now - entry.value.last() >= windowMs) {
                    iterator.remove()
                }
            }
        }
        return Decision(true, 0L, (maxEvents - queue.size).coerceAtLeast(0))
    }

    @Synchronized
    fun reset(key: String? = null) {
        if (key == null) events.clear() else events.remove(key)
    }

    @Synchronized
    fun currentCount(key: String): Int {
        val now = clock()
        val queue = events[key] ?: return 0
        while (queue.isNotEmpty() && now - queue.first() >= windowMs) {
            queue.removeFirst()
        }
        return queue.size
    }
}
