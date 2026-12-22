package io.github.siddhantkashyap.glide

import android.animation.ValueAnimator
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp

val Night = Color(0xFF080B1C)
val Ink = Color(0xFFEEF0FB)
val Soft = Color(0xFFA9B0D3)
val Cyan = Color(0xFF9FF3FF)
val Glass = Color(0x14FFFFFF)
val GlassEdge = Color(0x24FFFFFF)
val Bad = Color(0xFFFF9C8F)

@OptIn(ExperimentalTextApi::class)
private fun font(res: Int, vararg weights: Int) = FontFamily(weights.map {
    Font(res, FontWeight(it), variationSettings = FontVariation.Settings(FontVariation.weight(it)))
})

val Display = font(R.font.bricolage, 600, 700)
val Body = font(R.font.instrument, 400, 500, 600)

private fun display(size: Int, line: Int) =
    TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = size.sp, lineHeight = line.sp, letterSpacing = (-0.015).em)
private fun body(size: Int, line: Int, w: Int = 400) =
    TextStyle(fontFamily = Body, fontWeight = FontWeight(w), fontSize = size.sp, lineHeight = line.sp)

@Composable
fun GlideTheme(content: @Composable () -> Unit) = MaterialTheme(
    darkColorScheme(
        primary = Cyan, onPrimary = Night, background = Night, surface = Night, onBackground = Ink, onSurface = Ink,
        onSurfaceVariant = Soft, outline = GlassEdge, surfaceContainerHighest = Color(0xFF1A2042), error = Bad,
    ),
    typography = Typography(
        displaySmall = display(38, 42), headlineMedium = display(30, 35), titleLarge = display(22, 27),
        bodyLarge = body(17, 25), bodyMedium = body(15, 22), labelLarge = body(16, 20, 600), labelMedium = body(14, 18, 500), bodySmall = body(13, 18),
    ),
) {
    CompositionLocalProvider(LocalContentColor provides Ink, LocalTextStyle provides MaterialTheme.typography.bodyLarge, content = content)
}

/** The night sky behind everything: the same light as Glide's website. */
@Composable
fun Sky(content: @Composable BoxScope.() -> Unit) = Box(Modifier.fillMaxSize()) {
    Canvas(Modifier.fillMaxSize()) {
        drawRect(Night)
        light(Color(0x8C23439F), 0.02f, 0.98f, 0.95f)
        light(Color(0x805E34AA), 1.0f, 0.90f, 0.90f)
        light(Color(0x59188CAA), 0.55f, 1.06f, 0.75f)
        light(Color(0x33402A90), 0.95f, 0.0f, 0.70f)
    }
    content()
}

private fun DrawScope.light(c: Color, x: Float, y: Float, r: Float) {
    val at = Offset(size.width * x, size.height * y)
    val rad = size.width * r
    drawCircle(Brush.radialGradient(listOf(c, c.copy(alpha = c.alpha * 0.45f), Color.Transparent), at, rad), rad, at)
}

/** The orb, filling about two thirds of its box so the glow has room. */
@Composable
fun Orb(mode: Mode, level: () -> Float, modifier: Modifier = Modifier) {
    val painter = remember { OrbPainter() }
    var frame by remember { mutableLongStateOf(0L) }
    val moving = remember { ValueAnimator.areAnimatorsEnabled() }
    if (moving) LaunchedEffect(Unit) { while (true) withFrameMillis { frame = it } }
    Canvas(modifier) {
        frame   // redraw on every frame
        drawIntoCanvas {
            painter.draw(it.nativeCanvas, size.width / 2, size.height / 2, size.minDimension * 0.33f, mode, if (mode == Mode.Listening) level() else 0f, moving)
        }
    }
}
