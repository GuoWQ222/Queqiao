package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The keyboard panel's PC keyboard: what reaches the PC for each way of pressing its keys. */
class PcKeyPressesTest {
    private val sent = mutableListOf<String>()
    private val presses = PcKeyPresses { code, down -> sent.add("${name(code)}${if (down) "+" else "-"}") }

    private fun name(code: Int) = when (code) {
        Keys.CTRL -> "Ctrl"
        Keys.SHIFT -> "Shift"
        Keys.ALT -> "Alt"
        Keys.WIN -> "Win"
        C -> "C"
        S -> "S"
        Keys.BACKSPACE -> "Bksp"
        Keys.RIGHT -> "Right"
        else -> "%02X".format(code)
    }

    @Test
    fun aTapIsTheKeyDownAndUp() {
        presses.tap(C)
        assertEquals(listOf("C+", "C-"), sent)
    }

    @Test
    fun aModifierHeldByOneFingerCombinesWithAKeyTappedByAnother() {
        presses.modifierDown(Keys.CTRL)
        assertTrue(presses.isDown(Keys.CTRL))
        presses.tap(C)
        presses.modifierUp(Keys.CTRL)
        assertEquals(listOf("Ctrl+", "C+", "C-", "Ctrl-"), sent)
        assertTrue(!presses.isDown(Keys.CTRL))
    }

    @Test
    fun aModifierTappedAloneIsThatKeyAlone() {
        // Shift alone switches a Chinese input method's language on the PC; Win alone opens Start.
        presses.modifierDown(Keys.SHIFT)
        presses.modifierUp(Keys.SHIFT)
        assertEquals(listOf("Shift+", "Shift-"), sent)
    }

    @Test
    fun combiningTappedModifiersWaitForTheNextKeyAndAreLetGoAfterIt() {
        presses.combining(true)
        presses.modifierDown(Keys.CTRL)
        presses.modifierUp(Keys.CTRL)
        presses.modifierDown(Keys.SHIFT)
        presses.modifierUp(Keys.SHIFT)
        assertEquals(emptyList<String>(), sent)
        assertTrue(presses.isDown(Keys.CTRL) && presses.isDown(Keys.SHIFT))
        presses.tap(S)
        assertEquals(listOf("Ctrl+", "Shift+", "S+", "S-", "Shift-", "Ctrl-"), sent)
        assertTrue(presses.latched.isEmpty())
        // The next key goes alone.
        sent.clear()
        presses.tap(C)
        assertEquals(listOf("C+", "C-"), sent)
    }

    @Test
    fun combiningAModifierTappedTwiceIsForgotten() {
        presses.combining(true)
        presses.modifierDown(Keys.ALT)
        presses.modifierDown(Keys.ALT)
        presses.tap(C)
        assertEquals(listOf("C+", "C-"), sent)
    }

    @Test
    fun aHeldKeyRepeatsAndTheLatchedModifiersStayDownMeanwhile() {
        presses.combining(true)
        presses.modifierDown(Keys.SHIFT)
        presses.keyDown(Keys.RIGHT)
        presses.keyDown(Keys.RIGHT)
        presses.keyDown(Keys.RIGHT)
        presses.keyUp(Keys.RIGHT)
        assertEquals(listOf("Shift+", "Right+", "Right+", "Right+", "Right-", "Shift-"), sent)
    }

    @Test
    fun turningCombiningOffForgetsWhatWaitsButLetsGoWhatWasSent() {
        presses.combining(true)
        presses.modifierDown(Keys.CTRL)
        presses.combining(false)
        presses.tap(C)
        assertEquals(listOf("C+", "C-"), sent)
        sent.clear()
        presses.combining(true)
        presses.modifierDown(Keys.CTRL)
        presses.keyDown(Keys.BACKSPACE)
        presses.combining(false)
        presses.keyUp(Keys.BACKSPACE)
        assertEquals(listOf("Ctrl+", "Bksp+", "Bksp-", "Ctrl-"), sent)
    }

    @Test
    fun closingThePanelLetsGoOfEverythingItHolds() {
        presses.modifierDown(Keys.ALT)
        presses.keyDown(Keys.BACKSPACE)
        presses.releaseAll()
        assertEquals(listOf("Alt+", "Bksp+", "Bksp-", "Alt-"), sent)
        sent.clear()
        presses.releaseAll()
        assertEquals(emptyList<String>(), sent)
    }

    @Test
    fun thePagesAreRowsOfKeysThatFillTheirWidth() {
        // Every row of a page is as wide as the others (the typing page 10 keys, the other 6), every key a known
        // scancode once.
        for (page in PcKeyboardLayout.PAGES) {
            val widths = page.map { row -> row.sumOf { it.wide.toDouble() } }.toSet()
            assertEquals(1, widths.size)
        }
        val codes = PcKeyboardLayout.PAGES.flatten().flatten().map { it.code }.filter { it >= 0 } +
            PcKeyboardLayout.MODIFIERS.map { it.code }
        assertEquals(codes.size, codes.toSet().size)
    }

    private companion object {
        const val C = 0x2E
        const val S = 0x1F
    }
}
