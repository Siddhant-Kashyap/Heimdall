package io.github.siddhantkashyap.glide

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.speech.SpeechRecognizer
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

private val Night = Color(0xFF080B1C)
private val Lift = Color(0xFF11162F)
private val Line = Color(0xFF262D52)
private val Soft = Color(0xFFA9B0D3)
private val Cyan = Color(0xFF9FF3FF)
private val Colors = darkColorScheme(
    primary = Cyan, onPrimary = Night, background = Night, surface = Night, onBackground = Color(0xFFEEF0FB),
    onSurface = Color(0xFFEEF0FB), onSurfaceVariant = Soft, outline = Line, surfaceContainer = Lift, surfaceContainerHighest = Line,
)

class MainActivity : ComponentActivity() {
    private val app get() = application as GlideApp
    /** Bumped whenever the app comes back, so the permission list is read again. */
    private var visit by mutableIntStateOf(0)
    private val ask = registerForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        visit++
        if (!ok && asked != Manifest.permission.READ_CONTACTS && !shouldShowRequestPermissionRationale(asked)) appSettings()
    }
    private var asked = ""

    override fun onCreate(state: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(0), SystemBarStyle.dark(0))
        super.onCreate(state)
        setContent { MaterialTheme(Colors) { Surface(Modifier.fillMaxSize()) { Home() } } }
    }

    override fun onResume() { super.onResume(); visit++ }

    private fun has(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED
    private fun request(p: String) { asked = p; ask.launch(p) }
    private fun appSettings() = startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))

    @Composable
    private fun Home() {
        val now = visit
        val mic = remember(now) { has(Manifest.permission.RECORD_AUDIO) }
        val overlay = remember(now) { Settings.canDrawOverlays(this) }
        val notify = remember(now) { Build.VERSION.SDK_INT < 33 || has(Manifest.permission.POST_NOTIFICATIONS) }
        val contacts = remember(now) { has(Manifest.permission.READ_CONTACTS) }
        var ai by remember { mutableStateOf(app.store.load()) }

        Column(
            Modifier.verticalScroll(rememberScrollState()).safeDrawingPadding().padding(horizontal = 24.dp, vertical = 20.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                Canvas(Modifier.size(30.dp)) { drawCircle(Brush.radialGradient(listOf(Cyan, Color(0xFF5B3DFF)))) }
                Text("Glide", fontSize = 32.sp, fontWeight = FontWeight.Bold)
            }

            // One step at a time, in order.
            when {
                !mic -> Step("Let Glide hear you", "It listens only after you tap the bubble, and stops when you stop talking.", "Allow microphone") { request(Manifest.permission.RECORD_AUDIO) }
                !overlay -> Step("Show the bubble over other apps", "Find Glide in the list and turn it on. The bubble then floats wherever you are.", "Open the setting") {
                    startActivity(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:$packageName")))
                }
                !notify -> Step("Allow the notification", "Android shows one while the bubble is on. You can close the bubble from it.", "Allow notifications") { request(Manifest.permission.POST_NOTIFICATIONS) }
                !ai.ready -> Step("Choose the AI", "Glide uses your own API key. Add it below.", null) {}
                else -> Card(colors = CardDefaults.cardColors(Lift), shape = RoundedCornerShape(20.dp)) {
                    Row(Modifier.padding(20.dp), verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f).padding(end = 12.dp)) {
                            Text("Floating bubble", fontSize = 19.sp, fontWeight = FontWeight.SemiBold)
                            Text(if (app.bubbleOn) "Tap it to talk. Hold it to stop." else "Turn it on to talk to Glide anywhere.", color = Soft)
                        }
                        Switch(app.bubbleOn, { if (it) BubbleService.start(this@MainActivity) else BubbleService.stop(this@MainActivity) },
                            colors = SwitchDefaults.colors(uncheckedThumbColor = Soft, uncheckedBorderColor = Soft))
                    }
                }
            }

            if (ai.ready) Talk()
            AiSettings(ai) { app.store.save(it); ai = app.store.load() }

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Heading("Good to know")
                val local = remember(now) { SpeechRecognizer.isOnDeviceRecognitionAvailable(this@MainActivity) }
                Text(
                    (if (local) "Your speech is turned into text on this phone when your language is downloaded; otherwise your phone's speech service does it, which may use the internet. "
                    else "Your phone's speech service turns your speech into text, which may use the internet. ") +
                        "What you say, and what Glide's tools report back, goes to the AI you chose. Glide never sends a message or places a call by itself.",
                    color = Soft,
                )
                if (!contacts) OutlinedButton({ request(Manifest.permission.READ_CONTACTS) }, border = BorderStroke(1.dp, Line)) { Text("Let Glide look up contacts") }
            }
        }
    }

    @Composable
    private fun Heading(t: String) = Text(t, fontSize = 19.sp, fontWeight = FontWeight.SemiBold)

    @Composable
    private fun Step(title: String, why: String, button: String?, go: () -> Unit) =
        Card(colors = CardDefaults.cardColors(Lift), shape = RoundedCornerShape(20.dp)) {
            Column(Modifier.fillMaxWidth().padding(20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Heading(title)
                Text(why, color = Soft)
                if (button != null) Button(go) { Text(button) }
            }
        }

    @Composable
    private fun Talk() {
        var text by rememberSaveable { mutableStateOf("") }
        val send = { app.session.type(text); text = "" }
        val look = app.look
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedTextField(
                text, { text = it }, Modifier.fillMaxWidth(), placeholder = { Text("Or type here") }, singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send), keyboardActions = KeyboardActions(onSend = { send() }),
                trailingIcon = { TextButton(send, enabled = text.isNotBlank()) { Text("Send") } }, shape = RoundedCornerShape(16.dp),
            )
            // The bubble's card already shows this when it is on.
            if (look.mode != Mode.Idle && !app.bubbleOn) Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(look.text)
                    if (look.detail.isNotEmpty()) Text(look.detail, color = Soft, fontSize = 14.sp)
                }
                if (look.mode != Mode.Problem) TextButton({ app.session.stop() }) { Text("Stop") }
            }
        }
    }

    @Composable
    private fun AiSettings(saved: AiConfig, save: (AiConfig) -> Unit) {
        var edit by remember(saved) { mutableStateOf(saved) }
        var menu by remember { mutableStateOf(false) }
        val field = Modifier.fillMaxWidth()
        val round = RoundedCornerShape(16.dp)
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Heading("AI")
            Box {
                OutlinedButton({ menu = true }, field.height(54.dp), shape = round, border = BorderStroke(1.dp, Line)) {
                    Text(edit.provider.label, Modifier.weight(1f)); Text("Change")
                }
                DropdownMenu(menu, { menu = false }, containerColor = Lift) {
                    // Keys belong to one service, so switching clears the key.
                    Provider.entries.forEach { p ->
                        DropdownMenuItem({ Text(p.label) }, { menu = false; if (p != edit.provider) edit = AiConfig(p, p.baseUrl, p.model, "") })
                    }
                }
            }
            if (edit.provider == Provider.Other) OutlinedTextField(
                edit.baseUrl, { edit = edit.copy(baseUrl = it) }, field, label = { Text("Address") }, placeholder = { Text("https://…/v1") },
                singleLine = true, shape = round, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            )
            OutlinedTextField(edit.model, { edit = edit.copy(model = it) }, field, label = { Text("Model") }, singleLine = true, shape = round)
            OutlinedTextField(
                edit.key, { edit = edit.copy(key = it) }, field, label = { Text(if (edit.provider == Provider.Other) "API key (if needed)" else "API key") },
                singleLine = true, shape = round, visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            if (edit != saved) Button({ save(edit) }, enabled = edit.ready) { Text("Save") }
        }
    }
}
