package com.octodroid.mobile.kernel

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import com.octodroid.mobile.bridge.BridgeState
import com.octodroid.mobile.tokens.ScreenDiffEngine
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.roundToInt
import kotlin.system.measureTimeMillis

/**
 * Abstraction over on-device UI perception & action dispatch so the orchestrator
 * runs identically on-device (AgentAccessibilityService) and in JVM unit tests.
 */
interface ScreenController {
    fun dumpSnapshot(interactiveOnly: Boolean = true, viewportOnly: Boolean = true): ScreenSnapshot
    suspend fun execute(
        type: String,
        selector: String = "",
        text: String = "",
        x: Float = 0f,
        y: Float = 0f,
        xPct: Float = 0f,
        yPct: Float = 0f,
        direction: String = "down",
        expect: String = "",
        pattern: String = "",
        ifVisible: String = "",
        settleMs: Long = 400L,
        quietWindowMs: Long = 100L,
        skipDiff: Boolean = false,
        path: String = "",
        durationMs: Long = 0L,
    ): ActionOutcome
    fun launchPackage(packageName: String): Boolean
    fun listInstalledApps(forceRefresh: Boolean = false): List<Pair<String, String>> = emptyList()
    fun getAppIconPng(packageName: String, sizePx: Int = 64): ByteArray? = null
    fun currentStateVersion(): Long = 0L
    fun lastActionSnapshot(): ScreenSnapshot? = null
    suspend fun dumpSnapshotWithTier2(forceTier2: Boolean = false): Pair<ScreenSnapshot, Int> =
        dumpSnapshot(interactiveOnly = false, viewportOnly = true) to 1
    suspend fun captureLazyScreenshot(maxWidth: Int = 720, quality: Int = 75, grid: Boolean = false, som: Boolean = false): Triple<ByteArray, Int, Int>? = null
    fun showWorkingOverlay(status: String = "Octodroid is working…", onStop: () -> Unit = {}) {}
    fun updateWorkingOverlay(status: String) {}
    fun finishWorkingOverlayStep() {}
    fun hideWorkingOverlay() {}
    suspend fun confirmRisk(prompt: String): Boolean = false
}

class AgentAccessibilityService : AccessibilityService(), ScreenController {

    companion object {
        @Volatile
        var instance: AgentAccessibilityService? = null
            private set

        val SYSTEM_DIALOG_DISMISS_TARGETS = listOf(
            "Don't allow",
            "Don\u2019t allow",
            "Deny",
            "Not now",
            "No thanks",
            "Maybe later",
            "Later",
            "Cancel",
            "Close app",
            "Dismiss",
            "Got it",
            "Skip",
            "Wait",
            "OK",
        )
    }

    private val settler = EventDrivenSettler()
    private val diffEngine = ScreenDiffEngine()
    private val cacheScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    val watchRegistry = ScreenWatcherRegistry()
    val interruptionPolicy = InterruptionPolicy()
    private val templateStore by lazy { TemplateStore(File(filesDir, "templates")) }
    private val regionFingerprints = ConcurrentHashMap<String, ByteArray>()
    @Volatile
    var pausedReason: String? = null
    @Volatile
    var cancelRequested: Boolean = false

    fun requestCancel() {
        cancelRequested = true
        pausedReason = null
        overlay.cancelPendingInput()
    }

    fun clearCancel() {
        cancelRequested = false
    }
    @Volatile
    private var lastWatchSnapshotMs: Long = 0L
    @Volatile
    private var lastEventPackage: String = ""
    private val overlay by lazy { WorkingOverlay(this) }
    private var lastRawNodes: List<Pair<UiNode, AccessibilityNodeInfo>> = emptyList()
    @Volatile private var cachedSelectorSnapshot: ScreenSnapshot? = null
    @Volatile private var cachedSelectorRaw: List<Pair<UiNode, AccessibilityNodeInfo>> = emptyList()
    @Volatile private var cachedSelectorAtMs: Long = 0L
    private fun invalidateSelectorCache() {
        cachedSelectorSnapshot = null
        cachedSelectorRaw = emptyList()
        cachedSelectorAtMs = 0L
    }
    @Volatile
    private var cachedApps: List<Pair<String, String>> = emptyList()
    private var tier2FrameHash: Long = 0L
    private var tier2HasCache: Boolean = false
    private var tier2CacheSeq: Long = -1L
    private var tier2CachePkg: String = ""
    private var tier2CachedOcr: List<UiNode> = emptyList()
    private var tier2CachedDetector: List<UiNode> = emptyList()
    private var tier2CachedMerged: ScreenSnapshot? = null
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private val watchSnapshotPending = java.util.concurrent.atomic.AtomicBoolean(false)
    @Volatile private var pendingWatchPkg: String = ""
    @Volatile private var pendingWatchEventType: String = ""
    @Volatile private var pendingWatchTexts: List<String> = emptyList()
    private val watchSnapshotRunnable = Runnable {
        watchSnapshotPending.set(false)
        val now = System.currentTimeMillis()
        if (!watchRegistry.hasActive(now) || !watchRegistry.needsNodes(now)) return@Runnable
        lastWatchSnapshotMs = now
        runCatching {
            val nodes = dumpSnapshot(interactiveOnly = false, viewportOnly = true).nodes
            watchRegistry.observe(
                WatchObservation(
                    packageName = pendingWatchPkg,
                    eventType = pendingWatchEventType,
                    texts = pendingWatchTexts,
                    nodes = nodes,
                    timestampMs = now,
                ),
            )
        }
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
        cacheScope.launch {
            runCatching { listInstalledApps(forceRefresh = true) }
        }
        val prefs = getSharedPreferences("octodroid_bridge", MODE_PRIVATE)
        if (prefs.getBoolean("auto_control_pending", false)) {
            prefs.edit().putBoolean("auto_control_pending", false).apply()
            startIdleControlOverlay()
        }
    }

    override fun onDestroy() {
        cacheScope.cancel()
        overlay.hide()
        if (instance === this) instance = null
        super.onDestroy()
    }

    fun startIdleControlOverlay() {
        getSharedPreferences("octodroid_bridge", MODE_PRIVATE).edit()
            .putBoolean("started", true)
            .putBoolean("auto_control_pending", false)
            .apply()
        BridgeState.setStarted(true)
        overlay.setKeepScreenOn(false)
        overlay.show("Idle · Waiting for task…", autoHideMs = 0L, persistent = true) {
            getSharedPreferences("octodroid_bridge", MODE_PRIVATE).edit().putBoolean("started", false).apply()
            BridgeState.setStarted(false)
        }
    }

    override fun showWorkingOverlay(status: String, onStop: () -> Unit) {
        overlay.show(status, autoHideMs = if (overlay.persistentSession) 0L else 12_000L) {
            getSharedPreferences("octodroid_bridge", MODE_PRIVATE).edit().putBoolean("started", false).apply()
            BridgeState.setStarted(false)
            onStop()
        }
        overlay.setKeepScreenOn(true)
    }

    override fun updateWorkingOverlay(status: String) {
        overlay.update(status, autoHideMs = if (overlay.persistentSession) 0L else 12_000L)
        overlay.setKeepScreenOn(true)
    }

    override fun finishWorkingOverlayStep() {
        overlay.setKeepScreenOn(false)
        overlay.returnToIdleIfPersistent()
    }

    override fun hideWorkingOverlay() {
        getSharedPreferences("octodroid_bridge", MODE_PRIVATE).edit().putBoolean("started", false).apply()
        BridgeState.setStarted(false)
        overlay.setKeepScreenOn(false)
        overlay.hide()
    }

    override suspend fun confirmRisk(prompt: String): Boolean {
        pausedReason = "Safety confirmation: ${prompt.take(80)}"
        return try {
            overlay.awaitSafetyConfirmation(prompt)
        } finally {
            pausedReason = null
        }
    }

    fun currentPackageName(): String = activePackageName()

    fun resolveLaunchTargetPackage(query: String): String? = resolveLaunchPackage(query)

