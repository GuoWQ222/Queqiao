package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The files screen's own rules: a PC path's last part, sizes as people read them, a job's progress. */
class FilesTest {
    @Test
    fun aPcPathShowsItsLastPart() {
        assertEquals("Desktop", lastPart("C:\\Users\\me\\Desktop"))
        assertEquals("Desktop", lastPart("C:\\Users\\me\\Desktop\\"))
        assertEquals("C:", lastPart("C:\\"))
        assertEquals("Downloads", lastPart("/home/me/Downloads"))
        assertEquals("/", lastPart("/"))
        assertEquals("", lastPart(""))
    }

    @Test
    fun sizesReadAsPeopleReadThem() {
        assertEquals("950 B", PhoneStorage.sizeText(950))
        assertEquals("12.3 KB", PhoneStorage.sizeText(12_300))
        assertEquals("4.5 MB", PhoneStorage.sizeText(4_500_000))
        assertEquals("1.20 GB", PhoneStorage.sizeText(1_200_000_000))
    }

    private fun job(state: String, bytes: Long, done: Long) =
        TransferJob(1, "a.pdf", false, 1, 0, bytes, done, state, "", null, true)

    @Test
    fun storageFailuresIdentifyTheReceivingDeviceOnly() {
        val received = job("failed", 10, 0).copy(storageFull = true)
        assertEquals(R.string.files_no_space_here, storageFailureText(received))
        assertEquals(R.string.files_no_space_pc, storageFailureText(received.copy(sending = true)))
        assertEquals(null, storageFailureText(received.copy(storageFull = false)))
    }

    @Test
    fun aJobsProgressIsAShareOfItsBytes() {
        assertEquals(0.25f, job("going", 400, 100).fraction, 0.001f)
        assertEquals(1f, job("going", 400, 500).fraction, 0.001f)
        assertEquals(0f, job("waiting", 0, 0).fraction, 0.001f)
        // An empty file that arrived counts whole.
        assertEquals(1f, job("done", 0, 0).fraction, 0.001f)
        assertTrue(job("failed", 400, 100).finished)
        assertTrue(job("cancelled", 400, 100).finished)
        assertFalse(job("paused", 400, 100).finished)
    }
}
