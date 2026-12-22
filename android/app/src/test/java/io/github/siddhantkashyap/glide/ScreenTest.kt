package io.github.siddhantkashyap.glide

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

private data class N(
    override val text: String = "", override val desc: String = "", override val hint: String = "", override val cls: String = "android.view.View",
    override val viewId: String = "", override val clickable: Boolean = false, override val holdable: Boolean = false, override val editable: Boolean = false,
    override val scrollable: Boolean = false, override val checkable: Boolean = false, override val checked: Boolean = false, override val selected: Boolean = false,
    override val enabled: Boolean = true, override val password: Boolean = false, override val visible: Boolean = true, override val kids: List<UiNode> = emptyList(),
) : UiNode

private const val BUTTON = "android.widget.Button"

class ScreenTest {
    @Test fun `a list reads as numbered rows with the text inside them`() {
        val row = { who: String, what: String -> N(clickable = true, kids = listOf(N(text = who), N(text = what), N(desc = "Star", clickable = true, cls = "android.widget.ImageView"))) }
        val r = readNodes(listOf(N(kids = listOf(N(text = "Inbox"), N(scrollable = true, kids = listOf(row("Zomato", "Your order"), row("Maya", "Lunch?")))))), 5)
        assertEquals(
            """
            Inbox
            [5] scrollable area
              [6] item "Zomato · Your order"
                [7] button "Star"
              [8] item "Maya · Lunch?"
                [9] button "Star"
            """.trimIndent(), r.text,
        )
        assertEquals("Maya · Lunch?", r.elements[8]!!.label)
        assertEquals(10, r.nextId)
    }

    @Test fun `passwords are never read out, hidden things are left out`() {
        val r = readNodes(listOf(N(kids = listOf(
            N(text = "hunter2", hint = "Password", editable = true, password = true), N(text = "secret", visible = false),
            N(text = "maya@x.org", hint = "Email", editable = true), N(checkable = true, checked = true, text = "Wi-Fi"), N(clickable = true, cls = BUTTON, viewId = "a:id/send_btn"),
        ))), 1)
        assertFalse(r.text.contains("hunter2") || r.text.contains("secret"))
        assertTrue(r.text, r.text.contains("text field \"Email\": \"maya@x.org\""))
        assertTrue(r.text.contains("switch \"Wi-Fi\", on"))
        assertTrue(r.text.contains("button \"send btn\""))
    }

    @Test fun `long text in a clickable page is kept, and huge screens are cut`() {
        val mail = "word ".repeat(300).trim()
        assertTrue(readNodes(listOf(N(clickable = true, kids = listOf(N(text = mail)))), 1).text.contains(mail))
        val r = readNodes(listOf(N(kids = List(2000) { N(text = "Item number $it", clickable = true) })), 1)
        assertTrue(r.elements.size <= 150 && r.text.length < 20_000 && r.text.contains("There is more"))
    }
}

class RiskTest {
    private fun press(label: String, button: Boolean = true, pkg: String = "com.app", screen: String = "", english: Boolean = true) = Risk.press(label, button, pkg, screen, english)
    private fun never(v: Verdict) = v is Verdict.Never

    @Test fun `asks before steps that matter`() {
        for (l in listOf("Send", "Pay ₹499", "Place order", "Delete", "Call Mom", "Post", "Install", "Slide to pay | ₹20", "Buy now", "Book Uber Go", "Video call", "send btn", "Log out", "Pay ₹499 with HDFC Bank credit card ending in 1234", "भेजें", ""))
            assertEquals(l, Verdict.Ask, press(l))
        assertEquals(Verdict.Ask, press("Enviar", english = false))
    }

    @Test fun `ordinary taps just happen`() {
        for (l in listOf("Compose", "Reply", "Search", "Next", "Missed call", "Order history", "Play", "Accept all cookies", "Sender", "More options", "Add to cart"))
            assertEquals(l, Verdict.Go, press(l))
        assertEquals(Verdict.Go, press("Unread, Zomato, Your payment of ₹300 was received, please send feedback, 10:42", button = false))
        assertEquals(Verdict.Go, press("माँ", button = false))
    }

    @Test fun `some things are only for the user`() {
        assertTrue(never(press("While using the app", pkg = "com.google.android.permissioncontroller")))
        assertTrue(never(press("Install", pkg = "com.google.android.packageinstaller")))
        assertTrue(never(press("Yes", pkg = "io.github.siddhantkashyap.glide")))
        assertTrue(never(press("Yes", pkg = "io.github.siddhantkashyap.glide.debug")))
        assertTrue(never(press("Use service", pkg = "com.android.settings", screen = "Accessibility\nTalkBack")))
        assertTrue(never(press("Glide · 35 MB", pkg = "com.android.settings", screen = "Apps")))
        assertTrue(never(press("5", screen = "Enter 4-digit UPI PIN")))
        assertEquals(Verdict.Go, press("5", screen = "Calculator"))
        assertEquals(Verdict.Ask, press("Screen lock", pkg = "com.android.settings", screen = "Security"))
        assertEquals(Verdict.Go, press("Dark theme", pkg = "com.android.settings", screen = "Display"))
    }

    @Test fun `never types secrets`() {
        fun type(field: String, text: String = "hello", password: Boolean = false, screen: String = "") = Risk.type(field, password, text, "com.app", screen)
        for (f in listOf("Password", "Enter PIN", "CVV", "OTP", "Card number")) assertTrue(f, never(type(f)))
        assertTrue(never(type("", password = true)))
        assertTrue(never(type("", "482913", screen = "Enter the OTP we sent")))
        for (f in listOf("PIN code", "Pincode", "Message", "Search")) assertEquals(f, Verdict.Go, type(f, "560001"))
    }

    @Test fun `enter searches freely but asks in a chat`() {
        assertEquals(Verdict.Go, Risk.enter("Search or type web address", ""))
        assertEquals(Verdict.Go, Risk.enter("", "com.android.chrome:id/url_bar"))
        assertEquals(Verdict.Ask, Risk.enter("Message", "entry"))
    }
}
