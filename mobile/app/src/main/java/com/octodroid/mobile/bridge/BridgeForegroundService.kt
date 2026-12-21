package com.octodroid.mobile.bridge

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import com.octodroid.mobile.kernel.AgentAccessibilityService
import com.octodroid.mobile.ui.MainActivity

/**
 * Foreground Service keeping PhoneBridgeServer (and optional bore.pub tunnel)
 * alive in the background across Wi-Fi, Public, or USB mode.
 */
class BridgeForegroundService : Service() {

    companion object {
        const val ACTION_START = "com.octodroid.mobile.START_BRIDGE"
        const val ACTION_STOP = "com.octodroid.mobile.STOP_BRIDGE"
        const val EXTRA_MODE = "connection_mode"
        private const val CHANNEL_ID = "octodroid_bridge"
        private const val NOTIFICATION_ID = 1001
    }

    private var bridgeServer: PhoneBridgeServer? = null
    private var security: BridgeSecurity? = null
    private var pinggyTunnel: PinggyTunnelClient? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopAll()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                val prefs = getSharedPreferences("octodroid_bridge", Context.MODE_PRIVATE)
                val modeName = intent?.getStringExtra(EXTRA_MODE) ?: prefs.getString("mode", null)
                val mode = runCatching {
                    if (modeName != null) ConnectionMode.valueOf(modeName) else BridgeState.state.value.mode
                }.getOrDefault(ConnectionMode.WIFI)
                prefs.edit().putString("mode", mode.name).apply()
                if (intent == null) {
                    // Restore started state on OS START_STICKY restart after memory kill
                    BridgeState.setStarted(prefs.getBoolean("started", false))
                }

                val notifText = when (mode) {
                    ConnectionMode.WIFI -> "Connected on Wi-Fi"
                    ConnectionMode.PUBLIC -> "Connecting public link…"
                    ConnectionMode.USB -> "Ready on USB"
                }
                val notification = buildNotification(notifText)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
                } else {
                    startForeground(NOTIFICATION_ID, notification)
                }

                // Always tear down any previous public tunnel when switching modes
                pinggyTunnel?.stop()
                pinggyTunnel = null

                val sec = security ?: BridgeSecurity.load(applicationContext).also { security = it }
                sec.ensurePrimaryToken()
                val server = bridgeServer ?: PhoneBridgeServer(security = sec).also { bridgeServer = it }
                if (BridgeState.state.value.running && server.boundPort > 0) {
                    configureMode(server, mode)
                    autoStartControl()
                } else {
                    server.start { ok, err ->
                        if (ok) {
                            configureMode(server, mode)
                            autoStartControl()
                        } else {
                            BridgeState.setRunning(running = false, mode = mode, statusNote = err ?: "Failed to start")
                            BridgeState.appendLog("Failed to start: $err")
                            stopForeground(STOP_FOREGROUND_REMOVE)
                            stopSelf()
                        }
                    }
                }
                return START_STICKY
            }
        }
    }

    private fun autoStartControl() {
        val prefs = getSharedPreferences("octodroid_bridge", Context.MODE_PRIVATE)
        val svc = AgentAccessibilityService.instance
        if (svc != null) {
            prefs.edit().putBoolean("auto_control_pending", false).apply()
            svc.startIdleControlOverlay()
        } else {
            prefs.edit().putBoolean("auto_control_pending", true).apply()
        }
    }

    private fun configureMode(server: PhoneBridgeServer, mode: ConnectionMode) {
        when (mode) {
            ConnectionMode.WIFI -> {
                val ip = PhoneBridgeServer.getLocalWifiIp()
                val url = "http://$ip:${server.boundPort}"
                BridgeState.setRunning(
                    running = true,
                    url = url,
                    token = server.token,
                    mode = ConnectionMode.WIFI,
                )
                updateNotification("Connected on Wi-Fi")
                BridgeState.appendLog("Wi-Fi ready: $url")
            }
            ConnectionMode.USB -> {
                val url = "http://127.0.0.1:${server.boundPort}"
                BridgeState.setRunning(
                    running = true,
                    url = url,
                    token = server.token,
                    mode = ConnectionMode.USB,
                    statusNote = "Run adb forward tcp:${server.boundPort} tcp:${server.boundPort} on your computer",
                )
                updateNotification("Ready on USB")
                BridgeState.appendLog("USB ready: $url")
            }
            ConnectionMode.PUBLIC -> {
                BridgeState.setRunning(
                    running = true,
                    url = "",
                    token = server.token,
                    mode = ConnectionMode.PUBLIC,
                    statusNote = "Connecting to Pinggy…",
                )
                val tunnel = PinggyTunnelClient(localPort = server.boundPort)
                pinggyTunnel = tunnel
                tunnel.start(
                    onReady = { publicUrl ->
                        if (pinggyTunnel === tunnel) {
                            BridgeState.setRunning(
                                running = true,
                                url = publicUrl,
                                token = server.token,
                                mode = ConnectionMode.PUBLIC,
                                statusNote = "Public link active (60 min free session)",
                            )
                            updateNotification("Public link active")
                            BridgeState.appendLog("Public link ready: $publicUrl")
                        }
                    },
                    onError = { err ->
                        if (pinggyTunnel === tunnel) {
                            BridgeState.setRunning(
                                running = true,
                                url = "",
                                token = server.token,
                                mode = ConnectionMode.PUBLIC,
                                statusNote = "Tunnel error: $err",
                            )
                            updateNotification("Public link error")
                            BridgeState.appendLog("Public tunnel error: $err")
                        }
                    },
                )
            }
        }
    }

    private fun stopAll() {
        getSharedPreferences("octodroid_bridge", Context.MODE_PRIVATE).edit().putBoolean("started", false).apply()
        AgentAccessibilityService.instance?.hideWorkingOverlay()
        pinggyTunnel?.stop()
        pinggyTunnel = null
        bridgeServer?.stop()
        bridgeServer = null
        BridgeState.setStarted(false)
        BridgeState.setRunning(false)
        // Keep `security` loaded so tokens/scope/audit survive service stop without reloading.
    }

    override fun onDestroy() {
        stopAll()
        super.onDestroy()
    }

    private fun updateNotification(content: String) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.notify(NOTIFICATION_ID, buildNotification(content))
    }

    private fun ensureChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            nm.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_ID,
                    "Octodroid",
                    NotificationManager.IMPORTANCE_LOW,
                ),
            )
        }
    }

    private fun buildNotification(content: String): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pi = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("Octodroid")
            .setContentText(content)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
    }
}
