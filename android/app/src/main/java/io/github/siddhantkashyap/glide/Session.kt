package io.github.siddhantkashyap.glide

/** What the bubble shows. */
enum class Mode { Idle, Listening, Thinking, Speaking, Asking, Problem }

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
    /** The user is about to say something: get ready. */
    fun warm() = Unit
    fun answer(question: Long, yes: Boolean) = Unit
    fun interrupt(heard: String, stop: Boolean)
    fun reset()
}

sealed interface BrainEvent {
    data object Thinking : BrainEvent
    data class Activity(val text: String) : BrainEvent
    data class Sentence(val text: String) : BrainEvent
    /** A risky step waits for a yes or no. */
    data class Question(val id: Long, val text: String) : BrainEvent
    data class QuestionOver(val id: Long) : BrainEvent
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
    /** The request being worked on, or 0. Tools read it from other threads. */
    @Volatile var turn = 0L
        private set
    private var replying = false          // the AI has not finished this turn
    private var reply = ""
    private var question: BrainEvent.Question? = null
    private var onAnswer: ((Boolean) -> Unit)? = null   // for a question from the phone itself
    private var unclear = false           // the answer was not a yes or a no, once
    private var listenId = 0              // makes late callbacks from an old recording harmless

    var look = Look()
        private set

    init {
        voice.onQuiet = {
            if (question != null) { if (look.mode == Mode.Asking && !answering) listenForAnswer() }
            else if (!replying && look.mode == Mode.Speaking) set(Mode.Idle)
        }
    }

    private fun set(mode: Mode, text: String = "", detail: String = "") {
        look = Look(mode, text, detail)
        show(look)
    }

    /** The microphone is open for a yes or no. */
    private var answering = false

    /** The Yes and No buttons. */
    fun answer(yes: Boolean) {
        val q = question ?: return
        val local = onAnswer
        onAnswer = null
        closeQuestion()
        if (local != null) local(yes) else brain()?.answer(q.id, yes)
        said(true, if (yes) "Yes" else "No")
        set(Mode.Thinking, if (yes) "Yes" else "No", "Thinking…")
    }

    /** A question from the phone itself, about a step the AI wants to take there. */
    fun ask(text: String, reply: (Boolean) -> Unit): Long {
        if (turn == 0L) { reply(false); return 0 }
        val id = --localId
        onBrain(turn, BrainEvent.Question(id, text))
        onAnswer = reply
        return id
    }
    private var localId = 0L

    /** Nobody answered in time. */
    fun expire(id: Long) { if (question?.id == id) onBrain(turn, BrainEvent.QuestionOver(id)) }

    private fun closeQuestion() {
        onAnswer?.let { onAnswer = null; it(false) }
        question = null
        unclear = false
        if (answering) { answering = false; listenId++; ears.cancel() }
        voice.stop()
    }

    private fun listenForAnswer() {
        val q = question ?: return
        val id = ++listenId
        answering = true
        val silent = { if (id == listenId) { listenId++; answering = false } }   // the buttons still work
        ears.start(
            onPartial = {},
            onLevel = { if (id == listenId) level(it) },
            onResult = {
                if (id == listenId) {
                    silent()
                    val yes = yesOrNo(it)
                    when {
                        yes != null -> answer(yes)
                        it.isNotBlank() && !unclear -> { unclear = true; set(Mode.Asking, q.text, "Say yes or no"); voice.say("Please say yes or no.") }
                    }
                }
            },
            onProblem = { silent() },
        )
    }

    /** A tap on the bubble: talk, finish talking, or cut in. */
    fun tap() {
        when (look.mode) {
            // Hear the question no further; take the answer now.
            Mode.Asking -> if (answering) ears.finish() else { voice.stop(); listenForAnswer() }
            Mode.Listening -> ears.finish()
            Mode.Thinking, Mode.Speaking -> { cutOff(stop = false); listen() }
            Mode.Idle, Mode.Problem -> listen()
        }
    }

    /** Long press: stop everything. */
    fun stop() {
        listenId++
        ears.cancel()
        if (look.mode == Mode.Thinking || look.mode == Mode.Speaking || question != null) cutOff(stop = true)
        set(Mode.Idle)
    }

    /** Typed instead of spoken. */
    fun type(text: String) {
        if (text.isBlank()) return
        question?.let { yesOrNo(text) }?.let { return answer(it) }
        listenId++
        ears.cancel()
        if (look.mode == Mode.Thinking || look.mode == Mode.Speaking || question != null) cutOff(stop = false)
        send(text.trim())
    }

    private fun listen() {
        val b = brain() ?: return set(Mode.Problem, NO_AI)
        b.warm()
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

    /** Stopping also answers an open question with no. */
    private fun cutOff(stop: Boolean) {
        onAnswer?.let { onAnswer = null; it(false) } ?: question?.let { brain()?.answer(it.id, false) }
        question = null
        unclear = false
        answering = false
        val heard = voice.stop()
        replying = false
        turn = 0
        brain()?.interrupt(heard, stop)
    }

    fun onBrain(from: Long, e: BrainEvent) {
        if (from != turn) return
        when (e) {
            BrainEvent.Thinking -> Unit
            is BrainEvent.Activity -> if (question == null) set(look.mode, look.text, e.text)
            is BrainEvent.Question -> {
                closeQuestion()
                question = e
                said(false, e.text)
                set(Mode.Asking, e.text, "Say yes or no")
                voice.say(e.text)
                if (!voice.busy) listenForAnswer()       // no speech on this phone
            }
            is BrainEvent.QuestionOver -> if (question?.id == e.id) {
                closeQuestion()
                set(Mode.Thinking, "No answer, so I won't", "Thinking…")
            }
            is BrainEvent.Sentence -> {
                reply = "$reply ${e.text}".trim()
                said(false, e.text)
                voice.say(e.text)
                set(Mode.Speaking, reply)
            }
            BrainEvent.Done -> {
                replying = false
                turn = 0
                if (question != null) closeQuestion()
                if (!voice.busy) set(Mode.Idle)
            }
            is BrainEvent.Failed -> {
                replying = false
                turn = 0
                if (question != null) closeQuestion()
                set(Mode.Problem, e.message)
            }
        }
    }

    companion object {
        const val NO_AI = "Open the Glide app and choose its brain first."

        private val YES = setOf("yes", "yeah", "yep", "yup", "sure", "ok", "okay", "confirm", "proceed")
        private val YES_ALL = setOf("do it", "go ahead", "please do", "go for it", "of course")
        private val NO = setOf("no", "nope", "nah", "cancel", "stop", "don't", "dont", "never", "wait", "not")

        /** Null when it is neither. "No" wins over "yes" ("yes, no wait"). */
        fun yesOrNo(text: String): Boolean? {
            val t = text.lowercase().replace('’', '\'').map { if (it.isLetter() || it == '\'') it else ' ' }.joinToString("").trim()
            val words = t.split(Regex(" +"))
            return when {
                words.any { it in NO } -> false
                words.any { it in YES } || YES_ALL.any { t.startsWith(it) } -> true
                else -> null
            }
        }

        private val STOP = setOf("stop", "stop it", "stop that", "cancel", "never mind", "nevermind", "be quiet", "shut up")

        fun isStop(text: String) =
            text.lowercase().filter { it.isLetter() || it == ' ' }.trim().removePrefix("glide ").removePrefix("jarvis ") in STOP
    }
}
