package com.octodroid.mobile.kernel

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.view.animation.LinearInterpolator
import android.widget.LinearLayout
import android.widget.TextView
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin

/**
 * Dual-window TYPE_ACCESSIBILITY_OVERLAY for Octodroid:
 * 1. Transparent full-screen touch-blocker while working (toggled off while dispatching gestures).
 * 2. Fading black bottom scrim with a centered animated Octopus icon, current status text,
 *    and a red Stop pill. Human approvals/resumes live on the desktop side only.
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var touchBlocker: View? = null
    private var blockerParams: WindowManager.LayoutParams? = null
    private var bottomScrim: LinearLayout? = null
    private var scrimParams: WindowManager.LayoutParams? = null
    private var statusView: TextView? = null
    private var octopusView: AnimatedOctopusView? = null

    private var onSkipCallback: (() -> Unit)? = null
    private val idleHideRunnable = Runnable { hide() }

    @Volatile
    var persistentSession: Boolean = false

    @Volatile
    var skipEdgeGlow: Boolean = false

    private fun dp(v: Int): Int = TypedValue.applyDimension(
        TypedValue.COMPLEX_UNIT_DIP,
        v.toFloat(),
        context.resources.displayMetrics,
    ).toInt()

    /** Keep the phone screen awake while the desktop agent is actively working. */
    fun setKeepScreenOn(enabled: Boolean) {
        mainHandler.post {
            val params = blockerParams ?: return@post
            val view = touchBlocker ?: return@post
            val keepOn = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
            val nextFlags = if (enabled) {
                params.flags or keepOn
            } else {
                params.flags and keepOn.inv()
            }
            if (nextFlags != params.flags) {
                params.flags = nextFlags
                runCatching { wm.updateViewLayout(view, params) }
            }
        }
    }

    fun show(
        initialText: String = "Octodroid is working…",
        autoHideMs: Long = 12_000L,
        persistent: Boolean = false,
        onSkip: (() -> Unit)? = null,
    ) {
        if (persistent) persistentSession = true
        val effectiveAutoHide = if (persistentSession) 0L else autoHideMs
        onSkipCallback = onSkip
        mainHandler.removeCallbacks(idleHideRunnable)
        if (effectiveAutoHide > 0) {
            mainHandler.postDelayed(idleHideRunnable, effectiveAutoHide)
        }

        mainHandler.post {
            if (touchBlocker != null && bottomScrim != null) {
                setWorkingVisuals(initialText)
                setTouchBlockingInternal(true)
                return@post
            }

            val blocker = View(context)
            val bParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            ).apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    fitInsetsTypes = 0
                }
            }

            val scrimBg = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.TRANSPARENT,
                    Color.argb(175, 0, 0, 0),
                    Color.argb(245, 0, 0, 0),
                ),
            )
            val badgeBg = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.rgb(173, 208, 255), // #ADD0FF
                    Color.WHITE,
                ),
            ).apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(18).toFloat()
            }
            val pillBg = GradientDrawable().apply {
                setColor(Color.rgb(239, 68, 68)) // Red #EF4444
                cornerRadius = dp(999).toFloat()
            }

            val scrim = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
                background = scrimBg
                setPadding(dp(24), dp(36), dp(24), dp(30))
            }

            val octopus = AnimatedOctopusView(context).apply {
                background = badgeBg
                layoutParams = LinearLayout.LayoutParams(dp(64), dp(64)).apply {
                    gravity = Gravity.CENTER_HORIZONTAL
                    bottomMargin = dp(12)
                }
            }

            val text = TextView(context).apply {
                this.text = initialText
                setTextColor(Color.WHITE)
                textSize = 16f
                gravity = Gravity.CENTER_HORIZONTAL
                maxLines = 2
                ellipsize = TextUtils.TruncateAt.END
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply {
                    gravity = Gravity.CENTER_HORIZONTAL
                    bottomMargin = dp(14)
                }
            }

            val btn = TextView(context).apply {
                this.text = "Stop"
                background = pillBg
                setTextColor(Color.WHITE)
                setTypeface(typeface, Typeface.BOLD)
                textSize = 14f
                gravity = Gravity.CENTER
                setPadding(dp(28), dp(9), dp(28), dp(9))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { gravity = Gravity.CENTER_HORIZONTAL }
                setOnClickListener {
                    persistentSession = false
                    onSkipCallback?.invoke()
                    hide()
                }
            }

            val buttonRow = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
                addView(btn)
            }

            scrim.addView(octopus)
            scrim.addView(text)
            scrim.addView(buttonRow)

            val sParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                dp(230),
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            ).apply {
                gravity = Gravity.BOTTOM
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    fitInsetsTypes = 0
                }
            }

            runCatching {
                wm.addView(blocker, bParams)
                wm.addView(scrim, sParams)
                touchBlocker = blocker
                blockerParams = bParams
                bottomScrim = scrim
                scrimParams = sParams
                statusView = text
                octopusView = octopus
                octopus.startAnimation()
            }
        }
    }

    fun update(text: String, autoHideMs: Long = 12_000L) {
        val effectiveAutoHide = if (persistentSession) 0L else autoHideMs
        mainHandler.removeCallbacks(idleHideRunnable)
        if (effectiveAutoHide > 0) {
            mainHandler.postDelayed(idleHideRunnable, effectiveAutoHide)
        }
        mainHandler.post {
            statusView?.text = text
        }
    }

    fun returnToIdleIfPersistent() {
        if (!persistentSession) return
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            if (persistentSession) {
                setWorkingVisuals("Idle · Waiting for task…")
            }
        }
    }

    fun setTouchBlocking(block: Boolean) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            setTouchBlockingInternal(block)
            return
        }
        val latch = CountDownLatch(1)
        mainHandler.post {
            setTouchBlockingInternal(block)
            latch.countDown()
        }
        runCatching { latch.await(200L, TimeUnit.MILLISECONDS) }
    }

    private fun setTouchBlockingInternal(block: Boolean) {
        val blocker = touchBlocker ?: return
        val params = blockerParams ?: return
        val baseFlags = WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
            WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
        params.flags = if (block) {
            baseFlags
        } else {
            baseFlags or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
        }
        runCatching { wm.updateViewLayout(blocker, params) }
        // The bottom scrim is its own overlay window; it must also become
        // touch-transparent while dispatching gestures, or taps near the bottom
        // of the screen (canvas buttons, keyboards) are swallowed by it.
        val scrim = bottomScrim ?: return
        val sParams = scrimParams ?: return
        val scrimBase = WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
            WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
            WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
        sParams.flags = if (block) {
            scrimBase
        } else {
            scrimBase or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
        }
        runCatching { wm.updateViewLayout(scrim, sParams) }
    }

    private fun setWorkingVisuals(text: String) {
        octopusView?.setPaused(false)
        statusView?.text = text
    }

    fun hide() {
        persistentSession = false
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            octopusView?.stopAnimation()
            touchBlocker?.let { runCatching { wm.removeViewImmediate(it) } }
            bottomScrim?.let { runCatching { wm.removeViewImmediate(it) } }
            touchBlocker = null
            blockerParams = null
            bottomScrim = null
            scrimParams = null
            statusView = null
            octopusView = null
            onSkipCallback = null
        }
    }

    /**
     * Draws the 12x12 pixel-art Octopus inside a rounded badge,
     * animating its outer and inner tentacles waving smoothly while working.
     */
    private class AnimatedOctopusView(context: Context) : View(context) {
        private var phase = 0f
        private var paused = false
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.rgb(4, 4, 4)
            style = Paint.Style.FILL
        }

        private val animator = ValueAnimator.ofFloat(0f, (2.0 * PI).toFloat()).apply {
            duration = 900L
            repeatCount = ValueAnimator.INFINITE
            interpolator = LinearInterpolator()
            addUpdateListener {
                phase = it.animatedValue as Float
                invalidate()
            }
        }

        fun startAnimation() {
            if (!animator.isStarted) animator.start()
        }

        fun stopAnimation() {
            animator.cancel()
        }

        fun setPaused(isPaused: Boolean) {
            paused = isPaused
            invalidate()
        }

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            val size = minOf(width, height).toFloat()
            if (size <= 0f) return

            val pad = size * 0.20f
            val cell = (size - pad * 2f) / 11f
            val overlap = 0.75f // prevent sub-pixel background seams between blocks

            fun px(gx: Float, gy: Float, gw: Float, gh: Float) {
                canvas.drawRect(
                    pad + gx * cell - overlap,
                    pad + gy * cell - overlap,
                    pad + (gx + gw) * cell + overlap,
                    pad + (gy + gh) * cell + overlap,
                    paint,
                )
            }

            fun tentacle(gx: Float, gy: Float, gw: Float, gh: Float) {
                canvas.drawRect(
                    pad + gx * cell,
                    pad + gy * cell - overlap,
                    pad + (gx + gw) * cell,
                    pad + (gy + gh) * cell + overlap,
                    paint,
                )
            }

            val waveOuterL = if (paused) 0f else (sin(phase.toDouble()) * 0.28).toFloat()
            val waveInnerL = if (paused) 0f else (sin(phase.toDouble() + 0.8) * 0.25).toFloat()
            val waveInnerR = if (paused) 0f else (sin(phase.toDouble() + 1.6) * 0.25).toFloat()
            val waveOuterR = if (paused) 0f else (sin(phase.toDouble() + 2.4) * 0.28).toFloat()

            // Exact 11x11 Frame 1.svg head & body (0..11, dead-center)
            px(3f, 0f, 5f, 1f)     // top crown
            px(2f, 1f, 1f, 5f)     // left wall
            px(8f, 1f, 1f, 5f)     // right wall
            px(3f, 1f, 5f, 2f)     // forehead
            px(3f, 3f, 1f, 2f)     // left cheek
            px(5f, 3f, 1f, 2f)     // nose bridge
            px(7f, 3f, 1f, 2f)     // right cheek
            px(3f, 5f, 5f, 2f)     // chin + base

            // Exact 11x11 tentacles with full 1-cell horizontal gap and gentle wave (no overlap)
            tentacle(2f, 6.7f, 1f, 2.3f + waveOuterL)
            tentacle(0f, 9.0f + waveOuterL, 2f, 1f)

            tentacle(4f, 6.7f, 1f, 3.3f + waveInnerL)
            tentacle(3f, 10.0f + waveInnerL, 1f, 1f)

            tentacle(6f, 6.7f, 1f, 3.3f + waveInnerR)
            tentacle(7f, 10.0f + waveInnerR, 1f, 1f)

            tentacle(8f, 6.7f, 1f, 2.3f + waveOuterR)
            tentacle(9f, 9.0f + waveOuterR, 2f, 1f)
        }
    }
}
