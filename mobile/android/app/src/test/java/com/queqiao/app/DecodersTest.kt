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
    fun everyVendorGroupHasKeys() {
        assertEquals(
            setOf("Qualcomm", "MediaTek", "Samsung", "HiSilicon", "NVIDIA", "Amlogic", "generic"),
            Decoders.VENDOR_KEYS.keys,
        )
        assertTrue(Decoders.VENDOR_KEYS.values.flatten().all { it.name.startsWith("vendor.") && it.value == 1 })
    }

    private val landscape = Configured(codec = 2, width = 1920, height = 1080, maxWidth = 1920, maxHeight = 1080, adaptive = true)

    @Test
    fun cutoverAtAKeyframe() {
        assertEquals(Cutover.Rebuild, Decoders.cutover(null, 2, 1920, 1080))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 0, 1920, 1080))
        assertEquals(Cutover.Keep, Decoders.cutover(landscape, 2, 1920, 1080))
        assertEquals(Cutover.Keep, Decoders.cutover(landscape, 2, 0, 0))
        assertEquals(Cutover.Flush, Decoders.cutover(landscape, 2, 1280, 720))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 2560, 1440))
        // Turned to portrait on the PC: taller than it was set up for.
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape, 2, 1080, 1920))
        assertEquals(Cutover.Rebuild, Decoders.cutover(landscape.copy(adaptive = false), 2, 1280, 720))
        // Back up to the size it was set up for after a smaller stream: in place again.
        assertEquals(Cutover.Flush, Decoders.cutover(landscape.copy(width = 1280, height = 720), 2, 1920, 1080))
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
