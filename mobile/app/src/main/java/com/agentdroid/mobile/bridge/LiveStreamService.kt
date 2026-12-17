package com.agentdroid.mobile.bridge

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.util.DisplayMetrics
import android.view.WindowManager
import com.agentdroid.mobile.kernel.ScreenFrameBuffer

class LiveStreamService : Service() {
    private var projection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var imageReader: ImageReader? = null
    private var handlerThread: HandlerThread? = null
    private var handler: Handler? = null
    private var lastFrameAt = 0L

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopStream()
            stopSelf()
            return START_NOT_STICKY
        }
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED) ?: Activity.RESULT_CANCELED
        @Suppress("DEPRECATION")
        val data = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
        } else {
            intent?.getParcelableExtra(EXTRA_RESULT_DATA)
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            BridgeState.setLiveStream(false)
            stopSelf()
            return START_NOT_STICKY
        }

        startInForeground()
        startProjection(resultCode, data)
        return START_NOT_STICKY
    }

    private fun startInForeground() {
        val mgr = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && mgr.getNotificationChannel(CHANNEL_ID) == null) {
            mgr.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Octodroid Live Stream", NotificationManager.IMPORTANCE_LOW),
            )
        }
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        val notif = builder
            .setContentTitle("Octodroid Live Stream")
            .setContentText("Low-latency screen feed active")
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .build()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
        } else {
            startForeground(NOTIF_ID, notif)
        }
    }

    private fun startProjection(resultCode: Int, data: Intent) {
        stopStream()
        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val proj = mpm.getMediaProjection(resultCode, data) ?: run {
            BridgeState.setLiveStream(false)
            stopSelf()
            return
        }
        projection = proj
        val wm = getSystemService(WINDOW_SERVICE) as WindowManager
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(dm)
        val screenW = dm.widthPixels.coerceAtLeast(720)
        val screenH = dm.heightPixels.coerceAtLeast(1280)
        val streamW = 540
        val streamH = ((screenH.toFloat() / screenW.toFloat()) * streamW).toInt().coerceAtLeast(1)

        val thread = HandlerThread("octodroid-stream").apply { start() }
        handlerThread = thread
        val h = Handler(thread.looper)
        handler = h

        proj.registerCallback(
            object : MediaProjection.Callback() {
                override fun onStop() {
                    stopStream()
                    stopSelf()
                }
            },
            h,
        )

        val reader = ImageReader.newInstance(streamW, streamH, PixelFormat.RGBA_8888, 2)
        imageReader = reader
        reader.setOnImageAvailableListener(
            { r ->
                val img = r.acquireLatestImage() ?: return@setOnImageAvailableListener
                try {
                    val now = System.currentTimeMillis()
                    // Cap at ~12 fps to keep CPU/battery low
                    if (now - lastFrameAt < 80L) return@setOnImageAvailableListener
                    lastFrameAt = now
                    val plane = img.planes[0]
                    val rowStride = plane.rowStride
                    val pixelStride = plane.pixelStride
                    val rowPadding = rowStride - pixelStride * streamW
                    val rawBmp = Bitmap.createBitmap(
                        streamW + rowPadding / pixelStride,
                        streamH,
                        Bitmap.Config.ARGB_8888,
                    )
                    rawBmp.copyPixelsFromBuffer(plane.buffer)
                    val cropped = if (rowPadding > 0) {
                        Bitmap.createBitmap(rawBmp, 0, 0, streamW, streamH).also { rawBmp.recycle() }
                    } else {
                        rawBmp
                    }
                    ScreenFrameBuffer.isActive = true
                    ScreenFrameBuffer.update(cropped, screenW, screenH)
                    cropped.recycle()
                } catch (_: Throwable) {
                } finally {
                    img.close()
                }
            },
            h,
        )

        virtualDisplay = proj.createVirtualDisplay(
            "OctodroidStream",
            streamW,
            streamH,
            dm.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            reader.surface,
            null,
            h,
        )
        ScreenFrameBuffer.isActive = true
        BridgeState.setLiveStream(true)
        BridgeState.appendLog("Live Stream active (${streamW}x${streamH})")
    }

    private fun stopStream() {
        ScreenFrameBuffer.clear()
        BridgeState.setLiveStream(false)
        runCatching { virtualDisplay?.release() }
        virtualDisplay = null
        runCatching { imageReader?.close() }
        imageReader = null
        runCatching { projection?.stop() }
        projection = null
        runCatching { handlerThread?.quitSafely() }
        handlerThread = null
        handler = null
    }

    override fun onDestroy() {
        stopStream()
        super.onDestroy()
    }

    companion object {
        const val ACTION_START = "com.agentdroid.mobile.STREAM_START"
        const val ACTION_STOP = "com.agentdroid.mobile.STREAM_STOP"
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_RESULT_DATA = "result_data"
        private const val CHANNEL_ID = "octodroid_stream"
        private const val NOTIF_ID = 18998
    }
}
