package io.github.siddhantkashyap.glide

import android.app.Application
import android.os.Handler
import android.os.Looper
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
import uniffi.glide_mobile.pair

/** One side of the conversation, for the screen. */
data class Line(val byUser: Boolean, val text: String)

/** Holds the one conversation, shared by the bubble and the app's screen. */
class GlideApp : Application() {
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
        private val core = PhoneActions(this@GlideApp).let { tools ->
            val l = c.laptop
            if (c.provider == Provider.Laptop && l != null) Assistant.onLaptop(Laptop(l.secret, l.id, l.name), tools, this)
            else Assistant(AiSettings(c.provider == Provider.Anthropic, c.baseUrl, c.model, c.key), tools, this)
        }
        override fun warm() = core.warm()
        override fun answer(question: Long, yes: Boolean) = core.answer(question.toULong(), yes)
        override fun ask(text: String) = core.ask(text).toLong()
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
