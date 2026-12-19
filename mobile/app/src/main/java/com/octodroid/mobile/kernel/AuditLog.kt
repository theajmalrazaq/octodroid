package com.octodroid.mobile.kernel

import kotlinx.serialization.Serializable
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.File
import java.util.ArrayDeque

@Serializable
data class AuditEntry(
    val seq: Long,
    val ts: Long,
    val tokenId: String = "",
    val tokenLabel: String = "",
    val method: String = "",
    val path: String = "",
    val action: String = "",
    val selector: String = "",
    val status: String = "",
    val detail: String = "",
)

/**
 * Bounded, persisted audit log for bridge activity. Never stores raw tokens.
 * Pure JVM implementation (plain java.io.File) so it is testable off-device.
 */
class AuditLog(
    private val file: File? = null,
    private val maxEntries: Int = 2000,
    private val clock: () -> Long = { System.currentTimeMillis() },
) {
    private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }
    private val entries = ArrayDeque<AuditEntry>()
    private var nextSeq: Long = 1L
    private var appendsSinceCompact = 0

    init {
        loadExisting()
    }

    private fun loadExisting() {
        val f = file ?: return
        if (!f.isFile) return
        val parsed = runCatching {
            f.readLines().mapNotNull { line ->
                if (line.isBlank()) null else runCatching { json.decodeFromString<AuditEntry>(line) }.getOrNull()
            }
        }.getOrDefault(emptyList())
        for (entry in parsed) {
            entries.addLast(entry)
            if (entry.seq >= nextSeq) nextSeq = entry.seq + 1
        }
        while (entries.size > maxEntries) entries.removeFirst()
    }

    private fun sanitize(raw: String, maxLen: Int = 160): String = raw
        .replace('\n', ' ')
        .replace('\r', ' ')
        .replace('\t', ' ')
        .take(maxLen)

    @Synchronized
    fun record(
        tokenId: String,
        tokenLabel: String,
        method: String,
        path: String,
        action: String = "",
        selector: String = "",
        status: String,
        detail: String = "",
    ): AuditEntry {
        val entry = AuditEntry(
            seq = nextSeq++,
            ts = clock(),
            tokenId = sanitize(tokenId, 40),
            tokenLabel = sanitize(tokenLabel, 60),
            method = sanitize(method, 12),
            path = sanitize(path, 120),
            action = sanitize(action, 40),
            selector = sanitize(selector, 120),
            status = sanitize(status, 40),
            detail = sanitize(detail),
        )
        entries.addLast(entry)
        while (entries.size > maxEntries) entries.removeFirst()
        file?.let { f ->
            runCatching {
                f.parentFile?.mkdirs()
                f.appendText(json.encodeToString(entry) + "\n")
                appendsSinceCompact++
                if (appendsSinceCompact >= 100 || f.length() > 256 * 1024) {
                    rewriteFile(f)
                    appendsSinceCompact = 0
                }
            }
        }
        return entry
    }

    private fun rewriteFile(f: File) {
        val lines = entries.joinToString("") { json.encodeToString(it) + "\n" }
        f.writeText(lines)
    }

    @Synchronized
    fun since(sinceSeq: Long, limit: Int = 100): List<AuditEntry> {
        val capped = limit.coerceIn(1, 500)
        return entries
            .asSequence()
            .filter { it.seq > sinceSeq }
            .take(capped)
            .toList()
    }

    @Synchronized
    fun lastSeq(): Long = entries.lastOrNull()?.seq ?: (nextSeq - 1).coerceAtLeast(0L)

    @Synchronized
    fun size(): Int = entries.size
}
