package com.queqiao.app

import androidx.core.content.FileProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/**
 * Where files from the PC go on this phone (PhoneStorage.receiveFolder), checked on the device itself: Android 11+
 * lets the app make, rename and remove its own files in the shared Download/Queqiao by path, as the core does with
 * each file ("name.queqiao-part", then renamed); older versions without the storage permission use the app's own
 * folder. Either way another app can be given a received file to open (the FileProvider's paths cover it).
 */
@RunWith(AndroidJUnit4::class)
class FilesStorageTest {
    @Test
    fun receivedFilesGoWhereThePhoneShowsThemAndOpenInOtherApps() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val folder = PhoneStorage.receiveFolder(context)
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            assertEquals(PhoneStorage.sharedFolder().absolutePath, folder.absolutePath)
            assertEquals("Download/Queqiao", PhoneStorage.describe(context, folder))
        } else if (PhoneStorage.needsPermission(context)) {
            assertEquals(PhoneStorage.ownFolder(context).absolutePath, folder.absolutePath)
        }
        assertTrue("$folder writable", PhoneStorage.writable(folder))
        // As the core receives a file: a part file renamed when whole.
        val part = File(folder, "storage-test.pdf.queqiao-part")
        val whole = File(folder, "storage-test.pdf")
        whole.delete()
        part.writeBytes(ByteArray(10_000) { it.toByte() })
        assertTrue("renamed", part.renameTo(whole))
        assertEquals(10_000L, whole.length())
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", whole)
        assertEquals("content", uri.scheme)
        context.contentResolver.openInputStream(uri)!!.use { assertEquals(10_000, it.readBytes().size) }
        assertTrue("removed", whole.delete())
    }
}
