package com.agentdroid.mobile.bridge

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

enum class ConnectionMode(val label: String) {
    WIFI("Wi-Fi"),
    PUBLIC("Public"),
    USB("USB"),
}

data class BridgeUiState(
    val running: Boolean = false,
    val started: Boolean = false,
    val liveStream: Boolean = false,
    val mode: ConnectionMode = ConnectionMode.WIFI,
    val url: String = "",
    val token: String = "",
    val statusNote: String = "",
    val logs: List<String> = emptyList(),
)

object BridgeState {
    private val _state = MutableStateFlow(BridgeUiState())
    val state: StateFlow<BridgeUiState> = _state.asStateFlow()

    fun setMode(mode: ConnectionMode) {
        _state.update { it.copy(mode = mode) }
    }

    fun setStarted(started: Boolean) {
        _state.update { it.copy(started = started) }
    }

    fun setLiveStream(active: Boolean) {
        _state.update { it.copy(liveStream = active) }
    }

    fun setRunning(
        running: Boolean,
        url: String = "",
        token: String = "",
        mode: ConnectionMode = _state.value.mode,
        statusNote: String = "",
    ) {
        _state.update {
            it.copy(
                running = running,
                started = if (running) it.started else false,
                mode = mode,
                url = url,
                token = token,
                statusNote = statusNote,
            )
        }
    }

    fun appendLog(line: String) {
        _state.update {
            val next = (it.logs + line).takeLast(40)
            it.copy(logs = next)
        }
    }

    fun clearLogs() {
        _state.update { it.copy(logs = emptyList()) }
    }
}
