package com.agentdroid.mobile.agent

import android.content.Context
import android.util.Base64
import com.agentdroid.mobile.bridge.BridgeState
import com.agentdroid.mobile.kernel.AgentAccessibilityService
import com.agentdroid.mobile.kernel.ScreenFrameBuffer
import com.agentdroid.mobile.tokens.ScreenDiffEngine
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.io.OutputStreamWriter
import java.net.HttpURLConnection
import java.net.URL

enum class AgentProvider(
    val label: String,
    val defaultBaseUrl: String,
    val defaultModel: String,
) {
    GEMINI("Gemini", "https://generativelanguage.googleapis.com/v1beta", "gemini-2.5-flash"),
    OPENAI("OpenAI", "https://api.openai.com/v1", "gpt-4o-mini"),
    OPENROUTER("OpenRouter", "https://openrouter.ai/api/v1", "google/gemini-2.5-flash"),
    CUSTOM("Custom", "http://127.0.0.1:11434/v1", "qwen2.5:7b"),
}

data class AgentMessage(
    val role: String,
    val text: String,
    val latencyMs: Long = 0L,
)

data class LiveAgentUiState(
    val provider: AgentProvider = AgentProvider.GEMINI,
    val apiKey: String = "",
    val model: String = AgentProvider.GEMINI.defaultModel,
    val baseUrl: String = AgentProvider.GEMINI.defaultBaseUrl,
    val running: Boolean = false,
    val status: String = "Ready",
    val messages: List<AgentMessage> = emptyList(),
)

object LiveAgentEngine {
    private const val PREFS = "octodroid_agent"
    private val json = Json { ignoreUnknownKeys = true }
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var activeJob: Job? = null

    private val _state = MutableStateFlow(LiveAgentUiState())
    val state: StateFlow<LiveAgentUiState> = _state.asStateFlow()

