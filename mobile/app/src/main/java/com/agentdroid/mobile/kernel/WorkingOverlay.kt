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

/**
 * Full-screen edge-to-edge TYPE_ACCESSIBILITY_OVERLAY:
 * 1. Draws a natural ambient glow around the entire physical screen (including status & nav bars).
 * 2. Locks accidental touches while working; synchronously yields for AccessibilityService gestures.
 * 3. Bottom pill with "AgentDroid is working..." + "Skip" (or "AgentDroid waiting for input" + "Resume" in HITL).
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var edgeView: EdgeGlowView? = null
    private var edgeParams: WindowManager.LayoutParams? = null
    private var pillView: LinearLayout? = null
    private var statusView: TextView? = null
    private var actionBtn: TextView? = null
    private var dotView: View? = null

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
        initialText: String = "AgentDroid is working…",
        autoHideMs: Long = 12_000L,
        onSkip: (() -> Unit)? = null,
    ) {
        onSkipCallback = onSkip
        mainHandler.removeCallbacks(idleHideRunnable)
        if (autoHideMs > 0 && hitlDeferred == null) {
            mainHandler.postDelayed(idleHideRunnable, autoHideMs)
        }

        mainHandler.post {
            if (edgeView != null && pillView != null) {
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

            val pillBg = GradientDrawable().apply {
                setColor(Color.argb(242, 24, 24, 27))
                cornerRadius = dp(24).toFloat()
                setStroke(dp(1), Color.argb(90, 255, 255, 255))
            }
            val dotBg = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.rgb(66, 133, 244))
            }

            val pill = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = pillBg
                setPadding(dp(14), dp(9), dp(10), dp(9))
                elevation = dp(8).toFloat()
            }

            val dot = View(context).apply {
                background = dotBg
                layoutParams = LinearLayout.LayoutParams(dp(8), dp(8)).apply { marginEnd = dp(10) }
            }

            val text = TextView(context).apply {
                this.text = initialText
                setTextColor(Color.rgb(244, 244, 245))
                textSize = 13f
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { marginEnd = dp(12) }
            }

            val btnBg = GradientDrawable().apply {
                setColor(Color.argb(40, 255, 255, 255))
                cornerRadius = dp(14).toFloat()
            }
            val btn = TextView(context).apply {
                this.text = "Skip"
                setTextColor(Color.rgb(244, 244, 245))
                textSize = 12f
                background = btnBg
                setPadding(dp(10), dp(4), dp(10), dp(4))
                setOnClickListener {
                    val pending = hitlDeferred
                    if (pending != null) {
                        hitlDeferred = null
                        pending.complete(true)
                        setWorkingVisuals("AgentDroid is working…")
                        setTouchBlockingInternal(true)
                    } else {
                        onSkipCallback?.invoke()
                        hide()
                    }
                }
            }

            pill.addView(dot)
            pill.addView(text)
            pill.addView(btn)

            val pParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT,
            ).apply {
                gravity = Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
                y = dp(24)
            }

            runCatching {
                wm.addView(glow, eParams)
                wm.addView(pill, pParams)
                edgeView = glow
                edgeParams = eParams
                pillView = pill
                statusView = text
                actionBtn = btn
                dotView = dot
                glow.startAnimation()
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

    /**
     * Synchronously toggle touch blocking so dispatchGesture never races with the overlay.
     */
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
                show("AgentDroid waiting for input…", autoHideMs = 0L)
            }
            edgeView?.setHitlMode(true)
            statusView?.text = if (prompt.isBlank()) "AgentDroid waiting for input…" else "Waiting: $prompt"
            actionBtn?.text = "Resume"
            (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(245, 158, 11))
            setTouchBlockingInternal(false)
        }
        return def.await()
    }

    private fun setWorkingVisuals(text: String) {
        edgeView?.setHitlMode(false)
        statusView?.text = text
        actionBtn?.text = "Skip"
        (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(66, 133, 244))
    }

    fun hide() {
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            edgeView?.stopAnimation()
            edgeView?.let { runCatching { wm.removeViewImmediate(it) } }
            pillView?.let { runCatching { wm.removeViewImmediate(it) } }
            edgeView = null
            edgeParams = null
            pillView = null
            statusView = null
            actionBtn = null
            dotView = null
            onSkipCallback = null
        }
    }

    private class EdgeGlowView(context: Context) : View(context) {
        private var angle = 0f
        private var hitlMode = false
        private val rect = RectF()
        private val matrix = Matrix()

        // Natural Gemini / Pixel-inspired soft ambient palette
        private val workingColors = intArrayOf(
            Color.argb(190, 66, 133, 244),   // Google Blue
            Color.argb(180, 125, 180, 252),  // Soft Sky
            Color.argb(170, 226, 232, 240),  // Warm Mist
            Color.argb(185, 52, 168, 83),    // Soft Emerald
            Color.argb(190, 66, 133, 244),
        )
        private val hitlColors = intArrayOf(
            Color.argb(210, 245, 158, 11),
            Color.argb(200, 251, 191, 36),
            Color.argb(190, 253, 230, 138),
            Color.argb(210, 245, 158, 11),
        )

        private val glowPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 26f
            maskFilter = BlurMaskFilter(28f, BlurMaskFilter.Blur.NORMAL)
        }
        private val corePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 5f
        }

        private val animator = ValueAnimator.ofFloat(0f, 360f).apply {
            duration = 3200L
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
            val inset = 3f
            rect.set(inset, inset, width - inset, height - inset)
            val colors = if (hitlMode) hitlColors else workingColors
            val shader = SweepGradient(width / 2f, height / 2f, colors, null)
            matrix.setRotate(angle, width / 2f, height / 2f)
            shader.setLocalMatrix(matrix)
            glowPaint.shader = shader
            corePaint.shader = shader
            val radius = 72f
            canvas.drawRoundRect(rect, radius, radius, glowPaint)
            canvas.drawRoundRect(rect, radius, radius, corePaint)
        }
    }
}
