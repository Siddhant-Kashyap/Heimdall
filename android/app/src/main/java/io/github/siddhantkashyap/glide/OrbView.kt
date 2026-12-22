package io.github.siddhantkashyap.glide

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.Shader
import android.os.SystemClock
import android.view.View
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

/** The bubble: a black disc with Glide's orb, in the same colours as the notch on the laptop. */
class OrbView(context: Context) : View(context) {
    var mode = Mode.Idle
        set(v) { field = v; invalidate() }
    /** Microphone level, 0..1. */
    var level = 0f
    private var smooth = 0f
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    init { setOnClickListener { (context.applicationContext as GlideApp).session.tap() } }

    override fun onDraw(c: Canvas) {
        val cx = width / 2f
        val r = width * 0.41f
        val t = SystemClock.uptimeMillis() / 1000f
        smooth += (level - smooth) * 0.3f

        val (a, b) = when (mode) {
            Mode.Idle, Mode.Listening -> 0xFF9FF3FF.toInt() to 0xFF5B3DFF.toInt()
            Mode.Thinking -> 0xFFF2B8FF.toInt() to 0xFF7A2CFF.toInt()
            Mode.Speaking -> 0xFFB7FFE4.toInt() to 0xFF00A7FF.toInt()
            Mode.Problem -> 0xFFFFB3B3.toInt() to 0xFFE0263B.toInt()
        }
        // A soft glow while active.
        if (mode != Mode.Idle) {
            paint.shader = RadialGradient(cx, cx, width / 2f, intArrayOf(b, b and 0x55FFFFFF, Color.TRANSPARENT), floatArrayOf(0.7f, 0.85f, 1f), Shader.TileMode.CLAMP)
            c.drawCircle(cx, cx, width / 2f, paint)
        }
        paint.shader = null
        paint.color = Color.BLACK
        c.drawCircle(cx, cx, r, paint)

        if (mode == Mode.Listening) {
            val n = 7
            val bar = r * 0.11f
            paint.shader = LinearGradient(0f, cx - r * 0.6f, 0f, cx + r * 0.6f, a, b, Shader.TileMode.CLAMP)
            for (i in 0 until n) {
                val centre = 1 - abs(i - (n - 1) / 2f) / (n / 2f)
                val wobble = 0.6f + 0.4f * sin(t * 9 + i * 1.7f)
                val h = r * (0.10f + 0.5f * maxOf(smooth, 0.15f) * (0.4f + 0.6f * centre) * wobble)
                val x = cx + (i - (n - 1) / 2f) * bar * 2
                c.drawRoundRect(x - bar / 2, cx - h, x + bar / 2, cx + h, bar / 2, bar / 2, paint)
            }
        } else {
            val speed = if (mode == Mode.Speaking) 5f else 2.4f
            val k = if (mode == Mode.Thinking || mode == Mode.Speaking) 1 + 0.12f * sin((t * speed) % (2 * PI).toFloat()) else 1f
            val rr = r * 0.5f * k
            paint.shader = RadialGradient(cx, cx, rr, a, b, Shader.TileMode.CLAMP)
            c.drawCircle(cx, cx, rr, paint)
        }
        // Only animate while something is happening, so an idle bubble costs no battery.
        if (mode == Mode.Listening || mode == Mode.Thinking || mode == Mode.Speaking) postInvalidateOnAnimation()
    }
}
