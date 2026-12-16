package com.agentdroid.mobile.bridge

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
import com.agentdroid.mobile.ui.MainActivity

/**
 * Foreground Service keeping PhoneBridgeServer alive in the background while
 * the laptop AI brain drives other apps over Wi-Fi.
 */
class BridgeForegroundService : Service() {

    companion object {
        const val ACTION_START = "com.agentdroid.mobile.START_BRIDGE"
        const val ACTION_STOP = "com.agentdroid.mobile.STOP_BRIDGE"
        private const val CHANNEL_ID = "agentdroid_bridge"
        private const val NOTIFICATION_ID = 1001
    }

    private var bridgeServer: PhoneBridgeServer? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                bridgeServer?.stop()
                bridgeServer = null
                BridgeState.setRunning(false)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                val notification = buildNotification("Code Mode Wi-Fi Bridge active on :${PhoneBridgeServer.DEFAULT_PORT}")
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
                } else {
                    startForeground(NOTIFICATION_ID, notification)
                }
                val server = bridgeServer ?: PhoneBridgeServer().also { bridgeServer = it }
                server.start { ok, err ->
                    if (ok) {
                        val ip = PhoneBridgeServer.getLocalWifiIp()
                        BridgeState.setRunning(
                            running = true,
                            url = "http://$ip:${PhoneBridgeServer.DEFAULT_PORT}",
                            token = server.token,
                        )
                        BridgeState.appendLog("Bridge listening on http://$ip:${PhoneBridgeServer.DEFAULT_PORT}")
                    } else {
                        BridgeState.setRunning(running = false)
                        BridgeState.appendLog("Bridge failed to bind :${PhoneBridgeServer.DEFAULT_PORT}: $err")
                        stopForeground(STOP_FOREGROUND_REMOVE)
                        stopSelf()
                    }
                }
                return START_STICKY
            }
        }
    }

    override fun onDestroy() {
        bridgeServer?.stop()
        BridgeState.setRunning(false)
        super.onDestroy()
    }

    private fun ensureChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            nm.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_ID,
                    "AgentDroid Wi-Fi Bridge",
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
            .setContentTitle("AgentDroid")
            .setContentText(content)
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
    }
}
