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
 * Dual-window TYPE_ACCESSIBILITY_OVERLAY:
 * 1. Soft, wide feathered edge-glow around the entire physical screen (including status & nav bars).
 * 2. Fading black bottom scrim (no pill box) with "AgentDroid is working..." and a clean Skip (×) / Resume control.
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var edgeView: EdgeGlowView? = null
    private var edgeParams: WindowManager.LayoutParams? = null
    private var bottomScrim: LinearLayout? = null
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

            // Smooth fading black bottom scrim (transparent -> deep black)
            val scrimBg = GradientDrawable(
                GradientDrawable.Orientation.TOP_BOTTOM,
                intArrayOf(
                    Color.TRANSPARENT,
                    Color.argb(180, 0, 0, 0),
                    Color.argb(242, 0, 0, 0),
                ),
            )
            val dotBg = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.rgb(96, 165, 250))
            }

            val scrim = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.BOTTOM or Gravity.CENTER_VERTICAL
                background = scrimBg
                setPadding(dp(24), dp(48), dp(24), dp(28))
            }

            val dot = View(context).apply {
                background = dotBg
                layoutParams = LinearLayout.LayoutParams(dp(9), dp(9)).apply {
                    marginEnd = dp(12)
                    gravity = Gravity.CENTER_VERTICAL
                }
            }

            val text = TextView(context).apply {
                this.text = initialText
                setTextColor(Color.argb(240, 255, 255, 255))
                textSize = 14f
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                    gravity = Gravity.CENTER_VERTICAL
                }
            }

            val btn = TextView(context).apply {
                this.text = "✕"
                setTextColor(Color.argb(220, 255, 255, 255))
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
                        setWorkingVisuals("AgentDroid is working…")
                        setTouchBlockingInternal(true)
                    } else {
                        onSkipCallback?.invoke()
                        hide()
                    }
                }
            }

            scrim.addView(dot)
            scrim.addView(text)
            scrim.addView(btn)

            val sParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                dp(125),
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
            actionBtn?.textSize = 14f
            (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(251, 191, 36))
            setTouchBlockingInternal(false)
        }
        return def.await()
    }

    private fun setWorkingVisuals(text: String) {
        edgeView?.setHitlMode(false)
        statusView?.text = text
        actionBtn?.text = "✕"
        actionBtn?.textSize = 18f
        (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(96, 165, 250))
    }

    fun hide() {
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            edgeView?.stopAnimation()
            edgeView?.let { runCatching { wm.removeViewImmediate(it) } }
            bottomScrim?.let { runCatching { wm.removeViewImmediate(it) } }
            edgeView = null
            edgeParams = null
            bottomScrim = null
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

        // Wide, soft Gemini-style ambient indigo/blue edge glow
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