    fun resolveBrowserPackage(): String? {
        return runCatching {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse("https://example.com")).apply {
                addCategory(Intent.CATEGORY_BROWSABLE)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                packageManager.resolveActivity(intent, PackageManager.ResolveInfoFlags.of(0L))
            } else {
                @Suppress("DEPRECATION")
                packageManager.resolveActivity(intent, 0)
            }
            resolved?.activityInfo?.packageName
        }.getOrNull()
    }

    fun setSkipEdgeGlow(skip: Boolean) {
        overlay.skipEdgeGlow = skip
    }

    override fun onInterrupt() = Unit

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        if (event == null) return
        val pkg = event.packageName?.toString()
        if (event.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED && !pkg.isNullOrBlank()) {
            lastEventPackage = pkg
        }
        val typeName = when (event.eventType) {
            AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED -> "WINDOW_CHANGED"
            AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED -> "CONTENT_CHANGED"
            AccessibilityEvent.TYPE_VIEW_SCROLLED -> "SCROLLED"
            AccessibilityEvent.TYPE_VIEW_CLICKED -> "CLICKED"
            AccessibilityEvent.TYPE_VIEW_TEXT_CHANGED -> "TEXT_CHANGED"
            else -> "OTHER"
        }
        settler.onAccessibilityEvent(pkg, typeName)
        runCatching {
            val now = System.currentTimeMillis()
            if (watchRegistry.hasActive(now)) {
                val texts = mutableListOf<String>()
                event.text?.forEach { t -> if (t != null) texts.add(t.toString()) }
                event.contentDescription?.let { texts.add(it.toString()) }
                // Keep onAccessibilityEvent() lightweight: evaluate text/package rules
                // immediately and coalesce selector-based AX tree dumps on the main handler.
                if (watchRegistry.needsNodes(now)) {
                    pendingWatchPkg = pkg.orEmpty()
                    pendingWatchEventType = typeName
                    pendingWatchTexts = texts
                    if (watchSnapshotPending.compareAndSet(false, true)) {
                        val delayMs = (180L - (now - lastWatchSnapshotMs)).coerceAtLeast(16L)
                        mainHandler.postDelayed(watchSnapshotRunnable, delayMs)
                    }
                } else {
                    watchRegistry.observe(
                        WatchObservation(
                            packageName = pkg.orEmpty(),
                            eventType = typeName,
                            texts = texts,
                            nodes = emptyList(),
                            timestampMs = now,
                        )
                    )
                }
            }
        }
    }

    private fun activePackageName(): String =
        rootInActiveWindow?.packageName?.toString()
            ?: windows?.firstOrNull { it.isActive && it.root != null }
                ?.root?.packageName?.toString()
            ?: ""

    private fun emptySnapshot(): ScreenSnapshot {
        val (w, h) = getDisplaySize()
        return ScreenSnapshot(
            packageName = activePackageName(),
            timestampMs = System.currentTimeMillis(),
            screenWidth = w,
            screenHeight = h,
            nodes = emptyList(),
        )
    }

    private fun isBrowserPackage(pkg: String): Boolean {
        val p = pkg.lowercase()
        return p.contains("chrome") || p.contains("browser") || p.contains("firefox") ||
            p.contains("opera") || p.contains("webview") || p.contains("chromium")
    }

    private fun screenSignature(): String {
        val root = rootInActiveWindow ?: return ""
        val sb = StringBuilder(256)
        fun walk(node: AccessibilityNodeInfo?, depth: Int) {
            if (node == null || depth > 8 || sb.length > 4096) return
            val text = node.text?.toString().orEmpty().trim()
            val desc = node.contentDescription?.toString().orEmpty().trim()
            if (text.isNotEmpty() || desc.isNotEmpty()) {
                sb.append(text.take(80)).append('|').append(desc.take(80)).append('\n')
            }
            for (i in 0 until node.childCount) {
                walk(node.getChild(i), depth + 1)
                if (sb.length > 4096) return
            }
        }
        walk(root, 0)
        return sb.toString()
    }

    override fun dumpSnapshot(interactiveOnly: Boolean, viewportOnly: Boolean): ScreenSnapshot {
        val (w, h) = getDisplaySize()
        val root = rootInActiveWindow
            ?: windows?.firstOrNull { it.isActive && it.root != null }?.root
            ?: return ScreenSnapshot(
                packageName = "",
                timestampMs = System.currentTimeMillis(),
                screenWidth = w,
                screenHeight = h,
                nodes = emptyList(),
            )
        val pkg = root.packageName?.toString().orEmpty()
        val nativeNodes = mutableListOf<Pair<UiNode, AccessibilityNodeInfo>>()
        val webViewRoots = mutableListOf<AccessibilityNodeInfo>()
        var nextId = 1
        var truncated = 0

        fun childAt(node: AccessibilityNodeInfo, idx: Int): AccessibilityNodeInfo? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                node.getChild(idx, AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_HYBRID)
            } else {
                node.getChild(idx)
            }

        fun collectNode(node: AccessibilityNodeInfo, target: MutableList<Pair<UiNode, AccessibilityNodeInfo>>, cap: Int): Boolean {
            if (!node.isVisibleToUser) return false
            val rect = Rect()
            node.getBoundsInScreen(rect)
            if (viewportOnly) {
                if (!rect.intersect(0, 0, w, h) || rect.isEmpty) return false
            }
            val bounds = NodeBounds(rect.left, rect.top, rect.right, rect.bottom)
            val label = node.text?.toString().orEmpty().trim()
            val desc = node.contentDescription?.toString().orEmpty().trim()
            val resId = node.viewIdResourceName.orEmpty()
            val cls = node.className?.toString().orEmpty()
            val interactive = node.isClickable || node.isEditable || node.isScrollable || node.isCheckable || node.isFocused
            val keepByViewport = !viewportOnly || bounds.isInsideViewport(w, h)
            val keepByRole = !interactiveOnly || interactive || (label.isNotEmpty() && bounds.height > 0)

            if (keepByViewport && keepByRole && (interactive || label.isNotEmpty() || desc.isNotEmpty())) {
                if (target.size < cap) {
                    val ui = UiNode(
                        id = nextId++,
                        cls = cls,
                        label = label,
                        desc = desc,
                        resId = resId,
                        bounds = bounds,
                        clickable = node.isClickable,
                        editable = node.isEditable,
                        scrollable = node.isScrollable,
                        checked = if (node.isCheckable) node.isChecked else null,
                        focused = node.isFocused,
                    )
                    target += ui to node
                    return true
                } else {
                    truncated++
                }
            }
            return false
        }

        fun walkNative(node: AccessibilityNodeInfo?, depth: Int = 0) {
            if (node == null || depth > 75 || nativeNodes.size >= 120) return
            val cls = node.className?.toString().orEmpty()
            if (cls.contains("WebView", ignoreCase = true)) {
                webViewRoots += node
                return
            }
            collectNode(node, nativeNodes, 120)
            for (i in 0 until node.childCount) {
                if (nativeNodes.size >= 120) return
                walkNative(childAt(node, i), depth + 1)
            }
        }

        fun walkWeb(node: AccessibilityNodeInfo?, depth: Int = 0) {
            if (node == null || depth > 75 || nativeNodes.size >= 120) return
            collectNode(node, nativeNodes, 120)
            for (i in 0 until node.childCount) {
                if (nativeNodes.size >= 120) return
                walkWeb(childAt(node, i), depth + 1)
            }
        }

        walkNative(root)
        val extraRoots = windows
            ?.asSequence()
            ?.filter { wInfo ->
                val r = wInfo.root
                r != null &&
                    r != root &&
                    wInfo.type != AccessibilityWindowInfo.TYPE_INPUT_METHOD &&
                    wInfo.type != AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY &&
                    !(pkg != packageName && r.packageName?.toString() == packageName)
            }
            ?.mapNotNull { it.root }
            ?.toList()
            .orEmpty()
        for (extra in extraRoots) {
            if (nativeNodes.size >= 120) break
            walkNative(extra)
        }
        for (wv in webViewRoots) {
            if (nativeNodes.size >= 120) break
            walkWeb(wv)
        }
        val snapshot = ScreenSnapshot(
            packageName = pkg,
            timestampMs = System.currentTimeMillis(),
            screenWidth = w,
            screenHeight = h,
            nodes = nativeNodes.map { it.first },
            truncatedCount = truncated,
        )
        lastRawNodes = nativeNodes
        cachedSelectorSnapshot = snapshot
        cachedSelectorRaw = nativeNodes
        cachedSelectorAtMs = System.currentTimeMillis()
        return snapshot
    }

    private suspend fun autoDismissInterruption(nodes: List<UiNode>): String? {
        val match = interruptionPolicy.findMatch(activePackageName(), nodes) ?: return null
        val rawNode = lastRawNodes.firstOrNull { it.first.id == match.button.id }?.second
        val clicked = clickNodeOrTap(rawNode, match.button)
        if (!clicked) return null
        val label = "${match.rule.id}:${match.label}"
        BridgeState.appendLog("auto-dismissed $label")
        return label
    }

    private fun usesCanvasSelector(vararg selectors: String): Boolean =
        selectors.any { raw ->
            val lower = raw.lowercase()
            lower.startsWith("img:") || lower.startsWith("ocr:") ||
                lower.contains(":img:") || lower.contains(":ocr:")
        }

    private suspend fun snapshotForSelector(
        vararg selectors: String,
        forceFresh: Boolean = false,
    ): ScreenSnapshot {
        if (usesCanvasSelector(*selectors)) {
            return dumpSnapshotWithTier2(forceTier2 = true).first
        }
        if (!forceFresh) {
            val cached = cachedSelectorSnapshot
            val ageMs = System.currentTimeMillis() - cachedSelectorAtMs
            if (cached != null && ageMs in 0..2500L) {
                lastRawNodes = cachedSelectorRaw
                return cached
            }
        }
        return dumpSnapshot(interactiveOnly = false, viewportOnly = true)
    }

    @Volatile private var cachedActionSnapshot: ScreenSnapshot? = null

    override fun currentStateVersion(): Long = settler.currentSeq()

    override fun lastActionSnapshot(): ScreenSnapshot? = cachedActionSnapshot

    override suspend fun execute(
        type: String,
        selector: String,
        text: String,
        x: Float,
        y: Float,
        xPct: Float,
        yPct: Float,
        direction: String,
        expect: String,
        pattern: String,
        ifVisible: String,
        settleMs: Long,
        quietWindowMs: Long,
        skipDiff: Boolean,
        path: String,
        durationMs: Long,
    ): ActionOutcome {
        val totalStart = System.currentTimeMillis()
        var actionBaselineSeq = settler.currentSeq()
        cachedActionSnapshot = null
        var resolveMs = 0L
        var dispatchMs = 0L
        var matchedId: Int? = null
        var ok = false
        var err: String? = null
        var captured: String? = null
        var autoDismissed: String? = null
        var autoDismissCount = 0

        val lowerType = type.lowercase()
        val needsPreSnapshot = ifVisible.isNotBlank() || lowerType !in setOf(
            "launch", "open_url", "back", "home", "recents",
            "wait", "tap", "tap_pct", "drag", "drag_pct", "hitl", "wait_human", "hide_keyboard",
        )
        val snap = if (needsPreSnapshot) {
            val freshTypes = setOf("wait_for", "wait_text", "wait_any", "wait_gone", "scroll_to")
            snapshotForSelector(selector, ifVisible, expect, forceFresh = lowerType in freshTypes)
        } else {
            emptySnapshot()
        }
        val uiNodes = snap.nodes

        // Conditional guard: if_visible only runs when needle is present on screen
        if (ifVisible.isNotBlank() && SelectorResolver.resolve(ifVisible, uiNodes) == null) {
            return ActionOutcome(
                ok = true,
                action = type,
                settledBy = "skipped_if_visible",
                diffText = diffEngine.formatObservation(snap),
                timings = ActionTimings(0, 0, 0, 0, System.currentTimeMillis() - totalStart),
            )
        }

        // Capture the baseline immediately before action dispatch (after pre-action
        // snapshots, selector resolution, and guards) so earlier events are not
        // misattributed to this action.
        actionBaselineSeq = settler.currentSeq()

        when (type.lowercase()) {
            "click" -> {
                var target: UiNode? = null
                resolveMs = measureTimeMillis { target = SelectorResolver.resolve(selector, uiNodes) }
                if (target == null) {
                    err = "Element not found: $selector"
                } else {
                    matchedId = target!!.id
                    val rawNode = lastRawNodes.firstOrNull { it.first.id == target!!.id }?.second
                    actionBaselineSeq = settler.currentSeq()
                    dispatchMs = measureTimeMillis { ok = clickNodeOrTap(rawNode, target!!) }
                    if (!ok) err = "Click dispatch failed for $selector"
                }
            }
            "long_click" -> {
                var target: UiNode? = null
                resolveMs = measureTimeMillis { target = SelectorResolver.resolve(selector, uiNodes) }
                if (target == null) {
                    err = "Element not found: $selector"
                } else {
                    matchedId = target!!.id
                    val rawNode = lastRawNodes.firstOrNull { it.first.id == target!!.id }?.second
                    dispatchMs = measureTimeMillis { ok = longClickNodeOrTap(rawNode, target!!) }
                    if (!ok) err = "Long-click dispatch failed for $selector"
                }
            }
            "press_enter" -> {
                dispatchMs = measureTimeMillis { ok = performImeEnter(uiNodes) }
                if (!ok) err = "IME enter failed (no focused input)"
            }
            "fill" -> {
                var target: UiNode? = null
                resolveMs = measureTimeMillis { target = SelectorResolver.resolve(selector, uiNodes) }
                if (target == null) {
                    err = "Input element not found: $selector"
                } else {
                    matchedId = target!!.id
                    val rawNode = lastRawNodes.firstOrNull { it.first.id == target!!.id }?.second
                    dispatchMs = measureTimeMillis {
                        if (rawNode != null) {
                            rawNode.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
                            val args = Bundle().apply {
                                putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
                            }
                            ok = rawNode.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
                        }
                    }
                    if (!ok) err = "ACTION_SET_TEXT failed for $selector"
                }
            }
            "tap" -> {
                dispatchMs = measureTimeMillis { ok = dispatchTap(x, y) }
                if (!ok) err = "Gesture tap failed at ($x, $y)"
            }
            "tap_pct" -> {
                val tx = (xPct / 100f) * snap.screenWidth
                val ty = (yPct / 100f) * snap.screenHeight
                dispatchMs = measureTimeMillis { ok = dispatchTap(tx, ty) }
                if (!ok) err = "Gesture tap_pct failed at ($xPct%, $yPct%)"
            }
            "drag", "drag_pct" -> {
                val rawPath = path.ifBlank { text }.ifBlank { selector }
                val isPct = lowerType == "drag_pct"
                val points = rawPath.split(';').mapNotNull { seg ->
                    val parts = seg.trim().split(',')
                    if (parts.size != 2) return@mapNotNull null
                    val px = parts[0].trim().toFloatOrNull() ?: return@mapNotNull null
                    val py = parts[1].trim().toFloatOrNull() ?: return@mapNotNull null
                    if (isPct) {
                        (px / 100f) * snap.screenWidth to (py / 100f) * snap.screenHeight
                    } else {
                        px to py
                    }
                }
                if (points.size < 2) {
                    ok = false
                    err = "$lowerType requires at least 2 x,y points separated by ';', got '$rawPath'"
                } else {
                    val dur = if (durationMs > 0L) durationMs.coerceIn(100L, 5000L)
                    else (250L + (points.size - 1) * 120L).coerceIn(300L, 4000L)
                    dispatchMs = measureTimeMillis { ok = dispatchDragPath(points, dur) }
                    if (!ok) err = "Gesture $lowerType failed (${points.size} points)"
                }
            }
            "scroll" -> {
                val hasScrollable = uiNodes.any { it.scrollable }
                if (!hasScrollable) {
                    ok = false
                    err = formatScrollFailure("no_scrollable_node", uiNodes)
                } else {
                    val beforeSig = screenSignature()
                    val gestured: Boolean
                    dispatchMs = measureTimeMillis { gestured = performScroll(snap.screenWidth, snap.screenHeight, direction) }
                    if (!gestured) {
                        ok = false
                        err = formatScrollFailure("gesture_failed", uiNodes)
                    } else {
                        settler.awaitSettle(quietWindowMs = 110L, maxWaitMs = 400L)
                        val afterSig = screenSignature()
                        if (beforeSig.isNotEmpty() && afterSig == beforeSig) {
                            ok = false
                            err = formatScrollFailure("no_change", dumpSnapshot(interactiveOnly = false, viewportOnly = true).nodes)
                        } else {
                            ok = true
                        }
                    }
                }
            }
            "scroll_to" -> {
                val targetQuery = selector.ifBlank { text }
                var found: UiNode? = SelectorResolver.resolve(targetQuery, uiNodes)
                var failReason = "no_change"
                var lastNodes = uiNodes
                if (found == null && uiNodes.none { it.scrollable }) {
                    failReason = "no_scrollable_node"
                } else {
                    dispatchMs = measureTimeMillis {
                        var attempts = 0
                        while (found == null && attempts < 6 && !cancelRequested) {
                            if (autoDismissCount < 2) {
                                val dismissed = autoDismissInterruption(lastNodes)
                                if (dismissed != null) {
                                    autoDismissed = dismissed
                                    autoDismissCount++
                                    lastNodes = snapshotForSelector(targetQuery, forceFresh = true).nodes
                                    found = SelectorResolver.resolve(targetQuery, lastNodes)
                                    if (found != null) break
                                }
                            }
                            attempts++
                            val beforeSig = screenSignature()
                            if (!performScroll(snap.screenWidth, snap.screenHeight, direction)) {
                                failReason = "gesture_failed"
                                break
                            }
                            settler.awaitSettle(quietWindowMs = 110L, maxWaitMs = 500L)
                            val nextSnap = snapshotForSelector(targetQuery, forceFresh = true)
                            lastNodes = nextSnap.nodes
                            found = SelectorResolver.resolve(targetQuery, nextSnap.nodes)
                            if (found == null && beforeSig.isNotEmpty() && screenSignature() == beforeSig) {
                                failReason = "end_of_list"
                                break
                            }
                        }
                    }
                }
                if (cancelRequested) {
                    ok = false
                    err = "Cancelled by user"
                } else if (found != null) {
                    ok = true
                    matchedId = found!!.id
                } else {
                    err = formatScrollFailure(failReason, lastNodes)
                }
            }
            "capture" -> {
                val haystack = if (selector.isNotBlank()) {
                    val node = SelectorResolver.resolve(selector, uiNodes)
                    matchedId = node?.id
                    listOfNotNull(node?.label, node?.desc).joinToString(" ")
                } else {
                    uiNodes.joinToString("\n") { "${it.label} ${it.desc}".trim() }
                }
                val regex = runCatching { Regex(pattern) }.getOrNull()
                val match = regex?.find(haystack)
                captured = match?.groupValues?.getOrNull(1) ?: match?.value ?: ""
                ok = captured.isNotEmpty()
                if (!ok) err = "capture('$pattern') matched nothing"
            }
            "dismiss" -> {
                var dismissedAny = false
                dispatchMs = measureTimeMillis {
                    val targets = SYSTEM_DIALOG_DISMISS_TARGETS
                        .map { it.trim().lowercase().replace('\u2019', '\'').replace('\u2018', '\'') }
                        .toSet()
                    for (candidate in uiNodes) {
                        val rawLabel = (if (candidate.label.isNotBlank()) candidate.label else candidate.desc)
                            .trim().lowercase().replace('\u2019', '\'').replace('\u2018', '\'')
                        if (rawLabel.isEmpty() || rawLabel !in targets) continue
                        val rawNode = lastRawNodes.firstOrNull { it.first.id == candidate.id }?.second
                        if (clickNodeOrTap(rawNode, candidate)) {
                            dismissedAny = true
                            matchedId = candidate.id
                            break
                        }
                    }
                }
                ok = dismissedAny
                if (!ok) err = "No system dialog found to dismiss"
            }
            "hide_keyboard" -> {
                dispatchMs = measureTimeMillis {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                        softKeyboardController.showMode = SHOW_MODE_HIDDEN
                        ok = true
                    } else {
                        ok = performGlobalAction(GLOBAL_ACTION_BACK)
                    }
                }
            }
            "back" -> dispatchMs = measureTimeMillis { ok = performGlobalAction(GLOBAL_ACTION_BACK) }
            "home" -> dispatchMs = measureTimeMillis { ok = performGlobalAction(GLOBAL_ACTION_HOME) }
            "recents" -> dispatchMs = measureTimeMillis { ok = performGlobalAction(GLOBAL_ACTION_RECENTS) }
            "launch" -> {
                val query = selector.ifBlank { text }
                val targetPkg = resolveLaunchPackage(query)
                dispatchMs = measureTimeMillis { ok = launchResolvedPackage(targetPkg) }
                if (!ok) {
                    err = "Could not launch package '$query'"
                } else {
                    var ready = false
                    var checks = 0
                    var activeSince = 0L
                    val launchStart = System.currentTimeMillis()
                    val deadline = launchStart + maxOf(settleMs, 15000L)
                    while (System.currentTimeMillis() < deadline && !cancelRequested) {
                        checks++
                        val evPkg = lastEventPackage
                        val evMatches = if (targetPkg != null) {
                            evPkg.equals(targetPkg, ignoreCase = true) ||
                                evPkg.startsWith("$targetPkg.", ignoreCase = true) ||
                                evPkg == "com.google.android.permissioncontroller" ||
                                evPkg == "com.android.permissioncontroller" ||
                                evPkg == "android"
                        } else {
                            evPkg.isNotBlank() && !evPkg.contains("launcher")
                        }
                        if (!evMatches) {
                            val nowWait = System.currentTimeMillis()
                            if (checks == 1 || checks % 10 == 0) {
                                Log.d(
                                    "OctodroidLaunch",
                                    "iter=$checks elapsedMs=${nowWait - launchStart} target=${targetPkg ?: query} evPkg=$evPkg waiting=waiting_for_window_event",
                                )
                            }
                            delay(40L)
                            continue
                        }
                        val root = rootInActiveWindow
                        val curPkg = root?.packageName?.toString().orEmpty().ifBlank { evPkg }
                        val now = System.currentTimeMillis()
                        val pkgReady = if (targetPkg != null) {
                            curPkg.equals(targetPkg, ignoreCase = true) ||
                                curPkg.startsWith("$targetPkg.", ignoreCase = true) ||
                                curPkg == "com.google.android.permissioncontroller" ||
                                curPkg == "com.android.permissioncontroller" ||
                                curPkg == "android"
                        } else {
                            curPkg.isNotBlank() && !curPkg.contains("launcher")
                        }
                        val reason = when {
                            pkgReady && root != null -> "ready"
                            pkgReady -> "waiting_for_root"
                            else -> "waiting_for_package"
                        }
                        Log.d(
                            "OctodroidLaunch",
                            "iter=$checks elapsedMs=${now - launchStart} target=${targetPkg ?: query} pkg=$curPkg root=${root != null} pkgReady=$pkgReady waiting=$reason",
                        )
                        if (pkgReady && root != null) {
                            ready = true
                            break
                        }
                        if (pkgReady) {
                            if (activeSince == 0L) activeSince = now
                            if (now - activeSince >= 500L) {
                                ready = true
                                break
                            }
                        } else {
                            activeSince = 0L
                        }
                        delay(40L)
                    }
                    BridgeState.appendLog(
                        "launch '$query' -> ${targetPkg ?: query} ready=$ready checks=$checks waitMs=${System.currentTimeMillis() - launchStart}",
                    )
                    if (cancelRequested) {
                        ok = false
                        err = "Cancelled by user"
                    } else if (!ready) {
                        ok = false
                        err = "Timed out waiting for '${targetPkg ?: query}' to open"
                    } else {
                        settler.awaitSettle(quietWindowMs = quietWindowMs, maxWaitMs = minOf(settleMs, 250L))
                    }
                }
            }
            "open_url" -> {
                val url = selector.ifBlank { text }.trim()
                val prevPkg = activePackageName()
                val prevInBrowser = isBrowserPackage(prevPkg)
                val prevWindowId = rootInActiveWindow?.windowId ?: 0
                val prevEventAt = settler.lastEventAt()
                val prevSignature = if (prevInBrowser) screenSignature() else ""
                val dispatchStart = System.currentTimeMillis()
                dispatchMs = measureTimeMillis {
                    ok = runCatching {
                        val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                        }
                        startActivity(intent)
                    }.isSuccess
                }
                if (!ok) {
                    err = "Could not open URL '$url'"
                } else {
                    var ready = false
                    var checks = 0
                    var lastSignalAt = 0L
                    val deadline = dispatchStart + maxOf(settleMs, 6000L)
                    while (System.currentTimeMillis() < deadline && !cancelRequested) {
                        checks++
                        val evPkg = lastEventPackage
                        val evChanged = evPkg.isNotBlank() && !evPkg.equals(prevPkg, ignoreCase = true)
                        if (!evChanged && !prevInBrowser && !isBrowserPackage(evPkg)) {
                            val nowWait = System.currentTimeMillis()
                            if (checks == 1 || checks % 10 == 0) {
                                Log.d(
                                    "OctodroidOpenUrl",
                                    "iter=$checks elapsedMs=${nowWait - dispatchStart} prevPkg=$prevPkg evPkg=$evPkg waiting=waiting_for_window_event",
                                )
                            }
                            delay(40L)
                            continue
                        }
                        val root = rootInActiveWindow
                        val curPkg = root?.packageName?.toString().orEmpty().ifBlank { evPkg }
                        val now = System.currentTimeMillis()
                        val changedApp = curPkg.isNotBlank() && !curPkg.equals(prevPkg, ignoreCase = true)
                        val curInBrowser = isBrowserPackage(curPkg)
                        val waitReason = when {
                            changedApp && root != null -> "ready_changed_app"
                            root == null -> "waiting_for_root"
                            prevInBrowser || curInBrowser -> "waiting_for_browser_nav"
                            else -> "waiting_for_app_change"
                        }
                        Log.d(
                            "OctodroidOpenUrl",
                            "iter=$checks elapsedMs=${now - dispatchStart} prevPkg=$prevPkg pkg=$curPkg root=${root != null} changedApp=$changedApp waiting=$waitReason",
                        )
                        if (changedApp && root != null) {
                            ready = true
                            break
                        }
                        if ((prevInBrowser || curInBrowser) && root != null) {
                            val windowChanged = prevWindowId != 0 && root.windowId != prevWindowId
                            val sawEvent = settler.lastEventAt() > prevEventAt
                            if (sawEvent) {
                                lastSignalAt = maxOf(lastSignalAt, settler.lastEventAt())
                            }
                            val contentChanged = prevSignature.isNotEmpty() && screenSignature() != prevSignature
                            if (contentChanged && lastSignalAt == 0L) {
                                lastSignalAt = now
                            }
                            if (windowChanged) {
                                ready = true
                                break
                            }
                            if (lastSignalAt > 0L && now - lastSignalAt >= 100L) {
                                ready = true
                                break
                            }
                            if (lastSignalAt == 0L && now - dispatchStart >= 600L) {
                                // Already in a browser: don't hang when a same-document navigation emits no events.
                                ready = true
                                break
                            }
                        }
                        delay(50L)
                    }
                    BridgeState.appendLog(
                        "open_url '$url' ready=$ready checks=$checks waitMs=${System.currentTimeMillis() - dispatchStart}",
                    )
                    if (cancelRequested) {
                        ok = false
                        err = "Cancelled by user"
                    } else if (!ready) {
                        if (prevInBrowser && rootInActiveWindow != null) {
                            ready = true
                        } else {
                            ok = false
                            err = "Timed out waiting for browser to open '$url'"
                        }
                    }
                    if (ready) {
                        awaitVisualSettle(maxWaitMs = 1500L)
                    }
                }
            }
            "wait" -> {
                delay(450L)
                ok = true
            }
            "wait_for", "wait_text" -> {
                val needle = selector.ifBlank { text }.trim()
                val deadline = System.currentTimeMillis() + maxOf(settleMs, 5000L)
                var curNodes = uiNodes
                while (true) {
                    if (cancelRequested) {
                        err = "Cancelled by user"
                        break
                    }
                    if (SelectorResolver.resolve(needle, curNodes) != null) {
                        ok = true
                        break
                    }
                    if (autoDismissCount < 2) {
                        val dismissed = autoDismissInterruption(curNodes)
                        if (dismissed != null) {
                            autoDismissed = dismissed
                            autoDismissCount++
                            curNodes = snapshotForSelector(needle, forceFresh = true).nodes
                            continue
                        }
                    }
                    if (System.currentTimeMillis() >= deadline) {
                        err = "Timed out waiting for '$needle'"
                        break
                    }
                    settler.awaitSettle(quietWindowMs = 60L, maxWaitMs = 300L)
                    curNodes = snapshotForSelector(needle, forceFresh = true).nodes
                }
            }
            "wait_any" -> {
                val rawPatterns = selector.ifBlank { text }.split("|").map { it.trim() }.filter { it.isNotEmpty() }
                val deadline = System.currentTimeMillis() + maxOf(settleMs, 5000L)
                var curNodes = uiNodes
                while (true) {
                    if (cancelRequested) {
                        err = "Cancelled by user"
                        break
                    }
                    val hit = rawPatterns.firstOrNull { SelectorResolver.resolve(it, curNodes) != null }
                    if (hit != null) {
                        ok = true
                        captured = hit
                        break
                    }
                    if (autoDismissCount < 2) {
                        val dismissed = autoDismissInterruption(curNodes)
                        if (dismissed != null) {
                            autoDismissed = dismissed
                            autoDismissCount++
                            curNodes = snapshotForSelector(selector, forceFresh = true).nodes
                            continue
                        }
                    }
                    if (System.currentTimeMillis() >= deadline) {
                        err = "Timed out waiting for any of ${rawPatterns.joinToString("|")}"
                        break
                    }
                    settler.awaitSettle(quietWindowMs = 60L, maxWaitMs = 300L)
                    curNodes = snapshotForSelector(selector, forceFresh = true).nodes
                }
            }
            "wait_gone" -> {
                val needle = selector.ifBlank { text }.trim()
                val deadline = System.currentTimeMillis() + maxOf(settleMs, 5000L)
                var curNodes = uiNodes
                while (true) {
                    if (cancelRequested) {
                        err = "Cancelled by user"
                        break
                    }
                    if (SelectorResolver.resolve(needle, curNodes) == null) {
                        ok = true
                        break
                    }
                    if (autoDismissCount < 2) {
                        val dismissed = autoDismissInterruption(curNodes)
                        if (dismissed != null) {
                            autoDismissed = dismissed
                            autoDismissCount++
                            curNodes = snapshotForSelector(needle, forceFresh = true).nodes
                            continue
                        }
                    }
                    if (System.currentTimeMillis() >= deadline) {
                        err = "Timed out waiting for '$needle' to disappear"
                        break
                    }
                    settler.awaitSettle(quietWindowMs = 60L, maxWaitMs = 300L)
                    curNodes = snapshotForSelector(needle, forceFresh = true).nodes
                }
            }
            "hitl", "wait_human" -> {
                val reason = selector.ifBlank { text }.trim()
                if (cancelRequested) {
                    ok = false
                    err = "Cancelled by user"
                } else {
                    pausedReason = reason.ifBlank { "Waiting for user input" }
                    try {
                        ok = overlay.awaitHumanInput(reason)
                    } finally {
                        pausedReason = null
                    }
                    if (!ok) err = if (cancelRequested) "Cancelled by user" else "Human-in-the-loop cancelled"
                }
            }
            else -> err = "Unknown action type: $type"
        }

        invalidateSelectorCache()
        val skipSettle = lowerType in setOf(
            "wait", "wait_for", "wait_text", "wait_any", "wait_gone",
            "hitl", "wait_human", "capture", "scroll_to", "launch", "open_url",
        )
        var settledBy = if (lowerType in setOf("launch", "open_url")) "window_sync" else "skipped"
        val settleProfile = EventDrivenSettler.profileFor(lowerType)
        val effectiveQuietMs = minOf(quietWindowMs, settleProfile.quietWindowMs).coerceAtLeast(40L)
        val effectiveMaxWaitMs = minOf(settleMs, settleProfile.maxWaitMs).coerceAtLeast(effectiveQuietMs)
        val settleElapsed = if (ok && !skipSettle) {
            measureTimeMillis {
                settledBy = settler.awaitSettle(
                    quietWindowMs = effectiveQuietMs,
                    maxWaitMs = effectiveMaxWaitMs,
                    baselineSeq = actionBaselineSeq,
                )
            }
        } else 0L

        var diffText = ""
        val diffMs = if (skipDiff && ok && expect.isBlank()) {
            0L
        } else {
            measureTimeMillis {
                if (lowerType == "launch" || lowerType == "open_url") {
                    diffEngine.reset()
                }
                val after = dumpSnapshot(interactiveOnly = true, viewportOnly = true)
                cachedActionSnapshot = after
                diffText = diffEngine.formatObservation(after)
                if (ok && expect.isNotBlank() && !diffText.contains(expect, ignoreCase = true)) {
                    val fullText = after.nodes.joinToString(" ") { "${it.label} ${it.desc}" }
                    if (!fullText.contains(expect, ignoreCase = true)) {
                        ok = false
                        err = "Expected '$expect' after $type($selector) not found"
                    }
                }
            }
        }

        val actionCode = when {
            ok -> "ok"
            err.orEmpty().contains("scroll_failed") -> "scroll_failed"
            err.orEmpty().contains("not found", ignoreCase = true) -> "not_found"
            err.orEmpty().contains("timed out", ignoreCase = true) -> "timeout"
            else -> "device_error"
        }

        return ActionOutcome(
            ok = ok,
            action = type,
            code = actionCode,
            error = err,
            matchedNodeId = matchedId,
            settledBy = settledBy,
            diffText = diffText,
            capturedValue = captured,
            ocrFallbackUsed = false,
            autoDismissed = autoDismissed,
            timings = ActionTimings(
                resolveMs = resolveMs,
                dispatchMs = dispatchMs,
                settleMs = settleElapsed,
                diffMs = diffMs,
                totalMs = System.currentTimeMillis() - totalStart,
            ),
        )
    }

    override fun listInstalledApps(forceRefresh: Boolean): List<Pair<String, String>> {
        if (!forceRefresh && cachedApps.isNotEmpty()) return cachedApps
        val launcherIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            packageManager.queryIntentActivities(launcherIntent, PackageManager.ResolveInfoFlags.of(0L))
        } else {
            @Suppress("DEPRECATION")
            packageManager.queryIntentActivities(launcherIntent, 0)
        }
        val list = resolved.map {
            it.loadLabel(packageManager).toString().trim() to it.activityInfo.packageName
        }.distinctBy { it.second }.sortedBy { it.first.lowercase() }
        cachedApps = list
        return list
    }

    private val appIconCache = java.util.concurrent.ConcurrentHashMap<String, ByteArray>()

    override fun getAppIconPng(packageName: String, sizePx: Int): ByteArray? {
        val pkg = packageName.trim()
        if (pkg.isEmpty()) return null
        appIconCache[pkg]?.let { return it }
        return runCatching {
            val drawable = packageManager.getApplicationIcon(pkg)
            val bitmap = android.graphics.Bitmap.createBitmap(
                sizePx,
                sizePx,
                android.graphics.Bitmap.Config.ARGB_8888,
            )
            val canvas = android.graphics.Canvas(bitmap)
            drawable.setBounds(0, 0, canvas.width, canvas.height)
            drawable.draw(canvas)
            val out = java.io.ByteArrayOutputStream()
            bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, out)
            bitmap.recycle()
            val bytes = out.toByteArray()
            if (bytes.isNotEmpty() && appIconCache.size < 256) {
                appIconCache[pkg] = bytes
            }
            bytes
        }.getOrNull()
    }

    private val screenshotExecutor = java.util.concurrent.Executors.newSingleThreadExecutor()
    private val screenshotLock = kotlinx.coroutines.sync.Mutex()
    @Volatile private var lastShotBytes: ByteArray? = null
    @Volatile private var lastShotAtMs: Long = 0L
    @Volatile private var lastShotW: Int = 0
    @Volatile private var lastShotH: Int = 0
    @Volatile private var lastShotKey: String = ""

    private suspend fun captureRawBitmap(maxWidth: Int = 720, mutable: Boolean = false): Bitmap? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return null
        var raw: Bitmap? = null
        // AccessibilityService.takeScreenshot is rate-limited (ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT).
        // Use a dedicated background executor so ARGB_8888 copy doesn't block the UI thread, and retry
        // briefly only once on rate-limit errors.
        for (attempt in 0 until 2) {
            val deferred = CompletableDeferred<Bitmap?>()
            takeScreenshot(
                Display.DEFAULT_DISPLAY,
                screenshotExecutor,
                object : TakeScreenshotCallback {
                    override fun onSuccess(screenshot: ScreenshotResult) {
                        val hw = screenshot.hardwareBuffer
                        val bmp = Bitmap.wrapHardwareBuffer(hw, screenshot.colorSpace)
                        val copy = bmp?.copy(Bitmap.Config.ARGB_8888, mutable)
                        hw.close()
                        deferred.complete(copy)
                    }

                    override fun onFailure(errorCode: Int) {
                        deferred.complete(null)
                    }
                },
            )
            val got = withTimeoutOrNull(800L) { deferred.await() }
            if (got != null) {
                raw = got
                break
            }
            if (attempt == 0) {
                delay(120L)
            }
        }
        val captured = raw ?: return null
        return if (captured.width > maxWidth && maxWidth > 0) {
            val targetH = ((captured.height.toFloat() / captured.width.toFloat()) * maxWidth).toInt().coerceAtLeast(1)
            Bitmap.createScaledBitmap(captured, maxWidth, targetH, false).also { captured.recycle() }
        } else {
            captured
        }
    }

    private suspend fun awaitVisualSettle(maxWaitMs: Long = 1500L) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            delay(120L)
            return
        }
        val deadline = System.currentTimeMillis() + maxWaitMs
        var prev = captureRawBitmap(maxWidth = 192)?.let { bmp ->
            Tier2VisionEngine.downscaleLuma(bmp).also { bmp.recycle() }
        } ?: return
        while (System.currentTimeMillis() < deadline) {
            delay(180L)
            val next = captureRawBitmap(maxWidth = 192)?.let { bmp ->
                Tier2VisionEngine.downscaleLuma(bmp).also { bmp.recycle() }
            } ?: break
            val delta = Tier2VisionEngine.computeLumaDelta(prev, next)
            prev = next
            if (delta < 0.012f) break
        }
    }

    override suspend fun dumpSnapshotWithTier2(forceTier2: Boolean): Pair<ScreenSnapshot, Int> {
        val seq = settler.currentSeq()
        val snap = dumpSnapshot(interactiveOnly = false, viewportOnly = true)
        if (!forceTier2 && !Tier2VisionEngine.isOpaqueOrSparse(snap)) {
            return snap to 1
        }
        // Version-aware fast path: skip screenshot capture and frame hashing completely
        // when no relevant accessibility event or package change occurred since last analysis.
        val cachedMerged = tier2CachedMerged
        if (!forceTier2 && tier2HasCache && cachedMerged != null && tier2CacheSeq == seq && tier2CachePkg == snap.packageName) {
            return cachedMerged to 2
        }
        val bmp = captureRawBitmap(maxWidth = 540, mutable = false) ?: return snap to 1
        return try {
            val frameHash = Tier2VisionEngine.frameHash(bmp)
            val (ocrNodes, rawIcons) = if (tier2HasCache && frameHash == tier2FrameHash) {
                tier2CachedOcr to tier2CachedDetector
            } else {
                val nextId = (snap.nodes.maxOfOrNull { it.id } ?: 0) + 1
                // Run OCR first; only invoke ONNX icon detection when OCR + AX still leave
                // a sparse perception gap (or when explicitly forced).
                val ocr = Tier2VisionEngine.recognizeTextNodes(bmp, snap.screenWidth, snap.screenHeight, nextId)
                val icons = if (forceTier2 || snap.nodes.size + ocr.size < 4) {
                    OnnxUiDetector.detectIcons(
                        context = this@AgentAccessibilityService,
                        bmp = bmp,
                        screenW = snap.screenWidth,
                        screenH = snap.screenHeight,
                        existingBoxes = (snap.nodes + ocr).map { it.bounds },
                        startId = nextId + ocr.size,
                    )
                } else {
                    emptyList()
                }
                tier2FrameHash = frameHash
                tier2HasCache = true
                tier2CachedOcr = ocr
                tier2CachedDetector = icons
                ocr to icons
            }
            val merged = Tier2VisionEngine.mergeVisionNodes(snap.nodes, ocrNodes, rawIcons)
            val fallbackNextId = (merged.maxOfOrNull { it.id } ?: 0) + 1
            val fallbackVisualNodes = if (merged.any { it.cls == "Icon" }) {
                emptyList()
            } else {
                val lumaW = 144
                val lumaH = ((snap.screenHeight.toFloat() / snap.screenWidth.coerceAtLeast(1)) * lumaW).toInt().coerceIn(64, 360)
                val luma = Tier2VisionEngine.downscaleLuma(bmp, lumaW, lumaH)
                Tier2VisionEngine.extractVisualBoxesFromLuma(
                    luma = luma,
                    gridW = lumaW,
                    gridH = lumaH,
                    screenW = snap.screenWidth,
                    screenH = snap.screenHeight,
                    existingBoxes = merged.map { it.bounds },
                    startId = fallbackNextId,
                )
            }
            val withFallback = merged + fallbackVisualNodes
            val learned = templateStore.loadForApp(snap.packageName)
            val templateNodes = if (learned.isEmpty()) {
                emptyList()
            } else {
                val frameW = 160
                val frameH = ((bmp.height.toFloat() / bmp.width.coerceAtLeast(1)) * frameW).toInt().coerceIn(1, 2000)
                val frame = GrayImage(frameW, frameH, Tier2VisionEngine.downscaleLuma(bmp, frameW, frameH))
                var tplId = (withFallback.maxOfOrNull { it.id } ?: 0) + 1
                val sx = snap.screenWidth.toFloat() / frameW.toFloat()
                val sy = snap.screenHeight.toFloat() / frameH.toFloat()
                learned.mapNotNull { (name, tpl) ->
                    val match = TemplateMatcher.findBest(tpl, frame, minScore = 0.82)
                        ?: return@mapNotNull null
                    val left = (match.x * sx).roundToInt().coerceIn(0, snap.screenWidth - 1)
                    val top = (match.y * sy).roundToInt().coerceIn(0, snap.screenHeight - 1)
                    val right = ((match.x + tpl.width) * sx).roundToInt().coerceIn(left + 1, snap.screenWidth)
                    val bottom = ((match.y + tpl.height) * sy).roundToInt().coerceIn(top + 1, snap.screenHeight)
                    UiNode(
                        id = tplId++,
                        cls = "Template",
                        label = "img:$name",
                        desc = snap.packageName,
                        resId = "",
                        bounds = NodeBounds(left, top, right, bottom),
                        clickable = true,
                        source = "detector",
                        confidence = match.score.toFloat(),
                    )
                }
            }
            val finalSnap = snap.copy(nodes = withFallback + templateNodes)
            tier2CacheSeq = seq
            tier2CachePkg = snap.packageName
            tier2CachedMerged = finalSnap
            finalSnap to 2
        } finally {
            bmp.recycle()
        }
    }

    suspend fun learnTemplate(request: TemplateCropRequest): TemplateCropResponse {
        val app = request.app.trim()
        val name = request.name.trim()
        if (app.isEmpty() || name.isEmpty()) {
            return TemplateCropResponse(ok = false, error = "app and name are required")
        }
        val bmp = captureRawBitmap(maxWidth = 540)
            ?: return TemplateCropResponse(ok = false, app = app, name = name, error = "Screenshot unavailable (requires Android 11+)")
        return try {
            val frameW = 160
            val frameH = ((bmp.height.toFloat() / bmp.width.coerceAtLeast(1)) * frameW).toInt().coerceIn(1, 2000)
            val frame = GrayImage(frameW, frameH, Tier2VisionEngine.downscaleLuma(bmp, frameW, frameH))
            val (screenW, screenH) = getDisplaySize()
            val left = if (request.percent) request.x / 1000.0 * frameW else request.x.toDouble() / screenW.coerceAtLeast(1) * frameW
            val top = if (request.percent) request.y / 1000.0 * frameH else request.y.toDouble() / screenH.coerceAtLeast(1) * frameH
            val width = if (request.percent) request.w / 1000.0 * frameW else request.w.toDouble() / screenW.coerceAtLeast(1) * frameW
            val height = if (request.percent) request.h / 1000.0 * frameH else request.h.toDouble() / screenH.coerceAtLeast(1) * frameH
            val crop = TemplateMatcher.cropGray(
                frame,
                left.roundToInt(),
                top.roundToInt(),
                (left + width).roundToInt(),
                (top + height).roundToInt(),
            ) ?: return TemplateCropResponse(ok = false, app = app, name = name, error = "Empty crop rectangle")
            if (!templateStore.save(app, name, crop)) {
                return TemplateCropResponse(ok = false, app = app, name = name, error = "Could not save template")
            }
            TemplateCropResponse(ok = true, app = app, name = name, width = crop.width, height = crop.height)
        } finally {
            bmp.recycle()
        }
    }

    fun listTemplates(): List<String> = templateStore.list()

    fun deleteTemplates(app: String?, name: String?): Int = templateStore.delete(app, name)

    suspend fun probePixel(x: Int, y: Int): String? {
        val bmp = captureRawBitmap(maxWidth = 1080) ?: return null
        return try {
            val px = (x.coerceIn(0, 1000) * (bmp.width - 1) / 1000.0).roundToInt().coerceIn(0, bmp.width - 1)
            val py = (y.coerceIn(0, 1000) * (bmp.height - 1) / 1000.0).roundToInt().coerceIn(0, bmp.height - 1)
            val color = bmp.getPixel(px, py)
            String.format("#%02X%02X%02X", Color.red(color), Color.green(color), Color.blue(color))
        } catch (_: Throwable) {
            null
        } finally {
            bmp.recycle()
        }
    }

    suspend fun regionChanged(key: String, x: Int, y: Int, w: Int, h: Int): Boolean {
        val bmp = captureRawBitmap(maxWidth = 540) ?: return false
        return try {
            val gridW = 16
            val gridH = 16
            val left = (x.coerceIn(0, 1000) * bmp.width / 1000.0).roundToInt().coerceIn(0, bmp.width - 1)
            val top = (y.coerceIn(0, 1000) * bmp.height / 1000.0).roundToInt().coerceIn(0, bmp.height - 1)
            val right = ((x + w).coerceIn(0, 1000) * bmp.width / 1000.0).roundToInt().coerceIn(left + 1, bmp.width)
            val bottom = ((y + h).coerceIn(0, 1000) * bmp.height / 1000.0).roundToInt().coerceIn(top + 1, bmp.height)
            val fingerprint = ByteArray(gridW * gridH)
            for (gy in 0 until gridH) {
                val sy = top + ((bottom - top) * gy / gridH)
                for (gx in 0 until gridW) {
                    val sx = left + ((right - left) * gx / gridW)
                    val c = bmp.getPixel(sx.coerceIn(0, bmp.width - 1), sy.coerceIn(0, bmp.height - 1))
                    val r = Color.red(c)
                    val g = Color.green(c)
                    val b = Color.blue(c)
                    fingerprint[gy * gridW + gx] = (((r * 77) + (g * 150) + (b * 29)) shr 8).toByte()
                }
            }
            val normalizedKey = key.ifBlank { "default" }
            val prev = regionFingerprints.put(normalizedKey, fingerprint)
            if (prev == null || prev.size != fingerprint.size) {
                false
            } else {
                var diff = 0L
                for (i in prev.indices) {
                    diff += kotlin.math.abs((prev[i].toInt() and 0xFF) - (fingerprint[i].toInt() and 0xFF))
                }
                diff.toDouble() / (prev.size.toDouble() * 255.0) > 0.02
            }
        } catch (_: Throwable) {
            false
        } finally {
            bmp.recycle()
        }
    }

    override suspend fun captureLazyScreenshot(maxWidth: Int, quality: Int, grid: Boolean, som: Boolean): Triple<ByteArray, Int, Int>? {
        val cacheKey = "$maxWidth:$quality:$grid:$som"
        val now = System.currentTimeMillis()
        val cachedBytes = lastShotBytes
        if (cachedBytes != null && lastShotKey == cacheKey && now - lastShotAtMs < 250L) {
            return Triple(cachedBytes, lastShotW, lastShotH)
        }
        return screenshotLock.lock().let {
            try {
                val again = System.currentTimeMillis()
                val fresh = lastShotBytes
                if (fresh != null && lastShotKey == cacheKey && again - lastShotAtMs < 250L) {
                    return@let Triple(fresh, lastShotW, lastShotH)
                }
                val (screenW, screenH) = getDisplaySize()
                val needsMutable = grid || som
                val scaled = captureRawBitmap(maxWidth = maxWidth, mutable = needsMutable)
                    ?: return@let if (fresh != null && lastShotKey == cacheKey && again - lastShotAtMs < 2000L) {
                        Triple(fresh, lastShotW, lastShotH)
                    } else {
                        null
                    }
                val finalBmp = if (needsMutable && !scaled.isMutable) {
                    scaled.copy(Bitmap.Config.ARGB_8888, true).also { scaled.recycle() }
                } else {
                    scaled
                }
                if (grid) {
                    drawNormalizedGrid(finalBmp)
                }
                if (som) {
                    val nodes = if (lastRawNodes.isNotEmpty()) lastRawNodes.map { it.first } else dumpSnapshot().nodes
                    drawSetOfMarks(finalBmp, nodes, screenW, screenH)
                }
                val out = ByteArrayOutputStream()
                finalBmp.compress(Bitmap.CompressFormat.JPEG, quality.coerceIn(30, 95), out)
                finalBmp.recycle()
                val bytes = out.toByteArray()
                lastShotBytes = bytes
                lastShotAtMs = System.currentTimeMillis()
                lastShotW = screenW
                lastShotH = screenH
                lastShotKey = cacheKey
                Triple(bytes, screenW, screenH)
            } finally {
                screenshotLock.unlock()
            }
        }
    }

    private fun drawSetOfMarks(bmp: Bitmap, nodes: List<UiNode>, screenW: Int, screenH: Int) {
        if (screenW <= 0 || screenH <= 0) return
        val canvas = Canvas(bmp)
        val sx = bmp.width.toFloat() / screenW.toFloat()
        val sy = bmp.height.toFloat() / screenH.toFloat()
        val boxPaint = Paint().apply {
            color = Color.argb(210, 255, 80, 80)
            style = Paint.Style.STROKE
            strokeWidth = 2f
            isAntiAlias = false
        }
        val badgeBg = Paint().apply {
            color = Color.argb(220, 220, 38, 38)
            style = Paint.Style.FILL
        }
        val badgeText = Paint().apply {
            color = Color.WHITE
            textSize = (bmp.width * 0.024f).coerceIn(13f, 20f)
            typeface = Typeface.DEFAULT_BOLD
            isAntiAlias = true
        }
        for (n in nodes) {
            if (!n.clickable && !n.editable && !n.scrollable) continue
            val l = (n.bounds.left * sx).coerceIn(0f, bmp.width.toFloat() - 2f)
            val t = (n.bounds.top * sy).coerceIn(0f, bmp.height.toFloat() - 2f)
            val r = (n.bounds.right * sx).coerceIn(l + 2f, bmp.width.toFloat())
            val b = (n.bounds.bottom * sy).coerceIn(t + 2f, bmp.height.toFloat())
            canvas.drawRect(l, t, r, b, boxPaint)
            val tag = "#${n.id}"
            val tw = badgeText.measureText(tag)
            val th = badgeText.textSize
            val bx = l.coerceAtMost(bmp.width - tw - 8f)
            val by = t.coerceAtLeast(th + 4f)
            canvas.drawRect(bx, by - th - 2f, bx + tw + 6f, by + 2f, badgeBg)
            canvas.drawText(tag, bx + 3f, by - 2f, badgeText)
        }
    }

    private fun drawNormalizedGrid(bmp: Bitmap) {
        val canvas = Canvas(bmp)
        val w = bmp.width.toFloat()
        val h = bmp.height.toFloat()
        val linePaint = Paint().apply {
            color = Color.argb(135, 0, 220, 255)
            strokeWidth = 1.5f
            isAntiAlias = false
        }
        val bgPaint = Paint().apply {
            color = Color.argb(170, 0, 0, 0)
            style = Paint.Style.FILL
        }
        val textPaint = Paint().apply {
            color = Color.argb(235, 0, 240, 255)
            textSize = (w * 0.026f).coerceIn(14f, 22f)
            typeface = Typeface.MONOSPACE
            isAntiAlias = true
        }
        for (i in 1..9) {
            val label = (i * 100).toString()
            val x = (w * i) / 10f
            canvas.drawLine(x, 0f, x, h, linePaint)
            canvas.drawRect(x + 2f, 4f, x + textPaint.measureText(label) + 8f, textPaint.textSize + 8f, bgPaint)
            canvas.drawText(label, x + 5f, textPaint.textSize + 3f, textPaint)

            val y = (h * i) / 10f
            canvas.drawLine(0f, y, w, y, linePaint)
            canvas.drawRect(4f, y + 2f, textPaint.measureText(label) + 10f, y + textPaint.textSize + 6f, bgPaint)
            canvas.drawText(label, 7f, y + textPaint.textSize + 1f, textPaint)
        }
    }

    private fun resolveLaunchPackage(query: String): String? {
        val qTrim = query.trim()
        if (qTrim.isEmpty()) return null
        if (packageManager.getLaunchIntentForPackage(qTrim) != null) return qTrim
        val apps = listInstalledApps()
        val q = qTrim.lowercase()
        val tokens = q.split(Regex("\\s+")).filter { it.length >= 2 }
        return (apps.firstOrNull { it.first.equals(qTrim, ignoreCase = true) }
            ?: apps.firstOrNull { it.first.lowercase().contains(q) }
            ?: apps.firstOrNull { (label, pkg) ->
                tokens.isNotEmpty() && tokens.all { tok ->
                    label.lowercase().contains(tok) || pkg.lowercase().contains(tok)
                }
            }
            ?: apps.firstOrNull { (label, _) ->
                label.length >= 3 && q.contains(label.lowercase())
            })?.second
    }

    override fun launchPackage(packageName: String): Boolean {
        return launchResolvedPackage(resolveLaunchPackage(packageName))
    }

    private fun launchResolvedPackage(pkg: String?): Boolean {
        if (pkg.isNullOrBlank()) return false
        val intent = packageManager.getLaunchIntentForPackage(pkg) ?: return false
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        startActivity(intent)
        return true
    }

    private suspend fun performScroll(screenW: Int, screenH: Int, direction: String): Boolean {
        val cx = screenW * 0.5f
        val (sy, ey) = when (direction.lowercase()) {
            "up" -> screenH * 0.35f to screenH * 0.75f
            else -> screenH * 0.75f to screenH * 0.35f
        }
        return dispatchSwipe(cx, sy, cx, ey, 200L)
    }

    private fun formatScrollFailure(reason: String, nodes: List<UiNode>): String {
        val hint = when (reason) {
            "no_scrollable_node" -> "no scrollable view on screen; try tapping a tab or going back"
            "end_of_list" -> "already at the end; try another target or scroll the other way"
            "gesture_failed" -> "scroll gesture was rejected; try drag or wait"
            else -> "screen did not move; already at the end or scroll area missed"
        }
        val labels = ArrayList<String>(20)
        for (node in nodes) {
            val text = node.label.ifBlank { node.desc }.trim()
            if (text.isNotEmpty() && !labels.contains(text)) {
                labels.add(text)
                if (labels.size >= 20) break
            }
        }
        val labelLine = if (labels.isEmpty()) "(none)" else labels.joinToString(", ")
        return "scroll_failed reason=$reason hint=\"$hint\" visible=[$labelLine]"
    }

    private suspend fun clickNodeOrTap(raw: AccessibilityNodeInfo?, node: UiNode): Boolean {
        var cur = raw
        while (cur != null) {
            if (cur.isClickable && cur.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                return true
            }
            cur = cur.parent
        }
        return dispatchTap(node.bounds.centerX.toFloat(), node.bounds.centerY.toFloat())
    }

    private suspend fun longClickNodeOrTap(raw: AccessibilityNodeInfo?, node: UiNode): Boolean {
        var cur = raw
        while (cur != null) {
            if (cur.isLongClickable && cur.performAction(AccessibilityNodeInfo.ACTION_LONG_CLICK)) {
                return true
            }
            cur = cur.parent
        }
        return dispatchTap(node.bounds.centerX.toFloat(), node.bounds.centerY.toFloat(), durationMs = 600L)
    }

    private suspend fun performImeEnter(uiNodes: List<UiNode>): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val focusedRaw = lastRawNodes.firstOrNull { it.first.focused }?.second
                ?: lastRawNodes.firstOrNull { it.first.editable }?.second
                ?: rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            if (focusedRaw != null &&
                focusedRaw.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
            ) {
                return true
            }
        }
        for (label in listOf("Search", "Go", "Send", "Done")) {
            val btn = SelectorResolver.resolve("btn:$label", uiNodes)
            if (btn != null) {
                val rawNode = lastRawNodes.firstOrNull { it.first.id == btn.id }?.second
                if (clickNodeOrTap(rawNode, btn)) return true
            }
        }
        return false
    }

    private suspend fun dispatchTap(x: Float, y: Float, durationMs: Long = 45L): Boolean {
        overlay.setTouchBlocking(false)
        // WindowManager applies FLAG_NOT_TOUCHABLE asynchronously; wait at
        // least a frame so the gesture isn't swallowed by our overlay window.
        delay(120L)
        try {
            val path = Path().apply { moveTo(x, y) }
            val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
            val gesture = GestureDescription.Builder().addStroke(stroke).build()
            val done = CompletableDeferred<Boolean>()
            val accepted = dispatchGesture(
                gesture,
                object : GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription?) {
                        done.complete(true)
                    }

                    override fun onCancelled(gestureDescription: GestureDescription?) {
                        done.complete(false)
                    }
                },
                null,
            )
            if (!accepted) return false
            return withTimeoutOrNull(1000L) { done.await() } ?: false
        } finally {
            overlay.setTouchBlocking(true)
        }
    }

    private suspend fun dispatchSwipe(x1: Float, y1: Float, x2: Float, y2: Float, durationMs: Long): Boolean {
        overlay.setTouchBlocking(false)
        delay(120L)
        try {
            val path = Path().apply {
                moveTo(x1, y1)
                lineTo(x2, y2)
            }
            val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
            val gesture = GestureDescription.Builder().addStroke(stroke).build()
            val done = CompletableDeferred<Boolean>()
            val accepted = dispatchGesture(
                gesture,
                object : GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription?) {
                        done.complete(true)
                    }

                    override fun onCancelled(gestureDescription: GestureDescription?) {
                        done.complete(false)
                    }
                },
                null,
            )
            if (!accepted) return false
            return withTimeoutOrNull(durationMs + 1000L) { done.await() } ?: false
        } finally {
            overlay.setTouchBlocking(true)
        }
    }

    private suspend fun dispatchDragPath(points: List<Pair<Float, Float>>, durationMs: Long): Boolean {
        if (points.size < 2) return false
        overlay.setTouchBlocking(false)
        delay(120L)
        try {
            val path = Path().apply {
                moveTo(points[0].first, points[0].second)
                for (i in 1 until points.size) {
                    lineTo(points[i].first, points[i].second)
                }
            }
            val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
            val gesture = GestureDescription.Builder().addStroke(stroke).build()
            val done = CompletableDeferred<Boolean>()
            val accepted = dispatchGesture(
                gesture,
                object : GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription?) {
                        done.complete(true)
                    }

                    override fun onCancelled(gestureDescription: GestureDescription?) {
                        done.complete(false)
                    }
                },
                null,
            )
            if (!accepted) return false
            return withTimeoutOrNull(durationMs + 1000L) { done.await() } ?: false
        } finally {
            overlay.setTouchBlocking(true)
        }
    }

    private fun getDisplaySize(): Pair<Int, Int> {
        val wm = getSystemService(WINDOW_SERVICE) as WindowManager
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(dm)
        return dm.widthPixels.coerceAtLeast(1) to dm.heightPixels.coerceAtLeast(1)
    }
}
