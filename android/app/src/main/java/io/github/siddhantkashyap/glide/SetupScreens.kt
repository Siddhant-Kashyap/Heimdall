package io.github.siddhantkashyap.glide

import android.Manifest
import android.speech.SpeechRecognizer
import androidx.compose.animation.AnimatedContent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp

@Composable
private fun BigButton(text: String, enabled: Boolean = true, go: () -> Unit) =
    Button(go, Modifier.fillMaxWidth().height(58.dp), enabled, shape = CircleShape, colors = ButtonDefaults.buttonColors(Ink, Night, Color(0x26FFFFFF), Color(0x80FFFFFF))) {
        Text(text, style = MaterialTheme.typography.labelLarge)
    }

private class Step(val title: String, val why: String, val button: String, val go: () -> Unit)

/** First run: one thing at a time. */
@Composable
fun Welcome(can: Allowed, ai: AiConfig, act: MainActivity, save: (AiConfig) -> Unit) {
    val at = when { !can.mic -> 0; !can.overlay -> 1; !can.notify -> 2; else -> 3 }
    val steps = listOf(
        Step("Let Glide hear you", "It listens only after you tap, and stops when you stop talking.", "Allow the microphone") { act.request(Manifest.permission.RECORD_AUDIO) },
        Step("Take it everywhere", "A small bubble floats over your other apps. Find Glide in the list and turn it on.", "Allow the bubble", act::requestOverlay),
        Step("Keep it within reach", "Android shows a notification while the bubble is on. You can close the bubble from there.", "Allow the notification") { act.request(Manifest.permission.POST_NOTIFICATIONS) },
    )
    Column(Modifier.fillMaxSize().safeDrawingPadding().padding(horizontal = 24.dp)) {
        Row(Modifier.fillMaxWidth().padding(top = 18.dp).semantics { contentDescription = "Step ${at + 1} of 4" }, Arrangement.spacedBy(8.dp)) {
            repeat(4) { Box(Modifier.weight(1f).height(4.dp).clip(CircleShape).background(if (it <= at) Cyan else GlassEdge)) }
        }
        AnimatedContent(at, Modifier.weight(1f), label = "step") { i ->
            if (i < 3) Column(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
                Box(Modifier.weight(1f), Alignment.Center) { Orb(listOf(Mode.Listening, Mode.Idle, Mode.Speaking)[i], { 0.35f }, Modifier.sizeIn(maxWidth = 320.dp).aspectRatio(1f)) }
                Text(steps[i].title, style = MaterialTheme.typography.displaySmall, textAlign = TextAlign.Center)
                Text(steps[i].why, Modifier.padding(top = 12.dp, bottom = 36.dp).widthIn(max = 340.dp), color = Soft, textAlign = TextAlign.Center)
                BigButton(steps[i].button, go = steps[i].go)
                Spacer(Modifier.height(20.dp))
            } else Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(top = 44.dp)) {
                Text("Choose its brain", style = MaterialTheme.typography.displaySmall)
                Text("Glide thinks with an AI service you pick, using your own API key. The service charges you for what you use.", Modifier.padding(top = 12.dp, bottom = 28.dp), color = Soft)
                AiForm(ai, "Start talking", save)
            }
        }
    }
}

