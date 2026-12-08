package com.queqiao.app

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

/**
 * Queqiao's own line icons for the session's controls (24 x 24, drawn with a 1.8 stroke and tinted where they are
 * shown): simple shapes, so the app needs no icon library.
 */
object QIcons {
    private fun icon(name: String, draw: PathBuilder.() -> Unit): ImageVector =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).apply {
            path(
                stroke = SolidColor(Color.White),
                strokeLineWidth = 1.8f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
                pathBuilder = draw,
            )
        }.build()

    /** A rectangle with rounded corners, clockwise from the top left. */
    private fun PathBuilder.box(left: Float, top: Float, right: Float, bottom: Float, r: Float) {
        moveTo(left + r, top)
        lineTo(right - r, top)
        arcTo(r, r, 0f, false, true, right, top + r)
        lineTo(right, bottom - r)
        arcTo(r, r, 0f, false, true, right - r, bottom)
        lineTo(left + r, bottom)
        arcTo(r, r, 0f, false, true, left, bottom - r)
        lineTo(left, top + r)
        arcTo(r, r, 0f, false, true, left + r, top)
        close()
    }

    private fun PathBuilder.dot(x: Float, y: Float) {
        moveTo(x, y)
        lineTo(x + 0.01f, y)
    }

    val Keyboard = icon("keyboard") {
        box(2.5f, 6f, 21.5f, 18f, 2.5f)
        for (x in listOf(6.5f, 10f, 13.5f, 17f)) dot(x, 9.8f)
        for (x in listOf(6.5f, 17f)) dot(x, 13.2f)
        moveTo(9.5f, 14.8f)
        lineTo(14.5f, 14.8f)
    }

    val Desktop = icon("desktop") {
        box(3f, 4f, 21f, 15.5f, 2f)
        moveTo(12f, 15.5f)
        lineTo(12f, 19.5f)
        moveTo(8f, 19.5f)
        lineTo(16f, 19.5f)
    }

    /** Two screens side by side (that PC's screens). */
    val Screens = icon("screens") {
        box(2f, 5f, 13f, 13.5f, 1.5f)
        box(11f, 9f, 22f, 17.5f, 1.5f)
        moveTo(7.5f, 13.5f)
        lineTo(7.5f, 17f)
        moveTo(5f, 17f)
        lineTo(9f, 17f)
        moveTo(16.5f, 17.5f)
        lineTo(16.5f, 20.5f)
        moveTo(14f, 20.5f)
        lineTo(19f, 20.5f)
    }

    /** A game controller. */
    val Gamepad = icon("gamepad") {
        moveTo(7f, 7f)
        lineTo(17f, 7f)
        arcTo(4.5f, 4.5f, 0f, false, true, 21.3f, 11f)
        lineTo(22f, 16.5f)
        arcTo(2.5f, 2.5f, 0f, false, true, 17.6f, 18.3f)
        lineTo(15.5f, 15.5f)
        lineTo(8.5f, 15.5f)
        lineTo(6.4f, 18.3f)
        arcTo(2.5f, 2.5f, 0f, false, true, 2f, 16.5f)
        lineTo(2.7f, 11f)
        arcTo(4.5f, 4.5f, 0f, false, true, 7f, 7f)
        close()
        moveTo(7.5f, 9.5f)
        lineTo(7.5f, 13f)
        moveTo(5.75f, 11.25f)
        lineTo(9.25f, 11.25f)
        dot(15.5f, 10.5f)
        dot(17.5f, 12.3f)
    }

    /** A mouse seen from above. */
    val Mouse = icon("mouse") {
        box(6.5f, 3f, 17.5f, 21f, 5.5f)
        moveTo(12f, 3f)
        lineTo(12f, 9.5f)
        moveTo(6.5f, 9.5f)
        lineTo(17.5f, 9.5f)
    }

    val Windows = icon("windows") {
        box(3f, 7.5f, 15.5f, 19f, 1.8f)
        moveTo(7.5f, 7.5f)
        lineTo(7.5f, 6.8f)
        arcTo(1.8f, 1.8f, 0f, false, true, 9.3f, 5f)
        lineTo(19.2f, 5f)
        arcTo(1.8f, 1.8f, 0f, false, true, 21f, 6.8f)
        lineTo(21f, 13.7f)
        arcTo(1.8f, 1.8f, 0f, false, true, 19.2f, 15.5f)
        lineTo(15.5f, 15.5f)
    }

    val Rotate = icon("rotate") {
        // Most of a circle, and an arrow head at its open end.
        moveTo(19.5f, 12f)
        arcTo(7.5f, 7.5f, 0f, true, true, 16.8f, 6.2f)
        moveTo(17.5f, 2.8f)
        lineTo(17.2f, 6.6f)
        lineTo(13.5f, 6.5f)
    }

    val Sound = icon("sound") {
        moveTo(4f, 9.5f)
        lineTo(7.5f, 9.5f)
        lineTo(11.5f, 5.5f)
        lineTo(11.5f, 18.5f)
        lineTo(7.5f, 14.5f)
        lineTo(4f, 14.5f)
        close()
        moveTo(15f, 9f)
        arcTo(4f, 4f, 0f, false, true, 15f, 15f)
        moveTo(17.5f, 6.5f)
        arcTo(7.5f, 7.5f, 0f, false, true, 17.5f, 17.5f)
    }

    val SoundOff = icon("sound_off") {
        moveTo(4f, 9.5f)
        lineTo(7.5f, 9.5f)
        lineTo(11.5f, 5.5f)
        lineTo(11.5f, 18.5f)
        lineTo(7.5f, 14.5f)
        lineTo(4f, 14.5f)
        close()
        moveTo(15f, 9.5f)
        lineTo(20f, 14.5f)
        moveTo(20f, 9.5f)
        lineTo(15f, 14.5f)
    }

    /** A monitor with its speaker silenced: the PC's own speakers muted. */
    val MutePc = icon("mute_pc") {
        box(2.5f, 4f, 17f, 14f, 1.8f)
        moveTo(9.75f, 14f)
        lineTo(9.75f, 18f)
        moveTo(6.5f, 18f)
        lineTo(13f, 18f)
        moveTo(17.5f, 15.5f)
        lineTo(21.5f, 19.5f)
        moveTo(21.5f, 15.5f)
        lineTo(17.5f, 19.5f)
    }

    val Clipboard = icon("clipboard") {
        box(5f, 4.5f, 19f, 21f, 2f)
        box(9f, 2.8f, 15f, 6.2f, 1f)
        moveTo(8.5f, 11f)
        lineTo(15.5f, 11f)
        moveTo(8.5f, 15f)
        lineTo(13.5f, 15f)
    }

    val Lock = icon("lock") {
        box(5f, 10.5f, 19f, 20.5f, 2f)
        moveTo(8f, 10.5f)
        lineTo(8f, 7.5f)
        arcTo(4f, 4f, 0f, false, true, 16f, 7.5f)
        lineTo(16f, 10.5f)
        moveTo(12f, 14.5f)
        lineTo(12f, 16.5f)
    }

    /** A microphone: its capsule, the cradle below it, and its stand. */
    val Microphone = icon("microphone") { microphone() }

    /** The microphone struck through: off. */
    val MicrophoneOff = icon("microphone_off") {
        microphone()
        moveTo(4f, 4f)
        lineTo(20f, 20f)
    }

    private fun PathBuilder.microphone() {
        box(9f, 3f, 15f, 14f, 3f)
        moveTo(5.5f, 11f)
        arcTo(6.5f, 6.5f, 0f, false, false, 18.5f, 11f)
        moveTo(12f, 17.5f)
        lineTo(12f, 21f)
        moveTo(8.5f, 21f)
        lineTo(15.5f, 21f)
    }

    /** The end of the session: an open ring and a bar (a power button). */
    val Power = icon("power") {
        moveTo(12f, 3.5f)
        lineTo(12f, 11.5f)
        moveTo(7.3f, 6.3f)
        arcTo(7.5f, 7.5f, 0f, true, false, 16.7f, 6.3f)
    }

    val Picture = icon("picture") {
        box(3f, 5f, 21f, 19f, 2f)
        moveTo(3.5f, 16f)
        lineTo(8.5f, 11f)
        lineTo(12f, 14.5f)
        lineTo(14.5f, 12f)
        lineTo(20.5f, 18f)
        dot(15.5f, 8.8f)
    }

    /** "HD" in a frame: the picture's quality. */
    val Quality = icon("quality") {
        box(2.5f, 5f, 21.5f, 19f, 2.5f)
        moveTo(6.5f, 9f)
        lineTo(6.5f, 15f)
        moveTo(10.5f, 9f)
        lineTo(10.5f, 15f)
        moveTo(6.5f, 12f)
        lineTo(10.5f, 12f)
        moveTo(13.5f, 9f)
        lineTo(15.5f, 9f)
        arcTo(3f, 3f, 0f, false, true, 18.5f, 12f)
        arcTo(3f, 3f, 0f, false, true, 15.5f, 15f)
        lineTo(13.5f, 15f)
        close()
    }

    val Shield = icon("shield") {
        moveTo(12f, 3f)
        lineTo(19f, 5.8f)
        lineTo(19f, 11.5f)
        curveTo(19f, 16f, 16f, 19.3f, 12f, 21f)
        curveTo(8f, 19.3f, 5f, 16f, 5f, 11.5f)
        lineTo(5f, 5.8f)
        close()
        moveTo(9f, 12f)
        lineTo(11.2f, 14.2f)
        lineTo(15.2f, 10f)
    }

    /** A key cap seen from above. */
    val Keys = icon("keys") {
        box(3.5f, 3.5f, 20.5f, 20.5f, 3f)
        box(7f, 7f, 17f, 15f, 1.5f)
        moveTo(9.5f, 18f)
        lineTo(14.5f, 18f)
    }

    /** Signal bars: the network. */
    val Network = icon("network") {
        moveTo(5f, 19f)
        lineTo(5f, 16f)
        moveTo(9.7f, 19f)
        lineTo(9.7f, 12.5f)
        moveTo(14.3f, 19f)
        lineTo(14.3f, 9f)
        moveTo(19f, 19f)
        lineTo(19f, 5f)
    }

    /** An open eye: watch only. */
    val Eye = icon("eye") {
        moveTo(2.5f, 12f)
        curveTo(5f, 7.5f, 8.3f, 5.5f, 12f, 5.5f)
        curveTo(15.7f, 5.5f, 19f, 7.5f, 21.5f, 12f)
        curveTo(19f, 16.5f, 15.7f, 18.5f, 12f, 18.5f)
        curveTo(8.3f, 18.5f, 5f, 16.5f, 2.5f, 12f)
        close()
        moveTo(15f, 12f)
        arcTo(3f, 3f, 0f, true, true, 15f, 11.99f)
    }

    /** Four small tiles: more. */
    val More = icon("more") {
        box(4f, 4f, 10.5f, 10.5f, 2f)
        box(13.5f, 4f, 20f, 10.5f, 2f)
        box(4f, 13.5f, 10.5f, 20f, 2f)
        box(13.5f, 13.5f, 20f, 20f, 2f)
    }

    /** A finger's touch with rings: the gestures. */
    val Guide = icon("guide") {
        moveTo(14f, 12f)
        arcTo(2f, 2f, 0f, true, true, 14f, 11.99f)
        moveTo(17f, 12f)
        arcTo(5f, 5f, 0f, true, true, 12f, 7f)
        moveTo(20.5f, 12f)
        arcTo(8.5f, 8.5f, 0f, true, true, 12f, 3.5f)
    }

    val ChevronRight = icon("chevron_right") {
        moveTo(9.5f, 6f)
        lineTo(15.5f, 12f)
        lineTo(9.5f, 18f)
    }

    val ChevronLeft = icon("chevron_left") {
        moveTo(14.5f, 6f)
        lineTo(8.5f, 12f)
        lineTo(14.5f, 18f)
    }

    val ChevronDown = icon("chevron_down") {
        moveTo(6f, 9.5f)
        lineTo(12f, 15.5f)
        lineTo(18f, 9.5f)
    }

    val ChevronUp = icon("chevron_up") {
        moveTo(6f, 14.5f)
        lineTo(12f, 8.5f)
        lineTo(18f, 14.5f)
    }

    val Close = icon("close") {
        moveTo(6.5f, 6.5f)
        lineTo(17.5f, 17.5f)
        moveTo(17.5f, 6.5f)
        lineTo(6.5f, 17.5f)
    }

    /** A folder: a tab on the left of its top edge. */
    val Folder = icon("folder") {
        moveTo(3f, 7f)
        arcTo(2f, 2f, 0f, false, true, 5f, 5f)
        lineTo(9.5f, 5f)
        lineTo(11.5f, 7.5f)
        lineTo(19f, 7.5f)
        arcTo(2f, 2f, 0f, false, true, 21f, 9.5f)
        lineTo(21f, 17f)
        arcTo(2f, 2f, 0f, false, true, 19f, 19f)
        lineTo(5f, 19f)
        arcTo(2f, 2f, 0f, false, true, 3f, 17f)
        close()
    }

    /** A page with a folded corner. */
    val File = icon("file") {
        moveTo(6f, 3f)
        lineTo(14f, 3f)
        lineTo(19f, 8f)
        lineTo(19f, 21f)
        lineTo(6f, 21f)
        close()
        moveTo(14f, 3f)
        lineTo(14f, 8f)
        lineTo(19f, 8f)
    }

    /** A drive: a flat box with a light. */
    val Drive = icon("drive") {
        box(3f, 8f, 21f, 16f, 2f)
        dot(17f, 12f)
        moveTo(6.5f, 12f)
        lineTo(11f, 12f)
    }

    /** Files both ways (the files tile): two arrows. */
    val Transfer = icon("transfer") {
        moveTo(7f, 4f)
        lineTo(7f, 16f)
        moveTo(3.5f, 12.5f)
        lineTo(7f, 16f)
        lineTo(10.5f, 12.5f)
        moveTo(17f, 20f)
        lineTo(17f, 8f)
        moveTo(13.5f, 11.5f)
        lineTo(17f, 8f)
        lineTo(20.5f, 11.5f)
    }

    /** To the PC: an arrow up out of a tray. */
    val Upload = icon("upload") {
        moveTo(12f, 15f)
        lineTo(12f, 4f)
        moveTo(7.5f, 8.5f)
        lineTo(12f, 4f)
        lineTo(16.5f, 8.5f)
        moveTo(4f, 14f)
        lineTo(4f, 19f)
        lineTo(20f, 19f)
        lineTo(20f, 14f)
    }

    /** To the phone: an arrow down into a tray. */
    val Download = icon("download") {
        moveTo(12f, 4f)
        lineTo(12f, 15f)
        moveTo(7.5f, 10.5f)
        lineTo(12f, 15f)
        lineTo(16.5f, 10.5f)
        moveTo(4f, 14f)
        lineTo(4f, 19f)
        lineTo(20f, 19f)
        lineTo(20f, 14f)
    }

    val Pause = icon("pause") {
        moveTo(9f, 6f)
        lineTo(9f, 18f)
        moveTo(15f, 6f)
        lineTo(15f, 18f)
    }

    val Play = icon("play") {
        moveTo(8f, 5f)
        lineTo(19f, 12f)
        lineTo(8f, 19f)
        close()
    }

    /** A circle with a tick: chosen. */
    val Check = icon("check") {
        moveTo(5f, 12.5f)
        lineTo(10f, 17.5f)
        lineTo(19.5f, 7f)
    }

    /** A speedometer (a download's speed): a dial open at the bottom, its needle to the right. */
    val Speed = icon("speed") {
        moveTo(4.2f, 18.5f)
        arcTo(9f, 9f, 0f, true, true, 19.8f, 18.5f)
        moveTo(12f, 14f)
        lineTo(16.7f, 8.2f)
        dot(12f, 14f)
    }

    /** A clock (the time left). */
    val Clock = icon("clock") {
        moveTo(21f, 12f)
        arcTo(9f, 9f, 0f, false, true, 3f, 12f)
        arcTo(9f, 9f, 0f, false, true, 21f, 12f)
        moveTo(12f, 7f)
        lineTo(12f, 12f)
        lineTo(15.8f, 14.3f)
    }

    /** An i in a circle (a word on what comes next). */
    val Info = icon("info") {
        moveTo(21f, 12f)
        arcTo(9f, 9f, 0f, false, true, 3f, 12f)
        arcTo(9f, 9f, 0f, false, true, 21f, 12f)
        dot(12f, 7.9f)
        moveTo(12f, 11f)
        lineTo(12f, 16.5f)
    }
}
