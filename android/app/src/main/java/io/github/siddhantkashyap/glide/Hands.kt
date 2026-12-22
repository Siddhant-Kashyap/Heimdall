package io.github.siddhantkashyap.glide

import android.accessibilityservice.AccessibilityService
import android.app.KeyguardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.util.Base64
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityNodeInfo.AccessibilityAction
import android.view.accessibility.AccessibilityWindowInfo
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.Locale

/** A tool that could not, or may not, do its job. The message is for the AI. */
class Refused(message: String) : Exception(message)

class Shown(val text: String, val image: String? = null)

/** What [Hands] needs from the rest of the app. */
interface Owner {
    /** Asks the user, out loud and on screen. Blocks. False means no, or no answer. */
    fun ask(question: String): Boolean
    /** Runs [block], with Glide's own bubble out of the way if it covers any of [area]. */
    fun <T> aside(area: Rect?, block: () -> T): T
    /** Throws [Refused] once the user has stopped the request or started another. Waits while a finger is on the bubble. */
    fun check()
}

/** Carries out the AI's steps inside other apps, under the rules in [Risk]. */
class Hands(private val ctx: Context, private val me: Owner) {
    private var latest = Reading("", emptyMap(), 1)
    private var front = ""            // the app in front at the latest reading
    private var frontName = ""
    private var typed = ""
    private var shot: Shot? = null
    /** Apps that don't name their buttons, where the user said yes for this request. */
    private val blind = mutableSetOf<String>()

    private class Shot(val scale: Float, val at: Long)

    /** A new request from the user. */
    fun begin() { typed = ""; blind.clear(); shot = null }

    private fun touch() = Touch.now ?: throw Refused(
        if (!(ctx.applicationContext as GlideApp).canUseApps) "This version of Glide can't see or tap in other apps. Open the right app and tell the user what to do there. The full version can do it; Glide's settings say how to get it."
        else "Screen control is off, so Glide can't see or tap in other apps yet. The user can turn it on in the Glide app: Settings, then Use my apps.",
    )

    fun run(name: String, a: JSONObject): Shown {
        val t = touch()
        if (!ctx.getSystemService(PowerManager::class.java).isInteractive || ctx.getSystemService(KeyguardManager::class.java).isKeyguardLocked)
            throw Refused("The phone is locked. The user must unlock it first.")
        return when (name) {
            "read_screen" -> Shown(look(t))
            "wait" -> { Thread.sleep(a.getInt("seconds").coerceIn(1, 15) * 1000L); me.check(); Shown(look(t)) }
            "tap" -> tap(t, a.getInt("element"), a.optBoolean("hold"))
            "type_text" -> type(t, a.getString("text"), if (a.isNull("element")) null else a.getInt("element"), a.optBoolean("add"), a.optBoolean("enter"))
            "scroll" -> scroll(t, a.getString("direction"), if (a.isNull("element")) null else a.getInt("element"))
            "go" -> go(t, a.getString("to"))
            "screenshot" -> screenshot(t)
            "tap_at" -> tapAt(t, a.getDouble("x").toFloat(), a.getDouble("y").toFloat(), a.optString("what"))
            else -> throw Refused("There is no tool called $name.")
        }
    }

    // ---- looking

    private fun appName(pkg: String) = runCatching { ctx.packageManager.run { getApplicationLabel(getApplicationInfo(pkg, 0)).toString() } }.getOrDefault(pkg)

    /** The windows the user can see, front first. */
    private fun roots(t: Touch): List<RealNode> {
        t.fresh()
        val full = ctx.resources.displayMetrics.run { widthPixels.toLong() * heightPixels }
        val out = mutableListOf<RealNode>()
        keyboard = false
        for (w in t.windows.sortedByDescending { it.layer }) {
            if (w.type == AccessibilityWindowInfo.TYPE_INPUT_METHOD) { keyboard = true; continue }
            if (w.type != AccessibilityWindowInfo.TYPE_APPLICATION && w.type != AccessibilityWindowInfo.TYPE_SYSTEM) continue
            val area = Rect().also(w::getBoundsInScreen).run { width().toLong() * height() }
            // Bars, bubbles and other small system windows are not what the user means by "the screen".
            if (w.type == AccessibilityWindowInfo.TYPE_SYSTEM && area < full / 6) continue
            val root = w.root?.let(::RealNode) ?: continue
            if (root.pkg == ctx.packageName && w.type == AccessibilityWindowInfo.TYPE_SYSTEM) continue
            out += root
            if (out.size == 3 || area > full * 6 / 10) break
        }
        if (out.isEmpty()) t.rootInActiveWindow?.let(::RealNode)?.takeIf { it.pkg != ctx.packageName }?.let { out += it }
        return out
    }
    private var keyboard = false

