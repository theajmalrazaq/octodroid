package com.octodroid.mobile

import com.octodroid.mobile.bridge.PairingTokenStore
import com.octodroid.mobile.kernel.AppScope
import com.octodroid.mobile.kernel.AuditLog
import com.octodroid.mobile.kernel.RateLimiter
import com.octodroid.mobile.kernel.SafetyAction
import com.octodroid.mobile.kernel.SafetyDecision
import com.octodroid.mobile.kernel.SafetyGate
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SecurityTest {

    @Test
    fun safetyGateRequiresConfirmationForPaymentsSendsAndInstalls() {
        val gate = SafetyGate()
        val settingsClick = SafetyAction("click", "Wi-Fi", currentPackage = "com.android.settings")
        assertFalse(gate.evaluate(settingsClick).requiresConfirmation)

        val pay = gate.evaluate(
            SafetyAction("click", "btn:Pay now", currentPackage = "com.example.shop"),
        )
        assertEquals(SafetyDecision.CONFIRM, pay.decision)
        assertEquals("payment", pay.category)

        val price = gate.evaluate(
            SafetyAction("click", "Buy for \$9.99", currentPackage = "com.example.shop"),
        )
        assertEquals("payment", price.category)

        val bankingContinue = gate.evaluate(
            SafetyAction("click", "Continue", currentPackage = "com.bank.wallet"),
        )
        assertEquals("payment", bankingContinue.category)

        val typed = gate.evaluate(
            SafetyAction("fill", "edit:Note", "pay the rent later", currentPackage = "com.example.notes"),
        )
        assertFalse(typed.requiresConfirmation)

        val send = gate.evaluate(
            SafetyAction("click", "btn:Send", currentPackage = "com.example.chat"),
        )
        assertEquals("send", send.category)

        val imeSend = gate.evaluate(
            SafetyAction("press_enter", currentPackage = "com.google.android.apps.messaging"),
        )
        assertEquals("send", imeSend.category)

        val install = gate.evaluate(
            SafetyAction("click", "btn:Install", currentPackage = "com.android.vending"),
        )
        assertEquals("install", install.category)

        val update = gate.evaluate(
            SafetyAction("click", "Update", currentPackage = "com.android.vending"),
        )
        assertEquals("install", update.category)

        val storeSearch = gate.evaluate(
            SafetyAction("click", "Search", currentPackage = "com.android.vending"),
        )
        assertFalse(storeSearch.requiresConfirmation)

        val apk = gate.evaluate(
            SafetyAction("open_url", "https://example.com/app.apk", currentPackage = "com.android.chrome"),
        )
        assertEquals("install", apk.category)

        val launchStore = gate.evaluate(
            SafetyAction("launch", "Play Store", currentPackage = "", targetPackage = "com.android.vending"),
        )
        assertEquals("install", launchStore.category)

        val tapChat = gate.evaluate(
            SafetyAction("tap_pct", currentPackage = "com.whatsapp"),
        )
        assertEquals("send", tapChat.category)

        val prompt = gate.promptFor(pay)
        assertTrue(prompt.startsWith("Confirm payment:"))
        assertTrue(prompt.length <= 120)
    }

    @Test
    fun pairingTokensAuthenticateRotateAndRevoke() {
        var now = 1000L
        val store = PairingTokenStore(clock = { now })
        val primary = store.ensurePrimaryToken()
        assertEquals("tok-1", primary.id)
        assertTrue(primary.primary)
        assertTrue(primary.token.length >= 32)

        // Primary is stable until migrated/rotated.
        assertEquals(primary.token, store.ensurePrimaryToken().token)
        now = 2000L
        val authed = store.authenticate(primary.token)
        assertNotNull(authed)
        assertEquals(2000L, authed!!.lastUsedMs)
        assertNull(store.authenticate("not-the-token"))
        assertNull(store.authenticate(""))
        assertTrue(PairingTokenStore.constantTimeEquals("abc", "abc"))
        assertFalse(PairingTokenStore.constantTimeEquals("abc", "abd"))

        val scoped = store.create("laptop", listOf("com.android.settings", "com.android.chrome"))
        assertNotNull(scoped)
        assertEquals(listOf("com.android.chrome", "com.android.settings"), scoped!!.allowedPackages)
        assertFalse(scoped.primary)
        assertNotNull(store.authenticate(scoped.token))

        val rotated = store.rotate(scoped.id)!!
        assertEquals(scoped.label, rotated.label)
        assertEquals(scoped.allowedPackages, rotated.allowedPackages)
        assertNull(store.authenticate(scoped.token))
        assertNotNull(store.authenticate(rotated.token))

        // Primary cannot be revoked; rotating it moves the primary flag.
        assertFalse(store.revoke(primary.id))
        val rotatedPrimary = store.rotate(primary.id)!!
        assertTrue(rotatedPrimary.primary)
        assertNull(store.authenticate(primary.token))
        assertNotNull(store.authenticate(rotatedPrimary.token))

        val extra = store.create("tablet")!!
        assertTrue(store.revoke(extra.id))
        assertNull(store.authenticate(extra.token))
        assertFalse(store.revoke(extra.id))

        val rawList = store.listPublic()
        assertTrue(rawList.any { it.id == rotated.id && !it.revoked })
        assertTrue(rawList.any { it.id == extra.id && it.revoked })
        assertFalse(rawList.joinToString(" ") { it.toString() }.contains(rotated.token))

        // Serialization round-trips active revoked state.
        val restored = PairingTokenStore(store.toJson())
        assertNotNull(restored.authenticate(rotated.token))
        assertNull(restored.authenticate(scoped.token))

        // Legacy migration keeps the existing token as primary.
        val legacy = PairingTokenStore()
        val migrated = legacy.migratePrimary("legacy-token")
        assertTrue(migrated.primary)
        assertEquals("legacy-token", migrated.token)
        assertNotNull(legacy.authenticate("legacy-token"))

        // Active token cap is enforced.
        val capped = PairingTokenStore()
        capped.ensurePrimaryToken()
        repeat(PairingTokenStore.MAX_ACTIVE_TOKENS - 1) { i ->
            assertNotNull(capped.create("d-$i"))
        }
        assertNull(capped.create("too-many"))
    }

    @Test
    fun appScopeEnforcesGlobalAndPerTokenAllowlists() {
        val unrestricted = AppScope()
        assertTrue(unrestricted.isUnrestricted())
        assertTrue(unrestricted.allows("com.android.settings"))
        assertFalse(unrestricted.isRestricted(emptyList()))

        val global = AppScope(listOf("com.android.settings"))
        assertFalse(global.isUnrestricted())
        assertTrue(global.allows("com.android.settings"))
        assertFalse(global.allows("com.android.chrome"))
        assertFalse(global.allows(""))
        // Effective scope is the intersection: a token scope can narrow but
        // never widen the device-wide allowlist.
        assertFalse(global.allows("com.android.chrome", listOf("com.android.chrome")))
        assertTrue(global.allows("com.android.settings", listOf("com.android.chrome", "com.android.settings")))
        assertFalse(global.allows("com.android.settings", listOf("com.android.chrome")))
        // Empty token scope inherits the global list.
        assertTrue(global.allows("com.android.settings", emptyList()))
        assertFalse(global.allows("com.android.chrome", emptyList()))
        assertEquals("com.android.settings", global.toCsv())
        assertEquals("<none>", global.describe(listOf("COM.ANDROID.CHROME", "")))
        assertEquals("com.android.settings", global.describe(listOf("COM.ANDROID.SETTINGS", "")))
        assertEquals("com.android.chrome", AppScope().describe(listOf("COM.ANDROID.CHROME", "")))

        val parsed = AppScope.parseCsv(" com.android.settings , ,com.android.chrome ")
        assertTrue(parsed.allows("com.android.chrome"))
        assertFalse(parsed.allows("com.example.app"))
        assertTrue(parsed.update(listOf("com.example.app")).contains("com.example.app"))
        assertTrue(parsed.allows("com.example.app"))
    }

    @Test
    fun rateLimiterUsesSlidingWindowAndSupportsBatches() {
        var now = 0L
        val limiter = RateLimiter(maxEvents = 3, windowMs = 1000L, clock = { now })
        assertTrue(limiter.check("a").allowed)
        assertTrue(limiter.check("a").allowed)
        val denied = limiter.check("a", 2)
        assertFalse(denied.allowed)
        assertTrue(denied.retryAfterMs in 1..1000)
        assertTrue(limiter.check("a").allowed)
        assertFalse(limiter.check("a").allowed)
        assertTrue(limiter.check("b").allowed)
        now = 1000L
        assertTrue(limiter.check("a").allowed)
        assertEquals(1, limiter.currentCount("a"))

        val batch = RateLimiter(maxEvents = 5, windowMs = 1000L, clock = { now })
        assertTrue(batch.check("x", 3).allowed)
        assertFalse(batch.check("x", 3).allowed)
        assertTrue(batch.check("x", 2).allowed)
        assertFalse(batch.check("x", 1).allowed)
        batch.reset("x")
        assertTrue(batch.check("x", 5).allowed)
        batch.reset()
        assertEquals(0, batch.currentCount("x"))
    }

    @Test
    fun auditLogPersistsFiltersAndSanitizes() {
        val dir = File(System.getProperty("java.io.tmpdir"), "octodroid_audit_test_${System.nanoTime()}")
        dir.mkdirs()
        val file = File(dir, "audit.jsonl")
        var now = 10L
        try {
            val log = AuditLog(file = file, maxEntries = 3, clock = { now })
            val first = log.record("tok-1", "laptop", "POST", "/act", "click", "Wi-Fi", "ok", "done")
            assertEquals(1L, first.seq)
            assertEquals(10L, first.ts)
            now = 20L
            log.record("tok-1", "laptop", "GET", "/tokens", status = "ok", detail = "line1\nline2\tsecret")
            log.record("tok-2", "phone", "POST", "/act", "click", "Pay", "safety_denied", "payment")
            log.record("tok-2", "phone", "POST", "/act", "click", "Send", "safety_denied", "send")

            val all = log.since(0L)
            assertEquals(3, all.size)
            assertEquals(listOf(2L, 3L, 4L), all.map { it.seq })
            assertFalse(all.any { it.detail.contains('\n') })
            assertEquals(4L, log.lastSeq())
            assertEquals(listOf(4L), log.since(3L).map { it.seq })
            // Incremental reads return the earliest entries after `since`, so a
            // capped page can be continued from the last returned seq.
            assertEquals(listOf(2L, 3L), log.since(0L, limit = 2).map { it.seq })
            assertEquals(listOf(2L), log.since(0L, limit = 1).map { it.seq })
            assertEquals(listOf(3L), log.since(2L, limit = 1).map { it.seq })
            assertTrue(file.readText().contains("\"seq\":4"))
            assertFalse(file.readText().contains("line1\nline2"))

            // Reload from disk keeps entries and sequence continuity.
            val reloaded = AuditLog(file = file, maxEntries = 10, clock = { 99L })
            assertTrue(reloaded.size() >= 1)
            assertEquals(4L, reloaded.lastSeq())
            assertEquals(5L, reloaded.record("tok-1", "laptop", "POST", "/scope", status = "ok").seq)
        } finally {
            dir.deleteRecursively()
        }
    }
}
