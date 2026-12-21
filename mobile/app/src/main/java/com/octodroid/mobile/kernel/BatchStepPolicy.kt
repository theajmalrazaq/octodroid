package com.octodroid.mobile.kernel

/**
 * Pure-JVM adaptive batch step policy helpers:
 * - Structured step statuses with conservative legacy `ok` mapping
 * - Strict idempotency allowlist for bounded retries
 * - Fail-closed alternative selector resolution (rejects ambiguous recovery)
 * - Postcondition evaluation distinguishing composer input from completed intent
 */
enum class StepStatus(val wire: String) {
    SUCCESS("success"),
    RECOVERED("recovered"),
    SKIPPED("skipped"),
    UNCERTAIN("uncertain"),
    FAILED("failed"),
    REQUIRES_CONFIRMATION("requires_confirmation");

    /** Conservative mapping for legacy callers expecting a boolean `ok`. */
    fun toLegacyOk(): Boolean = when (this) {
        SUCCESS, RECOVERED, SKIPPED -> true
        UNCERTAIN, FAILED, REQUIRES_CONFIRMATION -> false
    }
}

data class RecoveredResolution(
    val node: UiNode?,
    val usedSelector: String,
    val recovered: Boolean,
    val ambiguous: Boolean = false,
)

enum class PostconditionVerdict {
    VERIFIED,
    UNCERTAIN,
    FAILED,
}

data class PostconditionCheck(
    val verdict: PostconditionVerdict,
    val reason: String = "",
)

object BatchStepPolicy {

    /** Unconditional allowlist of safe, read/wait-only actions eligible for bounded retries. */
    private val IDEMPOTENT_ACTIONS = setOf(
        "wait",
        "wait_for",
        "wait_text",
        "wait_any",
        "wait_gone",
        "capture",
        "look",
        "scroll_to",
        "hide_keyboard",
    )

    fun isIdempotent(actionType: String): Boolean =
        actionType.trim().lowercase() in IDEMPOTENT_ACTIONS

    /** Clamp requested retries to 0..2 for idempotent actions; force 0 for mutating actions. */
    fun allowedRetries(actionType: String, requested: Int): Int {
        if (!isIdempotent(actionType)) return 0
        return requested.coerceIn(0, 2)
    }

    /**
     * Resolve [primary] first; if missing, try [altSelectors] in order.
     * Any fallback selector that matches ambiguously (2+ interactive nodes) fails closed
     * so recovery never silently taps the wrong control.
     */
    fun resolveWithAlternatives(
        primary: String,
        altSelectors: List<String>,
        nodes: List<UiNode>,
    ): RecoveredResolution {
        val primaryRes = SelectorResolver.resolveDetailed(primary, nodes)
        if (primaryRes.node != null) {
            return RecoveredResolution(
                node = primaryRes.node,
                usedSelector = primary,
                recovered = false,
                ambiguous = primaryRes.isAmbiguous,
            )
        }
        for (alt in altSelectors) {
            val trimmed = alt.trim()
            if (trimmed.isEmpty()) continue
            val altRes = SelectorResolver.resolveDetailed(trimmed, nodes)
            if (altRes.node != null) {
                if (altRes.isAmbiguous) {
                    return RecoveredResolution(
                        node = null,
                        usedSelector = trimmed,
                        recovered = false,
                        ambiguous = true,
                    )
                }
                return RecoveredResolution(
                    node = altRes.node,
                    usedSelector = trimmed,
                    recovered = true,
                    ambiguous = false,
                )
            }
        }
        return RecoveredResolution(node = null, usedSelector = primary, recovered = false)
    }

    /**
     * Evaluate structured postconditions against the post-action UI snapshot:
     * - [expect]: substring/text that must appear on screen (diffText or any node label/desc)
     * - [expectGone]: text/selector that must no longer appear on screen
     * - [expectNotIn]: `"selector=>text"` rule verifying `text` is no longer inside that node
     *   (e.g., composer cleared even though the sent message text now exists in the transcript)
     */
    fun evaluatePostconditions(
        expect: String,
        expectGone: String,
        expectNotIn: String,
        afterNodes: List<UiNode>,
        diffText: String,
    ): PostconditionCheck {
        val fullText = afterNodes.joinToString(" ") { "${it.label} ${it.desc}" }

        if (expect.isNotBlank()) {
            val found = diffText.contains(expect, ignoreCase = true) ||
                fullText.contains(expect, ignoreCase = true)
            if (!found) {
                return PostconditionCheck(
                    PostconditionVerdict.FAILED,
                    "Expected '$expect' not found",
                )
            }
        }

        if (expectGone.isNotBlank()) {
            val stillPresent = SelectorResolver.resolve(expectGone, afterNodes) != null ||
                fullText.contains(expectGone, ignoreCase = true)
            if (stillPresent) {
                return PostconditionCheck(
                    PostconditionVerdict.FAILED,
                    "Expected '$expectGone' to be gone, but it is still visible",
                )
            }
        }

        if (expectNotIn.isNotBlank()) {
            val parts = expectNotIn.split("=>", limit = 2)
            if (parts.size == 2) {
                val containerSel = parts[0].trim()
                val forbiddenText = parts[1].trim()
                val container = SelectorResolver.resolve(containerSel, afterNodes)
                if (container == null) {
                    return PostconditionCheck(
                        PostconditionVerdict.UNCERTAIN,
                        "Container '$containerSel' not visible to verify '$forbiddenText' cleared",
                    )
                }
                val content = "${container.label} ${container.desc}"
                if (forbiddenText.isNotEmpty() && content.contains(forbiddenText, ignoreCase = true)) {
                    return PostconditionCheck(
                        PostconditionVerdict.FAILED,
                        "Text '$forbiddenText' is still inside '$containerSel'",
                    )
                }
            }
        }

        return PostconditionCheck(PostconditionVerdict.VERIFIED)
    }
}
