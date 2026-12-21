package com.octodroid.mobile.kernel

import kotlin.math.hypot

/**
 * Resolves compact selectors (#idx, #res_id, id:res_id, btn:Text, edit:Text, exact:Text,
 * substring, and spatial selectors like edit:below:Email or btn:right-of:Total) against UiNodes.
 */
data class ResolutionResult(
    val node: UiNode?,
    val matchKind: String = "none",
    val ambiguousCount: Int = 0,
) {
    val isAmbiguous: Boolean get() = ambiguousCount >= 2
}

object SelectorResolver {

    private val SPATIAL_OPS = listOf("below:", "above:", "left-of:", "right-of:", "near:")

    fun resolve(selector: String, nodes: List<UiNode>): UiNode? =
        resolveDetailed(selector, nodes).node

    /**
     * Resolve a selector with match metadata and ambiguity detection so adaptive
     * recovery can fail closed when multiple interactive controls tie.
     */
    fun resolveDetailed(selector: String, nodes: List<UiNode>): ResolutionResult {
        val raw = selector.trim()
        if (raw.isEmpty() || nodes.isEmpty()) return ResolutionResult(null)

        // 1. Spatial selector: e.g. "edit:below:Email" or "below:Email"
        for (op in SPATIAL_OPS) {
            val idx = raw.indexOf(op, ignoreCase = true)
            if (idx >= 0) {
                val prefix = raw.substring(0, idx).trim().trimEnd(':')
                val anchorQuery = raw.substring(idx + op.length).trim()
                val anchor = resolveBasic(anchorQuery, nodes) ?: return ResolutionResult(null)
                val candidates = filterByRole(prefix, nodes).filter { it.id != anchor.id }
                val hit = pickSpatial(op.lowercase(), anchor, candidates)
                return ResolutionResult(hit, matchKind = if (hit != null) "spatial" else "none", ambiguousCount = if (hit != null) 1 else 0)
            }
        }

        // Fast exact metadata checks before general fallback matching.
        val isIndex = raw.startsWith("#") && raw.drop(1).all { it.isDigit() } && raw.length > 1
        val isResId = raw.startsWith("id:", ignoreCase = true) || (raw.startsWith("#") && !isIndex)
        val isExact = raw.startsWith("exact:", ignoreCase = true)
        val isImg = raw.startsWith("img:", ignoreCase = true)
        val isOcr = raw.startsWith("ocr:", ignoreCase = true)

        val node = resolveBasic(raw, nodes) ?: return ResolutionResult(null)
        val matchKind = when {
            isIndex -> "index"
            isResId -> "resource_id"
            isExact -> "exact"
            isImg -> "template"
            isOcr -> "ocr"
            else -> "text"
        }

        val ambiguousCount = if (isIndex || isResId || isImg) {
            1
        } else {
            val query = when {
                isExact -> raw.drop(6).trim()
                isOcr -> raw.drop(4).trim().trim('"')
                raw.contains(':') && raw.substringBefore(':').trim().lowercase() in setOf("btn", "button", "edit", "input", "text") ->
                    raw.substringAfter(':').trim()
                else -> raw
            }
            val q = query.lowercase()
            val pool = if (raw.contains(':') && !isExact && !isOcr) {
                filterByRole(raw.substringBefore(':').trim(), nodes)
            } else {
                nodes
            }
            val exactInteractive = pool.count {
                it.isInteractive && (it.label.lowercase() == q || it.desc.lowercase() == q)
            }
            if (exactInteractive >= 2) {
                exactInteractive
            } else if (exactInteractive == 1) {
                1
            } else {
                val subInteractive = pool.count {
                    it.isInteractive && (it.label.lowercase().contains(q) || it.desc.lowercase().contains(q))
                }
                subInteractive.coerceAtLeast(1)
            }
        }

        return ResolutionResult(node = node, matchKind = matchKind, ambiguousCount = ambiguousCount)
    }

