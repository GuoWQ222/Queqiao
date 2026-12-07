package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LeftSessionTest {
    private val phone = Device("phone-1", "Xiaomi M2102J2SC", true, false)
    private val otherPhone = Device("phone-2", "Pixel 8", true, false)

    private fun pc(controlledBy: String) = Device("pc-1", "LAPTOP-986HC95L", true, true, controlledBy)

    @Test
    fun theSessionTheLastRunLeftIsEndedWhileItsPcSaysThisPhoneControlsIt() {
        val pc = pc("Xiaomi M2102J2SC")
        assertEquals(pc, leftBehind("pc-1", "phone-1", listOf(pc, phone, otherPhone)))
    }

    @Test
    fun nothingIsEndedOnceThatPcEndedItOrAnotherDeviceControlsIt() {
        assertNull(leftBehind("pc-1", "phone-1", listOf(pc(""), phone)))
        assertNull(leftBehind("pc-1", "phone-1", listOf(pc("Pixel 8"), phone, otherPhone)))
    }

    @Test
    fun nothingIsEndedWithoutThisPhoneInTheListOrThatPcInIt() {
        // A list without this phone in it cannot tell its name: never compared with an empty one.
        assertNull(leftBehind("pc-1", "phone-1", listOf(pc("Xiaomi M2102J2SC"))))
        assertNull(leftBehind("pc-1", "", listOf(pc("Xiaomi M2102J2SC"), phone)))
        // The PC was removed from the account meanwhile.
        assertNull(leftBehind("pc-1", "phone-1", listOf(phone)))
        // Another PC controlled by this phone is not the one the last run left.
        assertNull(leftBehind("pc-2", "phone-1", listOf(pc("Xiaomi M2102J2SC"), phone)))
    }
}
