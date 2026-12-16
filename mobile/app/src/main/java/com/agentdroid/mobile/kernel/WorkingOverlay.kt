package com.agentdroid.mobile.kernel

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.RectF
import android.graphics.SweepGradient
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
import kotlinx.coroutines.CompletableDeferred
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin

/**
 * Dual-window TYPE_ACCESSIBILITY_OVERLAY for OctoDroid:
 * 1. Soft, wide feathered edge-glow around the entire physical screen (including status & nav bars).
 * 2. Fading black bottom scrim with a rounded Frame 1.svg Octopus badge whose hands/tentacles
 *    animate while working, plus "OctoDroid is working..." and a clean Skip (✕) / Resume control.
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var edgeView: EdgeGlowView? = null
    private var edgeParams: WindowManager.LayoutParams? = null
    private var bottomScrim: LinearLayout? = null
    private var statusView: TextView? = null
    private var actionBtn: TextView? = null
    private var octopusView: AnimatedOctopusView? = null

    private var onSkipCallback: (() -> Unit)? = null
    private var hitlDeferred: CompletableDeferred<Boolean>? = null
    private val idleHideRunnable = Runnable { hide() }

    @Volatile
    var skipEdgeGlow: Boolean = false

    private fun dp(v: Int): Int = TypedValue.applyDimension(
        TypedValue.COMPLEX_UNIT_DIP,
        v.toFloat(),
        context.resources.displayMetrics,
    ).toInt()

    fun show(
        initialText: String = "Octodroid is working…",
        autoHideMs: Long = 12_000L,
        onSkip: (() -> Unit)? = null,
    ) {
        onSkipCallback = onSkip
        mainHandler.removeCallbacks(idleHideRunnable)
        if (autoHideMs > 0 && hitlDeferred == null) {
            mainHandler.postDelayed(idleHideRunnable, autoHideMs)
        }

        mainHandler.post {
            if (edgeView != null && bottomScrim != null) {
                edgeView?.visibility = if (skipEdgeGlow) View.GONE else View.VISIBLE
                setWorkingVisuals(initialText)
                setTouchBlockingInternal(true)
                return@post
            }

            val glow = EdgeGlowView(context).apply {
                visibility = if (skipEdgeGlow) View.GONE else View.VISIBLE
            }
            val eParams = WindowManager.LayoutParams(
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
                    Color.argb(180, 0, 0, 0),
                    Color.argb(242, 0, 0, 0),
                ),
            )
            val badgeBg = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.rgb(173, 208, 255), // #ADD0FF from Frame 1.svg
                    Color.WHITE,
                ),
            ).apply {
                shape = GradientDrawable.OVAL
            }

            val scrim = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.BOTTOM or Gravity.CENTER_VERTICAL
                background = scrimBg
                setPadding(dp(22), dp(48), dp(22), dp(26))
            }

            val octopus = AnimatedOctopusView(context).apply {
                background = badgeBg
                layoutParams = LinearLayout.LayoutParams(dp(36), dp(36)).apply {
                    marginEnd = dp(12)
                    gravity = Gravity.CENTER_VERTICAL
                }
            }

            val text = TextView(context).apply {
                this.text = initialText
                setTextColor(Color.argb(242, 255, 255, 255))
                textSize = 14f
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                    gravity = Gravity.CENTER_VERTICAL
                }
            }

            val btn = TextView(context).apply {
                this.text = "✕"
                setTextColor(Color.argb(225, 255, 255, 255))
                textSize = 18f
                setPadding(dp(12), dp(6), dp(6), dp(6))
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { gravity = Gravity.CENTER_VERTICAL }
                setOnClickListener {
                    val pending = hitlDeferred
                    if (pending != null) {
                        hitlDeferred = null
                        pending.complete(true)
                        setWorkingVisuals("Octodroid is working…")
                        setTouchBlockingInternal(true)
                    } else {
                        onSkipCallback?.invoke()
                        hide()
                    }
                }
            }

            scrim.addView(octopus)
            scrim.addView(text)
            scrim.addView(btn)

            val sParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                dp(130),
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
                wm.addView(glow, eParams)
                wm.addView(scrim, sParams)
                edgeView = glow
                edgeParams = eParams
                bottomScrim = scrim
                statusView = text
                actionBtn = btn
                octopusView = octopus
                glow.startAnimation()
                octopus.startAnimation()
            }
        }
    }

    fun update(text: String, autoHideMs: Long = 12_000L) {
        mainHandler.removeCallbacks(idleHideRunnable)
        if (autoHideMs > 0 && hitlDeferred == null) {
            mainHandler.postDelayed(idleHideRunnable, autoHideMs)
        }
        mainHandler.post {
            if (hitlDeferred == null) {
                statusView?.text = text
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
        val glow = edgeView ?: return
        val params = edgeParams ?: return
        val baseFlags = WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
            WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
        params.flags = if (block) {
            baseFlags
        } else {
            baseFlags or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
        }
        runCatching { wm.updateViewLayout(glow, params) }
    }

    suspend fun awaitHumanInput(prompt: String): Boolean {
        mainHandler.removeCallbacks(idleHideRunnable)
        val def = CompletableDeferred<Boolean>()
        hitlDeferred = def
        mainHandler.post {
            if (edgeView == null) {
                show("Octodroid waiting for input…", autoHideMs = 0L)
            }
            edgeView?.setHitlMode(true)
            octopusView?.setPaused(true)
            statusView?.text = if (prompt.isBlank()) "Octodroid waiting for input…" else "Waiting: $prompt"
            actionBtn?.text = "Resume"
            actionBtn?.textSize = 14f
            setTouchBlockingInternal(false)
        }
        return def.await()
    }

    private fun setWorkingVisuals(text: String) {
        edgeView?.setHitlMode(false)
        octopusView?.setPaused(false)
        statusView?.text = text
        actionBtn?.text = "✕"
        actionBtn?.textSize = 18f
    }

    fun hide() {
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            edgeView?.stopAnimation()
            octopusView?.stopAnimation()
            edgeView?.let { runCatching { wm.removeViewImmediate(it) } }
            bottomScrim?.let { runCatching { wm.removeViewImmediate(it) } }
            edgeView = null
            edgeParams = null
            bottomScrim = null
            statusView = null
            actionBtn = null
            octopusView = null
            onSkipCallback = null
        }
    }

    /**
     * Draws the 12x12 pixel-art Octopus from Frame 1.svg inside a rounded badge,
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

            // Map 12x12 grid into centered 68% of the circular badge
            val pad = size * 0.18f
            val cell = (size - pad * 2f) / 12f

            fun px(gx: Float, gy: Float, gw: Float, gh: Float) {
                canvas.drawRect(
                    pad + gx * cell,
                    pad + gy * cell,
                    pad + (gx + gw) * cell,
                    pad + (gy + gh) * cell,
                    paint,
                )
            }

            val waveOuterL = if (paused) 0f else (sin(phase.toDouble()) * 0.45).toFloat()
            val waveInnerL = if (paused) 0f else (sin(phase.toDouble() + 1.1) * 0.40).toFloat()
            val waveInnerR = if (paused) 0f else (sin(phase.toDouble() + 2.2) * 0.40).toFloat()
            val waveOuterR = if (paused) 0f else (sin(phase.toDouble() + 3.3) * 0.45).toFloat()

            // Head & body (rows 1..7)
            px(3f, 1f, 5f, 1f)     // top crown
            px(2f, 2f, 1f, 5f)     // left wall
            px(8f, 2f, 1f, 5f)     // right wall
            px(3f, 2f, 5f, 2f)     // forehead
            px(3f, 4f, 1f, 2f)     // left cheek
            px(5f, 4f, 1f, 2f)     // nose bridge
            px(7f, 4f, 1f, 2f)     // right cheek
            px(3f, 6f, 5f, 1f)     // chin
            px(3f, 7f, 5f, 1f)     // base

            // Animated tentacles / hands (4 arms waving independently)
            // Left outer hand
            px(2f, 8f + waveOuterL * 0.5f, 1f, 2f)
            px(0f, 10f + waveOuterL, 2f, 1f)

            // Left inner leg
            px(4f, 8f + waveInnerL * 0.5f, 1f, 3f)
            px(3f, 11f + waveInnerL, 1f, 1f)

            // Right inner leg
            px(6f, 8f + waveInnerR * 0.5f, 1f, 3f)
            px(7f, 11f + waveInnerR, 1f, 1f)

            // Right outer hand
            px(8f, 8f + waveOuterR * 0.5f, 1f, 2f)
            px(9f, 10f + waveOuterR, 2f, 1f)
        }
    }

    private class EdgeGlowView(context: Context) : View(context) {
        private var angle = 0f
        private var hitlMode = false
        private val rect = RectF()
        private val matrix = Matrix()

        private val workingColors = intArrayOf(
            Color.argb(145, 79, 134, 247),
            Color.argb(135, 129, 140, 248),
            Color.argb(120, 165, 180, 252),
            Color.argb(140, 96, 165, 250),
            Color.argb(145, 79, 134, 247),
        )
        private val hitlColors = intArrayOf(
            Color.argb(165, 245, 158, 11),
            Color.argb(150, 251, 191, 36),
            Color.argb(140, 253, 224, 71),
            Color.argb(165, 245, 158, 11),
        )

        private val softGlowPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 48f
            maskFilter = BlurMaskFilter(56f, BlurMaskFilter.Blur.NORMAL)
        }

        private val animator = ValueAnimator.ofFloat(0f, 360f).apply {
            duration = 3600L
            repeatCount = ValueAnimator.INFINITE
            interpolator = LinearInterpolator()
            addUpdateListener {
                angle = it.animatedValue as Float
                invalidate()
            }
        }

        init {
            setLayerType(LAYER_TYPE_SOFTWARE, null)
        }

        fun setHitlMode(hitl: Boolean) {
            hitlMode = hitl
            invalidate()
        }

        fun startAnimation() {
            if (!animator.isStarted) animator.start()
        }

        fun stopAnimation() {
            animator.cancel()
        }

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            if (width <= 0 || height <= 0) return
            rect.set(0f, 0f, width.toFloat(), height.toFloat())
            val colors = if (hitlMode) hitlColors else workingColors
            val shader = SweepGradient(width / 2f, height / 2f, colors, null)
            matrix.setRotate(angle, width / 2f, height / 2f)
            shader.setLocalMatrix(matrix)
            softGlowPaint.shader = shader
            canvas.drawRoundRect(rect, 84f, 84f, softGlowPaint)
        }
    }
}
