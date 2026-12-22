package io.github.siddhantkashyap.glide

import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import java.util.Locale

/** Android's speech recognizer: on the phone itself when it can, otherwise the system's. Main thread only. */
class AndroidEars(private val ctx: Context) : Ears {
    private var rec: SpeechRecognizer? = null
    private var localFailed = false

    override fun start(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onResult: (String) -> Unit, onProblem: (String) -> Unit) {
        cancel()
        val local = !localFailed && SpeechRecognizer.isOnDeviceRecognitionAvailable(ctx)
        if (!local && !SpeechRecognizer.isRecognitionAvailable(ctx))
            return onProblem("This phone has no speech recognition. Install or update the Google app.")
        val r = if (local) SpeechRecognizer.createOnDeviceSpeechRecognizer(ctx) else SpeechRecognizer.createSpeechRecognizer(ctx)
        rec = r
        r.setRecognitionListener(object : RecognitionListener {
            fun best(b: Bundle?) = b?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
            override fun onPartialResults(b: Bundle?) = onPartial(best(b))
            override fun onRmsChanged(db: Float) = onLevel(((db + 2) / 12).coerceIn(0f, 1f))
            override fun onResults(b: Bundle?) { cancel(); onResult(best(b)) }
            override fun onError(code: Int) {
                cancel()
                when (code) {
                    SpeechRecognizer.ERROR_NO_MATCH, SpeechRecognizer.ERROR_SPEECH_TIMEOUT -> onResult("")
                    SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> onProblem("Glide needs the microphone. Allow it in the Glide app.")
                    SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT, SpeechRecognizer.ERROR_SERVER ->
                        onProblem("Speech recognition needs the internet on this phone.")
                    else -> if (local) {
                        // Usually the language isn't downloaded for on-device use.
                        localFailed = true
                        start(onPartial, onLevel, onResult, onProblem)
                    } else onProblem("I couldn't listen (error $code). Try again.")
                }
            }
            override fun onReadyForSpeech(p: Bundle?) = Unit
            override fun onBeginningOfSpeech() = Unit
            override fun onBufferReceived(b: ByteArray?) = Unit
            override fun onEndOfSpeech() = Unit
            override fun onEvent(t: Int, p: Bundle?) = Unit
        })
        r.startListening(Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, Locale.getDefault().toLanguageTag())
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, ctx.packageName))
    }

    override fun finish() { rec?.stopListening() }

    override fun cancel() {
        rec?.run { cancel(); destroy() }
        rec = null
    }
}

/** Android's text-to-speech, keeping track of what has been heard. Main thread only. */
class AndroidVoice(ctx: Context) : Voice {
    private val main = Handler(Looper.getMainLooper())
    private val texts = LinkedHashMap<String, String>()   // queued or speaking
    private val waiting = mutableListOf<String>()          // before the engine is up
    private var ready = false
    private var broken = false
    private var heard = StringBuilder()
    private var upTo = 0                                   // characters spoken of the current sentence
    private var n = 0

    override var onQuiet: () -> Unit = {}
    override val busy get() = texts.isNotEmpty() || waiting.isNotEmpty()

    private val tts: TextToSpeech = TextToSpeech(ctx) { status ->
        main.post {
            ready = status == TextToSpeech.SUCCESS
            broken = !ready
            val w = waiting.toList()
            waiting.clear()
            if (ready) w.forEach(::say) else if (w.isNotEmpty()) onQuiet()
        }
    }

    init {
        tts.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
            override fun onStart(id: String) { main.post { upTo = 0 } }
            override fun onRangeStart(id: String, start: Int, end: Int, frame: Int) { main.post { if (id in texts) upTo = end } }
            override fun onDone(id: String) { main.post { ended(id, true) } }
            @Deprecated("Deprecated in Java") override fun onError(id: String) { main.post { ended(id, false) } }
            override fun onError(id: String, code: Int) { main.post { ended(id, false) } }
        })
    }

    private fun ended(id: String, spoken: Boolean) {
        val t = texts.remove(id) ?: return     // stopped earlier
        if (spoken) heard.append(t).append(' ')
        upTo = 0
        if (!busy) onQuiet()
    }

    override fun say(sentence: String) {
        if (broken) return
        if (!ready) { waiting += sentence; return }
        val id = "s${n++}"
        texts[id] = sentence
        if (tts.speak(sentence, TextToSpeech.QUEUE_ADD, null, id) != TextToSpeech.SUCCESS) texts.remove(id)
    }

    override fun stop(): String {
        val part = texts.values.firstOrNull()?.let { it.take(upTo) }.orEmpty()
        val all = (heard.toString() + part).trim()
        texts.clear(); waiting.clear(); heard.clear(); upTo = 0
        tts.stop()
        return all
    }
}
