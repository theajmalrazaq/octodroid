package com.octodroid.mobile.tokens

import com.octodroid.mobile.kernel.ScreenSnapshot
import com.octodroid.mobile.kernel.SelectorResolver
import com.octodroid.mobile.kernel.UiNode

/**
 * Phase 2 Token Engine:
 * Produces a single compact observation representation:
 * - interactive-only + viewport-only by default
 * - structural node diff against previous snapshot when on the same package
 * - explicit `truncated: N` marker when capped
 * - spatial/resource-id disambiguators when two nodes share a label
 */
class ScreenDiffEngine(
    private val maxNodes: Int = Int.MAX_VALUE,
) {
    private var previousSnapshot: ScreenSnapshot? = null

    fun reset() {
        previousSnapshot = null
    }

    fun formatObservation(current: ScreenSnapshot): String {
        val prev = previousSnapshot
        previousSnapshot = current

        val ambiguous = SelectorResolver.findAmbiguousLabels(current.nodes)
        val samePackage = prev != null && prev.packageName == current.packageName

        if (!samePackage || prev == null) {
            return formatFull(current, ambiguous)
        }

        val prevByKey = prev.nodes.associateBy { it.stableKey }
        val currByKey = current.nodes.associateBy { it.stableKey }

        val added = mutableListOf<UiNode>()
        val changed = mutableListOf<UiNode>()
        var unchangedCount = 0

        for (node in current.nodes) {
            val old = prevByKey[node.stableKey]
            when {
                old == null -> added += node
                old.label != node.label || old.checked != node.checked || old.focused != node.focused -> changed += node
                else -> unchangedCount++
            }
        }
        val removedCount = prev.nodes.count { it.stableKey !in currByKey }

        // If nothing changed, emit ultra-compact 1-line heartbeat.
        if (added.isEmpty() && changed.isEmpty() && removedCount == 0) {
            return "pkg=${current.packageName} unchanged=$unchangedCount"
        }

        // If >70% of nodes changed, a full compact view is clearer and shorter than a huge diff.
        if (added.size + changed.size > (current.nodes.size * 0.7).toInt().coerceAtLeast(8)) {
            return formatFull(current, ambiguous)
        }

        val sb = StringBuilder()
        sb.append("pkg=${current.packageName} diff (+${added.size} ~${changed.size} -${removedCount} =$unchangedCount)\n")
        val deltaNodes = (added + changed).take(maxNodes)
        for (node in deltaNodes) {
            sb.append(formatNodeLine(node, ambiguous)).append('\n')
        }
        val extraTruncated = current.truncatedCount + ((added.size + changed.size) - deltaNodes.size).coerceAtLeast(0)
        if (extraTruncated > 0) {
            sb.append("truncated: $extraTruncated")
        }
        return sb.toString().trimEnd()
    }

    private fun formatFull(snapshot: ScreenSnapshot, ambiguous: Set<String>): String {
        val sb = StringBuilder()
        sb.append("pkg=${snapshot.packageName} nodes=${snapshot.nodes.size}\n")
        val shown = snapshot.nodes.take(maxNodes)
        for (node in shown) {
            sb.append(formatNodeLine(node, ambiguous)).append('\n')
        }
        val truncated = snapshot.truncatedCount + (snapshot.nodes.size - shown.size).coerceAtLeast(0)
        if (truncated > 0) {
            sb.append("truncated: $truncated")
        }
        return sb.toString().trimEnd()
    }

    private fun formatNodeLine(node: UiNode, ambiguous: Set<String>): String {
        val shortCls = node.cls.substringAfterLast('.').ifBlank { "View" }
        val lbl = node.label.ifBlank { node.desc }.replace('\n', ' ').take(64)
        val parts = mutableListOf("[#${node.id}] $shortCls")
        if (lbl.isNotEmpty()) parts += "'$lbl'"
        if (node.resId.isNotEmpty()) {
            val shortId = node.resId.substringAfterLast('/')
            parts += "#$shortId"
        }
        if (node.checked != null) parts += if (node.checked) "[checked]" else "[unchecked]"
        if (node.editable) parts += "[edit]"
        if (lbl in ambiguous || lbl.isEmpty()) {
            parts += "@${node.bounds.centerX},${node.bounds.centerY}"
        }
        if (node.source.isNotEmpty() && node.source != "tree") {
            val conf = node.confidence?.let { ((it * 100).toInt() / 100.0).toString() }
            parts += if (conf != null) "[${node.source} $conf]" else "[${node.source}]"
        }
        return parts.joinToString(" ")
    }
}
