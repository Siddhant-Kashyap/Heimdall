package io.github.siddhantkashyap.glide

/** One thing on the screen, as the accessibility service reports it. */
interface UiNode {
    val text: String
    val desc: String
    val hint: String
    val cls: String
    /** The developer's name for it, such as "send_button". Often empty. */
    val viewId: String
    val clickable: Boolean
    val holdable: Boolean
    val editable: Boolean
    val scrollable: Boolean
    val checkable: Boolean
    val checked: Boolean
    val selected: Boolean
    val enabled: Boolean
    val password: Boolean
    val visible: Boolean
    val kids: List<UiNode>
}

private const val LONG_LABEL = 400
private const val MAX_LINE = 3000
private const val MAX_TEXT = 14_000
private const val MAX_ELEMENTS = 150
private const val MAX_NODES = 4000
private const val MAX_DEPTH = 80

private fun String.tidy() = replace(Regex("\\s+"), " ").trim()

val UiNode.acts get() = clickable || holdable || editable || checkable
val UiNode.isButton get() = cls.endsWith("Button") || cls.endsWith("ImageView")

/** Text inside a node that belongs to it, and not to a button of its own. */
private fun inner(n: UiNode, out: MutableList<String>, depth: Int = 0) {
    if (depth > 12) return
    for (k in n.kids) {
        if (!k.visible || k.acts || k.scrollable) continue
        val t = k.text.ifBlank { k.desc }.tidy()
        if (t.isNotEmpty() && out.none { it.contains(t) }) out += t
        if (out.sumOf { it.length } > LONG_LABEL) return
        inner(k, out, depth + 1)
    }
}

/** What a user would call it. Never contains what is typed in a password field. */
fun labelOf(n: UiNode): String {
    if (n.editable || n.password) return n.desc.ifBlank { n.hint }.ifBlank { idWords(n) }.tidy()
    val parts = mutableListOf<String>()
    for (own in listOf(n.text, n.desc)) own.tidy().let { t -> if (t.isNotEmpty() && parts.none { it.contains(t) }) parts += t }
    inner(n, parts)
    return parts.joinToString(" · ").take(LONG_LABEL).ifBlank { idWords(n) }
}

private fun idWords(n: UiNode) = n.viewId.substringAfterLast('/').replace('_', ' ').tidy()

class Element(val node: UiNode, val label: String)

class Reading(val text: String, val elements: Map<Int, Element>, val nextId: Int)

/** Turns a screen into text for the AI: numbered things it can act on, and the words around them. */
fun readNodes(roots: List<UiNode>, firstId: Int): Reading {
    val lines = mutableListOf<String>()
    val elements = LinkedHashMap<Int, Element>()
    var id = firstId
    var size = 0
    var seen = 0
    var cut = false

    fun add(line: String, depth: Int) {
        if (size > MAX_TEXT) { cut = true; return }
        val l = "  ".repeat(depth.coerceAtMost(4)) + line
        if (lines.lastOrNull()?.trim() == line) return
        lines += l
        size += l.length + 1
    }

    fun walk(n: UiNode, depth: Int, level: Int, ownText: Boolean) {
        if (!n.visible || ++seen > MAX_NODES || depth > MAX_DEPTH) return
        var next = level
        var kidsText = ownText
        if (n.acts || n.scrollable) {
            val room = elements.size < MAX_ELEMENTS && size <= MAX_TEXT
            if (!room) { cut = true; return }
            val label = labelOf(n)
            // A clickable page is a place, not a button: its text is listed inside it.
            val place = n.scrollable && !n.editable || label.length >= LONG_LABEL && n.kids.isNotEmpty()
            val num = id++
            elements[num] = Element(n, if (place) "" else label)
            val notes = buildList {
                if (n.checkable) add(if (n.checked) "on" else "off")
                if (n.selected) add("selected")
                if (!n.enabled) add("disabled")
            }.joinToString("") { ", $it" }
            add(
                when {
                    place -> "[$num] ${if (n.scrollable) "scrollable area" else "area"}$notes"
                    n.password -> "[$num] password field \"$label\"$notes"
                    n.editable -> "[$num] text field \"$label\"$notes" + n.text.tidy().let { if (it.isEmpty()) ", empty" else ": \"${it.take(600)}\"" }
                    else -> "[$num] ${if (n.checkable) "switch" else if (n.isButton) "button" else "item"} ${if (label.isEmpty()) "(no label)" else "\"$label\""}$notes"
                },
                level,
            )
            next++
            kidsText = place
        } else if (ownText) {
            val t = n.text.ifBlank { n.desc }.tidy()
            if (t.isNotEmpty()) add(t.take(MAX_LINE), level)
        }
        for (k in n.kids) walk(k, depth + 1, next, kidsText)
    }
    for (r in roots) walk(r, 0, 0, true)
    if (cut) lines += "(There is more on this screen than fits here.)"
    return Reading(lines.joinToString("\n"), elements, id)
}
