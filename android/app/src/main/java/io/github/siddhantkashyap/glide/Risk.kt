package io.github.siddhantkashyap.glide

import java.util.Locale

/** What happens before Glide touches something. */
sealed interface Verdict {
    data object Go : Verdict
    /** The user must say yes first. */
    data object Ask : Verdict
    /** Glide never does this. The reason is for the AI. */
    data class Never(val why: String) : Verdict
}

/**
 * The rules for acting inside other apps. They run on the phone, so neither the AI nor a
 * paired laptop can skip them. They read what the app itself calls its buttons, which is a
 * good guide but no proof: when in doubt, ask.
 */
object Risk {
    private const val OWN = "io.github.siddhantkashyap.glide"
    const val BY_HAND = "Only the user can do this, by hand. Tell them what is needed."

    /** Risky wherever they appear in a short label. */
    private val WORDS = setOf(
        "send", "resend", "pay", "payment", "buy", "purchase", "checkout", "subscribe", "unsubscribe", "donate", "transfer", "withdraw",
        "sell", "bid", "delete", "remove", "erase", "reset", "uninstall", "install", "publish", "submit", "confirm", "agree", "authorize",
        "authorise", "approve", "allow", "grant", "deactivate", "logout", "reorder", "recharge", "invest", "redeem",
    )
    /** Risky only as the first word: "Call" and "Post", but not "Missed call" or "New post". */
    private val FIRST = setOf("post", "tweet", "call", "dial", "book", "block", "report", "accept", "leave", "discard", "trash", "order", "bin")
    private val PHRASES = listOf(
        "place order", "order now", "confirm order", "log out", "sign out", "clear all", "clear data", "clear storage", "empty trash", "empty bin", "slide to",
        "swipe to", "voice call", "video call", "audio call", "start now", "turn off", "force stop", "move to trash", "move to bin", "start trial", "free trial", "request ride",
    )
    private val HARMLESS = listOf("accept all", "accept cookies", "remove filter", "order history", "order details", "call history", "call log", "book details", "payment history")

    private val SECRET = Regex("\\b(pin|passcode|password|passphrase|cvv|cvc|otp|one[- ]time (code|password)|verification code|security code|card number)\\b")
    /** In India a "PIN code" is part of an address. */
    private val POSTCODE = Regex("\\bpin ?code\\b")

    private val SETTINGS_ASK = Regex("lock|password|passcode|fingerprint|face|security|unknown|admin|vpn|certificate|developer|debugging|encrypt|protect|permission|default app|sim ")

    private fun norm(s: String) = s.lowercase(Locale.ROOT).replace('’', '\'')
    private fun words(s: String) = norm(s).split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() }

    fun secret(s: String) = SECRET.containsMatchIn(POSTCODE.replace(norm(s), ""))

    private fun isSettings(pkg: String) = pkg.split('.').any { it == "settings" } || "safecenter" in pkg || "securitypermission" in pkg || "securitycenter" in pkg

    /** Places where Glide does not act at all, whatever the label says. */
    fun place(pkg: String, screen: String): Verdict = when {
        pkg == OWN || pkg.startsWith("$OWN.") -> Verdict.Never("Glide does not press its own buttons. Open the app you need first.")
        "permissioncontroller" in pkg || "packageinstaller" in pkg -> Verdict.Never("This is a permission or install window. $BY_HAND")
        isSettings(pkg) && "accessibility" in norm(screen.take(400)) -> Verdict.Never("Glide does not change accessibility settings. $BY_HAND")
        else -> Verdict.Go
    }

    /**
     * Pressing something. [label] is what the app calls it, [screen] everything on the screen.
     * [english] is false when the phone uses another language, where the word lists don't help.
     */
    fun press(label: String, button: Boolean, pkg: String, screen: String, english: Boolean = true): Verdict {
        val at = place(pkg, screen)
        if (at != Verdict.Go) return at
        val l = norm(label)
        val w = words(label)
        if (w.size == 1 && w[0].length == 1 && w[0][0].isDigit() && secret(screen)) return Verdict.Never("This looks like a PIN pad. $BY_HAND")
        if (isSettings(pkg)) {
            if ("accessibility" in l || "glide" in w) return Verdict.Never("Glide does not change its own permissions or accessibility settings. $BY_HAND")
            if (SETTINGS_ASK.containsMatchIn(l)) return Verdict.Ask
        }
        if (w.isEmpty()) return if (button) Verdict.Ask else Verdict.Go
        if (HARMLESS.any { l.startsWith(it) }) return Verdict.Go
        // Long labels are content, such as an email in a list. Only their start can be a command.
        val short = w.size <= 8 || button && w.size <= 20
        val look = if (short) w else w.take(2)
        if (look.any { it in WORDS } || w[0] in FIRST) return Verdict.Ask
        val joined = look.joinToString(" ")
        if (PHRASES.any { " $it " in " $joined " }) return Verdict.Ask
        if (button && (!english || w.any { x -> x.any { it.isLetter() && Character.UnicodeScript.of(it.code) != Character.UnicodeScript.LATIN } })) return Verdict.Ask
        return Verdict.Go
    }

    /** Typing into a field. */
    fun type(field: String, password: Boolean, text: String, pkg: String, screen: String): Verdict {
        val at = place(pkg, screen)
        if (at != Verdict.Go) return at
        val code = text.length in 1..8 && text.all { it.isDigit() } && secret(screen)
        return if (password || secret(field) || code) Verdict.Never("Glide never types passwords, PINs, card numbers or one-time codes. $BY_HAND") else Verdict.Go
    }

    /** The keyboard's Enter key: it searches in a search box, but sends in a chat. */
    fun enter(field: String, viewId: String): Verdict =
        if (Regex("search|find|url|address bar|web address|query").containsMatchIn(norm("$field $viewId"))) Verdict.Go else Verdict.Ask
}
