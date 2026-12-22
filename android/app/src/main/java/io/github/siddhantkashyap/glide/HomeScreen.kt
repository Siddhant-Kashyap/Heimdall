package io.github.siddhantkashyap.glide

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

private val SCREEN_EXAMPLES = listOf("Read my latest email", "What are my notifications?", "Turn on dark mode")
private val EXAMPLES = listOf("Set a timer for 5 minutes", "Open YouTube", "Directions to the nearest café")

@Composable
fun Home(app: GlideApp, bubble: (Boolean) -> Unit, openSettings: () -> Unit) {
    val look = app.look
    val haptic = LocalHapticFeedback.current
    val focus = LocalFocusManager.current
    val tap = { haptic.performHapticFeedback(HapticFeedbackType.LongPress); app.session.tap() }
    Column(Modifier.fillMaxSize().safeDrawingPadding()) {
        TopBar(app.bubbleOn, bubble) { focus.clearFocus(); openSettings() }
        Crossfade(app.lines.isEmpty(), Modifier.weight(1f), label = "talk") { empty ->
            if (empty) Hello(app, look, tap, openSettings) else Talk(app, look)
        }
        AnimatedVisibility(look.mode == Mode.Asking) { YesNo { app.session.answer(it) } }
        Composer(app, look, tap)
    }
}

