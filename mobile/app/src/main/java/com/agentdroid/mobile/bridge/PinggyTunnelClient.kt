package com.agentdroid.mobile.bridge

import com.jcraft.jsch.ChannelShell
import com.jcraft.jsch.JSch
import com.jcraft.jsch.Session
import com.jcraft.jsch.UserInfo
import java.io.BufferedReader
import java.io.InputStreamReader
import java.util.concurrent.Executors

/**
 * Pure-JVM Pinggy SSH tunnel client (`a.pinggy.io:443`) using JSch.
 * Exposes the local HTTP bridge at `127.0.0.1:<localPort>` over a public HTTPS URL.
 */
class PinggyTunnelClient(
    private val localPort: Int,
    private val host: String = "a.pinggy.io",
    private val port: Int = 443,
) {
    private val executor = Executors.newSingleThreadExecutor()

    @Volatile
    private var running = false

    @Volatile
    private var session: Session? = null

    @Volatile
    private var channel: ChannelShell? = null

    fun start(
        onReady: (publicUrl: String) -> Unit,
        onError: (String) -> Unit,
    ) {
        if (running) return
        running = true
        executor.execute {
            try {
                val jsch = JSch()
                val s = jsch.getSession("octodroid", host, port).apply {
                    setPassword("")
                    setConfig("StrictHostKeyChecking", "no")
                    setConfig("PreferredAuthentications", "password,keyboard-interactive")
                    userInfo = object : UserInfo {
                        override fun getPassphrase(): String? = null
                        override fun getPassword(): String = ""
                        override fun promptPassword(message: String?): Boolean = true
                        override fun promptPassphrase(message: String?): Boolean = false
                        override fun promptYesNo(message: String?): Boolean = true
                        override fun showMessage(message: String?) {}
                    }
                    serverAliveInterval = 25_000
                    serverAliveCountMax = 3
                }
                session = s
                s.connect(12_000)
                s.setPortForwardingR(0, "127.0.0.1", localPort)

                val ch = (s.openChannel("shell") as ChannelShell).apply {
                    setPty(false)
                }
                channel = ch
                val inp = ch.inputStream
                ch.connect(8_000)

                val urlRegex = Regex("""https://[a-zA-Z0-9.-]+\.(?:free\.pinggy\.net|pinggy-free\.link|a\.free\.pinggy\.link)""")
                var announced = false
                BufferedReader(InputStreamReader(inp, Charsets.UTF_8)).use { reader ->
                    while (running && s.isConnected) {
                        val line = reader.readLine() ?: break
                        if (!announced) {
                            val match = urlRegex.find(line)
                            if (match != null) {
                                announced = true
                                onReady(match.value)
                            }
                        }
                    }
                }
                if (running && !announced) {
                    onError("Pinggy closed before assigning a URL")
                }
            } catch (e: Exception) {
                if (running) onError(e.message ?: "Pinggy connection failed")
            } finally {
                stop()
            }
        }
    }

    fun stop() {
        running = false
        runCatching { channel?.disconnect() }
        channel = null
        runCatching { session?.disconnect() }
        session = null
    }
}
