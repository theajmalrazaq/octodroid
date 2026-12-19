package com.octodroid.mobile.bridge

import kotlinx.serialization.Serializable
import kotlinx.serialization.decodeFromString
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.security.MessageDigest
import java.security.SecureRandom

@Serializable
data class PairingToken(
    val id: String,
    val label: String,
    val token: String,
    val createdAtMs: Long,
    val lastUsedMs: Long = 0L,
    val allowedPackages: List<String> = emptyList(),
    val primary: Boolean = false,
    val revoked: Boolean = false,
)

fun PairingToken.toPublicInfo(): PublicTokenInfo = PublicTokenInfo(
    id = id,
    label = label,
    createdAtMs = createdAtMs,
    lastUsedMs = lastUsedMs,
    allowedPackages = allowedPackages,
    primary = primary,
    revoked = revoked,
)

@Serializable
data class PublicTokenInfo(
    val id: String,
    val label: String,
    val createdAtMs: Long,
    val lastUsedMs: Long = 0L,
    val allowedPackages: List<String> = emptyList(),
    val primary: Boolean = false,
    val revoked: Boolean = false,
)

/**
 * Per-device pairing token store with constant-time authentication, rotation,
 * revocation and optional per-token app scopes. Pure JVM so it is unit-testable.
 */
class PairingTokenStore(
    initialJson: String? = null,
    private val clock: () -> Long = { System.currentTimeMillis() },
    private val tokenGenerator: () -> String = { PairingTokenStore.generateToken() },
) {
    companion object {
        const val MAX_ACTIVE_TOKENS = 16

        fun generateToken(): String {
            val bytes = ByteArray(32)
            SecureRandom().nextBytes(bytes)
            return bytes.joinToString("") { "%02x".format(it) }
        }

        private fun sha256(value: String): ByteArray =
            MessageDigest.getInstance("SHA-256").digest(value.toByteArray(Charsets.UTF_8))

        fun constantTimeEquals(a: String, b: String): Boolean =
            MessageDigest.isEqual(sha256(a), sha256(b))
    }

    private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }
    private val tokens = mutableListOf<PairingToken>()
    private var nextId = 1

    init {
        if (!initialJson.isNullOrBlank()) {
            runCatching { json.decodeFromString<List<PairingToken>>(initialJson) }
                .getOrNull()
                ?.let { loaded ->
                    tokens.addAll(loaded)
                    nextId = loaded.mapNotNull { it.id.removePrefix("tok-").toIntOrNull() }.maxOrNull()?.plus(1) ?: 1
                }
        }
    }

    @Synchronized
    fun all(): List<PairingToken> = tokens.toList()

    @Synchronized
    fun listPublic(): List<PublicTokenInfo> = tokens.map {
        PublicTokenInfo(
            id = it.id,
            label = it.label,
            createdAtMs = it.createdAtMs,
            lastUsedMs = it.lastUsedMs,
            allowedPackages = it.allowedPackages,
            primary = it.primary,
            revoked = it.revoked,
        )
    }

    @Synchronized
    fun primary(): PairingToken? = tokens.firstOrNull { it.primary && !it.revoked }

    @Synchronized
    fun primaryToken(): String? = primary()?.token

    @Synchronized
    fun activeCount(): Int = tokens.count { !it.revoked }

    @Synchronized
    fun ensurePrimaryToken(): PairingToken {
        primary()?.let { return it }
        val created = PairingToken(
            id = nextId(),
            label = "primary",
            token = tokenGenerator(),
            createdAtMs = clock(),
            primary = true,
        )
        tokens.add(created)
        return created
    }

    /** Migrate a legacy single global token as the primary pairing token. */
    @Synchronized
    fun migratePrimary(legacyToken: String): PairingToken {
        val cleaned = legacyToken.trim()
        if (cleaned.isEmpty()) return ensurePrimaryToken()
        primary()?.let { return it }
        val created = PairingToken(
            id = nextId(),
            label = "primary",
            token = cleaned,
            createdAtMs = clock(),
            primary = true,
        )
        tokens.add(0, created)
        return created
    }

    private fun nextId(): String {
        val id = "tok-${nextId}"
        nextId++
        return id
    }

    @Synchronized
    fun authenticate(provided: String, nowMs: Long? = null): PairingToken? {
        val candidate = provided.trim()
        if (candidate.isEmpty()) return null
        val effectiveNow = nowMs ?: clock()
        val candidateHash = sha256(candidate)
        var matchedIndex = -1
        // Compare against every stored token (including revoked) so timing does
        // not reveal which token ids exist or are revoked.
        for (i in tokens.indices) {
            val rec = tokens[i]
            val same = MessageDigest.isEqual(candidateHash, sha256(rec.token))
            if (same && !rec.revoked) {
                matchedIndex = i
            }
        }
        if (matchedIndex < 0) return null
        val current = tokens[matchedIndex]
        val updated = current.copy(lastUsedMs = effectiveNow)
        tokens[matchedIndex] = updated
        return updated
    }

    @Synchronized
    fun create(
        label: String,
        allowedPackages: List<String> = emptyList(),
        token: String? = null,
    ): PairingToken? {
        if (activeCount() >= MAX_ACTIVE_TOKENS) return null
        val secret = token ?: tokenGenerator()
        val cleanLabel = label.trim().ifEmpty { "device" }
        val scope = allowedPackages
            .map { it.trim().lowercase() }
            .filter { it.isNotEmpty() }
            .distinct()
            .sorted()
        val created = PairingToken(
            id = nextId(),
            label = cleanLabel,
            token = secret,
            createdAtMs = clock(),
            allowedPackages = scope,
            primary = tokens.none { it.primary && !it.revoked },
        )
        tokens.add(created)
        return created
    }

    @Synchronized
    fun rotate(
        tokenId: String,
        newToken: String? = null,
    ): PairingToken? {
        val idx = tokens.indexOfFirst { it.id == tokenId && !it.revoked }
        if (idx < 0) return null
        val replacementSecret = newToken ?: tokenGenerator()
        val old = tokens[idx]
        tokens[idx] = old.copy(revoked = true)
        val replacement = PairingToken(
            id = nextId(),
            label = old.label,
            token = replacementSecret,
            createdAtMs = clock(),
            allowedPackages = old.allowedPackages,
            primary = old.primary,
        )
        tokens.add(replacement)
        return replacement
    }

    @Synchronized
    fun revoke(tokenId: String): Boolean {
        val idx = tokens.indexOfFirst { it.id == tokenId && !it.revoked }
        if (idx < 0) return false
        if (tokens[idx].primary) return false
        tokens[idx] = tokens[idx].copy(revoked = true)
        return true
    }

    @Synchronized
    fun toJson(): String = json.encodeToString(tokens)
}