@Composable
private fun TopBar(on: Boolean, bubble: (Boolean) -> Unit, openSettings: () -> Unit) =
    Row(Modifier.fillMaxWidth().padding(start = 24.dp, end = 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("Glide", style = MaterialTheme.typography.titleLarge)
        Spacer(Modifier.weight(1f))
        Row(
            Modifier.clip(CircleShape).background(if (on) Color(0x269FF3FF) else Glass).border(1.dp, if (on) Color(0x809FF3FF) else GlassEdge, CircleShape)
                .clickable(role = Role.Switch, onClickLabel = if (on) "turn off" else "turn on") { bubble(!on) }.heightIn(min = 40.dp).padding(horizontal = 16.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            Box(Modifier.size(9.dp).clip(CircleShape).background(if (on) Cyan else Color(0xFF6B7299)))
            Text(if (on) "Bubble on" else "Bubble off", style = MaterialTheme.typography.labelMedium, color = if (on) Ink else Soft)
        }
        IconButton(openSettings) { Icon(Icons.Outlined.Settings, "Settings", tint = Soft) }
    }

/** Before the first words: the orb takes the stage. */
@Composable
private fun Hello(app: GlideApp, look: Look, tap: () -> Unit, openSettings: () -> Unit) = Column(
    Modifier.fillMaxSize().padding(horizontal = 24.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
) {
    Orb(
        look.mode, { app.micLevel },
        Modifier.weight(1f, fill = false).sizeIn(maxWidth = 330.dp, maxHeight = 330.dp).aspectRatio(1f).clip(CircleShape)
            .clickable(remember { MutableInteractionSource() }, null, role = Role.Button, onClick = tap)
            .semantics { contentDescription = "Talk to Glide" },
    )
    when (look.mode) {
        Mode.Idle -> {
            Text("What can I do?", style = MaterialTheme.typography.displaySmall, textAlign = TextAlign.Center)
            Text("Tap the orb and talk", Modifier.padding(top = 6.dp), color = Soft)
        }
        Mode.Problem -> {
            Text("That didn’t work", style = MaterialTheme.typography.headlineMedium)
            Text(look.text, Modifier.padding(top = 6.dp).semantics { liveRegion = LiveRegionMode.Polite }, color = Bad, textAlign = TextAlign.Center)
        }
        else -> Text(look.text, style = MaterialTheme.typography.headlineMedium, textAlign = TextAlign.Center, maxLines = 4, overflow = TextOverflow.StartEllipsis)
    }
    Spacer(Modifier.height(26.dp))
    // The keyboard needs the room.
    val typing = WindowInsets.ime.getBottom(LocalDensity.current) > 0
    AnimatedVisibility(look.mode == Mode.Idle && !typing) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (!Touch.on && app.canUseApps) Text(
                "Let Glide use your apps  ›", Modifier.clip(CircleShape).background(Color(0x269FF3FF)).border(1.dp, Color(0x809FF3FF), CircleShape)
                    .clickable(role = Role.Button, onClick = openSettings).padding(horizontal = 20.dp, vertical = 12.dp),
                style = MaterialTheme.typography.bodyMedium, color = Cyan,
            )
            (if (Touch.on) SCREEN_EXAMPLES else EXAMPLES).forEach { e ->
                Text(
                    e, Modifier.clip(CircleShape).background(Glass).border(1.dp, GlassEdge, CircleShape)
                        .clickable(role = Role.Button) { app.session.type(e) }.padding(horizontal = 20.dp, vertical = 12.dp),
                    style = MaterialTheme.typography.bodyMedium, color = Color(0xFFD5DAF2),
                )
            }
        }
    }
}

@Composable
private fun Talk(app: GlideApp, look: Look) {
    val list = rememberLazyListState()
    val extra = look.mode == Mode.Thinking || look.mode == Mode.Listening || look.mode == Mode.Problem ||
        look.mode == Mode.Speaking && look.detail.isNotEmpty()
    val count = app.lines.size + if (extra) 1 else 0
    LaunchedEffect(count, app.lines.lastOrNull()?.text?.length, look.text) { if (count > 0) list.animateScrollToItem(count - 1, Int.MAX_VALUE / 2) }
    LazyColumn(
        Modifier.fillMaxSize(), list, contentPadding = PaddingValues(24.dp, 20.dp),
        verticalArrangement = Arrangement.spacedBy(18.dp, Alignment.Bottom),
    ) {
        itemsIndexed(app.lines) { _, l -> if (l.byUser) Mine(l.text) else Text(l.text, Modifier.padding(end = 28.dp), style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold)) }
        if (extra) item {
            when (look.mode) {
                Mode.Listening -> Mine(look.text, faint = true)
                Mode.Problem -> Text(look.text, color = Bad)
                else -> Text(look.detail.ifEmpty { "Thinking…" }, color = Soft, style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
}

@Composable
private fun YesNo(answer: (Boolean) -> Unit) = Row(Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 8.dp), Arrangement.spacedBy(12.dp)) {
    for (yes in listOf(true, false)) Text(
        if (yes) "Yes" else "No",
        Modifier.weight(1f).clip(CircleShape).background(if (yes) Ink else Color(0x26FFFFFF)).clickable(role = Role.Button) { answer(yes) }.padding(vertical = 17.dp),
        color = if (yes) Night else Ink, style = MaterialTheme.typography.labelLarge, textAlign = TextAlign.Center,
    )
}

@Composable
private fun Mine(text: String, faint: Boolean = false) = Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
    val shape = RoundedCornerShape(22.dp, 22.dp, 6.dp, 22.dp)
    val fill = Brush.linearGradient(if (faint) listOf(Color(0x664330B8), Color(0x662F5AD0)) else listOf(Color(0xFF4A35C8), Color(0xFF2F5AD0)))
    Text(text, Modifier.padding(start = 48.dp).clip(shape).background(fill).padding(horizontal = 18.dp, vertical = 11.dp))
}

/** Type here, or talk with the small orb once a conversation is under way. */
@Composable
private fun Composer(app: GlideApp, look: Look, tap: () -> Unit) {
    var text by rememberSaveable { mutableStateOf("") }
    val focus = LocalFocusManager.current
    val send = { if (text.isNotBlank()) { app.session.type(text); text = ""; focus.clearFocus() } }
    Row(Modifier.fillMaxWidth().padding(start = 20.dp, end = 14.dp, top = 8.dp, bottom = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Row(
            Modifier.weight(1f).clip(RoundedCornerShape(28.dp)).background(Glass).border(1.dp, GlassEdge, RoundedCornerShape(28.dp)).heightIn(min = 56.dp).padding(start = 20.dp, end = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BasicTextField(
                text, { text = it },
                // A real keyboard's Enter sends too; Shift+Enter makes a new line.
                Modifier.weight(1f).onPreviewKeyEvent { k ->
                    val enter = k.key == Key.Enter && !k.isShiftPressed
                    if (enter && k.type == KeyEventType.KeyDown) send()
                    enter
                }.padding(vertical = 14.dp),
                textStyle = MaterialTheme.typography.bodyLarge.copy(color = Ink), cursorBrush = SolidColor(Cyan), maxLines = 4,
                keyboardOptions = KeyboardOptions(KeyboardCapitalization.Sentences, imeAction = ImeAction.Send), keyboardActions = KeyboardActions(onSend = { send() }),
                decorationBox = { field -> Box { if (text.isEmpty()) Text("Type instead", color = Color(0xFF8D95BD)); field() } },
            )
            if (text.isNotBlank()) IconButton(send) { Icon(Icons.AutoMirrored.Filled.Send, "Send", tint = Cyan) } else Spacer(Modifier.width(12.dp))
        }
        AnimatedVisibility(app.lines.isNotEmpty()) {
            val what = when (look.mode) { Mode.Listening -> "Finish talking"; Mode.Thinking, Mode.Speaking -> "Interrupt and talk"; Mode.Asking -> "Answer by voice"; else -> "Talk to Glide" }
            Orb(
                look.mode, { app.micLevel },
                Modifier.padding(start = 6.dp).size(84.dp).clip(CircleShape).clickable(remember { MutableInteractionSource() }, null, role = Role.Button, onClick = tap)
                    .semantics { contentDescription = what },
            )
        }
    }
}
