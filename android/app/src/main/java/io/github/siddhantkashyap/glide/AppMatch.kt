package io.github.siddhantkashyap.glide

private fun simple(s: String) = s.lowercase().filter { it.isLetterOrDigit() }

/**
 * Index of the installed app the user means, or -1. Exact beats prefix beats "contains",
 * and spaces and punctuation don't matter ("you tube" finds YouTube). Shorter names win ties.
 */
fun matchApp(labels: List<String>, spoken: String): Int {
    val q = simple(spoken).removeSuffix("app").ifEmpty { simple(spoken) }
    if (q.isEmpty()) return -1
    fun score(label: String): Int {
        val l = simple(label)
        return when {
            l.isEmpty() -> 0
            l == q || l == simple(spoken) -> 4
            l.startsWith(q) -> 3
            label.lowercase().split(Regex("[^\\p{L}\\p{N}]+")).any { it == q } -> 3
            l.contains(q) -> 2
            q.startsWith(l) && l.length >= 4 -> 1
            else -> 0
        }
    }
    return labels.indices.filter { score(labels[it]) > 0 }
        .minWithOrNull(compareBy({ -score(labels[it]) }, { labels[it].length })) ?: -1
}
