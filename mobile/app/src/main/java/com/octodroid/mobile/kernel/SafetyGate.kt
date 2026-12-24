package com.octodroid.mobile.kernel

/**
 * Keyword/package based risk classifier for on-device automation actions.
 * Pure JVM logic so the gate can be unit-tested without Android framework classes.
 *
 * Risky clicks/typing are never executed silently: the bridge asks the human on
 * the desktop app for confirmation before dispatching them. No phone-side Allow/Deny UI is shown.
 */
enum class SafetyDecision {
    ALLOW,
    CONFIRM,
}

data class SafetyVerdict(
    val decision: SafetyDecision,
    val category: String = "",
    val reason: String = "",
) {
    val requiresConfirmation: Boolean get() = decision == SafetyDecision.CONFIRM

    companion object {
        val ALLOWED = SafetyVerdict(SafetyDecision.ALLOW)
    }
}

data class SafetyAction(
    val type: String,
    val selector: String = "",
    val text: String = "",
    val currentPackage: String = "",
    val targetPackage: String? = null,
)

class SafetyGate {
    companion object {
        private val paymentPhrases = listOf(
            "pay", "payment", "pay now", "purchase", "buy", "buy now", "checkout",
            "place order", "confirm order", "complete purchase", "subscribe",
            "donate", "donation", "transfer", "send money", "top up", "topup",
            "add funds", "withdraw", "proceed to pay", "confirm payment",
            "complete payment", "place your order", "authorize payment",
        )
        private val sendPhrases = listOf(
            "send", "send message", "send email", "send sms", "send now",
            "post", "post now", "publish", "publish now", "tweet", "submit",
            "reply all", "share now",
        )
        private val installPhrases = listOf(
            "install", "install now", "uninstall", "remove app", "update app",
            "upgrade", "accept and install", "confirm install",
        )
        private val deletePhrases = listOf(
            "delete", "delete all", "delete forever", "delete account", "erase",
            "factory reset", "reset phone", "remove account", "wipe", "clear data",
            "clear storage", "permanently delete",
        )
        private val paymentPackageHints = listOf(
            "wallet", "bank", "paypal", "venmo", "cashapp", "phonepe", "paytm",
            "gpay", "paisa", "braintree", "stripe", "revolut", "wise",
        )
        private val messagingPackageHints = listOf(
            "messag", "mms", "gmail", "email", "outlook", "whatsapp", "telegram",
            "messenger", "dialer", "com.android.contacts", "twitter", "instagram",
            "slack", "discord", "signal", "sms",
        )
        private val installerPackageHints = listOf(
            "packageinstaller", "vending", "samsungapps", "venezia", "market",
            "appstore", "installer",
        )
        private val priceRegex = Regex(
            """(?:[$€£¥₹]\s?\d+(?:[.,]\d{1,2})?|\b\d+(?:[.,]\d{1,2})?\s?(?:usd|eur|gbp|inr|rs)\b)"""
        )
        private val nonAlnum = Regex("[^a-z0-9]+")

        private fun normalizeLabel(raw: String): String =
            raw.lowercase().replace(nonAlnum, " ").trim()

        private fun containsPhrase(normalized: String, phrases: List<String>): String? {
            val padded = " $normalized "
            return phrases.firstOrNull { phrase ->
                padded.contains(" $phrase ")
            }
        }

        private fun packageMatches(pkg: String, hints: List<String>): Boolean {
            val p = pkg.trim().lowercase()
            if (p.isEmpty()) return false
            return hints.any { hint -> p == hint || p.contains(hint) }
        }

        fun isPaymentPackage(pkg: String): Boolean = packageMatches(pkg, paymentPackageHints)
        fun isMessagingPackage(pkg: String): Boolean = packageMatches(pkg, messagingPackageHints)
        fun isInstallerPackage(pkg: String): Boolean = packageMatches(pkg, installerPackageHints)
    }

