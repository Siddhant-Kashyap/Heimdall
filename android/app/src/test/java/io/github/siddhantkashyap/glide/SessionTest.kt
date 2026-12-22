package io.github.siddhantkashyap.glide

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionTest {
    private class FakeEars : Ears {
        var result: ((String) -> Unit)? = null
        var problem: ((String) -> Unit)? = null
        var finished = 0
        override fun start(onPartial: (String) -> Unit, onLevel: (Float) -> Unit, onResult: (String) -> Unit, onProblem: (String) -> Unit) {
            result = onResult; problem = onProblem
        }
        override fun finish() { finished++ }
        override fun cancel() = Unit
    }

    private class FakeVoice : Voice {
        val said = mutableListOf<String>()
        override var busy = false
        override var onQuiet: () -> Unit = {}
        override fun say(sentence: String) { said += sentence; busy = true }
        override fun stop(): String { busy = false; return said.firstOrNull().orEmpty().also { said.clear() } }
        fun quiet() { busy = false; onQuiet() }
    }

    private class FakeBrain : Brain {
        val log = mutableListOf<String>()
        private var n = 0L
        override fun ask(text: String): Long { log += "ask $text"; return ++n }
        override fun interrupt(heard: String, stop: Boolean) { log += "interrupt '$heard' $stop" }
        override fun reset() = Unit
        override fun answer(question: Long, yes: Boolean) { log += "answer $question $yes" }
    }

    private val ears = FakeEars()
    private val voice = FakeVoice()
    private val brain = FakeBrain()
    private var configured = true
    private val talk = mutableListOf<String>()
    private val s = Session(ears, voice, { brain.takeIf { configured } }, {}, said = { me, t -> talk += (if (me) "me: " else "glide: ") + t })

    @Test fun `a full exchange`() {
        s.tap()
        assertEquals(Mode.Listening, s.look.mode)
        s.tap()
        assertEquals(1, ears.finished)
        ears.result!!("open maps")
        assertEquals(Mode.Thinking, s.look.mode)
        s.onBrain(1, BrainEvent.Activity("Opening Maps"))
        assertEquals("Opening Maps", s.look.detail)
        s.onBrain(1, BrainEvent.Sentence("Maps is open."))
        s.onBrain(1, BrainEvent.Done)
        assertEquals("still talking", Mode.Speaking, s.look.mode)
        voice.quiet()
        assertEquals(Mode.Idle, s.look.mode)
        assertEquals(listOf("ask open maps"), brain.log)
        assertEquals(listOf("me: open maps", "glide: Maps is open."), talk)
    }

    @Test fun `a pause in speech is not the end while the AI is still writing`() {
        s.type("hi")
        s.onBrain(1, BrainEvent.Sentence("One."))
        voice.quiet()
        assertEquals(Mode.Speaking, s.look.mode)
        s.onBrain(1, BrainEvent.Done)
        assertEquals(Mode.Idle, s.look.mode)
    }

    @Test fun `tapping cuts in, reports what was heard and ignores the old turn`() {
        s.type("tell me a story")
        s.onBrain(1, BrainEvent.Sentence("Once upon a time."))
        s.tap()
        assertEquals(Mode.Listening, s.look.mode)
        s.onBrain(1, BrainEvent.Sentence("There was a fox."))
        assertTrue(voice.said.isEmpty())
        ears.result!!("make it shorter")
        assertEquals(listOf("ask tell me a story", "interrupt 'Once upon a time.' false", "ask make it shorter"), brain.log)
    }

    @Test fun `saying stop after cutting in ends it`() {
        s.type("count to ten")
        s.onBrain(1, BrainEvent.Sentence("One."))
        s.tap()
        ears.result!!("Stop.")
        assertEquals(Mode.Idle, s.look.mode)
        assertFalse(brain.log.any { it.startsWith("ask Stop") })
    }

    @Test fun `long press stops, and a late transcript is ignored`() {
        s.tap()
        val late = ears.result!!
        s.stop()
        late("open maps")
        assertEquals(Mode.Idle, s.look.mode)
        assertTrue(brain.log.isEmpty())
    }

    @Test fun `silence, problems and a missing key`() {
        s.tap(); ears.result!!("")
        assertEquals(Mode.Idle, s.look.mode)
        s.tap(); ears.problem!!("No microphone")
        assertEquals(Look(Mode.Problem, "No microphone"), s.look)
        configured = false
        s.tap()
        assertEquals(Session.NO_AI, s.look.text)
    }

    @Test fun `stop phrases`() {
        assertTrue(Session.isStop("Jarvis, stop!"))
        assertFalse(Session.isStop("stop the timer at ten"))
    }

    private fun asked() {
        s.type("delete a.txt")
        s.onBrain(1, BrainEvent.Question(7, "Should I delete a.txt?"))
        assertEquals(Mode.Asking, s.look.mode)
    }

    @Test fun `a question is read out, then answered by voice`() {
        asked()
        assertEquals(listOf("Should I delete a.txt?"), voice.said)
        voice.quiet()
        ears.result!!("Yeah, go ahead")
        assertEquals("answer 7 true", brain.log.last())
        assertEquals(listOf("me: delete a.txt", "glide: Should I delete a.txt?", "me: Yes"), talk)
        assertEquals(Mode.Thinking, s.look.mode)
        s.onBrain(1, BrainEvent.QuestionOver(7))
        assertEquals("Yes", s.look.text)
    }

    @Test fun `an unclear answer is asked once more, and silence never means yes`() {
        asked()
        voice.quiet()
        ears.result!!("what is that")
        assertEquals("Please say yes or no.", voice.said.last())
        voice.quiet()
        ears.result!!("")
        assertEquals(listOf("ask delete a.txt"), brain.log)
        s.onBrain(1, BrainEvent.QuestionOver(7))
        assertEquals(Mode.Thinking, s.look.mode)
        s.answer(true)
        assertEquals("too late", listOf("ask delete a.txt"), brain.log)
    }

    @Test fun `stopping says no`() {
        asked()
        s.stop()
        assertTrue("answer 7 false" in brain.log)
        assertEquals(Mode.Idle, s.look.mode)
    }

    @Test fun `yes and no`() {
        for (t in listOf("Yes.", "okay", "Do it", "yeah sure")) assertEquals(t, true, Session.yesOrNo(t))
        for (t in listOf("No.", "Don’t", "yes, no wait", "do not do it")) assertEquals(t, false, Session.yesOrNo(t))
        for (t in listOf("", "what", "nothing")) assertEquals(t, null, Session.yesOrNo(t))
    }

    @Test fun `the phone's own questions are answered on the phone`() {
        val got = mutableListOf<Boolean>()
        s.ask("Tap Send?") { got += it }
        assertEquals("nothing is running", listOf(false), got)
        s.type("text Maya hi")
        assertEquals(1L, s.turn)
        s.ask("Tap Send?") { got += it }
        assertEquals(Mode.Asking, s.look.mode)
        s.answer(true)
        val late = s.ask("Tap Pay?") { got += it }
        s.expire(late)
        assertEquals(Mode.Thinking, s.look.mode)
        s.ask("Tap Delete?") { got += it }
        s.stop()
        assertEquals(listOf(false, true, false, false), got)
        assertEquals(0L, s.turn)
        assertTrue("the laptop is not told", brain.log.none { it.startsWith("answer") })
    }
}
