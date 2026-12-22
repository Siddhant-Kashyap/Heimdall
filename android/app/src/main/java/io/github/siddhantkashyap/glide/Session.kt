package io.github.siddhantkashyap.glide

/** What the bubble shows. */
enum class Mode { Idle, Listening, Thinking, Speaking, Problem }

data class Look(val mode: Mode = Mode.Idle, val text: String = "", val detail: String = "")

/** Turns speech into text. All callbacks arrive on the session's thread. */
interface Ears {
    fun start(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onResult: (String) -> Unit, onProblem: (String) -> Unit)
    /** Stop listening and use what was said so far. */
    fun finish()
    fun cancel()
}

/** Speaks sentences in order. */
interface Voice {
    fun say(sentence: String)
    /** Goes quiet and returns what was actually spoken since the last [stop]. */
    fun stop(): String
    val busy: Boolean
    var onQuiet: () -> Unit
}

/** The AI. Implemented by the Rust core. */
interface Brain {
    fun ask(text: String): Long
    fun interrupt(heard: String, stop: Boolean)
    fun reset()
}

sealed interface BrainEvent {
    data object Thinking : BrainEvent
    data class Activity(val text: String) : BrainEvent
    data class Sentence(val text: String) : BrainEvent
    data object Done : BrainEvent
    data class Failed(val message: String) : BrainEvent
}

/**
 * One conversation: idle → listening → thinking → speaking → idle.
 * Not thread-safe: call it from one thread only (the main thread in the app).
 */
class Session(
    private val ears: Ears,
    private val voice: Voice,
    private val brain: () -> Brain?,
    private val show: (Look) -> Unit,
    private val level: (Float) -> Unit = {},
    /** The conversation as it happens: whole requests, and replies one sentence at a time. */
    private val said: (byUser: Boolean, text: String) -> Unit = { _, _ -> },
) {
    private var turn = 0L
    private var replying = false          // the AI has not finished this turn
    private var reply = ""
    private var listenId = 0              // makes late callbacks from an old recording harmless

    var look = Look()
        private set

    init {
        voice.onQuiet = { if (!replying && look.mode == Mode.Speaking) set(Mode.Idle) }
    }

    private fun set(mode: Mode, text: String = "", detail: String = "") {
        look = Look(mode, text, detail)
        show(look)
    }

    /** A tap on the bubble: talk, finish talking, or cut in. */
    fun tap() {
        when (look.mode) {
            Mode.Listening -> ears.finish()
            Mode.Thinking, Mode.Speaking -> { cutOff(stop = false); listen() }
            Mode.Idle, Mode.Problem -> listen()
        }
    }

    /** Long press: stop everything. */
    fun stop() {
        listenId++
        ears.cancel()
        if (look.mode == Mode.Thinking || look.mode == Mode.Speaking) cutOff(stop = true)
        set(Mode.Idle)
    }

    /** Typed instead of spoken. */
    fun type(text: String) {
        if (text.isBlank()) return
        listenId++
        ears.cancel()
        if (look.mode == Mode.Thinking || look.mode == Mode.Speaking) cutOff(stop = false)
        send(text.trim())
    }

    private fun listen() {
        if (brain() == null) return set(Mode.Problem, NO_AI)
        voice.stop()                      // an error can leave it talking
        val id = ++listenId
        set(Mode.Listening, "Listening…")
        ears.start(
            onPartial = { if (id == listenId && it.isNotBlank()) set(Mode.Listening, it) },
            onLevel = { if (id == listenId) level(it) },
            onResult = { if (id == listenId) heard(it) },
            onProblem = { if (id == listenId) { listenId++; set(Mode.Problem, it) } },
        )
    }

    private fun heard(text: String) {
        listenId++
        when {
            text.isBlank() -> set(Mode.Idle)
            isStop(text) -> { brain()?.interrupt("", true); set(Mode.Idle) }
            else -> send(text.trim())
        }
    }

    private fun send(text: String) {
        val b = brain() ?: return set(Mode.Problem, NO_AI)
        voice.stop()                      // forget what was spoken before this turn
        reply = ""
        replying = true
        said(true, text)
        set(Mode.Thinking, "“$text”", "Thinking…")
        turn = b.ask(text)
    }

    private fun cutOff(stop: Boolean) {
        val heard = voice.stop()
        replying = false
        turn = 0
        brain()?.interrupt(heard, stop)
    }

    fun onBrain(from: Long, e: BrainEvent) {
        if (from != turn) return
        when (e) {
            BrainEvent.Thinking -> Unit
            is BrainEvent.Activity -> set(look.mode, look.text, e.text)
            is BrainEvent.Sentence -> {
                reply = "$reply ${e.text}".trim()
                said(false, e.text)
                voice.say(e.text)
                set(Mode.Speaking, reply)
            }
            BrainEvent.Done -> {
                replying = false
                if (!voice.busy) set(Mode.Idle)
            }
            is BrainEvent.Failed -> {
                replying = false
                set(Mode.Problem, e.message)
            }
        }
    }

    companion object {
        const val NO_AI = "Add an API key in the Glide app first."

        private val STOP = setOf("stop", "stop it", "stop that", "cancel", "never mind", "nevermind", "be quiet", "shut up")

        fun isStop(text: String) =
            text.lowercase().filter { it.isLetter() || it == ' ' }.trim().removePrefix("glide ").removePrefix("jarvis ") in STOP
    }
}
