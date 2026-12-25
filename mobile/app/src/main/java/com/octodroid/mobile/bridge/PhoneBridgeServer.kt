package com.octodroid.mobile.bridge

import com.octodroid.mobile.kernel.ActionOutcome
import com.octodroid.mobile.kernel.ActionTimings
import com.octodroid.mobile.kernel.AgentAccessibilityService
import com.octodroid.mobile.kernel.InterruptionRuleToggle
import com.octodroid.mobile.kernel.InterruptionRulesResponse
import com.octodroid.mobile.kernel.PixelResponse
import com.octodroid.mobile.kernel.RegionResponse
import com.octodroid.mobile.kernel.SafetyAction
import com.octodroid.mobile.kernel.SafetyVerdict
import com.octodroid.mobile.kernel.TemplateCropRequest
import com.octodroid.mobile.kernel.TemplateCropResponse
import com.octodroid.mobile.kernel.TemplateDeleteResponse
import com.octodroid.mobile.kernel.TemplateListResponse
import com.octodroid.mobile.kernel.UiNode
import com.octodroid.mobile.kernel.WatchCancelResponse
import com.octodroid.mobile.kernel.WatchListResponse
import com.octodroid.mobile.kernel.WatchRegisterResponse
import com.octodroid.mobile.kernel.WatchRequest
import com.octodroid.mobile.tokens.ScreenDiffEngine
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.BufferedInputStream
import java.io.IOException
import java.io.OutputStream
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

@Serializable
data class BridgeAction(
    val type: String,
    val selector: String = "",
    val text: String = "",
    val x: Float = 0f,
    val y: Float = 0f,
    val xPct: Float = 0f,
    val yPct: Float = 0f,
    val direction: String = "down",
    val expect: String = "",
    val expectGone: String = "",
    val expectNotIn: String = "",
    val pattern: String = "",
    val ifVisible: String = "",
    val ifAbsent: String = "",
    val altSelectors: List<String> = emptyList(),
    val onFailure: String = "abort",
    val maxRetries: Int = 0,
    val scrollFallback: Boolean = false,
    val settleMs: Long? = null,
    val quietWindowMs: Long? = null,
    val fast: Boolean = false,
    val path: String = "",
    val durationMs: Long? = null,
    val snapshotId: String = "",
    val approved: Boolean = false,
)

@Serializable
data class BridgeActRequest(
    val actions: List<BridgeAction> = emptyList(),
    val fastBatch: Boolean = false,
    val verbose: Boolean = false,
    val settleMs: Long? = null,
    val quietWindowMs: Long? = null,
    val deadlineMs: Long? = null,
)

internal const val DEFAULT_SETTLE_MS = 400L
internal const val DEFAULT_QUIET_WINDOW_MS = 100L
internal const val FAST_SETTLE_MS = 150L
internal const val FAST_QUIET_WINDOW_MS = 30L

internal fun parseQueryParam(rawTarget: String, name: String): String? {
    val query = rawTarget.substringAfter('?', "")
    if (query.isEmpty()) return null
    for (pair in query.split('&')) {
        val idx = pair.indexOf('=')
        val key = if (idx >= 0) pair.substring(0, idx) else pair
        if (key != name) continue
        val raw = if (idx >= 0) pair.substring(idx + 1) else ""
        return runCatching { java.net.URLDecoder.decode(raw, "UTF-8") }.getOrDefault(raw)
    }
    return null
}

internal fun filterNodesByText(nodes: List<UiNode>, needle: String): List<UiNode> {
    val query = needle.trim().lowercase()
    if (query.isEmpty()) return nodes
    return nodes.filter { node ->
        node.label.lowercase().contains(query) ||
            node.desc.lowercase().contains(query) ||
            node.resId.lowercase().contains(query) ||
            node.cls.lowercase().contains(query)
    }
}

@Serializable
data class BridgeDumpResponse(
    val ok: Boolean,
    val packageName: String,
    val formatted: String,
    val elementCount: Int,
)

@Serializable
data class BridgeNodesResponse(
    val ok: Boolean,
    val packageName: String,
    val screenWidth: Int,
    val screenHeight: Int,
    val nodes: List<UiNode>,
    val truncatedCount: Int,
    val tier: Int = 1,
    val cnnStatus: String = "",
    val snapshotId: String = "",
)

@Serializable
data class BridgeSnapshotResponse(
    val ok: Boolean,
    val packageName: String,
    val screenWidth: Int,
    val screenHeight: Int,
    val nodes: List<UiNode>,
    val truncatedCount: Int,
    val tier: Int = 1,
    val screenshotBase64: String = "",
    val snapshotId: String = "",
)

@Serializable
data class BridgeAppEntry(
    val name: String,
    val packageName: String,
)

@Serializable
data class BridgeAppsResponse(
    val ok: Boolean,
    val apps: List<BridgeAppEntry>,
)

@Serializable
data class BridgeActResponse(
    val ok: Boolean,
    val outcomes: List<ActionOutcome>,
    val diffText: String,
    val failedIndex: Int? = null,
    val stateVersion: Long = 0L,
    val finalState: BridgeNodesResponse? = null,
)

@Serializable
data class PendingApprovalInfo(
    val id: String,
    val prompt: String,
    val category: String = "",
    val reason: String = "",
    val action: String = "",
    val packageName: String = "",
    val createdAt: Long = 0L,
)

@Serializable
data class PendingApprovalsResponse(
    val ok: Boolean,
    val pending: List<PendingApprovalInfo>,
)

@Serializable
data class ApprovalDecisionRequest(
    val id: String = "",
    val approve: Boolean = false,
)

@Serializable
data class ApprovalDecisionResponse(
    val ok: Boolean,
    val resolved: Boolean,
    val error: String? = null,
)

private data class ApprovalEntry(
    val info: PendingApprovalInfo,
    val deferred: CompletableDeferred<Boolean>,
)

/**
 * Lightweight token-authenticated HTTP/JSON server running inside the mobile app
 * so a laptop AI brain (Claude Code, Antigravity, Cursor, Codex) can drive
 * AgentAccessibilityService over Wi-Fi with zero ADB.
 */
