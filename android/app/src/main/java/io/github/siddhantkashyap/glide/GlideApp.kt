package io.github.siddhantkashyap.glide

import android.accessibilityservice.AccessibilityService
import android.app.Application
import android.content.Intent
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import uniffi.glide_mobile.AiSettings
import uniffi.glide_mobile.Assistant
import uniffi.glide_mobile.Event
import uniffi.glide_mobile.Laptop
import uniffi.glide_mobile.Listener
import uniffi.glide_mobile.PhoneTools
import uniffi.glide_mobile.ToolReply
import uniffi.glide_mobile.pair
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

/** One side of the conversation, for the screen. */
data class Line(val byUser: Boolean, val text: String)

/** Holds the one conversation, shared by the bubble and the app's screen. */
class GlideApp : Application(), Owner {
    private val main = Handler(Looper.getMainLooper())
    lateinit var store: AiStore
        private set
    lateinit var session: Session
        private set

    var look by mutableStateOf(Look())
        private set
    var micLevel by mutableFloatStateOf(0f)
        private set
    /** Kept in memory only; gone when the app is closed. */
    val lines = mutableStateListOf<Line>()
    var bubbleOn by mutableStateOf(false)
    /** The bubble, while it is on screen. */
    var onLook: ((Look) -> Unit)? = null
    var onLevel: ((Float) -> Unit)? = null
    /** Shows or hides the bubble for a moment. Hides it only if it covers part of the area; says whether it did. */
    var onAside: ((Boolean, Rect?) -> Boolean)? = null
    /** A finger is on the bubble: the user may be about to stop Glide, so do nothing. */
    @Volatile var touching = false
    /** Only the full version declares the accessibility service. */
    val canUseApps by lazy {
        packageManager.queryIntentServices(Intent(AccessibilityService.SERVICE_INTERFACE).setPackage(packageName), 0).isNotEmpty()
    }
    /** Screen control was turned on or off. */
    var onTouchChange: (() -> Unit)? = null
    private val tools by lazy { PhoneActions(this, this) }
    /** The request whose tools are running. Set on their thread. */
    private val serving = ThreadLocal<Long>()
    @Volatile private var fresh = true

    // ---- For tools, on their own thread

    /** Waits for the main thread. */
    private fun <T> onMain(block: () -> T): T {
        val r = CompletableFuture<T>()
        main.post { runCatching(block).fold(r::complete, r::completeExceptionally) }
        return r.get(5, TimeUnit.SECONDS)
    }

    override fun check() {
        val since = SystemClock.uptimeMillis()
        while (touching && SystemClock.uptimeMillis() - since < 20_000) Thread.sleep(20)
        if (session.turn == 0L || serving.get().let { it != null && it != session.turn }) throw Refused("The user stopped this.")
    }

    override fun ask(question: String): Boolean {
        val r = CompletableFuture<Boolean>()
        val id = onMain { session.ask(question) { r.complete(it) } }
        return try {
            r.get(45, TimeUnit.SECONDS)
        } catch (_: TimeoutException) {
            onMain { session.expire(id) }
            false
        }
    }

    override fun <T> aside(area: Rect?, block: () -> T): T {
        val hide = onAside ?: return block()
        check()
        if (!onMain { hide(true, area) }) return block()
        Thread.sleep(90)       // until it is really gone from the screen
        try { return block() } finally { main.post { hide(false, null) } }
    }

    /** Ties each tool call to the request it belongs to. */
    private val toolsForTurn = object : PhoneTools {
        override fun run(name: String, argsJson: String): ToolReply {
            serving.set(session.turn)
            if (fresh) { fresh = false; tools.begin() }
            try { return tools.run(name, argsJson) } finally { serving.remove() }
        }
    }

    private var brain: Brain? = null
    private var brainConfig: AiConfig? = null

    override fun onCreate() {
        super.onCreate()
        store = AiStore(this)
        session = Session(AndroidEars(this), AndroidVoice(this), ::currentBrain, { look = it; onLook?.invoke(it) }, { micLevel = it; onLevel?.invoke(it) }, ::addLine)
    }

    private fun addLine(byUser: Boolean, text: String) {
        val last = lines.lastOrNull()
        if (!byUser && last != null && !last.byUser) lines[lines.lastIndex] = Line(false, "${last.text} $text")
        else lines += Line(byUser, text)
    }

    /** Blocks until the laptop's user has answered. */
    fun pair(words: String): PairedLaptop {
        val name = android.provider.Settings.Global.getString(contentResolver, android.provider.Settings.Global.DEVICE_NAME) ?: android.os.Build.MODEL
        return pair(words, name).let { PairedLaptop(it.secret, it.id, it.name) }
    }

    fun forget() {
        session.stop()
        brain?.reset()
        lines.clear()
    }

    /** The AI for the current settings, or null if they are incomplete. */
    private fun currentBrain(): Brain? {
        val c = store.load()
        if (c != brainConfig) {
            brain?.interrupt("", true)
            // A damaged pairing counts as none; the settings screen offers to pair again.
            brain = if (c.ready) runCatching { RustBrain(c) }.getOrNull() else null
            brainConfig = c
        }
        return brain
    }

    private inner class RustBrain(c: AiConfig) : Brain, Listener {
        private val core = toolsForTurn.let { tools ->
            val l = c.laptop
            if (c.provider == Provider.Laptop && l != null) Assistant.onLaptop(Laptop(l.secret, l.id, l.name), tools, this)
            else Assistant(AiSettings(c.provider == Provider.Anthropic, c.baseUrl, c.model, c.key), tools, this)
        }
        override fun warm() = core.warm()
        override fun answer(question: Long, yes: Boolean) = core.answer(question.toULong(), yes)
        override fun ask(text: String): Long { fresh = true; return core.ask(text).toLong() }
        override fun interrupt(heard: String, stop: Boolean) = core.interrupt(heard, stop)
        override fun reset() = core.reset()

        override fun onEvent(turn: ULong, event: Event) {
            val e = when (event) {
                is Event.Thinking -> BrainEvent.Thinking
                is Event.Activity -> BrainEvent.Activity(event.text)
                is Event.Sentence -> BrainEvent.Sentence(event.text)
                is Event.Question -> BrainEvent.Question(event.id.toLong(), event.text)
                is Event.QuestionOver -> BrainEvent.QuestionOver(event.id.toLong())
                is Event.Done -> BrainEvent.Done
                is Event.Failed -> BrainEvent.Failed(event.message)
            }
            main.post { if (brain === this) session.onBrain(turn.toLong(), e) }
        }
    }
}
