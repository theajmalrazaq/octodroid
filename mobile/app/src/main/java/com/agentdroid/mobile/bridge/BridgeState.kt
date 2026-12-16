package com.agentdroid.mobile.bridge

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

data class BridgeUiState(
    val running: Boolean = false,
    val url: String = "",
    val token: String = "",
    val logs: List<String> = emptyList(),
)

object BridgeState {
    private val _state = MutableStateFlow(BridgeUiState())
    val state: StateFlow<BridgeUiState> = _state.asStateFlow()

    fun setRunning(running: Boolean, url: String = "", token: String = "") {
        _state.update { it.copy(running = running, url = url, token = token) }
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
