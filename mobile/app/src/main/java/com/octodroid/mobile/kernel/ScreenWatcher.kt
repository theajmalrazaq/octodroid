package com.octodroid.mobile.kernel

import kotlinx.serialization.Serializable

@Serializable
data class WatchRequest(
    val query: String,
    val kind: String = "text",
    val maxEvents: Int = 20,
    val timeoutMs: Long = 0L,
    val cooldownMs: Long = 1000L,
)

@Serializable
data class WatchRule(
    val id: String,
    val query: String,
    val kind: String,
    val maxEvents: Int,
    val timeoutMs: Long,
    val cooldownMs: Long,
    val createdAtMs: Long,
    var hits: Int = 0,
    var active: Boolean = true,
    var lastHitMs: Long = 0L,
) {
}

@Serializable
data class WatchEvent(
    val seq: Long,
    val watcherId: String,
    val timestampMs: Long,
    val packageName: String,
    val eventType: String,
    val matchedText: String,
)

@Serializable
data class WatchListResponse(
    val ok: Boolean = true,
    val watchers: List<WatchRule> = emptyList(),
    val events: List<WatchEvent> = emptyList(),
    val lastSeq: Long = 0L,
)

@Serializable
data class WatchRegisterResponse(
    val ok: Boolean = true,
    val watcher: WatchRule,
)

@Serializable
data class WatchCancelResponse(
    val ok: Boolean = true,
    val removed: Int = 0,
)

/**
 * Minimal UI observation handed to the watcher engine. Kept free of Android
 * framework classes so matching/cooldown/expiry stay JVM-testable.
 */
data class WatchObservation(
    val packageName: String,
    val eventType: String,
    val texts: List<String>,
    val nodes: List<UiNode> = emptyList(),
    val timestampMs: Long,
)

/**
 * On-device background watcher registry. Rules live in the accessibility
 * service and are evaluated as events arrive; the bridge only registers rules
 * and drains matching events, so waiting does not require polling `/nodes`.
 */
class ScreenWatcherRegistry(
    private val maxWatchers: Int = 64,
    private val maxEvents: Int = 500,
) {
    private val rules = LinkedHashMap<String, WatchRule>()
    private val events = ArrayDeque<WatchEvent>()
    private var nextWatcherNumber = 1L
    private var nextEventSeq = 1L

    @Synchronized
    fun register(request: WatchRequest, nowMs: Long): WatchRule? {
        val query = request.query.trim()
        if (query.isEmpty()) return null
        val kind = request.kind.trim().lowercase().ifEmpty { "text" }
        if (kind !in setOf("text", "selector", "package")) return null
        if (rules.size >= maxWatchers) {
            // Evict the oldest inactive rule before rejecting.
            val stale = rules.entries.firstOrNull { !it.value.active }?.key
            if (stale != null) rules.remove(stale) else return null
        }
        val id = "w${nextWatcherNumber++}"
        val rule = WatchRule(
            id = id,
            query = query,
            kind = kind,
            maxEvents = request.maxEvents.coerceIn(1, 500),
            timeoutMs = request.timeoutMs.coerceAtLeast(0L),
            cooldownMs = request.cooldownMs.coerceAtLeast(0L),
            createdAtMs = nowMs,
        )
        rules[id] = rule
        return rule
    }

    @Synchronized
    fun list(nowMs: Long): List<WatchRule> {
        prune(nowMs)
        return rules.values.toList()
    }

    @Synchronized
    fun eventsSince(sinceSeq: Long, watcherId: String? = null): List<WatchEvent> =
        events.filter { it.seq > sinceSeq && (watcherId == null || it.watcherId == watcherId) }

    @Synchronized
    fun lastSeq(): Long = nextEventSeq - 1L

    @Synchronized
    fun cancel(id: String?): Int {
        if (id.isNullOrBlank()) {
            val n = rules.size
            rules.clear()
            return n
        }
        return if (rules.remove(id) != null) 1 else 0
    }

    @Synchronized
    fun clearEvents() {
        events.clear()
    }

    @Synchronized
    fun hasActive(nowMs: Long): Boolean {
        prune(nowMs)
        return rules.values.any { it.active }
    }

    @Synchronized
    fun needsNodes(nowMs: Long): Boolean {
        prune(nowMs)
        return rules.values.any { it.active && it.kind == "selector" }
    }

    private fun prune(nowMs: Long) {
        for (rule in rules.values) {
            if (rule.active && rule.timeoutMs > 0L && nowMs - rule.createdAtMs >= rule.timeoutMs) {
                rule.active = false
            }
        }
    }

    private fun normalize(s: String): String = s.trim().lowercase()

    private fun selectorQueryText(query: String): String {
        val trimmed = query.trim()
        val lower = trimmed.lowercase()
        return when {
            lower.startsWith("exact:") -> trimmed.substring(6).trim()
            lower.startsWith("btn:") -> trimmed.substring(4).trim()
            lower.startsWith("button:") -> trimmed.substring(7).trim()
            lower.startsWith("edit:") -> trimmed.substring(5).trim()
            lower.startsWith("input:") -> trimmed.substring(6).trim()
            lower.startsWith("text:") -> trimmed.substring(5).trim()
            else -> trimmed
        }
    }

    private fun matches(
        rule: WatchRule,
        obs: WatchObservation,
    ): String? {
        when (rule.kind) {
            "package" -> {
                if (obs.packageName.equals(rule.query, ignoreCase = true) ||
                    obs.packageName.contains(rule.query, ignoreCase = true)
                ) {
                    return obs.packageName
                }
                return null
            }
            "selector" -> {
                if (obs.nodes.isNotEmpty()) {
                    val hit = SelectorResolver.resolve(rule.query, obs.nodes)
                    if (hit != null) {
                        return hit.label.ifBlank { hit.desc }.ifBlank { rule.query }
                    }
                    // Node snapshot was available; trust it over event text fallback.
                    return null
                }
                val needle = normalize(selectorQueryText(rule.query))
                if (needle.isEmpty()) return null
                val match = obs.texts.firstOrNull { normalize(it).contains(needle) }
                return match ?: rule.query
            }
            else -> {
                val needle = normalize(rule.query)
                if (needle.isEmpty()) return null
                val match = obs.texts.firstOrNull { normalize(it).contains(needle) }
                return match
            }
        }
    }

    /**
     * Evaluates all active rules against one observation and returns the newly
     * recorded events.
     */
    @Synchronized
    fun observe(obs: WatchObservation): List<WatchEvent> {
        prune(obs.timestampMs)
        val newEvents = mutableListOf<WatchEvent>()
        for (rule in rules.values) {
            if (!rule.active) continue
            if (rule.lastHitMs > 0L && rule.cooldownMs > 0L &&
                obs.timestampMs - rule.lastHitMs < rule.cooldownMs
            ) {
                continue
            }
            val matched = matches(rule, obs) ?: continue
            val event = WatchEvent(
                seq = nextEventSeq++,
                watcherId = rule.id,
                timestampMs = obs.timestampMs,
                packageName = obs.packageName,
                eventType = obs.eventType,
                matchedText = matched,
            )
            events.addLast(event)
            while (events.size > maxEvents) events.removeFirst()
            rule.hits += 1
            rule.lastHitMs = obs.timestampMs
            if (rule.hits >= rule.maxEvents) rule.active = false
            newEvents.add(event)
        }
        return newEvents
    }
}
