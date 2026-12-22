package io.github.siddhantkashyap.glide

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.togetherWith
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue

/** What Android currently allows Glide to do. */
data class Allowed(val mic: Boolean, val overlay: Boolean, val notify: Boolean, val contacts: Boolean)

class MainActivity : ComponentActivity() {
    private val app get() = application as GlideApp
    /** Bumped whenever the app comes back, so permissions are read again. */
    private var visit by mutableIntStateOf(0)
    private var asked = ""
    private val ask = registerForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        visit++
        // Refused for good: Android won't show its dialog again, so go to the settings page.
        if (!ok && !shouldShowRequestPermissionRationale(asked))
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
    }

    fun request(permission: String) { asked = permission; ask.launch(permission) }
    fun requestOverlay() = startActivity(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:$packageName")))

    fun openAccessibility() = startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
    fun openAppInfo() = startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))

    private fun has(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED
    private fun allowed() = Allowed(
        has(Manifest.permission.RECORD_AUDIO), Settings.canDrawOverlays(this),
        Build.VERSION.SDK_INT < 33 || has(Manifest.permission.POST_NOTIFICATIONS), has(Manifest.permission.READ_CONTACTS),
    )

    override fun onResume() { super.onResume(); visit++ }

    override fun onCreate(state: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(0), SystemBarStyle.dark(0))
        super.onCreate(state)
        setContent {
            GlideTheme {
                Sky {
                    val now = visit
                    val can = remember(now) { allowed() }
                    var ai by remember { mutableStateOf(app.store.load()) }
                    var settings by rememberSaveable { mutableStateOf(false) }
                    val save = { c: AiConfig -> app.store.save(c); ai = app.store.load() }
                    val screen = when {
                        !can.mic || !can.overlay || !can.notify || !ai.ready && !settings -> "welcome"
                        settings -> "settings"
                        else -> "home"
                    }
                    // While Glide works in other apps, the bubble is where it asks and where you stop it.
                    val busy = app.look.mode == Mode.Thinking || app.look.mode == Mode.Listening
                    LaunchedEffect(busy, Touch.on) { if (busy && Touch.on && !app.bubbleOn && can.overlay && can.mic) BubbleService.start(this@MainActivity) }
                    BackHandler(screen == "settings") { settings = false }
                    AnimatedContent(
                        screen, label = "screen",
                        transitionSpec = { fadeIn(tween(260)) + slideInVertically(tween(260)) { it / 24 } togetherWith fadeOut(tween(120)) },
                    ) {
                        when (it) {
                            "welcome" -> Welcome(can, ai, this@MainActivity, save)
                            "settings" -> SettingsScreen(can, ai, app, this@MainActivity, save) { settings = false }
                            else -> Home(app, { on -> if (on) BubbleService.start(this@MainActivity) else BubbleService.stop(this@MainActivity) }) { settings = true }
                        }
                    }
                }
            }
        }
    }
}
