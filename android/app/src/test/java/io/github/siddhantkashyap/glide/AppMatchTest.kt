package io.github.siddhantkashyap.glide

import org.junit.Assert.assertEquals
import org.junit.Test

class AppMatchTest {
    private val apps = listOf("Google Maps", "YouTube Music", "YouTube", "Clock", "Google Play Store", "WhatsApp", "X", "Files by Google")
    private fun find(q: String) = apps.getOrNull(matchApp(apps, q))

    @Test fun finds() {
        assertEquals("YouTube", find("you tube"))
        assertEquals("YouTube Music", find("youtube music"))
        assertEquals("Google Maps", find("maps"))
        assertEquals("Google Play Store", find("play store"))
        assertEquals("Clock", find("the clock app".removePrefix("the ")))
        assertEquals("WhatsApp", find("Whats app"))
        assertEquals("X", find("x"))
    }

    @Test fun `no wild guesses`() {
        assertEquals(null, find("Instagram"))
        assertEquals(null, find("  "))
        assertEquals(null, find("xylophone"))
    }
}
