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
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin

/**
 * Dual-window TYPE_ACCESSIBILITY_OVERLAY for Octodroid:
 * 1. Transparent full-screen touch-blocker while working (toggled off during HITL).
 * 2. Fading black bottom scrim with a centered animated Octopus icon, current status text,
 *    and a white pill Stop / Resume button.
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var touchBlocker: View? = null
    private var blockerParams: WindowManager.LayoutParams? = null
    private var bottomScrim: LinearLayout? = null
    private var scrimParams: WindowManager.LayoutParams? = null
    private var statusView: TextView? = null
    private var actionBtn: TextView? = null
    private var denyBtn: TextView? = null
    private var octopusView: AnimatedOctopusView? = null

    private var onSkipCallback: (() -> Unit)? = null
    private var hitlDeferred: CompletableDeferred<Boolean>? = null
    private var confirmDeferred: CompletableDeferred<Boolean>? = null
    @Volatile
    private var confirmUiActive: Boolean = false
    private val idleHideRunnable = Runnable { hide() }
    private var actionPillBg: GradientDrawable? = null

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
        if (effectiveAutoHide > 0 && hitlDeferred == null && confirmDeferred == null) {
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
            actionPillBg = pillBg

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

            val denyBg = GradientDrawable().apply {
                setColor(Color.rgb(71, 85, 105))
                cornerRadius = dp(999).toFloat()
            }
            val deny = TextView(context).apply {
                this.text = "Deny"
                background = denyBg
                setTextColor(Color.WHITE)
                setTypeface(typeface, Typeface.BOLD)
                textSize = 14f
                gravity = Gravity.CENTER
                setPadding(dp(24), dp(9), dp(24), dp(9))
                visibility = View.GONE
                layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { rightMargin = dp(12) }
                setOnClickListener {
                    val pendingConfirm = confirmDeferred
                    if (confirmUiActive && pendingConfirm != null) {
                        confirmUiActive = false
                        confirmDeferred = null
                        this.visibility = View.GONE
                        pendingConfirm.complete(false)
                        setWorkingVisuals("Octodroid is working…")
                        setTouchBlockingInternal(true)
                    }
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
                    val pendingConfirm = confirmDeferred
                    if (confirmUiActive && pendingConfirm != null) {
                        confirmUiActive = false
                        confirmDeferred = null
                        denyBtn?.visibility = View.GONE
                        pendingConfirm.complete(true)
                        setWorkingVisuals("Octodroid is working…")
                        setTouchBlockingInternal(true)
                    } else {
                        val pending = hitlDeferred
                        if (pending != null) {
                            hitlDeferred = null
                            pending.complete(true)
                            setWorkingVisuals("Octodroid is working…")
                            setTouchBlockingInternal(true)
                        } else {
                            persistentSession = false
                            onSkipCallback?.invoke()
                            hide()
                        }
                    }
                }
            }

            val buttonRow = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
                addView(deny)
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
                actionBtn = btn
                denyBtn = deny
                octopusView = octopus
                octopus.startAnimation()
            }
        }
    }

    fun update(text: String, autoHideMs: Long = 12_000L) {
        val effectiveAutoHide = if (persistentSession) 0L else autoHideMs
        mainHandler.removeCallbacks(idleHideRunnable)
        if (effectiveAutoHide > 0 && hitlDeferred == null && confirmDeferred == null) {
            mainHandler.postDelayed(idleHideRunnable, effectiveAutoHide)
        }
        mainHandler.post {
            if (hitlDeferred == null && confirmDeferred == null) {
                statusView?.text = text
            }
        }
    }

    fun returnToIdleIfPersistent() {
        if (!persistentSession) return
        mainHandler.removeCallbacks(idleHideRunnable)
        mainHandler.post {
            if (persistentSession && hitlDeferred == null && confirmDeferred == null) {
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

    private fun setTouchBlockingInternal(block: Boolean, keepScrimTouchable: Boolean = false) {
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
        sParams.flags = if (block || keepScrimTouchable) {
            scrimBase
        } else {
            scrimBase or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE
        }
        runCatching { wm.updateViewLayout(scrim, sParams) }
    }

    private fun ensureOverlayAndApply(initialText: String, apply: () -> Unit) {
        mainHandler.post {
            if (touchBlocker == null) {
                val existingSkip = onSkipCallback
                show(initialText, autoHideMs = 0L, onSkip = existingSkip)
                // show() posts view creation; apply after that runnable runs.
                mainHandler.post { apply() }
            } else {
                apply()
            }
        }
    }

    suspend fun awaitHumanInput(prompt: String): Boolean {
        mainHandler.removeCallbacks(idleHideRunnable)
        val def = CompletableDeferred<Boolean>()
        hitlDeferred = def
        ensureOverlayAndApply("Octodroid waiting for input…") {
            octopusView?.setPaused(true)
            statusView?.text = if (prompt.isBlank()) "Octodroid waiting for input…" else "Waiting: $prompt"
            actionPillBg?.setColor(Color.rgb(244, 241, 236))
            actionBtn?.setTextColor(Color.rgb(14, 16, 20))
            actionBtn?.text = "Resume"
            denyBtn?.visibility = View.GONE
            // Let the user interact with the app (keyboard/passcode), but keep the
            // scrim touchable so the Resume button actually receives taps.
            setTouchBlockingInternal(false, keepScrimTouchable = true)
        }
        return def.await()
    }

    /**
     * Ask the human on the phone to approve a risky action. Touch blocking stays
     * enabled; only Allow/Deny are tappable. Times out to deny after 120 seconds.
     */
    suspend fun awaitSafetyConfirmation(prompt: String): Boolean {
        mainHandler.removeCallbacks(idleHideRunnable)
        val def = CompletableDeferred<Boolean>()
        confirmDeferred = def
        ensureOverlayAndApply("Safety check needed") {
            confirmUiActive = true
            octopusView?.setPaused(true)
            statusView?.text = prompt.ifBlank { "Confirm this action?" }
            actionPillBg?.setColor(Color.rgb(34, 197, 94))
            actionBtn?.setTextColor(Color.WHITE)
            actionBtn?.text = "Allow"
            denyBtn?.let {
                it.text = "Deny"
                it.visibility = View.VISIBLE
            }
            setTouchBlockingInternal(true)
        }
        val approved = try {
            withTimeoutOrNull(120_000L) { def.await() } ?: false
        } finally {
            confirmUiActive = false
            if (confirmDeferred === def) confirmDeferred = null
            mainHandler.post {
                denyBtn?.visibility = View.GONE
                setWorkingVisuals("Octodroid is working…")
                setTouchBlockingInternal(true)
                if (!persistentSession && bottomScrim != null) {
                    mainHandler.removeCallbacks(idleHideRunnable)
                    mainHandler.postDelayed(idleHideRunnable, 12_000L)
                }
            }
        }
        return approved
    }

    private fun setWorkingVisuals(text: String) {
        octopusView?.setPaused(false)
        statusView?.text = text
        actionPillBg?.setColor(Color.rgb(239, 68, 68))
        actionBtn?.setTextColor(Color.WHITE)
        actionBtn?.text = "Stop"
        denyBtn?.visibility = View.GONE
    }

    /** Abort any active Resume/Allow wait so desktop Stop returns immediately. */
    fun cancelPendingInput() {
        val hitl = hitlDeferred
        hitlDeferred = null
        if (hitl != null && !hitl.isCompleted) hitl.complete(false)
        val confirm = confirmDeferred
        confirmDeferred = null
        confirmUiActive = false
        if (confirm != null && !confirm.isCompleted) confirm.complete(false)
        mainHandler.post {
            if (bottomScrim != null) {
                setWorkingVisuals("Octodroid is working…")
                setTouchBlockingInternal(true)
            }
        }
    }

    fun hide() {
        persistentSession = false
        confirmUiActive = false
        confirmDeferred?.complete(false)
        confirmDeferred = null
        hitlDeferred?.complete(false)
        hitlDeferred = null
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
            actionBtn = null
            denyBtn = null
            actionPillBg = null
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
