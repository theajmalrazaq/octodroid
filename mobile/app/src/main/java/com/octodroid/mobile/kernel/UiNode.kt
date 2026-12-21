package com.octodroid.mobile.kernel

import kotlinx.serialization.Serializable

@Serializable
data class NodeBounds(
    val left: Int,
    val top: Int,
    val right: Int,
    val bottom: Int,
) {
    val centerX: Int get() = (left + right) / 2
    val centerY: Int get() = (top + bottom) / 2
    val width: Int get() = (right - left).coerceAtLeast(0)
    val height: Int get() = (bottom - top).coerceAtLeast(0)

    fun isInsideViewport(screenWidth: Int, screenHeight: Int): Boolean {
        if (width <= 0 || height <= 0) return false
        return right > 0 && bottom > 0 && left < screenWidth && top < screenHeight
    }
}

@Serializable
data class UiNode(
    val id: Int,
    val cls: String,
    val label: String = "",
    val desc: String = "",
    val resId: String = "",
    val bounds: NodeBounds,
    val clickable: Boolean = false,
    val editable: Boolean = false,
    val scrollable: Boolean = false,
    val checked: Boolean? = null,
    val focused: Boolean = false,
    val source: String = "tree",
    val confidence: Float? = null,
) {
    val stableKey: String
        get() = "$cls|$resId|${bounds.left},${bounds.top},${bounds.right},${bounds.bottom}"

    val isInteractive: Boolean
        get() = clickable || editable || scrollable || checked != null || focused
}

@Serializable
data class ScreenSnapshot(
    val packageName: String,
    val timestampMs: Long,
    val screenWidth: Int,
    val screenHeight: Int,
    val nodes: List<UiNode>,
    val truncatedCount: Int = 0,
)

@Serializable
data class ActionTimings(
    val resolveMs: Long,
    val dispatchMs: Long,
    val settleMs: Long,
    val diffMs: Long,
    val totalMs: Long,
)

@Serializable
data class ActionOutcome(
    val ok: Boolean,
    val action: String,
    val code: String = "",
    val error: String? = null,
    val matchedNodeId: Int? = null,
    val settledBy: String = "none",
    val diffText: String = "",
    val capturedValue: String? = null,
    val ocrFallbackUsed: Boolean = false,
    val autoDismissed: String? = null,
    val timings: ActionTimings,
)
