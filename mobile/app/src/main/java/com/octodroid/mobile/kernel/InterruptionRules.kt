package com.octodroid.mobile.kernel

import kotlinx.serialization.Serializable

@Serializable
data class InterruptionRule(
    val id: String,
    val description: String,
    val packageHints: List<String> = emptyList(),
    val requiredAnyLabels: List<String> = emptyList(),
    val dismissButtonLabels: List<String>,
    var enabled: Boolean = true,
)

@Serializable
data class InterruptionRulesResponse(
    val ok: Boolean = true,
    val rules: List<InterruptionRule>,
)

@Serializable
data class InterruptionRuleToggle(
    val id: String,
    val enabled: Boolean,
)

data class InterruptionMatch(
    val rule: InterruptionRule,
    val button: UiNode,
    val label: String,
)

/**
 * Built-in interruption watchers (permission, crash, rate-us, update, ad prompts).
 * Rules are evaluated against the live node list; only safe dismiss buttons are
 * clicked, never affirmative "Allow"/"Install" actions. JVM-testable so the
 * matching rules stay independent of Android framework classes.
 */
class InterruptionPolicy {
    private val rules: MutableList<InterruptionRule> = defaultRules()

    @Synchronized
    fun list(): List<InterruptionRule> = rules.map { it.copy() }

    @Synchronized
    fun setEnabled(id: String, enabled: Boolean): Boolean {
        val rule = rules.firstOrNull { it.id.equals(id.trim(), ignoreCase = true) } ?: return false
        rule.enabled = enabled
        return true
    }

    @Synchronized
    fun findMatch(packageName: String, nodes: List<UiNode>): InterruptionMatch? {
        if (nodes.isEmpty()) return null
        val pkg = packageName.trim().lowercase()
        val labels = nodes.map { nodeLabel(it) }.filter { it.isNotEmpty() }
        val combined = labels.joinToString(" ").let { normalizeLabel(it) }
        for (rule in rules) {
            if (!rule.enabled) continue
            val packageOk = rule.packageHints.isEmpty() ||
                rule.packageHints.any { pkg.contains(it.lowercase()) }
            if (!packageOk) continue
            val contentOk = rule.requiredAnyLabels.isEmpty() ||
                rule.requiredAnyLabels.any { combined.contains(normalizeLabel(it)) }
            if (!contentOk) continue
            for (wanted in rule.dismissButtonLabels) {
                val wantedNorm = normalizeLabel(wanted)
                val hit = nodes.firstOrNull { node ->
                    normalizeLabel(nodeLabel(node)) == wantedNorm
                }
                if (hit != null) {
                    return InterruptionMatch(rule, hit, nodeLabel(hit))
                }
            }
        }
        return null
    }

    private fun normalizeLabel(raw: String): String =
        raw.trim().lowercase().replace('\u2019', '\'').replace('\u2018', '\'')

    private fun nodeLabel(node: UiNode): String =
        node.label.trim().ifEmpty { node.desc.trim() }

    companion object {
        fun defaultRules(): MutableList<InterruptionRule> = mutableListOf(
            InterruptionRule(
                id = "permission_dialog",
                description = "Dismiss permission prompts with a safe negative action",
                packageHints = listOf("permissioncontroller"),
                requiredAnyLabels = listOf(
                    "allow",
                    "while using the app",
                    "only this time",
                    "don't allow",
                ),
                dismissButtonLabels = listOf("Don't allow", "Deny", "Not now", "Cancel"),
                enabled = true,
            ),
            InterruptionRule(
                id = "crash_dialog",
                description = "Dismiss app crash / ANR dialogs",
                requiredAnyLabels = listOf(
                    "keeps stopping",
                    "isn't responding",
                    "isn\u2019t responding",
                ),
                dismissButtonLabels = listOf("Close app", "OK"),
                enabled = true,
            ),
            InterruptionRule(
                id = "rate_us_prompt",
                description = "Dismiss rate-us / review prompts",
                requiredAnyLabels = listOf(
                    "rate us",
                    "rate this app",
                    "enjoying the app",
                    "enjoying this app",
                ),
                dismissButtonLabels = listOf("Not now", "No thanks", "Later", "Maybe later", "Close"),
                enabled = true,
            ),
            InterruptionRule(
                id = "update_prompt",
                description = "Dismiss update-available prompts",
                requiredAnyLabels = listOf(
                    "update available",
                    "new version available",
                    "update now",
                ),
                dismissButtonLabels = listOf("Not now", "Later", "Skip", "Close"),
                enabled = true,
            ),
            InterruptionRule(
                id = "ad_prompt",
                description = "Dismiss full-screen ad / sponsored interruptions",
                requiredAnyLabels = listOf(
                    "sponsored",
                    "advertisement",
                    "skip ad",
                ),
                dismissButtonLabels = listOf("Close", "Skip", "No thanks"),
                enabled = true,
            ),
        )
    }
}
