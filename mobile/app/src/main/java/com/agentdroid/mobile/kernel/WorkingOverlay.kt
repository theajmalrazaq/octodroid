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

/**
 * Dual-window TYPE_ACCESSIBILITY_OVERLAY:
 * 1. Full-screen animated edge-glow frame (blocks accidental touches in WORKING mode,
 *    unlocks touches in HITL mode and briefly during dispatchGesture).
 * 2. Bottom floating pill ("AgentDroid is working..." + "Take control" / "AgentDroid waiting for input" + "Resume")
 *    that always remains tappable.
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

    private var onTakeControl: (() -> Unit)? = null
    private var hitlDeferred: CompletableDeferred<Boolean>? = null

    private fun dp(v: Int): Int = TypedValue.applyDimension(
        TypedValue.COMPLEX_UNIT_DIP,
        v.toFloat(),
        context.resources.displayMetrics,
    ).toInt()

    fun show(initialText: String = "AgentDroid is working…", onStop: (() -> Unit)? = null) {
        onTakeControl = onStop
        mainHandler.post {
            if (edgeView != null && pillView != null) {
                setWorkingVisuals(initialText)
                setTouchBlocking(true)
                return@post
            }

            val glow = EdgeGlowView(context)
            val eParams = WindowManager.LayoutParams(
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.MATCH_PARENT,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                    WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                PixelFormat.TRANSLUCENT,
            )

            val pillBg = GradientDrawable().apply {
                setColor(Color.argb(238, 15, 20, 30))
                cornerRadius = dp(26).toFloat()
                setStroke(dp(1), Color.argb(170, 56, 189, 248))
            }
            val dotBg = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.rgb(56, 189, 248))
            }

            val pill = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = pillBg
                setPadding(dp(16), dp(10), dp(12), dp(10))
                elevation = dp(10).toFloat()
            }

            val dot = View(context).apply {
                background = dotBg
                layoutParams = LinearLayout.LayoutParams(dp(9), dp(9)).apply { marginEnd = dp(10) }
            }

            val text = TextView(context).apply {
                this.text = initialText
                setTextColor(Color.WHITE)
                textSize = 13f
                maxLines = 1
                ellipsize = TextUtils.TruncateAt.END
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { marginEnd = dp(12) }
            }

            val btnBg = GradientDrawable().apply {
                setColor(Color.argb(65, 255, 255, 255))
                cornerRadius = dp(16).toFloat()
            }
            val btn = TextView(context).apply {
                this.text = "Take control"
                setTextColor(Color.WHITE)
                textSize = 12f
                background = btnBg
                setPadding(dp(10), dp(5), dp(10), dp(5))
                setOnClickListener {
                    val pending = hitlDeferred
                    if (pending != null) {
                        hitlDeferred = null
                        pending.complete(true)
                        setWorkingVisuals("AgentDroid is working…")
                        setTouchBlocking(true)
                    } else {
                        onTakeControl?.invoke()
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
                y = dp(28)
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

    fun update(text: String) {
        mainHandler.post {
            if (hitlDeferred == null) {
                statusView?.text = text
            }
        }
    }

    fun setTouchBlocking(block: Boolean) {
        mainHandler.post {
            val glow = edgeView ?: return@post
            val params = edgeParams ?: return@post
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
    }

    suspend fun awaitHumanInput(prompt: String): Boolean {
        val def = CompletableDeferred<Boolean>()
        hitlDeferred = def
        mainHandler.post {
            if (edgeView == null) {
                show("AgentDroid waiting for input…")
            }
            edgeView?.setHitlMode(true)
            statusView?.text = if (prompt.isBlank()) "AgentDroid waiting for input…" else "Waiting: $prompt"
            actionBtn?.text = "Resume"
            (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(251, 191, 36))
            setTouchBlocking(false)
        }
        return def.await()
    }

    private fun setWorkingVisuals(text: String) {
        edgeView?.setHitlMode(false)
        statusView?.text = text
        actionBtn?.text = "Take control"
        (dotView?.background as? GradientDrawable)?.setColor(Color.rgb(56, 189, 248))
    }

    fun hide() {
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
            onTakeControl = null
        }
    }

    private class EdgeGlowView(context: Context) : View(context) {
        private var angle = 0f
        private var hitlMode = false
        private val rect = RectF()
        private val matrix = Matrix()

        private val workingColors = intArrayOf(
            Color.argb(220, 56, 189, 248),
            Color.argb(220, 99, 102, 241),
            Color.argb(220, 34, 211, 238),
            Color.argb(220, 56, 189, 248),
        )
        private val hitlColors = intArrayOf(
            Color.argb(230, 251, 191, 36),
            Color.argb(230, 249, 115, 22),
            Color.argb(230, 250, 204, 21),
            Color.argb(230, 251, 191, 36),
        )

        private val glowPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 22f
            maskFilter = BlurMaskFilter(24f, BlurMaskFilter.Blur.NORMAL)
        }
        private val corePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            style = Paint.Style.STROKE
            strokeWidth = 6f
        }

        private val animator = ValueAnimator.ofFloat(0f, 360f).apply {
            duration = 2800L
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
            val inset = 6f
            rect.set(inset, inset, width - inset, height - inset)
            val colors = if (hitlMode) hitlColors else workingColors
            val shader = SweepGradient(width / 2f, height / 2f, colors, null)
            matrix.setRotate(angle, width / 2f, height / 2f)
            shader.setLocalMatrix(matrix)
            glowPaint.shader = shader
            corePaint.shader = shader
            val radius = 54f
            canvas.drawRoundRect(rect, radius, radius, glowPaint)
            canvas.drawRoundRect(rect, radius, radius, corePaint)
        }
    }
}
