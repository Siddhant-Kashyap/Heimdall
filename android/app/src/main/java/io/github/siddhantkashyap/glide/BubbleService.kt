package io.github.siddhantkashyap.glide

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.graphics.Rect
import android.graphics.drawable.GradientDrawable
import android.os.IBinder
import android.text.TextUtils
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowManager
import android.view.WindowManager.LayoutParams
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.abs
import kotlin.math.hypot

/**
 * The floating bubble. It is a foreground service of type "microphone", started while the
 * app is on screen: that is what lets Glide keep using the microphone over other apps.
 */
class BubbleService : Service() {
    private val app get() = application as GlideApp
    private lateinit var wm: WindowManager
    private var orb: OrbView? = null
    private var card: LinearLayout? = null
    private lateinit var main: TextView
    private lateinit var sub: TextView
    private lateinit var choice: LinearLayout
    private lateinit var orbAt: LayoutParams
    private lateinit var cardAt: LayoutParams
    private val hide = Runnable {
        val c = card ?: return@Runnable
        c.animate().alpha(0f).scaleX(0.92f).scaleY(0.92f).setDuration(160).withEndAction { c.visibility = View.GONE }
    }

    private fun dp(v: Number) = (v.toFloat() * resources.displayMetrics.density).toInt()
    private val screen get() = wm.maximumWindowMetrics.bounds

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == CLOSE) {
            stopSelf()
            return START_NOT_STICKY
        }
        startForeground(1, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
        if (orb == null) addViews()
        return START_NOT_STICKY   // Android would not give a restarted service the microphone
    }

    private fun notification(): Notification {
        getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel("bubble", "Bubble", NotificationManager.IMPORTANCE_LOW))
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val close = PendingIntent.getService(this, 1, Intent(this, BubbleService::class.java).setAction(CLOSE), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, "bubble")
            .setSmallIcon(R.drawable.ic_note)
            .setContentTitle("Glide is ready")
            .setContentText("Tap the bubble to talk. It only listens after you tap.")
            .setContentIntent(open)
            .addAction(Notification.Action.Builder(null, "Close bubble", close).build())
            .setOngoing(true)
            .build()
    }

    private fun window(w: Int, h: Int) = LayoutParams(
        w, h, if (trusted) LayoutParams.TYPE_ACCESSIBILITY_OVERLAY else LayoutParams.TYPE_APPLICATION_OVERLAY,
        LayoutParams.FLAG_NOT_FOCUSABLE or LayoutParams.FLAG_LAYOUT_NO_LIMITS or LayoutParams.FLAG_LAYOUT_IN_SCREEN,
        PixelFormat.TRANSLUCENT,
    ).apply { gravity = Gravity.TOP or Gravity.START }

    /** Some screens, such as Settings, hide ordinary bubbles. With screen control on, ours stays. */
    private var trusted = false

    private fun removeViews() {
        app.touching = false
        orb?.let { it.removeCallbacks(hide); runCatching { wm.removeViewImmediate(it) } }
        card?.let { runCatching { wm.removeViewImmediate(it) } }
        orb = null; card = null
    }

    private fun addViews() {
        val before = if (this::orbAt.isInitialized) orbAt else null
        val touch = Touch.now
        trusted = touch != null
        wm = (touch ?: this).getSystemService(WindowManager::class.java)
        val size = dp(ORB)
        orbAt = window(size, size).apply {
            x = screen.width() - size + dp(TUCK)
            y = (screen.height() * 0.6f).toInt()
            if (before != null) { x = before.x; y = before.y }
        }
        orb = OrbView(this).also {
            it.contentDescription = "Glide. Tap to talk, hold to stop."
            it.setOnTouchListener(Drag())
            wm.addView(it, orbAt)
        }

        main = TextView(this).apply {
            setTextColor(0xFFEEF0FB.toInt()); textSize = 16.5f; setLineSpacing(0f, 1.12f); maxLines = 6; typeface = resources.getFont(R.font.instrument); fontVariationSettings = "'wght' 500"; ellipsize = TextUtils.TruncateAt.START
        }
        sub = TextView(this).apply { setTextColor(0xFFA9B0D3.toInt()); textSize = 13.5f; maxLines = 2; typeface = resources.getFont(R.font.instrument) }
        fun button(label: String, yes: Boolean) = TextView(this).apply {
            text = label; textSize = 16f; gravity = Gravity.CENTER; typeface = resources.getFont(R.font.instrument); fontVariationSettings = "'wght' 600"
            setTextColor(if (yes) 0xFF080B1C.toInt() else 0xFFEEF0FB.toInt())
            minWidth = dp(96); minHeight = dp(48)
            background = GradientDrawable().apply { cornerRadius = dp(24).toFloat(); setColor(if (yes) 0xFFEEF0FB.toInt() else 0x26FFFFFF) }
            setOnClickListener { app.session.answer(yes) }
        }
        choice = LinearLayout(this).apply {
            setPadding(0, dp(12), 0, dp(2))
            addView(button("Yes", true))
            addView(button("No", false), LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT).apply { marginStart = dp(10) })
        }
        card = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(19), dp(13), dp(19), dp(14))
            background = GradientDrawable().apply { colors = intArrayOf(0xF5181D3E.toInt(), 0xF50A0D20.toInt()); cornerRadius = dp(24).toFloat(); setStroke(dp(1), 0x33C8D0FF) }
            addView(main); addView(sub); addView(choice)
            visibility = View.GONE
            setOnClickListener { app.session.tap() }
        }
        cardAt = window(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT)
        wm.addView(card, cardAt)

        app.onLook = ::render
        app.onTouchChange = { removeViews(); addViews() }
        app.onLevel = { orb?.level = it }
        app.onAside = aside@{ away, area ->
            val c = card
            val over = area == null || Rect.intersects(area, Rect(orbAt.x, orbAt.y, orbAt.x + orbAt.width, orbAt.y + orbAt.height)) ||
                c?.visibility == View.VISIBLE && Rect.intersects(area, Rect(cardAt.x, cardAt.y, cardAt.x + c.width, cardAt.y + c.height))
            if (away && !over) return@aside false
            orb?.visibility = if (away) View.INVISIBLE else View.VISIBLE
            card?.alpha = if (away) 0f else 1f
            card?.let { if (away && it.visibility == View.VISIBLE) { it.visibility = View.INVISIBLE } else if (!away && it.visibility == View.INVISIBLE) it.visibility = View.VISIBLE }
            true
        }
        app.bubbleOn = true
        render(app.look)
    }

    private fun render(l: Look) {
        val o = orb ?: return
        val c = card ?: return
        o.mode = l.mode
        o.keepScreenOn = l.mode != Mode.Idle && l.mode != Mode.Problem   // long tasks need the screen
        o.removeCallbacks(hide)
        if (l.mode == Mode.Idle) {
            o.postDelayed(hide, 1500)
            return
        }
        if (l.mode == Mode.Problem) o.postDelayed(hide, 6000)
        main.text = l.text.takeLast(260)
        choice.visibility = if (l.mode == Mode.Asking) View.VISIBLE else View.GONE
        sub.text = l.detail
        sub.visibility = if (l.detail.isEmpty()) View.GONE else View.VISIBLE
        c.animate().cancel()
        if (c.visibility != View.VISIBLE) {
            c.visibility = View.VISIBLE
            c.alpha = 0f; c.scaleX = 0.92f; c.scaleY = 0.92f
        }
        c.animate().alpha(1f).scaleX(1f).scaleY(1f).setDuration(180).withEndAction(null)
        main.maxWidth = minOf(dp(300), screen.width() - dp(ORB + 60))
        placeCard()
    }

    /** Beside the bubble, on whichever side has room. */
    private fun placeCard() {
        val c = card ?: return
        c.measure(View.MeasureSpec.UNSPECIFIED, View.MeasureSpec.UNSPECIFIED)
        val w = c.measuredWidth
        val h = c.measuredHeight
        val left = orbAt.x + dp(ORB) / 2 > screen.width() / 2
        c.pivotX = if (left) w.toFloat() else 0f     // grow out of the bubble
        c.pivotY = h / 2f
        cardAt.x = if (left) orbAt.x - w + dp(6) else orbAt.x + dp(ORB) - dp(6)
        cardAt.y = (orbAt.y + (dp(ORB) - h) / 2).coerceIn(dp(40), maxOf(dp(40), screen.height() - h - dp(60)))
        wm.updateViewLayout(c, cardAt)
    }

    /** Tap, hold and drag. After a drag the bubble rests at the nearer edge. */
    private inner class Drag : View.OnTouchListener {
        private var downX = 0f; private var downY = 0f
        private var startX = 0; private var startY = 0
        private var moved = false; private var held = false
        private val slop = ViewConfiguration.get(this@BubbleService).scaledTouchSlop
        private val hold = Runnable {
            held = true
            orb?.performHapticFeedback(android.view.HapticFeedbackConstants.LONG_PRESS)
            app.session.stop()
        }

        @SuppressLint("ClickableViewAccessibility")   // OrbView.performClick handles accessibility clicks
        override fun onTouch(v: View, e: MotionEvent): Boolean {
            when (e.action) {
                MotionEvent.ACTION_DOWN -> {
                    app.touching = true
                    downX = e.rawX; downY = e.rawY; startX = orbAt.x; startY = orbAt.y
                    moved = false; held = false
                    v.postDelayed(hold, ViewConfiguration.getLongPressTimeout().toLong())
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = e.rawX - downX; val dy = e.rawY - downY
                    if (!moved && hypot(dx, dy) > slop) { moved = true; v.removeCallbacks(hold) }
                    if (moved) moveTo(startX + dx.toInt(), startY + dy.toInt())
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    app.touching = false
                    v.removeCallbacks(hold)
                    if (moved) moveTo(if (orbAt.x + v.width / 2 < screen.width() / 2) -dp(TUCK) else Int.MAX_VALUE / 2, orbAt.y)
                    else if (!held && e.action == MotionEvent.ACTION_UP) v.performClick()
                }
            }
            return true
        }
    }

    private fun moveTo(x: Int, y: Int) {
        val o = orb ?: return
        orbAt.x = x.coerceIn(-dp(TUCK), maxOf(0, screen.width() - dp(ORB) + dp(TUCK)))
        orbAt.y = y.coerceIn(dp(30), maxOf(dp(30), screen.height() - dp(ORB + 50)))
        wm.updateViewLayout(o, orbAt)
        if (card?.visibility == View.VISIBLE) placeCard()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        if (orb != null) moveTo(if (abs(orbAt.x) < dp(ORB)) -dp(TUCK) else Int.MAX_VALUE / 2, orbAt.y)
    }

    override fun onDestroy() {
        app.session.stop()
        app.onLook = null
        app.onLevel = null
        app.onAside = null
        app.onTouchChange = null
        app.bubbleOn = false
        removeViews()
        super.onDestroy()
    }

    companion object {
        private const val ORB = 88
        /** The window is bigger than the ball, to leave room for its glow. */
        private const val TUCK = 10
        private const val CLOSE = "close"
        fun start(ctx: Context) = ctx.startForegroundService(Intent(ctx, BubbleService::class.java))
        fun stop(ctx: Context) = ctx.stopService(Intent(ctx, BubbleService::class.java))
    }
}