    fun evaluate(action: SafetyAction): SafetyVerdict {
        val type = action.type.trim().lowercase()
        val pkg = action.currentPackage.trim()
        val clickLike = type in setOf("click", "long_click", "smart_click")
        val coordinateLike = type in setOf("tap", "tap_pct")
        val rawLabel = if (type == "fill") action.selector else action.selector.ifBlank { action.text }
        val normalized = normalizeLabel(rawLabel)
        val lowerRaw = rawLabel.lowercase()

        if (type == "open_url") {
            val url = action.selector.ifBlank { action.text }.trim().lowercase()
            if (url.endsWith(".apk") || url.contains(".apk?") || url.contains(".apk#")) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "install",
                    "opening an APK download/install URL '$url'",
                )
            }
            if (url.startsWith("mailto:") || url.startsWith("sms:")) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "send",
                    "composing a message via '$url'",
                )
            }
            return SafetyVerdict.ALLOWED
        }

        if (type == "launch") {
            val target = action.targetPackage.orEmpty().ifBlank { action.selector }
            if (isInstallerPackage(target)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "install",
                    "launching installer/store '$target'",
                )
            }
            return SafetyVerdict.ALLOWED
        }

        if (clickLike) {
            val installHit = containsPhrase(normalized, installPhrases)
            if (installHit != null) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "install",
                    "clicking install-related '$rawLabel'",
                )
            }
            if (isInstallerPackage(pkg) && normalized.contains("update")) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "install",
                    "clicking update in installer/store '$pkg'",
                )
            }
            val paymentHit = containsPhrase(normalized, paymentPhrases)
            if (paymentHit != null || priceRegex.containsMatchIn(lowerRaw)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "payment",
                    "clicking payment-related '$rawLabel'",
                )
            }
            if (isPaymentPackage(pkg)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "payment",
                    "clicking inside payment/banking app '$pkg'",
                )
            }
            val sendHit = containsPhrase(normalized, sendPhrases)
            if (sendHit != null) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "send",
                    "clicking send/submit '$rawLabel'",
                )
            }
            val deleteHit = containsPhrase(normalized, deletePhrases)
            if (deleteHit != null) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "delete",
                    "clicking destructive '$rawLabel'",
                )
            }
            return SafetyVerdict.ALLOWED
        }

        if (coordinateLike) {
            if (isPaymentPackage(pkg)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "payment",
                    "coordinate tap inside payment/banking app '$pkg'",
                )
            }
            if (isMessagingPackage(pkg)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "send",
                    "coordinate tap inside messaging app '$pkg'",
                )
            }
            return SafetyVerdict.ALLOWED
        }

        if (type == "press_enter") {
            if (isMessagingPackage(pkg)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "send",
                    "pressing Enter in messaging app '$pkg'",
                )
            }
            if (isPaymentPackage(pkg)) {
                return SafetyVerdict(
                    SafetyDecision.CONFIRM,
                    "payment",
                    "pressing Enter in payment/banking app '$pkg'",
                )
            }
            return SafetyVerdict.ALLOWED
        }

        return SafetyVerdict.ALLOWED
    }

    /**
     * Re-evaluate safety on the actual resolved [UiNode] immediately before dispatch,
     * preventing alternative/fallback selectors or scroll recovery from bypassing confirmation.
     */
    fun evaluateNode(actionType: String, node: UiNode, currentPackage: String): SafetyVerdict {
        val combined = listOf(node.label, node.desc, node.resId.substringAfterLast('/'))
            .filter { it.isNotBlank() }
            .joinToString(" ")
        return evaluate(
            SafetyAction(
                type = actionType,
                selector = combined,
                currentPackage = currentPackage,
            ),
        )
    }

    fun promptFor(verdict: SafetyVerdict): String {
        val reason = verdict.reason.replace(Regex("\\s+"), " ").take(90)
        return "Confirm ${verdict.category}: $reason"
    }
}