class PhoneBridgeServer(
    private val preferredPort: Int = DEFAULT_PORT,
    val security: BridgeSecurity = BridgeSecurity.memory(),
) {
    companion object {
        const val DEFAULT_PORT = 18999

        fun generateToken(): String = PairingTokenStore.generateToken()

        fun getLocalWifiIp(): String {
            return runCatching {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                val wlan = ifaces.firstOrNull { it.name.startsWith("wlan", ignoreCase = true) && it.isUp }
                    ?.inetAddresses?.toList()
                    ?.firstOrNull { !it.isLoopbackAddress && it is Inet4Address }
                    ?.hostAddress
                wlan ?: ifaces.flatMap { it.inetAddresses.toList() }
                    .firstOrNull { !it.isLoopbackAddress && it is Inet4Address }
                    ?.hostAddress
                    ?: "127.0.0.1"
            }.getOrDefault("127.0.0.1")
        }
    }

    private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }
    private val diffEngine = ScreenDiffEngine()
    private var serverSocket: ServerSocket? = null
    private var scope: CoroutineScope? = null
    private val approvals = ConcurrentHashMap<String, ApprovalEntry>()
    private val approvalSeq = AtomicLong(0L)

    private suspend fun awaitDesktopApproval(
        prompt: String,
        category: String,
        reason: String,
        act: BridgeAction,
        currentPackage: String,
    ): Boolean {
        val id = "apr-${System.currentTimeMillis()}-${approvalSeq.incrementAndGet()}"
        val selector = act.selector.trim().take(80)
        val actionLabel = if (selector.isEmpty()) act.type else "${act.type}($selector)"
        val info = PendingApprovalInfo(
            id = id,
            prompt = prompt,
            category = category,
            reason = reason,
            action = actionLabel,
            packageName = currentPackage,
            createdAt = System.currentTimeMillis(),
        )
        val deferred = CompletableDeferred<Boolean>()
        approvals[id] = ApprovalEntry(info, deferred)
        val svc = AgentAccessibilityService.instance
        val pausedText = "Waiting for desktop approval: $category"
        val prevPaused = svc?.pausedReason
        svc?.pausedReason = pausedText
        svc?.updateWorkingOverlay("Waiting on desktop: $prompt")
        try {
            return withTimeoutOrNull(120_000L) { deferred.await() } ?: false
        } finally {
            approvals.remove(id)
            if (svc != null && svc.pausedReason == pausedText) {
                svc.pausedReason = prevPaused
            }
            svc?.updateWorkingOverlay("Octodroid is working…")
        }
    }

    val token: String
        get() = security.tokens.primaryToken().orEmpty()

    @Volatile
    var boundPort: Int = preferredPort
        private set

    @Volatile
    var isRunning: Boolean = false
        private set

    fun start(onReady: ((Boolean, String?) -> Unit)? = null) {
        if (isRunning) {
            onReady?.invoke(true, null)
            return
        }
        security.ensurePrimaryToken()
        diffEngine.reset()
        val s = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        scope = s

        s.launch {
            runCatching {
                // Pre-warm installed apps cache in background on startup
                AgentAccessibilityService.instance?.listInstalledApps(forceRefresh = true)
                var ss: ServerSocket? = null
                var lastErr: Exception? = null
                for (candidatePort in preferredPort..(preferredPort + 10)) {
                    try {
                        ss = ServerSocket().apply {
                            reuseAddress = true
                            bind(InetSocketAddress(candidatePort))
                        }
                        boundPort = candidatePort
                        break
                    } catch (e: Exception) {
                        lastErr = e
                    }
                }
                val boundSocket = ss ?: throw (lastErr ?: IllegalStateException("No free port"))
                serverSocket = boundSocket
                isRunning = true
                onReady?.invoke(true, null)
                while (isRunning && !boundSocket.isClosed) {
                    val client = boundSocket.accept()
                    s.launch { handleClient(client) }
                }
            }.onFailure { err ->
                isRunning = false
                onReady?.invoke(false, err.message ?: err::class.simpleName)
            }
            isRunning = false
        }
    }

    fun stop() {
        isRunning = false
        runCatching { serverSocket?.close() }
        serverSocket = null
        scope?.cancel()
        scope = null
    }

    private fun handleClient(socket: Socket) {
        try {
        socket.use { sock ->
            sock.tcpNoDelay = true
            sock.soTimeout = 300_000
            val input = BufferedInputStream(sock.getInputStream())
            val output = sock.getOutputStream()

            while (isRunning && !sock.isClosed) {
                val headerBytes = readUntilHeadersEnd(input) ?: break
                val headerText = headerBytes.toString(Charsets.UTF_8)
                val lines = headerText.split("\r\n")
                val reqLine = lines.firstOrNull()?.split(" ") ?: break
                if (reqLine.size < 2) break
                val method = reqLine[0].uppercase()
                val rawTarget = reqLine[1]
                val path = rawTarget.substringBefore('?')

                val headers = mutableMapOf<String, String>()
                for (line in lines.drop(1)) {
                    val idx = line.indexOf(':')
                    if (idx > 0) {
                        headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
                    }
                }

                val keepAlive = !headers["connection"].orEmpty().equals("close", ignoreCase = true)

                val contentLen = headers["content-length"]?.toIntOrNull()?.coerceIn(0, 1_048_576) ?: 0
                val bodyBytes = ByteArray(contentLen)
                var readTotal = 0
                while (readTotal < contentLen) {
                    val n = input.read(bodyBytes, readTotal, contentLen - readTotal)
                    if (n <= 0) break
                    readTotal += n
                }
                val body = bodyBytes.decodeToString()

                val providedToken = bearerToken(headers["authorization"].orEmpty())
                val tokenRecord = providedToken?.let { security.tokens.authenticate(it) }
                if (tokenRecord == null) {
                    val failure = security.authFailureLimiter.check("auth_fail")
                    if (!failure.allowed) {
                        val retrySec = ((failure.retryAfterMs + 999L) / 1000L).coerceAtLeast(1L)
                        security.audit.record("", "", method, path, status = "rate_limited", detail = "too many failed auth attempts")
                        writeJson(
                            output,
                            429,
                            """{"ok":false,"error":"Too many failed auth attempts"}""",
                            keepAlive = false,
                            extraHeaders = mapOf("Retry-After" to retrySec.toString()),
                        )
                    } else {
                        security.audit.record("", "", method, path, status = "unauthorized", detail = "invalid or missing bearer token")
                        writeJson(output, 401, """{"ok":false,"error":"Unauthorized"}""", keepAlive = false)
                    }
                    break
                }
                val requestLimit = security.requestLimiter.check("req:${tokenRecord.id}")
                if (!requestLimit.allowed) {
                    val retrySec = ((requestLimit.retryAfterMs + 999L) / 1000L).coerceAtLeast(1L)
                    security.audit.record(tokenRecord.id, tokenRecord.label, method, path, status = "rate_limited", detail = "request rate limit exceeded")
                    writeJson(
                        output,
                        429,
                        """{"ok":false,"error":"Rate limit exceeded (requests)"}""",
                        keepAlive = keepAlive,
                        extraHeaders = mapOf("Retry-After" to retrySec.toString()),
                    )
                    if (!keepAlive) break
                    continue
                }

                val svc = AgentAccessibilityService.instance
                if (svc == null) {
                    writeJson(output, 503, """{"ok":false,"error":"Accessibility service not enabled"}""", keepAlive = keepAlive)
                    if (!keepAlive) break
                    continue
                }

                val restrictedScreenRead = method == "GET" &&
                    (path == "/nodes" || path == "/dump" || path == "/screenshot" || path == "/snapshot" || path == "/pixel" || path == "/region") &&
                    security.scope.isRestricted(tokenRecord.allowedPackages)
                if (restrictedScreenRead) {
                    val activePkg = svc.currentPackageName()
                    if (!security.scope.allows(activePkg, tokenRecord.allowedPackages)) {
                        val err = "Blocked by app scope: '${activePkg.ifBlank { "unknown" }}' is not in ${security.scope.describe(tokenRecord.allowedPackages)}"
                        security.audit.record(
                            tokenRecord.id,
                            tokenRecord.label,
                            method,
                            path,
                            status = "scope_blocked",
                            detail = err,
                        )
                        writeJson(
                            output,
                            403,
                            """{"ok":false,"error":${json.encodeToString(err)}}""",
                            keepAlive = keepAlive,
                        )
                        if (!keepAlive) break
                        continue
                    }
                }

            when {
                method == "GET" && path == "/health" -> {
                    val st = BridgeState.state.value
                    val paused = svc.pausedReason
                    val safeReason = paused
                        ?.replace("\\", "\\\\")
                        ?.replace("\"", "\\\"")
                        ?.replace("\n", " ")
                    writeJson(
                        output,
                        200,
                        """{"ok":true,"service":"octodroid-mobile","adaptiveBatch":1,"started":${st.started},"mode":"${st.mode.label}","paused":${paused != null},"needsHuman":${paused != null},"pausedReason":${if (safeReason != null) "\"$safeReason\"" else "null"}}""",
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/cancel" -> {
                    svc.requestCancel()
                    approvals.values.forEach { if (!it.deferred.isCompleted) it.deferred.complete(false) }
                    writeJson(output, 200, """{"ok":true}""", keepAlive = keepAlive)
                }
                !BridgeState.state.value.started && path != "/unlock" && !isAdminPath(path) -> {
                    writeJson(output, 503, """{"ok":false,"error":"Press Start in Octodroid to allow control"}""", keepAlive = keepAlive)
                }
                method == "GET" && path == "/approvals/pending" -> {
                    val pending = approvals.values.map { it.info }.sortedBy { it.createdAt }
                    writeJson(
                        output,
                        200,
                        json.encodeToString(PendingApprovalsResponse(ok = true, pending = pending)),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/approvals/decision" -> {
                    val req = runCatching { json.decodeFromString<ApprovalDecisionRequest>(body) }.getOrNull()
                    if (req == null || req.id.isBlank()) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected {id, approve}"}""", keepAlive = keepAlive)
                    } else {
                        val entry = approvals[req.id]
                        if (entry == null) {
                            writeJson(
                                output,
                                404,
                                json.encodeToString(ApprovalDecisionResponse(ok = false, resolved = false, error = "Approval expired or already resolved")),
                                keepAlive = keepAlive,
                            )
                        } else {
                            val resolved = entry.deferred.complete(req.approve)
                            security.audit.record(
                                tokenRecord.id,
                                tokenRecord.label,
                                method,
                                path,
                                action = entry.info.category,
                                selector = entry.info.action,
                                status = if (req.approve) "approved" else "rejected",
                                detail = "desktop decision",
                            )
                            BridgeState.appendLog("desktop ${if (req.approve) "approved" else "rejected"} ${entry.info.action}")
                            writeJson(
                                output,
                                200,
                                json.encodeToString(ApprovalDecisionResponse(ok = true, resolved = resolved)),
                                keepAlive = keepAlive,
                            )
                        }
                    }
                }
                method == "GET" && path == "/watch/rules" -> {
                    writeJson(
                        output,
                        200,
                        json.encodeToString(InterruptionRulesResponse(ok = true, rules = svc.interruptionPolicy.list())),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/watch/rules" -> {
                    val toggle = runCatching { json.decodeFromString<InterruptionRuleToggle>(body) }.getOrNull()
                    if (toggle == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected {id, enabled}"}""", keepAlive = keepAlive)
                    } else if (!svc.interruptionPolicy.setEnabled(toggle.id, toggle.enabled)) {
                        writeJson(output, 404, """{"ok":false,"error":"Unknown interruption rule id"}""", keepAlive = keepAlive)
                    } else {
                        writeJson(
                            output,
                            200,
                            json.encodeToString(InterruptionRulesResponse(ok = true, rules = svc.interruptionPolicy.list())),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "POST" && path == "/watch" -> {
                    val req = runCatching { json.decodeFromString<WatchRequest>(body) }.getOrNull()
                    if (req == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Invalid watch request"}""", keepAlive = keepAlive)
                    } else {
                        val rule = svc.watchRegistry.register(req, System.currentTimeMillis())
                        if (rule == null) {
                            writeJson(output, 400, """{"ok":false,"error":"Invalid watcher query/kind or watcher limit reached"}""", keepAlive = keepAlive)
                        } else {
                            writeJson(output, 200, json.encodeToString(WatchRegisterResponse(ok = true, watcher = rule)), keepAlive = keepAlive)
                        }
                    }
                }
                method == "GET" && (path == "/watch" || path == "/watch/events") -> {
                    val now = System.currentTimeMillis()
                    val watcherId = queryParam(rawTarget, "id")
                    if (path == "/watch/events" && watcherId == null) {
                        val since = queryParam(rawTarget, "since")?.toLongOrNull() ?: 0L
                        val events = svc.watchRegistry.eventsSince(since)
                        writeJson(
                            output,
                            200,
                            json.encodeToString(
                                WatchListResponse(
                                    ok = true,
                                    watchers = emptyList(),
                                    events = events,
                                    lastSeq = svc.watchRegistry.lastSeq(),
                                )
                            ),
                            keepAlive = keepAlive,
                        )
                    } else {
                        val watchers = svc.watchRegistry.list(now)
                        val since = queryParam(rawTarget, "since")?.toLongOrNull() ?: 0L
                        val events = svc.watchRegistry.eventsSince(since, watcherId)
                        writeJson(
                            output,
                            200,
                            json.encodeToString(
                                WatchListResponse(
                                    ok = true,
                                    watchers = watchers,
                                    events = events,
                                    lastSeq = svc.watchRegistry.lastSeq(),
                                )
                            ),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "DELETE" && path == "/watch" -> {
                    val id = queryParam(rawTarget, "id")
                    val removed = svc.watchRegistry.cancel(id)
                    writeJson(output, 200, json.encodeToString(WatchCancelResponse(ok = true, removed = removed)), keepAlive = keepAlive)
                }
                method == "GET" && path == "/templates" -> {
                    writeJson(
                        output,
                        200,
                        json.encodeToString(TemplateListResponse(ok = true, templates = svc.listTemplates())),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/templates" -> {
                    val req = runCatching { json.decodeFromString<TemplateCropRequest>(body) }.getOrNull()
                    if (req == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected {app,name,x,y,w,h,percent}"}""", keepAlive = keepAlive)
                    } else {
                        val resp = runBlocking { svc.learnTemplate(req) }
                        writeJson(
                            output,
                            if (resp.ok) 200 else 400,
                            json.encodeToString(resp),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "DELETE" && path == "/templates" -> {
                    val app = queryParam(rawTarget, "app")?.takeIf { it.isNotBlank() }
                    val name = queryParam(rawTarget, "name")?.takeIf { it.isNotBlank() }
                    val removed = svc.deleteTemplates(app, name)
                    writeJson(output, 200, json.encodeToString(TemplateDeleteResponse(ok = true, removed = removed)), keepAlive = keepAlive)
                }
                method == "GET" && path == "/pixel" -> {
                    val x = queryParam(rawTarget, "x")?.toIntOrNull()
                    val y = queryParam(rawTarget, "y")?.toIntOrNull()
                    if (x == null || y == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected x and y in 0-1000"}""", keepAlive = keepAlive)
                    } else {
                        val color = runBlocking { svc.probePixel(x, y) }
                        if (color == null) {
                            writeJson(output, 503, json.encodeToString(PixelResponse(ok = false)), keepAlive = keepAlive)
                        } else {
                            writeJson(output, 200, json.encodeToString(PixelResponse(ok = true, color = color)), keepAlive = keepAlive)
                        }
                    }
                }
                method == "GET" && path == "/region" -> {
                    val key = queryParam(rawTarget, "key") ?: "default"
                    val x = queryParam(rawTarget, "x")?.toIntOrNull() ?: 0
                    val y = queryParam(rawTarget, "y")?.toIntOrNull() ?: 0
                    val w = queryParam(rawTarget, "w")?.toIntOrNull() ?: 1000
                    val h = queryParam(rawTarget, "h")?.toIntOrNull() ?: 1000
                    val changed = runBlocking { svc.regionChanged(key, x, y, w, h) }
                    writeJson(
                        output,
                        200,
                        json.encodeToString(RegionResponse(ok = true, changed = changed, key = key)),
                        keepAlive = keepAlive,
                    )
                }
                method == "GET" && path == "/apps" -> {
                    val refresh = rawTarget.contains("refresh=1")
                    val apps = svc.listInstalledApps(forceRefresh = refresh)
                        .map { (name, pkg) -> BridgeAppEntry(name = name, packageName = pkg) }
                    writeJson(output, 200, json.encodeToString(BridgeAppsResponse(ok = true, apps = apps)), keepAlive = keepAlive)
                }
                method == "GET" && path == "/apps/icon" -> {
                    val pkg = parseQueryParam(rawTarget, "pkg")?.trim().orEmpty()
                    val png = if (pkg.isEmpty()) null else svc.getAppIconPng(pkg, 64)
                    if (png == null || png.isEmpty()) {
                        writeJson(output, 404, """{"ok":false,"error":"Icon not found"}""", keepAlive = keepAlive)
                    } else {
                        writeBytes(
                            output,
                            200,
                            "image/png",
                            png,
                            extraHeaders = mapOf("Cache-Control" to "max-age=3600"),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "GET" && path == "/nodes" -> {
                    val forceTier2 = rawTarget.contains("tier2=1") || rawTarget.contains("tier2=true")
                    val textFilter = parseQueryParam(rawTarget, "text")?.trim().orEmpty()
                    val (rawSnap, tier) = runBlocking { svc.dumpSnapshotWithTier2(forceTier2 = forceTier2) }
                    val snap = if (textFilter.isEmpty()) {
                        rawSnap
                    } else {
                        rawSnap.copy(
                            nodes = filterNodesByText(rawSnap.nodes, textFilter),
                            truncatedCount = 0,
                        )
                    }
                    val resp = BridgeNodesResponse(
                        ok = true,
                        packageName = snap.packageName,
                        screenWidth = snap.screenWidth,
                        screenHeight = snap.screenHeight,
                        nodes = snap.nodes,
                        truncatedCount = snap.truncatedCount,
                        tier = tier,
                        cnnStatus = if (tier == 2) com.octodroid.mobile.kernel.OnnxUiDetector.lastStatus else "",
                        snapshotId = com.octodroid.mobile.kernel.snapshotIdOf(snap),
                    )
                    writeJson(output, 200, json.encodeToString(resp), keepAlive = keepAlive)
                }
                method == "GET" && path == "/snapshot" -> {
                    val forceTier2 = rawTarget.contains("tier2=1") || rawTarget.contains("tier2=true")
                    val grid = rawTarget.contains("grid=1") || rawTarget.contains("grid=true")
                    val som = rawTarget.contains("som=1") || rawTarget.contains("som=true")
                    val (snapPair, shot) = runBlocking {
                        coroutineScope {
                            val snapJob = async(Dispatchers.IO) { svc.dumpSnapshotWithTier2(forceTier2 = forceTier2) }
                            val shotJob = async(Dispatchers.IO) {
                                svc.captureLazyScreenshot(
                                    maxWidth = if (grid || som) 720 else 540,
                                    quality = if (grid || som) 70 else 60,
                                    grid = grid,
                                    som = som,
                                )
                            }
                            snapJob.await() to shotJob.await()
                        }
                    }
                    val (snap, tier) = snapPair
                    val shotB64 = shot?.let { (bytes, _, _) ->
                        android.util.Base64.encodeToString(bytes, android.util.Base64.NO_WRAP)
                    }.orEmpty()
                    val resp = BridgeSnapshotResponse(
                        ok = true,
                        packageName = snap.packageName,
                        screenWidth = snap.screenWidth,
                        screenHeight = snap.screenHeight,
                        nodes = snap.nodes,
                        truncatedCount = snap.truncatedCount,
                        tier = tier,
                        screenshotBase64 = shotB64,
                        snapshotId = com.octodroid.mobile.kernel.snapshotIdOf(snap),
                    )
                    writeJson(output, 200, json.encodeToString(resp), keepAlive = keepAlive)
                }
                method == "GET" && path == "/dump" -> {
                    // Match the snapshot mode used by /act resolution so #id
                    // selectors printed by /dump stay aligned with execute().
                    val snap = svc.dumpSnapshot(interactiveOnly = false, viewportOnly = true)
                    val formatted = diffEngine.formatObservation(snap)
                    val resp = BridgeDumpResponse(
                        ok = true,
                        packageName = snap.packageName,
                        formatted = formatted,
                        elementCount = snap.nodes.size,
                    )
                    writeJson(output, 200, json.encodeToString(resp), keepAlive = keepAlive)
                }
                method == "GET" && path == "/screenshot" -> {
                    val grid = rawTarget.contains("grid=1") || rawTarget.contains("grid=true")
                    val som = rawTarget.contains("som=1") || rawTarget.contains("som=true")
                    val shot = runBlocking { svc.captureLazyScreenshot(grid = grid, som = som) }
                    if (shot == null) {
                        writeJson(output, 503, """{"ok":false,"error":"Screenshot failed or requires Android 11+"}""", keepAlive = keepAlive)
                    } else {
                        val (bytes, w, h) = shot
                        writeBytes(
                            output,
                            200,
                            "image/jpeg",
                            bytes,
                            mapOf("X-Screen-Width" to w.toString(), "X-Screen-Height" to h.toString()),
                            keepAlive = keepAlive,
                        )
                    }
                }
                !tokenRecord.primary && (path == "/tokens" || path.startsWith("/tokens/") || path == "/scope" || path == "/audit") &&
                    !(method == "POST" && path == "/tokens/rotate") -> {
                    security.audit.record(
                        tokenRecord.id,
                        tokenRecord.label,
                        method,
                        path,
                        status = "forbidden",
                        detail = "primary token required for security administration",
                    )
                    writeJson(
                        output,
                        403,
                        """{"ok":false,"error":"Primary pairing token required"}""",
                        keepAlive = keepAlive,
                    )
                }
                method == "GET" && path == "/tokens" -> {
                    writeJson(
                        output,
                        200,
                        json.encodeToString(TokenListResponse(ok = true, tokens = security.tokens.listPublic())),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/tokens" -> {
                    val req = runCatching { json.decodeFromString<TokenCreateRequest>(body) }.getOrNull()
                    if (req == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected {label, allowedPackages}"}""", keepAlive = keepAlive)
                    } else {
                        val created = security.createToken(req.label, req.allowedPackages)
                        if (created == null) {
                            writeJson(
                                output,
                                400,
                                """{"ok":false,"error":"Token limit reached (${PairingTokenStore.MAX_ACTIVE_TOKENS} active tokens)"}""",
                                keepAlive = keepAlive,
                            )
                        } else {
                            security.audit.record(
                                tokenRecord.id,
                                tokenRecord.label,
                                method,
                                path,
                                status = "ok",
                                detail = "created token ${created.id} (${created.label}) scope=${created.allowedPackages.joinToString(",")}",
                            )
                            writeJson(
                                output,
                                200,
                                json.encodeToString(TokenCreatedResponse(ok = true, token = created.toPublicInfo(), secret = created.token)),
                                keepAlive = keepAlive,
                            )
                        }
                    }
                }
                method == "DELETE" && path == "/tokens" -> {
                    val id = queryParam(rawTarget, "id")?.trim().orEmpty()
                    if (id.isEmpty()) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected ?id=<tokenId>"}""", keepAlive = keepAlive)
                    } else if (security.tokens.primary()?.id == id) {
                        writeJson(output, 400, """{"ok":false,"error":"Cannot revoke the primary token; rotate it instead"}""", keepAlive = keepAlive)
                    } else if (!security.revokeToken(id)) {
                        writeJson(output, 404, """{"ok":false,"error":"Token not found or already revoked"}""", keepAlive = keepAlive)
                    } else {
                        security.audit.record(tokenRecord.id, tokenRecord.label, method, path, status = "ok", detail = "revoked token $id")
                        writeJson(
                            output,
                            200,
                            json.encodeToString(TokenRevokeResponse(ok = true, revoked = true)),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "POST" && path == "/tokens/rotate" -> {
                    val rotated = security.rotateToken(tokenRecord.id)
                    if (rotated == null) {
                        writeJson(output, 404, """{"ok":false,"error":"Active token not found"}""", keepAlive = keepAlive)
                    } else {
                        if (rotated.primary) BridgeState.updateToken(rotated.token)
                        security.audit.record(
                            tokenRecord.id,
                            tokenRecord.label,
                            method,
                            path,
                            status = "ok",
                            detail = "rotated ${tokenRecord.id} -> ${rotated.id}",
                        )
                        writeJson(
                            output,
                            200,
                            json.encodeToString(TokenRotateResponse(ok = true, token = rotated.toPublicInfo(), secret = rotated.token)),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "GET" && path == "/scope" -> {
                    val packages = security.scope.packages().sorted()
                    writeJson(
                        output,
                        200,
                        json.encodeToString(ScopeResponse(ok = true, allowedPackages = packages, unrestricted = packages.isEmpty())),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/scope" -> {
                    val req = runCatching { json.decodeFromString<ScopeUpdateRequest>(body) }.getOrNull()
                    if (req == null) {
                        writeJson(output, 400, """{"ok":false,"error":"Expected {allowedPackages:[...]}"}""", keepAlive = keepAlive)
                    } else {
                        val updated = security.setScope(req.allowedPackages).sorted()
                        security.audit.record(
                            tokenRecord.id,
                            tokenRecord.label,
                            method,
                            path,
                            status = "ok",
                            detail = "scope=${if (updated.isEmpty()) "unrestricted" else updated.joinToString(",")}",
                        )
                        writeJson(
                            output,
                            200,
                            json.encodeToString(ScopeResponse(ok = true, allowedPackages = updated, unrestricted = updated.isEmpty())),
                            keepAlive = keepAlive,
                        )
                    }
                }
                method == "GET" && path == "/audit" -> {
                    val since = queryParam(rawTarget, "since")?.toLongOrNull() ?: 0L
                    val limit = queryParam(rawTarget, "limit")?.toIntOrNull() ?: 100
                    val entries = security.audit.since(since, limit)
                    writeJson(
                        output,
                        200,
                        json.encodeToString(AuditResponse(ok = true, entries = entries, lastSeq = security.audit.lastSeq())),
                        keepAlive = keepAlive,
                    )
                }
                method == "POST" && path == "/unlock" -> {
                    svc.hideWorkingOverlay()
                    security.audit.record(tokenRecord.id, tokenRecord.label, method, path, status = "ok", detail = "unlocked overlay")
                    writeJson(output, 200, """{"ok":true}""", keepAlive = keepAlive)
                }
                method == "POST" && path == "/act" -> {
                    val req = runCatching { json.decodeFromString<BridgeActRequest>(body) }.getOrNull()
                    if (req == null || req.actions.isEmpty()) {
                        writeJson(output, 400, """{"ok":false,"error":"Missing actions[]"}""", keepAlive = keepAlive)
                        if (!keepAlive) break
                        continue
                    }
                    val actionLimit = security.actionLimiter.check("act:${tokenRecord.id}", req.actions.size)
                    if (!actionLimit.allowed) {
                        val retrySec = ((actionLimit.retryAfterMs + 999L) / 1000L).coerceAtLeast(1L)
                        security.audit.record(
                            tokenRecord.id,
                            tokenRecord.label,
                            method,
                            path,
                            action = "batch",
                            status = "rate_limited",
                            detail = "action rate limit exceeded (${req.actions.size} requested)",
                        )
                        writeJson(
                            output,
                            429,
                            """{"ok":false,"error":"Rate limit exceeded (actions)"}""",
                            keepAlive = keepAlive,
                            extraHeaders = mapOf("Retry-After" to retrySec.toString()),
                        )
                        if (!keepAlive) break
                        continue
                    }
                    svc.clearCancel()
                    var userCancelled = false
                    svc.showWorkingOverlay("Octodroid is working…") {
                        userCancelled = true
                        BridgeState.appendLog("User skipped/took control via overlay")
                    }
                    val outcomes = mutableListOf<ActionOutcome>()
                    runBlocking {
                        var batchDeadlineMs = req.deadlineMs?.let {
                            (System.nanoTime() / 1_000_000L) + it.coerceIn(500L, 60_000L)
                        }
                        for ((idx, act) in req.actions.withIndex()) {
                            if (userCancelled || svc.cancelRequested) {
                                userCancelled = true
                                break
                            }
                            if (batchDeadlineMs != null && (System.nanoTime() / 1_000_000L) >= batchDeadlineMs) {
                                BridgeState.appendLog("batch deadline reached before step $idx")
                                break
                            }
                            val isLast = idx == req.actions.lastIndex
                            val isFast = act.fast || req.fastBatch
                            val fastSettle = act.fast || (req.fastBatch && !isLast)
                            val skipDiff = isFast && !isLast && !req.verbose
                            if (!req.fastBatch || idx == 0 || isLast) {
                                svc.updateWorkingOverlay(formatHumanStatus(act))
                            }
                            val lowerType = act.type.lowercase()
                            val currentPkg = svc.currentPackageName()
                            val targetPkg: String? = when (lowerType) {
                                "launch" -> svc.resolveLaunchTargetPackage(act.selector.ifBlank { act.text })
                                "open_url" -> svc.resolveBrowserPackage()
                                else -> currentPkg
                            }
                            if (security.scope.isRestricted(tokenRecord.allowedPackages)) {
                                val allowed = targetPkg != null && security.scope.allows(targetPkg, tokenRecord.allowedPackages)
                                if (!allowed) {
                                    val blockedTarget = targetPkg?.takeIf { it.isNotBlank() } ?: "unknown target"
                                    val err = "Blocked by app scope: '$blockedTarget' is not in ${security.scope.describe(tokenRecord.allowedPackages)}"
                                    val out = blockedOutcome(act.type, err)
                                    outcomes += out
                                    security.audit.record(
                                        tokenRecord.id,
                                        tokenRecord.label,
                                        method,
                                        path,
                                        action = act.type,
                                        selector = actionSelector(act),
                                        status = "scope_blocked",
                                        detail = err,
                                    )
                                    BridgeState.appendLog("scope blocked ${act.type}(${act.selector})")
                                    break
                                }
                            }
                            if (lowerType == "hitl" || lowerType == "wait_human") {
                                val reason = act.selector.ifBlank { act.text }.trim().ifBlank { "Waiting for user input" }
                                val resumed = awaitDesktopApproval(
                                    prompt = reason,
                                    category = "resume",
                                    reason = "Octodroid is paused until you choose Resume or Cancel on desktop.",
                                    act = act,
                                    currentPackage = currentPkg,
                                )
                                val cancelled = svc.cancelRequested
                                if (resumed) {
                                    val out = ActionOutcome(
                                        ok = true,
                                        action = act.type,
                                        code = "resumed",
                                        settledBy = "desktop",
                                        timings = ActionTimings(0, 0, 0, 0, 0),
                                    )
                                    outcomes += out
                                    security.audit.record(
                                        tokenRecord.id,
                                        tokenRecord.label,
                                        method,
                                        path,
                                        action = act.type,
                                        selector = actionSelector(act),
                                        status = "resumed",
                                        detail = "desktop resume",
                                    )
                                    BridgeState.appendLog("desktop resumed ${act.type}")
                                    continue
                                } else {
                                    val err = if (cancelled) "Cancelled by user" else "Cancelled on desktop"
                                    val out = if (cancelled) {
                                        ActionOutcome(
                                            ok = false,
                                            action = act.type,
                                            code = "cancelled",
                                            error = err,
                                            settledBy = "desktop",
                                            timings = ActionTimings(0, 0, 0, 0, 0),
                                        )
                                    } else {
                                        blockedOutcome(act.type, err)
                                    }
                                    outcomes += out
                                    if (cancelled) userCancelled = true
                                    security.audit.record(
                                        tokenRecord.id,
                                        tokenRecord.label,
                                        method,
                                        path,
                                        action = act.type,
                                        selector = actionSelector(act),
                                        status = if (cancelled) "cancelled" else "human_denied",
                                        detail = err,
                                    )
                                    BridgeState.appendLog("desktop cancelled ${act.type}")
                                    break
                                }
                            }
                            // Desktop-approved actions already showed one confirmation card;
                            // never ask the human a second time for the same action.
                            val verdict = if (act.approved) {
                                SafetyVerdict.ALLOWED
                            } else {
                                security.safetyGate.evaluate(
                                    SafetyAction(
                                        type = act.type,
                                        selector = act.selector,
                                        text = act.text,
                                        currentPackage = currentPkg,
                                        targetPackage = targetPkg,
                                    )
                                )
                            }
                            var confirmedRisk: String? = null
                            if (verdict.requiresConfirmation) {
                                val prompt = security.safetyGate.promptFor(verdict)
                                val approvalStartedMs = System.nanoTime() / 1_000_000L
                                val approved = awaitDesktopApproval(
                                    prompt = prompt,
                                    category = verdict.category,
                                    reason = verdict.reason,
                                    act = act,
                                    currentPackage = currentPkg,
                                )
                                // Pause the batch monotonic deadline while waiting for human approval.
                                if (batchDeadlineMs != null) {
                                    batchDeadlineMs += ((System.nanoTime() / 1_000_000L) - approvalStartedMs).coerceAtLeast(0L)
                                }
                                if (!approved) {
                                    val err = "Action rejected or approval timed out on desktop: ${verdict.reason}"
                                    val out = blockedOutcome(act.type, err)
                                    outcomes += out
                                    security.audit.record(
                                        tokenRecord.id,
                                        tokenRecord.label,
                                        method,
                                        path,
                                        action = act.type,
                                        selector = actionSelector(act),
                                        status = "safety_denied",
                                        detail = "${verdict.category}: ${verdict.reason}",
                                    )
                                    BridgeState.appendLog("desktop approval denied ${act.type}(${act.selector})")
                                    break
                                }
                                confirmedRisk = verdict.category
                            }
                            val maxRetries = com.octodroid.mobile.kernel.BatchStepPolicy.allowedRetries(act.type, act.maxRetries)
                            var out = svc.execute(
                                type = act.type,
                                selector = act.selector,
                                text = act.text,
                                x = act.x,
                                y = act.y,
                                xPct = act.xPct,
                                yPct = act.yPct,
                                direction = act.direction,
                                expect = act.expect,
                                pattern = act.pattern,
                                ifVisible = act.ifVisible,
                                settleMs = (act.settleMs ?: req.settleMs
                                    ?: if (fastSettle) FAST_SETTLE_MS else DEFAULT_SETTLE_MS)
                                    .let { base ->
                                        if (batchDeadlineMs != null) {
                                            minOf(base, (batchDeadlineMs - (System.nanoTime() / 1_000_000L)).coerceAtLeast(40L))
                                        } else {
                                            base
                                        }
                                    },
                                quietWindowMs = act.quietWindowMs ?: req.quietWindowMs
                                    ?: if (fastSettle) FAST_QUIET_WINDOW_MS else DEFAULT_QUIET_WINDOW_MS,
                                skipDiff = skipDiff && act.expectGone.isBlank() && act.expectNotIn.isBlank(),
                                path = act.path,
                                durationMs = act.durationMs ?: 0L,
                                snapshotId = act.snapshotId,
                            )
                            var attempt = 0
                            if (svc.cancelRequested && out.ok) {
                                out = out.copy(ok = false, code = "cancelled", error = "Cancelled by user", settledBy = "cancelled")
                            }
                            while (!out.ok && attempt < maxRetries && !userCancelled && !svc.cancelRequested) {
                                if (batchDeadlineMs != null && (System.nanoTime() / 1_000_000L) >= batchDeadlineMs) break
                                attempt++
                                out = svc.execute(
                                    type = act.type,
                                    selector = act.selector,
                                    text = act.text,
                                    x = act.x,
                                    y = act.y,
                                    xPct = act.xPct,
                                    yPct = act.yPct,
                                    direction = act.direction,
                                    expect = act.expect,
                                    pattern = act.pattern,
                                    ifVisible = act.ifVisible,
                                    settleMs = (act.settleMs ?: req.settleMs ?: DEFAULT_SETTLE_MS),
                                    quietWindowMs = act.quietWindowMs ?: req.quietWindowMs ?: DEFAULT_QUIET_WINDOW_MS,
                                    skipDiff = skipDiff && act.expectGone.isBlank() && act.expectNotIn.isBlank(),
                                    path = act.path,
                                    durationMs = act.durationMs ?: 0L,
                                    snapshotId = act.snapshotId,
                                )
                            }
                            if (out.ok && (act.expectGone.isNotBlank() || act.expectNotIn.isNotBlank())) {
                                val afterSnap = svc.lastActionSnapshot()
                                val check = if (afterSnap != null) {
                                    com.octodroid.mobile.kernel.BatchStepPolicy.evaluatePostconditions(
                                        expect = act.expect,
                                        expectGone = act.expectGone,
                                        expectNotIn = act.expectNotIn,
                                        afterNodes = afterSnap.nodes,
                                        diffText = out.diffText,
                                    )
                                } else {
                                    com.octodroid.mobile.kernel.PostconditionCheck(
                                        com.octodroid.mobile.kernel.PostconditionVerdict.UNCERTAIN,
                                        "No post-action snapshot available to verify postcondition",
                                    )
                                }
                                if (check.verdict != com.octodroid.mobile.kernel.PostconditionVerdict.VERIFIED) {
                                    out = out.copy(
                                        ok = false,
                                        code = if (check.verdict == com.octodroid.mobile.kernel.PostconditionVerdict.UNCERTAIN) {
                                            "postcondition_uncertain"
                                        } else {
                                            "postcondition_failed"
                                        },
                                        error = check.reason,
                                    )
                                }
                            }
                            outcomes += out
                            security.audit.record(
                                tokenRecord.id,
                                tokenRecord.label,
                                method,
                                path,
                                action = act.type,
                                selector = actionSelector(act),
                                status = if (out.ok) "ok" else "failed",
                                detail = if (out.ok) {
                                    if (confirmedRisk != null) "safetyConfirmed=$confirmedRisk" else out.capturedValue.orEmpty()
                                } else {
                                    out.error.orEmpty()
                                },
                            )
                            BridgeState.appendLog("${act.type}(${act.selector}) -> ${if (out.ok) "ok" else out.error} [${out.timings.totalMs}ms]")
                            if (!out.ok && !act.onFailure.equals("skip", ignoreCase = true)) break
                        }
                    }
                    if (svc.cancelRequested && outcomes.none { !it.ok && it.code == "cancelled" }) {
                        outcomes += ActionOutcome(
                            ok = false,
                            action = "cancel",
                            code = "cancelled",
                            error = "Cancelled by user",
                            settledBy = "cancelled",
                            timings = ActionTimings(0, 0, 0, 0, 0),
                        )
                    }
                    val failedIndex = outcomes.indexOfFirst { !it.ok }.takeIf { it >= 0 }
                    val allOk = failedIndex == null
                    val lastDiff = outcomes.lastOrNull()?.diffText.orEmpty()
                    val compactOutcomes = if (req.verbose) outcomes else outcomes.map { it.copy(diffText = "") }
                    svc.finishWorkingOverlayStep()
                    val stateVersion = svc.currentStateVersion()
                    val finalSnap = svc.lastActionSnapshot()?.let { snap ->
                        BridgeNodesResponse(
                            ok = true,
                            packageName = snap.packageName,
                            screenWidth = snap.screenWidth,
                            screenHeight = snap.screenHeight,
                            nodes = snap.nodes,
                            truncatedCount = snap.truncatedCount,
                            tier = 1,
                        )
                    }
                    writeJson(
                        output,
                        200,
                        json.encodeToString(
                            BridgeActResponse(
                                ok = allOk,
                                outcomes = compactOutcomes,
                                diffText = lastDiff,
                                failedIndex = failedIndex,
                                stateVersion = stateVersion,
                                finalState = finalSnap,
                            ),
                        ),
                        extraHeaders = mapOf("X-Octodroid-State-Version" to stateVersion.toString()),
                        keepAlive = keepAlive,
                    )
                }
                else -> writeJson(output, 404, """{"ok":false,"error":"Not found"}""", keepAlive = keepAlive)
            }
            if (!keepAlive) break
            }
        }
        } catch (e: IOException) {
            // Client timeout/disconnect (desktop preview, cancelled request, broken pipe)
            // must only close this connection, never crash the bridge process.
            BridgeState.appendLog("client disconnected: ${e.message ?: e::class.simpleName}")
        } catch (e: Exception) {
            BridgeState.appendLog("client error: ${e.message ?: e::class.simpleName}")
        }
    }

    private fun bearerToken(header: String): String? {
        val trimmed = header.trim()
        if (trimmed.length <= 7) return null
        if (!trimmed.substring(0, 7).equals("Bearer ", ignoreCase = true)) return null
        return trimmed.substring(7).trim().takeIf { it.isNotEmpty() }
    }

    private fun isAdminPath(path: String): Boolean =
        path == "/tokens" || path.startsWith("/tokens/") || path == "/scope" || path == "/audit"

    private fun actionSelector(act: BridgeAction): String =
        act.selector.ifBlank { act.text }.take(100)

    private fun blockedOutcome(type: String, error: String): ActionOutcome = ActionOutcome(
        ok = false,
        action = type,
        code = "security_blocked",
        error = error,
        settledBy = "security_blocked",
        timings = ActionTimings(0, 0, 0, 0, 0),
    )

    private fun queryParam(rawTarget: String, name: String): String? {
        val query = rawTarget.substringAfter('?', "")
        if (query.isEmpty()) return null
        for (part in query.split('&')) {
            val idx = part.indexOf('=')
            val key = if (idx >= 0) part.substring(0, idx) else part
            if (key == name) {
                return if (idx >= 0) part.substring(idx + 1) else ""
            }
        }
        return null
    }

    private fun readUntilHeadersEnd(input: BufferedInputStream): ByteArray? {
        val buf = ArrayList<Byte>(512)
        var state = 0
        while (buf.size < 16_384) {
            val b = input.read()
            if (b < 0) return null
            buf.add(b.toByte())
            state = when {
                state == 0 && b == '\r'.code -> 1
                state == 1 && b == '\n'.code -> 2
                state == 2 && b == '\r'.code -> 3
                state == 3 && b == '\n'.code -> return buf.toByteArray()
                b == '\r'.code -> 1
                else -> 0
            }
        }
        return null
    }

    private fun writeJson(
        output: OutputStream,
        status: Int,
        payload: String,
        keepAlive: Boolean = true,
        extraHeaders: Map<String, String> = emptyMap(),
    ) {
        writeBytes(output, status, "application/json; charset=utf-8", payload.toByteArray(Charsets.UTF_8), extraHeaders = extraHeaders, keepAlive = keepAlive)
    }

    private fun writeBytes(
        output: OutputStream,
        status: Int,
        contentType: String,
        bytes: ByteArray,
        extraHeaders: Map<String, String> = emptyMap(),
        keepAlive: Boolean = true,
    ) {
        val statusText = when (status) {
            200 -> "OK"
            400 -> "Bad Request"
            401 -> "Unauthorized"
            403 -> "Forbidden"
            404 -> "Not Found"
            429 -> "Too Many Requests"
            else -> "Service Unavailable"
        }
        val extra = extraHeaders.entries.joinToString("") { "${it.key}: ${it.value}\r\n" }
        val connHeader = if (keepAlive) "Connection: keep-alive\r\nKeep-Alive: timeout=300, max=1000\r\n" else "Connection: close\r\n"
        val header = "HTTP/1.1 $status $statusText\r\n" +
            "Content-Type: $contentType\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            extra +
            connHeader +
            "\r\n"
        output.write(header.toByteArray(Charsets.US_ASCII))
        output.write(bytes)
        output.flush()
    }

    private fun formatHumanStatus(act: BridgeAction): String = when (act.type) {
        "launch" -> "Opening ${friendlyAppName(act.selector)}…"
        "open_url" -> "Opening browser…"
        "click" -> {
            val label = cleanHumanLabel(act.selector)
            if (label.isNotEmpty()) "Tapping $label…" else "Tapping button…"
        }
        "long_click" -> {
            val label = cleanHumanLabel(act.selector)
            if (label.isNotEmpty()) "Long-pressing $label…" else "Long-pressing…"
        }
        "press_enter" -> "Pressing Enter…"
        "fill" -> "Typing text…"
        "wait_for", "wait_any", "wait_gone" -> "Waiting for screen…"
        "scroll", "scroll_to" -> {
            val label = cleanHumanLabel(act.selector)
            if (label.isNotEmpty()) "Finding $label…" else "Scrolling…"
        }
        "capture" -> "Reading screen…"
        "back" -> "Going back…"
        "home" -> "Going home…"
        "hide_keyboard" -> "Hiding keyboard…"
        "hitl" -> "Waiting for your input…"
        "tap", "tap_pct" -> "Tapping screen…"
        "drag", "drag_pct" -> "Drawing gesture…"
        else -> "Octodroid is working…"
    }

    private fun friendlyAppName(raw: String): String {
        val lower = raw.lowercase()
        return when {
            "maps" in lower -> "Google Maps"
            "whatsapp" in lower -> "WhatsApp"
            "chrome" in lower -> "Chrome"
            "settings" in lower -> "Settings"
            "calculator" in lower -> "Calculator"
            "youtube" in lower -> "YouTube"
            "." in raw -> raw.substringAfterLast('.').replaceFirstChar { it.uppercase() }
            else -> raw.ifBlank { "app" }
        }
    }

    private fun cleanHumanLabel(selector: String): String {
        val s = selector.trim()
        if (s.isEmpty() || s.startsWith("#") || s.startsWith("id:") || "|" in s) return ""
        val stripped = s.removePrefix("btn:").removePrefix("edit:").removePrefix("exact:")
        if (stripped.startsWith("#") || ":" in stripped) return ""
        return stripped.take(24)
    }
}
