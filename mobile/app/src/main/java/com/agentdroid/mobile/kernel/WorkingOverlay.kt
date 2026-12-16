package com.agentdroid.mobile.kernel

import android.content.Context
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.TextView

/**
 * Floating TYPE_ACCESSIBILITY_OVERLAY pill shown at the top of the screen while
 * AgentDroid is executing a task. Requires zero extra permissions (no SYSTEM_ALERT_WINDOW).
 */
class WorkingOverlay(private val context: Context) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager

    private var container: LinearLayout? = null
    private var statusView: TextView? = null
    private var onStopCallback: (() -> Unit)? = null

    fun show(initialText: String = "AgentDroid is working…", onStop: (() -> Unit)? = null) {
        onStopCallback = onStop
        mainHandler.post {
            if (container != null) {
                statusView?.text = initialText
                return@post
            }

            val dp = { v: Int ->
                TypedValue.applyDimension(
                    TypedValue.COMPLEX_UNIT_DIP,
                    v.toFloat(),
                    context.resources.displayMetrics,
                ).toInt()
            }

            val pillBg = GradientDrawable().apply {
                setColor(Color.argb(232, 18, 22, 31))
                cornerRadius = dp(24).toFloat()
                setStroke(dp(1), Color.argb(140, 86, 180, 255))
            }

            val dotBg = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.rgb(52, 211, 153))
            }

            val row = LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = pillBg
                setPadding(dp(14), dp(8), dp(12), dp(8))
                elevation = dp(8).toFloat()
            }

            val dot = View(context).apply {
                background = dotBg
                layoutParams = LinearLayout.LayoutParams(dp(9), dp(9)).apply {
                    marginEnd = dp(8)
                }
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
                ).apply {
                    marginEnd = dp(10)
                }
            }

            val stopBtn = TextView(context).apply {
                this.text = "Stop"
                setTextColor(Color.rgb(252, 165, 165))
                textSize = 12f
                setPadding(dp(8), dp(2), dp(4), dp(2))
                setOnClickListener {
                    onStopCallback?.invoke()
                    hide()
                }
            }

            row.addView(dot)
            row.addView(text)
            row.addView(stopBtn)

            val params = WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT,
            ).apply {
                gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
                y = dp(42)
            }

            runCatching {
                wm.addView(row, params)
                container = row
                statusView = text
            }
        }
    }

    fun update(text: String) {
        mainHandler.post {
            statusView?.text = text
        }
    }

    fun hide() {
        mainHandler.post {
            container?.let { view ->
                runCatching { wm.removeViewImmediate(view) }
            }
            container = null
            statusView = null
            onStopCallback = null
        }
    }
}