    fun loadConfig(context: Context) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val provName = prefs.getString("provider", AgentProvider.GEMINI.name)
        val prov = AgentProvider.entries.firstOrNull { it.name == provName } ?: AgentProvider.GEMINI
        val key = prefs.getString("api_key", "").orEmpty()
        val model = prefs.getString("model", prov.defaultModel).orEmpty().ifBlank { prov.defaultModel }
        val baseUrl = prefs.getString("base_url", prov.defaultBaseUrl).orEmpty().ifBlank { prov.defaultBaseUrl }
        _state.update {
            it.copy(provider = prov, apiKey = key, model = model, baseUrl = baseUrl)
        }
    }

    fun saveConfig(
        context: Context,
        provider: AgentProvider,
        apiKey: String,
        model: String,
        baseUrl: String,
    ) {
        val cleanModel = model.trim().ifBlank { provider.defaultModel }
        val cleanUrl = baseUrl.trim().ifBlank { provider.defaultBaseUrl }.trimEnd('/')
        val cleanKey = apiKey.trim()
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("provider", provider.name)
            .putString("api_key", cleanKey)
            .putString("model", cleanModel)
            .putString("base_url", cleanUrl)
            .apply()
        _state.update {
            it.copy(provider = provider, apiKey = cleanKey, model = cleanModel, baseUrl = cleanUrl, status = "Config saved")
        }
    }

    fun clearMessages() {
        _state.update { it.copy(messages = emptyList(), status = "Ready") }
    }

    fun stop() {
        activeJob?.cancel()
        activeJob = null
        AgentAccessibilityService.instance?.hideWorkingOverlay()
        _state.update { it.copy(running = false, status = "Stopped") }
    }

    fun runGoal(context: Context, goalText: String) {
        val goal = goalText.trim()
        if (goal.isEmpty()) return
        loadConfig(context)
        val cfg = _state.value
        if (cfg.apiKey.isBlank() && cfg.provider != AgentProvider.CUSTOM) {
            _state.update { it.copy(status = "Add your ${cfg.provider.label} API key first") }
            return
        }
        val svc = AgentAccessibilityService.instance
        if (svc == null) {
            _state.update { it.copy(status = "Enable Accessibility permission first") }
            return
        }

        activeJob?.cancel()
        _state.update {
            it.copy(
                running = true,
                status = if (ScreenFrameBuffer.isActive) "Live Stream Agent active…" else "On-device Octodroid Agent active…",
                messages = (it.messages + AgentMessage("user", goal)).takeLast(30),
            )
        }

        activeJob = scope.launch {
            val diffEngine = ScreenDiffEngine()
            val history = mutableListOf<String>()
            try {
                svc.showWorkingOverlay("Octodroid Agent…") { stop() }
                for (round in 1..20) {
                    val (snap, tier) = svc.dumpSnapshotWithTier2(forceTier2 = false)
                    val screenText = diffEngine.formatObservation(snap)
                    val liveJpeg = if (ScreenFrameBuffer.isActive) {
                        ScreenFrameBuffer.latestJpeg(maxWidth = 540, quality = 60)?.first
                    } else {
                        null
                    }
                    val modeTag = if (liveJpeg != null) "LIVE_STREAM+TIER$tier" else "ON_DEVICE_TIER$tier"
                    _state.update { it.copy(status = "Round $round ($modeTag)…") }

                    val prompt = buildAgentPrompt(goal, screenText, history, round)
                    val t0 = System.currentTimeMillis()
                    val reply = callLlm(cfg, prompt, liveJpeg)
                    val llmMs = System.currentTimeMillis() - t0

                    val parsed = extractJson(reply)
                    if (parsed == null) {
                        appendAgentMsg("agent", "Parse error: ${reply.take(180)}", llmMs)
                        break
                    }
                    val say = parsed["say"]?.jsonPrimitive?.contentOrNull.orEmpty()
                    val done = parsed["done"]?.jsonPrimitive?.contentOrNull?.toBooleanStrictOrNull() ?: false
                    val steps = parsed["steps"]?.jsonArray?.mapNotNull { it.jsonPrimitive.contentOrNull } ?: emptyList()

                    if (say.isNotEmpty()) {
                        appendAgentMsg("agent", say, llmMs)
                        svc.updateWorkingOverlay(say.take(42))
                    } else {
                        appendAgentMsg("agent", if (done) "Done" else steps.joinToString(" → "), llmMs)
                    }

                    if (done || steps.isEmpty()) {
                        _state.update { it.copy(running = false, status = "Completed in $round turn(s)") }
                        break
                    }

                    for (rawStep in steps) {
                        val out = dispatchStep(svc, rawStep)
                        history += "$rawStep -> ${if (out.ok) "ok" else out.error}"
                        BridgeState.appendLog("Agent: $rawStep -> ${if (out.ok) "ok" else out.error}")
                        if (!out.ok) break
                    }
                }
            } catch (_: CancellationException) {
            } catch (t: Throwable) {
                appendAgentMsg("agent", "Error: ${t.message ?: t.javaClass.simpleName}", 0L)
                _state.update { it.copy(running = false, status = "Error") }
            } finally {
                svc.hideWorkingOverlay()
                _state.update { it.copy(running = false) }
            }
        }
    }

    private suspend fun dispatchStep(
        svc: AgentAccessibilityService,
        rawStep: String,
    ): com.agentdroid.mobile.kernel.ActionOutcome {
        val trimmed = rawStep.trim()
        val parts = trimmed.split(":", limit = 2)
        val verb = parts[0].trim().lowercase()
        val arg = parts.getOrNull(1)?.trim().orEmpty()
        return when (verb) {
            "back", "home", "recents", "dismiss", "hide_keyboard", "wait", "press_enter" ->
                svc.execute(type = verb)
            "launch", "open_url", "click", "long_click", "scroll_to", "wait_for", "wait_any", "wait_gone" ->
                svc.execute(type = verb, selector = arg)
            "smart_click" ->
                svc.execute(type = "click", selector = arg)
            "fill", "smart_fill" -> {
                val (sel, txt) = arg.split("=", limit = 2).let { it[0].trim() to (it.getOrNull(1) ?: "") }
                svc.execute(type = "fill", selector = sel, text = txt)
            }
            "scroll" ->
                svc.execute(type = "scroll", direction = arg.ifBlank { "down" })
            "tap_pct" -> {
                val xy = arg.split(",")
                val xp = xy.getOrNull(0)?.trim()?.toFloatOrNull() ?: 50f
                val yp = xy.getOrNull(1)?.trim()?.toFloatOrNull() ?: 50f
                svc.execute(type = "tap_pct", xPct = xp, yPct = yp)
            }
            "drag_pct" -> {
                val (p, dur) = arg.split("@", limit = 2).let { it[0].trim() to (it.getOrNull(1)?.trim()?.toLongOrNull() ?: 0L) }
                svc.execute(type = "drag_pct", path = p, durationMs = dur)
            }
            else ->
                svc.execute(type = "click", selector = trimmed)
        }
    }

    private fun buildAgentPrompt(goal: String, screenText: String, history: List<String>, round: Int): String {
        val hist = if (history.isEmpty()) "(none)" else history.takeLast(8).joinToString("\n")
        return """You are Octodroid Live Agent controlling an Android phone at ultra-low latency.
GOAL: $goal
ROUND: $round/20

SCREEN (#id, @x,y, norm 0-1000):
${screenText.take(4500)}

RECENT:
$hist

ACTIONS (use 1-4 fast steps per turn):
launch:<app> | open_url:<url> | click:<text or #id> | long_click:<sel> | fill:<sel>=<text> | press_enter | scroll:down|up | tap_pct:<x>,<y> | drag_pct:<x1>,<y1>;<x2>,<y2>@ms | back | home

Reply ONLY with JSON:
{"say":"brief 3-6 word status","steps":["step1","step2"],"done":false}
When finished: {"say":"Done","steps":[],"done":true}"""
    }

    private fun callLlm(cfg: LiveAgentUiState, prompt: String, jpegBytes: ByteArray?): String {
        return when (cfg.provider) {
            AgentProvider.GEMINI -> callGemini(cfg, prompt, jpegBytes)
            AgentProvider.OPENAI, AgentProvider.OPENROUTER, AgentProvider.CUSTOM -> callOpenAiCompatible(cfg, prompt, jpegBytes)
        }
    }

    private fun callGemini(cfg: LiveAgentUiState, prompt: String, jpegBytes: ByteArray?): String {
        val endpoint = "${cfg.baseUrl}/models/${cfg.model}:generateContent?key=${cfg.apiKey}"
        val parts = buildJsonArray {
            add(buildJsonObject { put("text", prompt) })
            if (jpegBytes != null) {
                add(buildJsonObject {
                    put("inline_data", buildJsonObject {
                        put("mime_type", "image/jpeg")
                        put("data", Base64.encodeToString(jpegBytes, Base64.NO_WRAP))
                    })
                })
            }
        }
        val body = buildJsonObject {
            put("contents", buildJsonArray {
                add(buildJsonObject { put("parts", parts) })
            })
            put("generationConfig", buildJsonObject {
                put("temperature", 0.1)
                put("responseMimeType", "application/json")
            })
        }.toString()

        val resp = postJson(endpoint, body, emptyMap())
        val root = json.parseToJsonElement(resp).jsonObject
        val cand = root["candidates"]?.jsonArray?.firstOrNull()?.jsonObject
        val content = cand?.get("content")?.jsonObject
        return content?.get("parts")?.jsonArray?.firstOrNull()?.jsonObject?.get("text")?.jsonPrimitive?.contentOrNull
            ?: resp
    }

    private fun callOpenAiCompatible(cfg: LiveAgentUiState, prompt: String, jpegBytes: ByteArray?): String {
        val endpoint = "${cfg.baseUrl}/chat/completions"
        val userContent = if (jpegBytes != null) {
            val b64 = Base64.encodeToString(jpegBytes, Base64.NO_WRAP)
            buildJsonArray {
                add(buildJsonObject {
                    put("type", "text")
                    put("text", prompt)
                })
                add(buildJsonObject {
                    put("type", "image_url")
                    put("image_url", buildJsonObject {
                        put("url", "data:image/jpeg;base64,$b64")
                    })
                })
            }
        } else {
            JsonPrimitive(prompt)
        }
        val body = buildJsonObject {
            put("model", cfg.model)
            put("temperature", 0.1)
            put("messages", buildJsonArray {
                add(buildJsonObject {
                    put("role", "user")
                    put("content", userContent)
                })
            })
        }.toString()

        val headers = if (cfg.apiKey.isNotBlank()) mapOf("Authorization" to "Bearer ${cfg.apiKey}") else emptyMap()
        val resp = postJson(endpoint, body, headers)
        val root = json.parseToJsonElement(resp).jsonObject
        return root["choices"]?.jsonArray?.firstOrNull()?.jsonObject
            ?.get("message")?.jsonObject
            ?.get("content")?.jsonPrimitive?.contentOrNull
            ?: resp
    }

    private fun postJson(urlStr: String, body: String, headers: Map<String, String>): String {
        val conn = (URL(urlStr).openConnection() as HttpURLConnection).apply {
            requestMethod = "POST"
            connectTimeout = 10_000
            readTimeout = 45_000
            doOutput = true
            setRequestProperty("Content-Type", "application/json")
            headers.forEach { (k, v) -> setRequestProperty(k, v) }
        }
        return try {
            OutputStreamWriter(conn.outputStream, Charsets.UTF_8).use { it.write(body) }
            val stream = if (conn.responseCode < 400) conn.inputStream else conn.errorStream
            val text = stream?.bufferedReader()?.use { it.readText() }.orEmpty()
            if (conn.responseCode >= 400) {
                throw IllegalStateException("HTTP ${conn.responseCode}: ${text.take(240)}")
            }
            text
        } finally {
            conn.disconnect()
        }
    }

    private fun extractJson(text: String): JsonObject? {
        val start = text.indexOf('{')
        val end = text.lastIndexOf('}')
        if (start < 0 || end <= start) return null
        return runCatching { json.parseToJsonElement(text.substring(start, end + 1)).jsonObject }.getOrNull()
    }

    private fun appendAgentMsg(role: String, text: String, latencyMs: Long) {
        _state.update {
            it.copy(messages = (it.messages + AgentMessage(role, text, latencyMs)).takeLast(30))
        }
    }
}
