package com.agentdroid.mobile.bridge

import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.Executors

/**
 * Pure-Kotlin client for the open-source `bore.pub` TCP tunnel protocol.
 * Frames are JSON delimited by a null byte (`\0`).
 */
class BoreTunnelClient(
    private val localPort: Int,
    private val serverHost: String = "bore.pub",
    private val controlPort: Int = 7835,
) {
    private val pool = Executors.newCachedThreadPool()
    private val activeSockets = CopyOnWriteArrayList<Socket>()

    @Volatile
    private var running = false

    @Volatile
    private var controlSocket: Socket? = null

    fun start(
        onReady: (publicUrl: String) -> Unit,
        onError: (String) -> Unit,
    ) {
        if (running) return
        running = true
        pool.execute {
            try {
                val ctrl = Socket()
                ctrl.connect(InetSocketAddress(serverHost, controlPort), 8_000)
                ctrl.soTimeout = 60_000
                controlSocket = ctrl

                val out = ctrl.getOutputStream()
                val inp = ctrl.getInputStream()

                // Send Hello(0) to request an ephemeral remote port
                sendFrame(out, """{"Hello":0}""")

                while (running) {
                    val frame = readNullFrame(inp) ?: break
                    val trimmed = frame.trim()
                    if (trimmed.isEmpty() || trimmed == "\"Heartbeat\"") continue

                    val obj = runCatching { JSONObject(trimmed) }.getOrNull() ?: continue
                    when {
                        obj.has("Hello") -> {
                            val remotePort = obj.getInt("Hello")
                            onReady("http://$serverHost:$remotePort")
                        }
                        obj.has("Connection") -> {
                            val uuid = obj.getString("Connection")
                            pool.execute { handleProxyConnection(uuid) }
                        }
                        obj.has("Error") -> {
                            onError(obj.getString("Error"))
                            break
                        }
                    }
                }
            } catch (e: Exception) {
                if (running) onError(e.message ?: "Tunnel disconnected")
            } finally {
                stop()
            }
        }
    }

    private fun handleProxyConnection(uuid: String) {
        var remote: Socket? = null
        var local: Socket? = null
        try {
            remote = Socket().apply {
                connect(InetSocketAddress(serverHost, controlPort), 8_000)
                tcpNoDelay = true
            }
            activeSockets.add(remote)
            sendFrame(remote.getOutputStream(), """{"Accept":"$uuid"}""")

            local = Socket().apply {
                connect(InetSocketAddress("127.0.0.1", localPort), 3_000)
                tcpNoDelay = true
            }
            activeSockets.add(local)

            val rIn = remote.getInputStream()
            val rOut = remote.getOutputStream()
            val lIn = local.getInputStream()
            val lOut = local.getOutputStream()

            val t = pool.submit {
                pipe(lIn, rOut)
                runCatching { remote.shutdownOutput() }
            }
            pipe(rIn, lOut)
            runCatching { local.shutdownOutput() }
            runCatching { t.get() }
        } catch (_: Exception) {
        } finally {
            remote?.let {
                activeSockets.remove(it)
                runCatching { it.close() }
            }
            local?.let {
                activeSockets.remove(it)
                runCatching { it.close() }
            }
        }
    }

    private fun pipe(inp: InputStream, out: OutputStream) {
        val buf = ByteArray(16 * 1024)
        while (running) {
            val n = inp.read(buf)
            if (n <= 0) break
            out.write(buf, 0, n)
            out.flush()
        }
    }

    private fun sendFrame(out: OutputStream, json: String) {
        out.write(json.toByteArray(Charsets.UTF_8))
        out.write(0)
        out.flush()
    }

    private fun readNullFrame(inp: InputStream): String? {
        val baos = ByteArrayOutputStream(128)
        while (running) {
            val b = inp.read()
            if (b == -1) return null
            if (b == 0) return baos.toString(Charsets.UTF_8.name())
            if (baos.size() < 4096) baos.write(b)
        }
        return null
    }

    fun stop() {
        running = false
        runCatching { controlSocket?.close() }
        controlSocket = null
        activeSockets.forEach { runCatching { it.close() } }
        activeSockets.clear()
    }
}