@Composable
private fun AiForm(saved: AiConfig, button: String, save: (AiConfig) -> Unit) {
    var edit by remember(saved) { mutableStateOf(saved) }
    val links = LocalUriHandler.current
    Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Provider.entries.chunked(2).forEach { pair ->
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                pair.forEach { p ->
                    val on = p == edit.provider
                    val shape = RoundedCornerShape(18.dp)
                    // Keys belong to one service, so switching clears the key.
                    Box(
                        Modifier.weight(1f).clip(shape).background(if (on) Color(0x269FF3FF) else Glass).border(if (on) 1.5.dp else 1.dp, if (on) Cyan else GlassEdge, shape)
                            .selectable(on, role = Role.RadioButton) { if (!on) edit = AiConfig(p, p.baseUrl, p.model, "") }.height(58.dp),
                        Alignment.Center,
                    ) { Text(p.label, style = MaterialTheme.typography.labelLarge, color = if (on) Ink else Soft) }
                }
            }
        }
        if (edit.provider == Provider.Other) Field("Address", edit.baseUrl, "https://…/v1", KeyboardType.Uri) { edit = edit.copy(baseUrl = it) }
        Field("Model", edit.model, "The model’s name") { edit = edit.copy(model = it) }
        Field(if (edit.provider == Provider.Other) "API key, if it needs one" else "API key", edit.key, "", KeyboardType.Password) { edit = edit.copy(key = it) }
        edit.provider.keyPage?.takeIf { edit.key.isEmpty() }?.let { page ->
            Text("Get a key from ${edit.provider.label}", Modifier.clickable(role = Role.Button) { links.openUri(page) }.padding(vertical = 10.dp), color = Cyan, style = MaterialTheme.typography.labelMedium)
        }
        if (edit != saved || !saved.ready) BigButton(button, edit.ready) { save(edit) }
        Spacer(Modifier.height(8.dp))
    }
}

@Composable
private fun Field(label: String, value: String, hint: String, type: KeyboardType = KeyboardType.Text, change: (String) -> Unit) = OutlinedTextField(
    value, change, Modifier.fillMaxWidth(), label = { Text(label) }, placeholder = { Text(hint, color = Color(0xFF8D95BD)) }, singleLine = true, shape = RoundedCornerShape(18.dp),
    visualTransformation = if (type == KeyboardType.Password) PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
    keyboardOptions = KeyboardOptions(keyboardType = type, autoCorrectEnabled = false),
    colors = OutlinedTextFieldDefaults.colors(unfocusedBorderColor = GlassEdge, focusedBorderColor = Cyan),
)

@Composable
fun SettingsScreen(can: Allowed, ai: AiConfig, app: GlideApp, act: MainActivity, save: (AiConfig) -> Unit, back: () -> Unit) = Column(Modifier.fillMaxSize().safeDrawingPadding()) {
    Row(Modifier.padding(start = 8.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        IconButton(back) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
        Text("Settings", style = MaterialTheme.typography.titleLarge)
    }
    Column(Modifier.verticalScroll(rememberScrollState()).padding(24.dp, 16.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Text("Its brain", style = MaterialTheme.typography.titleLarge)
        AiForm(ai, "Save", save)

        Text("Contacts", style = MaterialTheme.typography.titleLarge)
        if (can.contacts) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Icon(Icons.Filled.Check, null, tint = Cyan)
            Text("Glide can look up names", color = Soft)
        } else {
            Text("Allow this to say “text Maya” instead of a number. What Glide finds is shared with your AI service.", color = Soft)
            OutlinedButton({ act.request(Manifest.permission.READ_CONTACTS) }, shape = CircleShape) { Text("Allow contacts", color = Ink) }
        }

        Spacer(Modifier.height(8.dp))
        Text("Privacy", style = MaterialTheme.typography.titleLarge)
        val local = SpeechRecognizer.isOnDeviceRecognitionAvailable(LocalContext.current)
        Text(
            (if (local) "Your speech becomes text on this phone if your language is downloaded. Otherwise your phone’s speech service does it, which may use the internet."
            else "Your phone’s speech service turns your speech into text, which may use the internet."), color = Soft,
        )
        Text("What you say, and what Glide finds for you, goes to the AI service you chose. Your API key is stored encrypted on this phone.", color = Soft)
        Text("Glide never sends a message or places a call by itself. You press the last button.", color = Soft)
        OutlinedButton({ app.forget(); back() }, enabled = app.lines.isNotEmpty(), shape = CircleShape) { Text("Clear this conversation", color = if (app.lines.isEmpty()) Soft else Ink) }
        Spacer(Modifier.height(24.dp))
    }
}