    private fun look(t: Touch): String {
        var r = Reading("", emptyMap(), latest.nextId)
        for (attempt in 1..4) {
            val roots = roots(t)
            front = roots.firstOrNull()?.pkg.orEmpty()
            frontName = appName(front)
            if (front == ctx.packageName) {
                latest = Reading("", emptyMap(), latest.nextId)
                return "Glide's own window is on the screen. Open the app you need."
            }
            r = readNodes(roots, if (latest.nextId > 5000) 1 else latest.nextId)
            if (r.text.isNotBlank()) break
            Thread.sleep(500)     // still loading
            me.check()
        }
        latest = r
        if (r.text.isBlank()) return "On screen: $frontName. The app shows no readable text. Try screenshot."
        return "On screen: $frontName${if (keyboard) " (keyboard open)" else ""}\n${r.text}"
    }

    private fun after(t: Touch, done: String): Shown {
        t.settle()
        me.check()
        return Shown("$done\n\n${look(t)}")
    }

    /** The element, if it is still what the AI thinks it is. */
    private fun find(t: Touch, id: Int, exact: Boolean): Pair<Element, RealNode> {
        val e = latest.elements[id] ?: throw Refused("$id is not on the latest screen, so nothing was done.\n\n${look(t)}")
        val old = e.node as RealNode
        t.fresh()
        val now = if (old.info.refresh() && old.info.isVisibleToUser) RealNode(old.info) else null
        fun same(a: String, b: String) = a == b || !exact && a.filterNot(Char::isDigit) == b.filterNot(Char::isDigit)
        if (now == null || e.label.isNotEmpty() && !same(labelOf(now), e.label)) throw Refused("The screen changed first, so nothing was done.\n\n${look(t)}")
        if (!now.enabled) throw Refused("\"${e.label}\" is disabled right now.")
        return e to now
    }

    private val english get() = ctx.resources.configuration.locales[0].language == "en"

    private fun allow(v: Verdict, question: () -> String): Boolean {
        when (v) {
            Verdict.Go -> return false
            is Verdict.Never -> throw Refused(v.why)
            Verdict.Ask -> if (!me.ask(question())) { me.check(); throw Refused("The user did not say yes, so this was not done. Don't try it another way.") }
        }
        me.check()
        return true
    }

    private fun question(label: String, hold: Boolean = false): String {
        val what = if (label.isBlank()) "a button that has no name" else "“${label.take(80)}”"
        return "${if (hold) "Press and hold" else "Tap"} $what in $frontName?" + if (typed.isNotBlank()) " I typed: “${typed.take(200)}”" else ""
    }

    private fun near(x: Float, y: Float) = Rect(x.toInt() - 20, y.toInt() - 20, x.toInt() + 20, y.toInt() + 20)

    // ---- acting

    private fun tap(t: Touch, id: Int, hold: Boolean): Shown {
        var (e, n) = find(t, id, exact = false)
        // The words on the button right now, not those from before.
        val label = labelOf(n)
        if (allow(Risk.press(label, n.isButton, n.pkg, latest.text, english)) { question(label, hold) }) {
            val again = find(t, id, exact = true)
            if (labelOf(again.second) != label) throw Refused("The screen changed while the user was answering, so nothing was done.\n\n${look(t)}")
            n = again.second
        }
        me.check()
        val did = if (hold) n.info.performAction(AccessibilityNodeInfo.ACTION_LONG_CLICK) else n.clickable && n.info.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        if (!did) {
            val b = n.bounds
            if (b.isEmpty || !me.aside(near(b.exactCenterX(), b.exactCenterY())) { t.tapAt(b.exactCenterX(), b.exactCenterY(), hold) }) throw Refused("The tap did not go through.")
        }
        return after(t, "Tapped ${if (e.label.isEmpty()) "it" else "\"${e.label.take(80)}\""}.")
    }

