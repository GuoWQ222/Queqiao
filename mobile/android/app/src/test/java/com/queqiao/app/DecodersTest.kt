package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DecodersTest {
    // Android 10+: the platform says what is hardware.
    private fun hw(name: String, lowLatency: Boolean = false, sizeSupported: Boolean = true) =
        CodecEntry(name, hardware = true, softwareOnly = false, lowLatency = lowLatency, sizeSupported = sizeSupported)

    private fun sw(name: String, alias: Boolean = false) =
        CodecEntry(name, hardware = false, softwareOnly = true, alias = alias)

    @Test
    fun hardwareFirstThenTheSystemSoftwareDecoder() {
        val list = listOf(sw("c2.android.hevc.decoder"), hw("c2.qti.hevc.decoder"), sw("OMX.google.hevc.decoder", alias = true))
        assertEquals(listOf("c2.qti.hevc.decoder", "c2.android.hevc.decoder"), Decoders.chain(list))
    }

    @Test
    fun encodersAliasesSecureAndKnownBadDecodersAreSkipped() {
        val list = listOf(
            CodecEntry("c2.qti.avc.encoder", encoder = true, hardware = true, softwareOnly = false),
            CodecEntry("c2.qti.avc.decoder.secure", secure = true, hardware = true, softwareOnly = false),
            CodecEntry("c2.vendor.alias", alias = true, hardware = true, softwareOnly = false),
            CodecEntry("OMX.qcom.video.decoder.hevcswvdec", hardware = true, softwareOnly = false),
            sw("c2.android.hevc.decoder"),
        )
        assertNull(Decoders.hardware(list))
        assertEquals(listOf("c2.android.hevc.decoder"), Decoders.chain(list))
    }

    @Test
    fun belowAndroid10TheNameTellsSoftwareFromHardware() {
        val list = listOf(
            CodecEntry("OMX.google.h264.decoder"),
            CodecEntry("OMX.qcom.video.decoder.hevcswvdec"),
            CodecEntry("OMX.SEC.avc.sw.dec"),
            CodecEntry("OMX.ffmpeg.h264.decoder"),
            CodecEntry("someapp.decoder"),
            CodecEntry("OMX.MTK.VIDEO.DECODER.AVC"),
        )
        assertEquals(listOf("OMX.MTK.VIDEO.DECODER.AVC", "OMX.google.h264.decoder"), Decoders.chain(list))
        assertTrue(Decoders.softwareByName("c2.android.avc.decoder"))
        assertFalse(Decoders.softwareByName("c2.exynos.h264.decoder"))
    }

    @Test
    fun aDecoderForTheSizeThenOneWithLowLatencyThenThePhonesOrder() {
        val list = listOf(
            hw("c2.vendor.small", sizeSupported = false, lowLatency = true),
            hw("c2.vendor.plain"),
            hw("c2.vendor.low_latency", lowLatency = true),
            hw("c2.vendor.other"),
        )
        assertEquals("c2.vendor.low_latency", Decoders.hardware(list)?.name)
        assertEquals("c2.vendor.plain", Decoders.hardware(listOf(hw("c2.vendor.plain"), hw("c2.vendor.other")))?.name)
    }

    @Test
    fun codec2SoftwareBeforeOpenMax() {
        val list = listOf(sw("OMX.google.h264.decoder"), sw("c2.android.avc.decoder"))
        assertEquals(listOf("c2.android.avc.decoder"), Decoders.chain(list))
    }

    @Test
    fun aPhoneListingNothingGetsThePlatformDefault() {
        assertEquals(listOf(""), Decoders.chain(emptyList()))
        // Only a vendor's own software decoder: that one.
        assertEquals(listOf("c2.vendor.sw"), Decoders.chain(listOf(sw("c2.vendor.sw"))))
    }

    @Test
    fun vendorKeysOnlyWhenTheDecoderListsThem() {
        assertEquals(emptyList<Pair<String, VendorKey>>(), Decoders.vendorKeys(emptyMap()))
        val qualcomm = mapOf(
            "vendor.qti-ext-dec-low-latency.enable" to Decoders.TYPE_INTEGER,
            "vendor.qti-ext-dec-picture-order.enable" to Decoders.TYPE_INTEGER,
            "vendor.qti-ext-dec-error-correction.conceal" to Decoders.TYPE_INTEGER,
            "vendor.qti-ext-output-fence.enable" to Decoders.TYPE_INTEGER,
        )
        assertEquals(
            listOf("vendor.qti-ext-dec-low-latency.enable", "vendor.qti-ext-dec-picture-order.enable"),
            Decoders.vendorKeys(qualcomm).map { it.first },
        )
    }

    @Test
    fun vendorKeysWithAFieldNameAfterThemAndNumberTypesOnly() {
        val mediatek = mapOf(
            "vendor.mtk.vdec.no-reorder.value" to Decoders.TYPE_INTEGER,
            "vendor.mtk.vdec.low-latency.mode" to 4, // a string: left alone
            "vendor.mtk.vdec.force-max-freq" to Decoders.TYPE_INTEGER,
        )
        assertEquals(listOf("vendor.mtk.vdec.no-reorder.value"), Decoders.vendorKeys(mediatek).map { it.first })
    }

    @Test
    fun formatKeysForLowLatency() {
        assertEquals(mapOf<String, Number>("priority" to 0), Decoders.formatKeys(false, emptyMap()))
        val keys = Decoders.formatKeys(true, mapOf("vendor.low-latency.enable" to Decoders.TYPE_LONG))
        assertEquals(1, keys["low-latency"])
        assertEquals(0, keys["priority"])
        assertEquals(1L, keys["vendor.low-latency.enable"])
    }

    @Test
    fun setupsStepDownFromEverythingToPlain() {
        val vendor = mapOf("vendor.qti-ext-dec-low-latency.enable" to Decoders.TYPE_INTEGER)
        val full = Decoders.formatKeys(true, vendor, Setup.Full, operatingRate = true)
        assertEquals(Short.MAX_VALUE.toInt(), full["operating-rate"])
        assertEquals(1, full["vendor.qti-ext-dec-low-latency.enable"])
        // Standard: Android's own keys only, no vendor keys and no operating rate.
        val standard = Decoders.formatKeys(true, vendor, Setup.Standard, operatingRate = true)
        assertEquals(mapOf<String, Number>("low-latency" to 1, "priority" to 0), standard)
        assertEquals(emptyMap<String, Number>(), Decoders.formatKeys(true, vendor, Setup.Plain, operatingRate = true))
        assertEquals(listOf(Setup.Full, Setup.Standard, Setup.Plain), Setup.values().toList())
    }

    @Test
    fun theHighestOperatingRateIsForQualcommHardwareOnly() {
        assertTrue(Decoders.operatingRate("c2.qti.avc.decoder.low_latency"))
        assertTrue(Decoders.operatingRate("OMX.qcom.video.decoder.hevc"))
        assertFalse(Decoders.operatingRate("OMX.qcom.video.decoder.hevcswvdec"))
        assertFalse(Decoders.operatingRate("c2.exynos.h264.decoder"))
        assertFalse(Decoders.operatingRate("c2.android.avc.decoder"))
    }

    @Test
    fun theRealTimeSizeIsTheLargestTheDecoderTakesAtThatRate() {
        // A decoder that does 1080p at 60 and 4K at 30 (pixels a second as its answer).
        val supported = { w: Int, h: Int, fps: Double -> w.toLong() * h * fps <= 1920L * 1080 * 60 }
        assertEquals(1920 to 1080, Decoders.realTimeSize(60.0, supported))
        assertEquals(2560 to 1440, Decoders.realTimeSize(30.0, supported))
        assertEquals(3840 to 2160, Decoders.realTimeSize(30.0) { w, h, fps -> w.toLong() * h * fps <= 3840L * 2160 * 30 })
        assertEquals(0 to 0, Decoders.realTimeSize(60.0) { _, _, _ -> false })
    }

    @Test
    fun physicalKeysAreThePcsKeys() {
        assertEquals(0x1E to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_A))
        assertEquals(0x2C to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_Z))
        assertEquals(0x0B to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_0))
        assertEquals(0x02 to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_1))
        assertEquals(Keys.CTRL to true, Keys.forPhysical(android.view.KeyEvent.KEYCODE_CTRL_RIGHT))
        assertEquals(Keys.CTRL to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_CTRL_LEFT))
        assertEquals(0x36 to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_SHIFT_RIGHT))
        assertEquals(Keys.LEFT to true, Keys.forPhysical(android.view.KeyEvent.KEYCODE_DPAD_LEFT))
        assertEquals(Keys.ENTER to true, Keys.forPhysical(android.view.KeyEvent.KEYCODE_NUMPAD_ENTER))
        assertEquals(0x49 to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_NUMPAD_9))
        assertEquals(Keys.ESC to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_ESCAPE))
        assertEquals(Keys.ESC to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_BACK, 1))
        assertNull(Keys.forPhysical(android.view.KeyEvent.KEYCODE_BACK, 158))
        assertEquals(Keys.ESC to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_BACK, 158, true))
        assertNull(Keys.forPhysical(android.view.KeyEvent.KEYCODE_BACK, 0, true))
        assertEquals(Keys.WIN to true, Keys.forPhysical(android.view.KeyEvent.KEYCODE_META_LEFT))
        assertEquals(Keys.TAB to false, Keys.forPhysical(android.view.KeyEvent.KEYCODE_TAB))
        assertNull(Keys.forPhysical(android.view.KeyEvent.KEYCODE_VOLUME_UP))
    }

    @Test
    fun touchCurvesFollowTheFingersSpeed() {
        assertEquals(1.2f, SessionView.touchpadGain(0f), 1e-6f)
        assertEquals(3.2f, SessionView.touchpadGain(5f), 1e-6f)
        assertTrue(SessionView.touchpadGain(0.5f) in 1.9f..2.1f)
        assertEquals(1f, SessionView.scrollBoost(0.3f), 0f)
        assertEquals(2f, SessionView.scrollBoost(1f), 0f)
        assertEquals(3f, SessionView.scrollBoost(2f), 0f)
    }

    @Test
    fun everyVendorGroupHasKeys() {
        assertEquals(
            setOf("Qualcomm", "MediaTek", "Samsung", "HiSilicon", "NVIDIA", "Amlogic", "generic"),
            Decoders.VENDOR_KEYS.keys,
        )
        assertTrue(Decoders.VENDOR_KEYS.values.flatten().all { it.name.startsWith("vendor.") && it.value == 1 })
    }

    private val landscape = Configured(codec = 2, width = 1920, height = 1080)

    @Test
    fun cutoverAtAKeyframe() {
        assertEquals(Cutover.Rebuild, Decoders.cutover(null, 2, 1920, 1080))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 0, 1920, 1080))
        assertEquals(Cutover.Keep, Decoders.cutover(landscape, 2, 1920, 1080))
        assertEquals(Cutover.Keep, Decoders.cutover(landscape, 2, 0, 0))
        // Any other size, smaller or larger (a picture size chosen, another screen, the PC turned to portrait): a
        // new decoder, never the same one flushed (Decoders.cutover: a tablet closing the app, 2026-12-05).
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 1280, 720))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 1728, 1080))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 2560, 1440))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 1080, 1920))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape.copy(width = 1280, height = 720), 2, 1920, 1080))
    }

    @Test
    fun aDecoderThatCannotStartIsLeftAtOnce() {
        val chain = DecoderChain(listOf("hw", "sw"))
        assertEquals(DecoderChain.Step.Next, chain.fault(Fault.StartFailed, 0))
        assertEquals("sw", chain.current)
        assertEquals(DecoderChain.Step.Wrapped, chain.fault(Fault.StartFailed, 0))
        assertEquals("hw", chain.current)
    }

    @Test
    fun twoFailuresWithinTheWindowMoveOn() {
        val chain = DecoderChain(listOf("hw", "sw"))
        assertEquals(DecoderChain.Step.Same, chain.fault(Fault.CodecError, 1_000))
        assertEquals("hw", chain.current)
        assertEquals(DecoderChain.Step.Next, chain.fault(Fault.NoPicture, 5_000))
        assertEquals("sw", chain.current)
        // The strikes start again with the next decoder.
        assertEquals(DecoderChain.Step.Same, chain.fault(Fault.Stuck, 6_000))
        assertEquals(DecoderChain.Step.Wrapped, chain.fault(Fault.CodecError, 7_000))
        assertEquals("hw", chain.current)
    }

    @Test
    fun failuresFarApartAndReclaimsDoNotMoveOn() {
        val chain = DecoderChain(listOf("hw", "sw"))
        assertEquals(DecoderChain.Step.Same, chain.fault(Fault.CodecError, 0))
        assertEquals(DecoderChain.Step.Same, chain.fault(Fault.CodecError, 31_000))
        repeat(5) { assertEquals(DecoderChain.Step.Same, chain.fault(Fault.Reclaimed, 32_000L + it)) }
        assertEquals("hw", chain.current)
        assertEquals(DecoderChain.Step.Next, chain.fault(Fault.CodecError, 40_000))
    }
}
