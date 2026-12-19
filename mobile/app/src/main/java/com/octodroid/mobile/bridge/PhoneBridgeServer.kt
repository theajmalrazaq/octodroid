package com.octodroid.mobile.bridge

import com.octodroid.mobile.kernel.ActionOutcome
import com.octodroid.mobile.kernel.AgentAccessibilityService
import com.octodroid.mobile.kernel.InterruptionRuleToggle
import com.octodroid.mobile.kernel.InterruptionRulesResponse
import com.octodroid.mobile.kernel.PixelResponse
import com.octodroid.mobile.kernel.RegionResponse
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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import java.io.BufferedInputStream
import java.io.OutputStream
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.security.SecureRandom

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
    val pattern: String = "",
    val ifVisible: String = "",
    val settleMs: Long? = null,
    val quietWindowMs: Long? = null,
    val fast: Boolean = false,
    val path: String = "",
    val durationMs: Long? = null,
)

@Serializable
data class BridgeActRequest(
    val actions: List<BridgeAction> = emptyList(),
    val fastBatch: Boolean = false,
    val verbose: Boolean = false,
)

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
)

/**
 * Lightweight token-authenticated HTTP/JSON server running inside the mobile app
 * so a laptop AI brain (Claude Code, Antigravity, Cursor, Codex) can drive
 * AgentAccessibilityService over Wi-Fi with zero ADB.
 */
class PhoneBridgeServer(
    private val preferredPort: Int = DEFAULT_PORT,
) {
    companion object {
        const val DEFAULT_PORT = 18999

        fun generateToken(): String {
            val bytes = ByteArray(16)
            SecureRandom().nextBytes(bytes)
            return bytes.joinToString("") { "%02x".format(it) }
        }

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

    @Volatile
    var token: String = generateToken()
        private set

    @Volatile
    var boundPort: Int = preferredPort
        private set

    @Volatile
    var isRunning: Boolean = false
        private set

    fun start(authToken: String = token, onReady: ((Boolean, String?) -> Unit)? = null) {
        if (isRunning) {
            onReady?.invoke(true, null)
            return
        }
        token = authToken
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

                val auth = headers["authorization"].orEmpty()
                if (auth != "Bearer $token") {
                    writeJson(output, 401, """{"ok":false,"error":"Unauthorized"}""", keepAlive = false)
                    break
                }

                val svc = AgentAccessibilityService.instance
                if (svc == null) {
                    writeJson(output, 503, """{"ok":false,"error":"Accessibility service not enabled"}""", keepAlive = keepAlive)
                    if (!keepAlive) break
                    continue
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
                        """{"ok":true,"service":"octodroid-mobile","started":${st.started},"mode":"${st.mode.label}","paused":${paused != null},"needsHuman":${paused != null},"pausedReason":${if (safeReason != null) "\"$safeReason\"" else "null"}}""",
                        keepAlive = keepAlive,
                    )
                }
                !BridgeState.state.value.started && path != "/unlock" -> {
                    writeJson(output, 503, """{"ok":false,"error":"Press Start in Octodroid to allow control"}""", keepAlive = keepAlive)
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
                method == "GET" && path == "/nodes" -> {
                    val forceTier2 = rawTarget.contains("tier2=1") || rawTarget.contains("tier2=true")
                    val (snap, tier) = runBlocking { svc.dumpSnapshotWithTier2(forceTier2 = forceTier2) }
                    val resp = BridgeNodesResponse(
                        ok = true,
                        packageName = snap.packageName,
                        screenWidth = snap.screenWidth,
                        screenHeight = snap.screenHeight,
                        nodes = snap.nodes,
                        truncatedCount = snap.truncatedCount,
                        tier = tier,
                        cnnStatus = if (tier == 2) com.octodroid.mobile.kernel.OnnxUiDetector.lastStatus else "",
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
                method == "POST" && path == "/unlock" -> {
                    svc.hideWorkingOverlay()
                    writeJson(output, 200, """{"ok":true}""", keepAlive = keepAlive)
                }
                method == "POST" && path == "/act" -> {
                    val req = runCatching { json.decodeFromString<BridgeActRequest>(body) }.getOrNull()
                    if (req == null || req.actions.isEmpty()) {
                        writeJson(output, 400, """{"ok":false,"error":"Missing actions[]"}""", keepAlive = keepAlive)
                        if (!keepAlive) break
                        continue
                    }
                    var userCancelled = false
                    svc.showWorkingOverlay("Octodroid is working…") {
                        userCancelled = true
                        BridgeState.appendLog("User skipped/took control via overlay")
                    }
                    val outcomes = mutableListOf<ActionOutcome>()
                    runBlocking {
                        for ((idx, act) in req.actions.withIndex()) {
                            if (userCancelled) break
                            val isLast = idx == req.actions.lastIndex
                            val isFast = act.fast || req.fastBatch
                            val fastSettle = act.fast || (req.fastBatch && !isLast)
                            val skipDiff = isFast && !isLast && !req.verbose
                            if (!req.fastBatch || idx == 0 || isLast) {
                                svc.updateWorkingOverlay(formatHumanStatus(act))
                            }
                            val out = svc.execute(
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
                                settleMs = act.settleMs ?: if (fastSettle) 180L else 750L,
                                quietWindowMs = act.quietWindowMs ?: if (fastSettle) 30L else 80L,
                                skipDiff = skipDiff,
                                path = act.path,
                                durationMs = act.durationMs ?: 0L,
                            )
                            outcomes += out
                            BridgeState.appendLog("${act.type}(${act.selector}) -> ${if (out.ok) "ok" else out.error} [${out.timings.totalMs}ms]")
                            if (!out.ok) break
                        }
                    }
                    val allOk = outcomes.all { it.ok }
                    val lastDiff = outcomes.lastOrNull()?.diffText.orEmpty()
                    val compactOutcomes = if (req.verbose) outcomes else outcomes.map { it.copy(diffText = "") }
                    svc.finishWorkingOverlayStep()
                    writeJson(output, 200, json.encodeToString(BridgeActResponse(allOk, compactOutcomes, lastDiff)), keepAlive = keepAlive)
                }
                else -> writeJson(output, 404, """{"ok":false,"error":"Not found"}""", keepAlive = keepAlive)
            }
            if (!keepAlive) break
            }
        }
    }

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

    private fun writeJson(output: OutputStream, status: Int, payload: String, keepAlive: Boolean = true) {
        writeBytes(output, status, "application/json; charset=utf-8", payload.toByteArray(Charsets.UTF_8), keepAlive = keepAlive)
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
            404 -> "Not Found"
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
