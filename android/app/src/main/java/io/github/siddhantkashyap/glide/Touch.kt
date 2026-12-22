package io.github.siddhantkashyap.glide

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.annotation.SuppressLint
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.SystemClock
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit

/** A node on the real screen. */
class RealNode(val info: AccessibilityNodeInfo) : UiNode {
    override val text get() = if (info.isPassword || info.isShowingHintText) "" else info.text?.toString().orEmpty()
    override val desc get() = info.contentDescription?.toString().orEmpty()
    override val hint get() = info.hintText?.toString().orEmpty()
    override val cls get() = info.className?.toString().orEmpty()
    override val viewId get() = info.viewIdResourceName.orEmpty()
    override val clickable get() = info.isClickable
    override val holdable get() = info.isLongClickable
    override val editable get() = info.isEditable
    override val scrollable get() = info.isScrollable
    override val checkable get() = info.isCheckable
    @Suppress("DEPRECATION")
    override val checked get() = info.isChecked
    override val selected get() = info.isSelected
    override val enabled get() = info.isEnabled
    override val password get() = info.isPassword
    override val visible get() = info.isVisibleToUser
    override val kids: List<RealNode> by lazy { (0 until info.childCount).mapNotNull { i -> info.getChild(i)?.let(::RealNode) } }
    val pkg get() = info.packageName?.toString().orEmpty()
    val bounds get() = Rect().also(info::getBoundsInScreen)
}

/**
 * Android's accessibility service: Glide's eyes and hands in other apps. It keeps nothing and
 * decides nothing; [Hands] does that. Events only tell it that the screen is still moving.
 */
@SuppressLint("AccessibilityPolicy")   // this version is not on Google Play; see the design spec
class Touch : AccessibilityService() {
    @Volatile private var moved = 0L

    override fun onServiceConnected() { now = this; on = true; changed() }
    private fun changed() { (application as GlideApp).onTouchChange?.invoke() }
    override fun onInterrupt() = Unit
    override fun onAccessibilityEvent(e: AccessibilityEvent) {
        if (e.packageName != packageName) moved = SystemClock.uptimeMillis()
    }
    override fun onUnbind(intent: android.content.Intent?): Boolean { gone(); return super.onUnbind(intent) }
    override fun onDestroy() { gone(); super.onDestroy() }
    private fun gone() { if (now === this) { now = null; on = false; changed() } }

    /** Waits until the screen has stopped changing, or long enough. */
    fun settle(least: Long = 350, most: Long = 2500) {
        val start = SystemClock.uptimeMillis()
        while (true) {
            val t = SystemClock.uptimeMillis()
            if (t - start >= most || t - start >= least && t - moved >= 300) return
            Thread.sleep(40)
        }
    }

    /** Forget cached content, so that the next look is a real one. */
    fun fresh() { if (Build.VERSION.SDK_INT >= 33) clearCache() }

    private fun gesture(path: Path, ms: Long): Boolean {
        val done = CompletableFuture<Boolean>()
        val g = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, ms)).build()
        val ok = dispatchGesture(g, object : GestureResultCallback() {
            override fun onCompleted(d: GestureDescription?) { done.complete(true) }
            override fun onCancelled(d: GestureDescription?) { done.complete(false) }
        }, null)
        return ok && runCatching { done.get(ms + 3000, TimeUnit.MILLISECONDS) }.getOrDefault(false)
    }

    fun tapAt(x: Float, y: Float, hold: Boolean) = gesture(Path().apply { moveTo(x, y) }, if (hold) 700 else 60)
    fun swipe(x1: Float, y1: Float, x2: Float, y2: Float) = gesture(Path().apply { moveTo(x1, y1); lineTo(x2, y2) }, 280)

    /** The screen as a picture, or the error code. */
    fun picture(): Result<Bitmap> {
        val done = CompletableFuture<Result<Bitmap>>()
        takeScreenshot(MAIN_SCREEN, { it.run() }, object : TakeScreenshotCallback {
            override fun onSuccess(s: ScreenshotResult) {
                val soft = s.hardwareBuffer.use { b -> Bitmap.wrapHardwareBuffer(b, s.colorSpace)?.copy(Bitmap.Config.ARGB_8888, false) }
                done.complete(if (soft != null) Result.success(soft) else Result.failure(Exception("0")))
            }
            override fun onFailure(code: Int) { done.complete(Result.failure(Exception("$code"))) }
        })
        return runCatching { done.get(5, TimeUnit.SECONDS) }.getOrElse { Result.failure(Exception("0")) }
    }

    companion object {
        private const val MAIN_SCREEN = 0
        @Volatile var now: Touch? = null
            private set
        /** For the app's own screens. */
        var on by mutableStateOf(false)
            private set
    }
}
