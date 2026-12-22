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
import uniffi.glide_mobile.Listener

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
            brain = if (c.ready) RustBrain(c) else null
            brainConfig = c
        }
        return brain
    }

    private inner class RustBrain(c: AiConfig) : Brain, Listener {
        private val core = Assistant(AiSettings(c.provider == Provider.Anthropic, c.baseUrl, c.model, c.key), PhoneActions(this@GlideApp), this)
        override fun ask(text: String) = core.ask(text).toLong()
        override fun interrupt(heard: String, stop: Boolean) = core.interrupt(heard, stop)
        override fun reset() = core.reset()

        override fun onEvent(turn: ULong, event: Event) {
            val e = when (event) {
                is Event.Thinking -> BrainEvent.Thinking
                is Event.Activity -> BrainEvent.Activity(event.text)
                is Event.Sentence -> BrainEvent.Sentence(event.text)
                is Event.Done -> BrainEvent.Done
                is Event.Failed -> BrainEvent.Failed(event.message)
            }
            main.post { if (brain === this) session.onBrain(turn.toLong(), e) }
        }
    }
}