    private fun type(t: Touch, text: String, id: Int?, add: Boolean, enter: Boolean): Shown {
        val n = if (id != null) find(t, id, exact = false).second
        else t.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.let(::RealNode) ?: throw Refused("No text field is in use. Give the field's number.")
        if (!n.editable) throw Refused("That is not a text field. If tapping it opens one, tap it first.")
        val label = labelOf(n)
        if (id == null) roots(t).firstOrNull()?.let { front = it.pkg; frontName = appName(front) }
        allow(Risk.type(label, n.password, text, n.pkg, latest.text)) { "" }
        if (!n.info.isFocused && !n.info.performAction(AccessibilityNodeInfo.ACTION_CLICK)) n.info.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
        val all = if (add) n.text + text else text
        me.check()
        if (!n.info.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, all) }))
            throw Refused("This field does not accept text from Glide.\n\n${look(t)}")
        typed = all
        t.settle(200, 1200)
        if (!enter) return after(t, "Typed it.")
        me.check()
        allow(Risk.enter(label, n.viewId)) { "Press Enter in $frontName? I typed: “${typed.take(200)}”" }
        n.info.refresh()
        if (n.text != all) throw Refused("The text in the field changed, so Enter was not pressed.\n\n${look(t)}")
        if (!n.info.performAction(AccessibilityAction.ACTION_IME_ENTER.id)) return after(t, "Typed it, but this field has no Enter key. Use a button on the screen.")
        return after(t, "Typed it and pressed Enter.")
    }

    private fun scroll(t: Touch, dir: String, id: Int?): Shown {
        if (dir !in setOf("down", "up", "left", "right")) throw Refused("Unknown direction.")
        val chosen = id?.let { latest.elements[it]?.node as RealNode? ?: throw Refused("$it is from an older screen; nothing was scrolled.\n\n${look(t)}") }
        val before = look(t).substringAfter('\n').replace(Regex("\\[\\d+]"), "")
        val sideways = dir == "left" || dir == "right"
        val n = chosen ?: latest.elements.values.map { it.node as RealNode }.filter { it.scrollable }.maxByOrNull { it.bounds.run { width().toLong() * height() } }
        val place = Risk.place(front, latest.text)
        if (place is Verdict.Never) throw Refused(place.why)
        val able = n?.info?.actionList?.map { it.id }.orEmpty().toSet()
        val wanted = when (dir) {
            "down" -> listOf(AccessibilityAction.ACTION_SCROLL_DOWN, AccessibilityAction.ACTION_PAGE_DOWN, AccessibilityAction.ACTION_SCROLL_FORWARD)
            "up" -> listOf(AccessibilityAction.ACTION_SCROLL_UP, AccessibilityAction.ACTION_PAGE_UP, AccessibilityAction.ACTION_SCROLL_BACKWARD)
            "right" -> listOf(AccessibilityAction.ACTION_SCROLL_RIGHT, AccessibilityAction.ACTION_PAGE_RIGHT)
            else -> listOf(AccessibilityAction.ACTION_SCROLL_LEFT, AccessibilityAction.ACTION_PAGE_LEFT)
        }
        me.check()
        val did = wanted.any { it.id in able && n!!.info.performAction(it.id) }
        if (!did) {
            val m = ctx.resources.displayMetrics
            val b = n?.bounds?.takeIf { !it.isEmpty } ?: Rect(0, m.heightPixels / 6, m.widthPixels, m.heightPixels * 5 / 6)
            // A sideways swipe on a row or slider can archive, delete or pay.
            if (sideways && n != null && !n.scrollable) allow(Verdict.Ask) { "Swipe $dir on “${labelOf(n).take(80)}” in $frontName?" }
            val (x, y) = b.exactCenterX() to b.exactCenterY()
            val dx = b.width() * 0.32f; val dy = b.height() * 0.3f
            me.aside(Rect((x - dx).toInt(), (y - dy).toInt(), (x + dx).toInt(), (y + dy).toInt()).apply { if (sideways) { top = y.toInt() - 20; bottom = y.toInt() + 20 } else { left = x.toInt() - 20; right = x.toInt() + 20 } }) {
                when (dir) {
                    "down" -> t.swipe(x, y + dy, x, y - dy)
                    "up" -> t.swipe(x, y - dy, x, y + dy)
                    "right" -> t.swipe(x + dx, y, x - dx, y)
                    else -> t.swipe(x - dx, y, x + dx, y)
                }
            }
        }
        val r = after(t, "Scrolled $dir.")
        val now = r.text.substringAfter("\n\n").substringAfter('\n').replace(Regex("\\[\\d+]"), "")
        return if (now == before) Shown(r.text.replaceFirst("Scrolled $dir.", "Nothing moved: this is probably the end.")) else r
    }

    private fun go(t: Touch, to: String): Shown {
        val ok = t.performGlobalAction(
            when (to) {
                "back" -> AccessibilityService.GLOBAL_ACTION_BACK
                "home" -> AccessibilityService.GLOBAL_ACTION_HOME
                "recent_apps" -> AccessibilityService.GLOBAL_ACTION_RECENTS
                "notifications" -> AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS
                "quick_settings" -> AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS
                else -> throw Refused("Unknown place.")
            },
        )
        if (!ok) throw Refused("The phone did not do that.")
        return after(t, "Done.")
    }

    private fun screenshot(t: Touch): Shown {
        look(t)
        if (front == ctx.packageName) throw Refused("Glide's own window is on the screen. Open the app you need.")
        var r = me.aside(null) { t.picture() }
        if (r.exceptionOrNull()?.message == "${AccessibilityService.ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT}") { Thread.sleep(1100); me.check(); r = me.aside(null) { t.picture() } }
        val full = r.getOrElse {
            throw Refused(if (Build.VERSION.SDK_INT >= 34 && it.message == "${AccessibilityService.ERROR_TAKE_SCREENSHOT_SECURE_WINDOW}") "This app does not allow pictures of its screen." else "The picture did not work.")
        }
        val scale = minOf(1f, 1280f / maxOf(full.width, full.height))
        val small = Bitmap.createScaledBitmap(full, (full.width * scale).toInt(), (full.height * scale).toInt(), true)
        val jpg = ByteArrayOutputStream().also { small.compress(Bitmap.CompressFormat.JPEG, 72, it) }.toByteArray()
        shot = Shot(scale, SystemClock.uptimeMillis())
        return Shown("The screen, ${small.width}x${small.height}. An all-black picture means the app does not allow pictures.", Base64.encodeToString(jpg, Base64.NO_WRAP))
    }

    private fun tapAt(t: Touch, px: Float, py: Float, what: String): Shown {
        val s = shot?.takeIf { SystemClock.uptimeMillis() - it.at < 90_000 } ?: throw Refused("Take a new screenshot first.")
        val x = px / s.scale; val y = py / s.scale
        look(t)
        // What the app itself says is there counts for more than what the AI says.
        val hit = latest.elements.values.filter { (it.node as RealNode).run { !scrollable && bounds.contains(x.toInt(), y.toInt()) } }
            .minByOrNull { (it.node as RealNode).bounds.run { width().toLong() * height() } }
        val n = hit?.node as RealNode?
        val name = hit?.label.orEmpty()
        val pkg = n?.pkg ?: front
        val real = Risk.press(name, name.isNotEmpty() && n?.isButton == true, pkg, latest.text, english)
        val told = Risk.press(what, false, pkg, latest.text, true)
        val v = listOf(real, told).run { firstOrNull { it is Verdict.Never } ?: firstOrNull { it == Verdict.Ask } ?: Verdict.Go }
        var asked = allow(v) { question(name.ifEmpty { what }) }
        if (!asked && name.isEmpty() && pkg !in blind) {
            asked = allow(Verdict.Ask) { "$frontName doesn't tell me what its buttons do. May I tap in it for this request?" }
            blind += pkg
        }
        if (asked) {
            look(t)
            if (pkg != front || n != null && !(n.info.refresh() && labelOf(n) == name)) throw Refused("The screen changed while the user was answering, so nothing was done.\n\n${look(t)}")
        }
        if (!me.aside(near(x, y)) { t.tapAt(x, y, false) }) throw Refused("The tap did not go through.")
        return after(t, "Tapped there. The screenshot is out of date now.").also { shot = null }
    }
}
