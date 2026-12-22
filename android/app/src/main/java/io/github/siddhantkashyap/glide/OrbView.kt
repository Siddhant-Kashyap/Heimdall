package io.github.siddhantkashyap.glide

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.Shader
import android.os.SystemClock
import android.view.View
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin

/** Glide's orb: light drifting inside a dark glass ball. Drawn the same way in the app and the bubble. */
class OrbPainter {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val clip = Path()
    private var level = 0f
    /** Colours glide from one state to the next. */
    private var now: FloatArray? = null

    private fun colours(m: Mode) = when (m) {
        Mode.Idle -> intArrayOf(0xFF7FE9FF.toInt(), 0xFF5B3DFF.toInt(), 0xFF2456E8.toInt())
        Mode.Listening -> intArrayOf(0xFF9FF3FF.toInt(), 0xFF6F5BFF.toInt(), 0xFF1FA8E8.toInt())
        Mode.Thinking -> intArrayOf(0xFFF2B8FF.toInt(), 0xFF7A2CFF.toInt(), 0xFFD04CFF.toInt())
        Mode.Speaking -> intArrayOf(0xFFB7FFE4.toInt(), 0xFF0089F0.toInt(), 0xFF12C8B4.toInt())
        Mode.Asking -> intArrayOf(0xFFFFE9B0.toInt(), 0xFFE07A10.toInt(), 0xFFFFB02E.toInt())
        Mode.Problem -> intArrayOf(0xFFFFC2B8.toInt(), 0xFFD41F3C.toInt(), 0xFFFF6A5A.toInt())
    }

    private fun blend(m: Mode): IntArray {
        val to = colours(m).flatMap { listOf(Color.red(it), Color.green(it), Color.blue(it)) }.map { it.toFloat() }.toFloatArray()
        val c = now ?: to.copyOf().also { now = it }
        for (i in c.indices) c[i] += (to[i] - c[i]) * 0.12f
        return IntArray(3) { Color.rgb(c[it * 3].toInt(), c[it * 3 + 1].toInt(), c[it * 3 + 2].toInt()) }
    }

    /** [r] is the ball's radius; the glow reaches about 1.5 times as far. */
    fun draw(c: Canvas, cx: Float, cy: Float, r: Float, mode: Mode, mic: Float, moving: Boolean) {
        val t = if (moving) (SystemClock.uptimeMillis() % 3_600_000) / 1000f else 0f
        if (!moving) now = null
        level += (mic - level) * 0.25f
        val col = blend(mode)
        val active = mode != Mode.Idle
        val speed = when (mode) { Mode.Thinking -> 2.6f; Mode.Speaking -> 1.9f; Mode.Listening -> 1.5f; else -> 0.6f }
        val breath = when (mode) {
            Mode.Listening -> 1f + 0.10f * level
            Mode.Speaking -> 1f + 0.035f * sin(t * 5.2f) + 0.02f * sin(t * 8.7f)
            Mode.Thinking -> 1f + 0.03f * sin(t * 3f)
            else -> 1f + 0.012f * sin(t * 1.4f)
        }
        val ball = r * breath

        fun glow(x: Float, y: Float, rad: Float, colour: Int, alpha: Int, core: Float = 0f) {
            val a = Color.argb(alpha, Color.red(colour), Color.green(colour), Color.blue(colour))
            paint.shader = RadialGradient(x, y, rad, intArrayOf(a, a, a and 0xFFFFFF), floatArrayOf(0f, core, 1f), Shader.TileMode.CLAMP)
            c.drawCircle(x, y, rad, paint)
        }

        // Light spilling out around the ball.
        glow(cx, cy, ball * (if (active) 1.5f + 0.15f * level else 1.38f), col[1], if (active) 150 else 80, 0.55f)

        c.save()
        clip.rewind()
        clip.addCircle(cx, cy, ball, Path.Direction.CW)
        c.clipPath(clip)
        paint.shader = null
        paint.color = Color.rgb(Color.red(col[1]) / 4 + 6, Color.green(col[1]) / 4 + 6, Color.blue(col[1]) / 4 + 14)
        c.drawCircle(cx, cy, ball, paint)
        // Three lights, wandering on their own slow paths.
        val w = ball * 0.42f
        glow(cx + w * sin(t * speed * 0.7f + 2.1f), cy + w * cos(t * speed * 0.9f + 0.4f) + ball * 0.25f, ball * 1.05f, col[1], 235)
        glow(cx + w * cos(t * speed * 0.8f + 0.9f), cy + w * sin(t * speed * 0.6f + 1.2f), ball * 0.85f, col[2], 190)
        glow(cx + w * 0.8f * cos(t * speed + 3.6f), cy + w * 0.8f * sin(t * speed * 1.1f + 3.9f), ball * 0.62f, col[0], 245)
        // Glass: a darker lower edge, a lit upper edge and a soft highlight.
        paint.shader = RadialGradient(cx, cy - ball * 0.12f, ball * 1.14f, intArrayOf(0, 0, 0x99050616.toInt()), floatArrayOf(0f, 0.72f, 1f), Shader.TileMode.CLAMP)
        c.drawCircle(cx, cy, ball, paint)
        c.save()
        c.scale(1.5f, 1f, cx - ball * 0.12f, cy - ball * 0.6f)
        glow(cx - ball * 0.12f, cy - ball * 0.6f, ball * 0.3f, Color.WHITE, 95)
        c.restore()
        c.restore()
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = maxOf(1f, r * 0.016f)
        paint.shader = LinearGradient(0f, cy - ball, 0f, cy + ball, 0x99FFFFFF.toInt(), 0x14FFFFFF, Shader.TileMode.CLAMP)
        c.drawCircle(cx, cy, ball - paint.strokeWidth / 2, paint)
        paint.style = Paint.Style.FILL

        if (mode == Mode.Listening) wave(c, cx, cy, ball, t)
        paint.shader = null
    }

    private fun wave(c: Canvas, cx: Float, cy: Float, ball: Float, t: Float) {
        val n = 7
        val bar = ball * 0.085f
        paint.shader = null
        paint.color = 0xF2FFFFFF.toInt()
        for (i in 0 until n) {
            val centre = 1 - abs(i - (n - 1) / 2f) / (n / 2f)
            val wobble = 0.6f + 0.4f * sin(t * 9 + i * 1.7f)
            val h = ball * (0.06f + 0.5f * maxOf(level, 0.14f) * (0.35f + 0.65f * centre) * wobble)
            val x = cx + (i - (n - 1) / 2f) * bar * 1.95f
            c.drawRoundRect(x - bar / 2, cy - h, x + bar / 2, cy + h, bar / 2, bar / 2, paint)
        }
    }
}

/** The floating bubble. */
class OrbView(context: Context) : View(context) {
    var mode = Mode.Idle
        set(v) {
            if (field == v) return
            field = v
            settleUntil = SystemClock.uptimeMillis() + 900
            invalidate()
        }
    var level = 0f
    private val painter = OrbPainter()
    private var settleUntil = 0L

    init { setOnClickListener { (context.applicationContext as GlideApp).session.tap() } }

    override fun onDraw(c: Canvas) {
        // Still when idle, so a resting bubble costs no battery.
        val busy = mode == Mode.Listening || mode == Mode.Thinking || mode == Mode.Speaking || mode == Mode.Asking
        painter.draw(c, width / 2f, height / 2f, width * 0.33f, mode, if (mode == Mode.Listening) level else 0f, moving = true)
        if (ValueAnimator.areAnimatorsEnabled() && (busy || SystemClock.uptimeMillis() < settleUntil)) postInvalidateOnAnimation()
    }
}
