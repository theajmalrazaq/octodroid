package com.octodroid.mobile.bridge

import android.content.Context
import com.octodroid.mobile.kernel.AppScope
import com.octodroid.mobile.kernel.AuditEntry
import com.octodroid.mobile.kernel.AuditLog
import com.octodroid.mobile.kernel.RateLimiter
import com.octodroid.mobile.kernel.SafetyGate
import kotlinx.serialization.Serializable
import java.io.File

@Serializable
data class TokenCreateRequest(
    val label: String = "",
    val allowedPackages: List<String> = emptyList(),
)

@Serializable
data class TokenListResponse(
    val ok: Boolean,
    val tokens: List<PublicTokenInfo>,
)

@Serializable
data class TokenCreatedResponse(
    val ok: Boolean,
    val token: PublicTokenInfo,
    val secret: String,
)

@Serializable
data class TokenRevokeResponse(
    val ok: Boolean,
    val revoked: Boolean,
    val error: String? = null,
)

@Serializable
data class TokenRotateResponse(
    val ok: Boolean,
    val token: PublicTokenInfo,
    val secret: String,
)

@Serializable
data class ScopeUpdateRequest(
    val allowedPackages: List<String> = emptyList(),
)

@Serializable
data class ScopeResponse(
    val ok: Boolean,
    val allowedPackages: List<String>,
    val unrestricted: Boolean,
)

@Serializable
data class AuditResponse(
    val ok: Boolean,
    val entries: List<AuditEntry>,
    val lastSeq: Long,
)

/**
 * Holds on-device bridge security state: pairing tokens, app scope, rate limits,
 * audit log, and the SafetyGate. Android SharedPreferences persistence lives here;
 * the underlying components are plain JVM classes.
 */
class BridgeSecurity(
    val tokens: PairingTokenStore,
    val scope: AppScope,
    val audit: AuditLog,
    val safetyGate: SafetyGate = SafetyGate(),
    val requestLimiter: RateLimiter = RateLimiter(6_000, 60_000L),
    val actionLimiter: RateLimiter = RateLimiter(3_000, 60_000L),
    val authFailureLimiter: RateLimiter = RateLimiter(20, 60_000L),
    private val persistTokens: (String, String) -> Unit = { _, _ -> },
    private val persistScope: (String) -> Unit = {},
) {
    companion object {
        private const val PREFS_NAME = "octodroid_bridge"
        private const val KEY_TOKENS = "pairing_tokens"
        private const val KEY_LEGACY_TOKEN = "token"
        private const val KEY_SCOPE = "app_scope"

        fun memory(): BridgeSecurity {
            val tokens = PairingTokenStore()
            tokens.ensurePrimaryToken()
            return BridgeSecurity(
                tokens = tokens,
                scope = AppScope(),
                audit = AuditLog(),
            )
        }

        fun load(context: Context): BridgeSecurity {
            val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val saved = prefs.getString(KEY_TOKENS, null)
            val legacy = prefs.getString(KEY_LEGACY_TOKEN, null)?.trim()?.takeIf { it.isNotEmpty() }
            val tokens = PairingTokenStore(saved)
            if (saved.isNullOrBlank()) {
                if (legacy != null) tokens.migratePrimary(legacy) else tokens.ensurePrimaryToken()
            } else {
                tokens.ensurePrimaryToken()
            }
            val scope = AppScope.parseCsv(prefs.getString(KEY_SCOPE, null))
            val audit = AuditLog(File(context.filesDir, "audit.jsonl"))
            val persistTokens: (String, String) -> Unit = { tokensJson, primarySecret ->
                prefs.edit()
                    .putString(KEY_TOKENS, tokensJson)
                    .putString(KEY_LEGACY_TOKEN, primarySecret)
                    .apply()
            }
            val security = BridgeSecurity(
                tokens = tokens,
                scope = scope,
                audit = audit,
                persistTokens = persistTokens,
                persistScope = { csv -> prefs.edit().putString(KEY_SCOPE, csv).apply() },
            )
            security.persist()
            return security
        }
    }

    fun persist() {
        persistTokens(tokens.toJson(), tokens.primaryToken().orEmpty())
        persistScope(scope.toCsv())
    }

    fun ensurePrimaryToken(): PairingToken {
        val token = tokens.ensurePrimaryToken()
        persist()
        return token
    }

    fun createToken(label: String, allowedPackages: List<String>): PairingToken? {
        val created = tokens.create(label, allowedPackages) ?: return null
        persist()
        return created
    }

    fun rotateToken(tokenId: String): PairingToken? {
        val rotated = tokens.rotate(tokenId) ?: return null
        persist()
        return rotated
    }

    fun revokeToken(tokenId: String): Boolean {
        val ok = tokens.revoke(tokenId)
        if (ok) persist()
        return ok
    }

    fun setScope(packages: List<String>): Set<String> {
        val updated = scope.update(packages)
        persist()
        return updated
    }
}