    private fun resolveBasic(raw: String, nodes: List<UiNode>): UiNode? {
        // Canvas selectors: learned image templates and on-device OCR text.
        if (raw.startsWith("img:", ignoreCase = true)) {
            val name = raw.drop(4).trim()
            if (name.isEmpty()) return null
            return nodes.firstOrNull {
                it.cls.equals("Template", ignoreCase = true) &&
                    (it.label.equals("img:$name", ignoreCase = true) || it.desc.equals(name, ignoreCase = true))
            } ?: nodes.firstOrNull { it.label.equals("img:$name", ignoreCase = true) }
        }
        if (raw.startsWith("ocr:", ignoreCase = true)) {
            val needle = raw.drop(4).trim().trim('"')
            if (needle.isEmpty()) return null
            return nodes.firstOrNull {
                it.cls.equals("OCR", ignoreCase = true) &&
                    (it.label.contains(needle, ignoreCase = true) || it.desc.contains(needle, ignoreCase = true))
            }
        }

        // #12 -> 1-based node index
        if (raw.startsWith("#") && raw.drop(1).all { it.isDigit() } && raw.length > 1) {
            val targetId = raw.drop(1).toIntOrNull() ?: return null
            return nodes.firstOrNull { it.id == targetId }
        }

        // id:res_id or #res_id
        if (raw.startsWith("id:", ignoreCase = true) || raw.startsWith("#")) {
            val target = if (raw.startsWith("#")) raw.drop(1) else raw.drop(3)
            nodes.firstOrNull {
                it.resId.equals(target, ignoreCase = true) ||
                    it.resId.endsWith("/$target", ignoreCase = true)
            }?.let { return it }
        }

        // exact:Text
        if (raw.startsWith("exact:", ignoreCase = true)) {
            val needle = raw.drop(6).trim()
            return nodes.firstOrNull {
                it.label.equals(needle, ignoreCase = true) ||
                    it.desc.equals(needle, ignoreCase = true)
            }
        }

        // btn:Text / edit:Text
        val colon = raw.indexOf(':')
        if (colon > 0) {
            val role = raw.substring(0, colon).trim().lowercase()
            val query = raw.substring(colon + 1).trim()
            if (role in setOf("btn", "button", "edit", "input", "text")) {
                val pool = filterByRole(role, nodes)
                return matchText(query, pool)
            }
        }

        return matchText(raw, nodes)
    }

    private fun filterByRole(role: String, nodes: List<UiNode>): List<UiNode> {
        return when (role.lowercase()) {
            "btn", "button" -> nodes.filter { it.clickable || it.cls.contains("Button", ignoreCase = true) }
            "edit", "input" -> nodes.filter { it.editable || it.cls.contains("EditText", ignoreCase = true) }
            "", "text" -> nodes
            else -> nodes
        }
    }

    private fun matchText(query: String, nodes: List<UiNode>): UiNode? {
        if (query.isEmpty()) return null
        val q = query.lowercase()
        // Prefer exact match, then startsWith, then substring, preferring interactive nodes.
        return nodes.firstOrNull { it.label.lowercase() == q || it.desc.lowercase() == q }
            ?: nodes.firstOrNull {
                it.isInteractive && (it.label.lowercase().contains(q) || it.desc.lowercase().contains(q))
            }
            ?: nodes.firstOrNull {
                it.label.lowercase().contains(q) || it.desc.lowercase().contains(q)
            }
    }

    private fun pickSpatial(op: String, anchor: UiNode, candidates: List<UiNode>): UiNode? {
        val ax = anchor.bounds.centerX.toDouble()
        val ay = anchor.bounds.centerY.toDouble()
        val filtered = when (op) {
            "below:" -> candidates.filter { it.bounds.centerY > anchor.bounds.centerY }
            "above:" -> candidates.filter { it.bounds.centerY < anchor.bounds.centerY }
            "right-of:" -> candidates.filter { it.bounds.centerX > anchor.bounds.centerX }
            "left-of:" -> candidates.filter { it.bounds.centerX < anchor.bounds.centerX }
            else -> candidates
        }
        return filtered.minByOrNull { hypot(it.bounds.centerX - ax, it.bounds.centerY - ay) }
    }

    /**
     * Returns labels shared by 2+ interactive nodes so the diff engine can emit
     * spatial/resource-id disambiguators automatically.
     */
    fun findAmbiguousLabels(nodes: List<UiNode>): Set<String> {
        val counts = mutableMapOf<String, Int>()
        for (n in nodes) {
            val lbl = n.label.ifBlank { n.desc }.trim()
            if (lbl.isNotEmpty() && n.isInteractive) {
                counts[lbl] = (counts[lbl] ?: 0) + 1
            }
        }
        return counts.filterValues { it >= 2 }.keys
    }
}
