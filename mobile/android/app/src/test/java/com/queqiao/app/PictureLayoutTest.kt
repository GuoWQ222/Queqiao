package com.queqiao.app

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Test
import kotlin.math.max
import kotlin.math.min
import kotlin.random.Random

class PictureLayoutTest {
    private fun layout(vw: Int, vh: Int, pw: Int, ph: Int, zoom: Float = 1f, panX: Float = 0f, panY: Float = 0f) =
        PictureLayout().apply {
            viewWidth = vw
            viewHeight = vh
            pictureWidth = pw
            pictureHeight = ph
            this.zoom = zoom
            this.panX = panX
            this.panY = panY
        }

    private fun assertArea(expected: Area, actual: Area) {
        assertEquals(expected.left, actual.left, 1e-3f)
        assertEquals(expected.top, actual.top, 1e-3f)
        assertEquals(expected.width, actual.width, 1e-3f)
        assertEquals(expected.height, actual.height, 1e-3f)
    }

    @Test
    fun aWidePictureInAPortraitViewHasBandsAboveAndBelow() {
        assertArea(Area(0f, 896.25f, 1080f, 607.5f), layout(1080, 2400, 1920, 1080).fitted())
    }

    @Test
    fun aWidePictureInALandscapeViewHasBandsLeftAndRight() {
        // 2400x1080 phone, 1920x1080 picture: height fits, 240 px each side.
        assertArea(Area(240f, 0f, 1920f, 1080f), layout(2400, 1080, 1920, 1080).fitted())
    }

    @Test
    fun noPictureYetIsSixteenByNine() {
        assertArea(layout(1000, 1000, 1600, 900).fitted(), layout(1000, 1000, 0, 0).fitted())
    }

    @Test
    fun zoomGrowsAboutTheCentreAndPanMovesIt() {
        val l = layout(2400, 1080, 1920, 1080, zoom = 2f, panX = 100f, panY = -50f)
        assertArea(Area(240f - 960f + 100f, -540f - 50f, 3840f, 2160f), l.shown())
    }

    @Test
    fun panIsKeptWithinThePicture() {
        val l = layout(2400, 1080, 1920, 1080, zoom = 2f, panX = 5000f, panY = -5000f)
        l.clampPan()
        // 3840x2160 over 2400x1080: (3840-2400)/2 = 720 and (2160-1080)/2 = 540 at most.
        assertEquals(720f, l.panX, 0f)
        assertEquals(-540f, l.panY, 0f)
        val fitted = layout(2400, 1080, 1920, 1080, zoom = 1f, panX = 30f, panY = 30f)
        fitted.clampPan()
        assertEquals(0f, fitted.panX, 0f)
        assertEquals(0f, fitted.panY, 0f)
    }

    @Test
    fun aZoomedPlaceHoldsForAnotherViewAndPictureSize() {
        // Zoomed 2.5x on the picture's point (0.7, 0.3) in a landscape view.
        val before = layout(2400, 1080, 2560, 1440)
        before.zoomAt(2.5f, 0.7f, 0.3f)
        val (cx, cy) = before.centre()
        assertEquals(0.7f, cx, 1e-3f)
        assertEquals(0.3f, cy, 1e-3f)
        assertEquals(before.toRemote(1200f, 540f).first, 0.7f, 1e-3f)
        // The next session: the phone upright, the PC's picture another size: the same point in the middle.
        val after = layout(1080, 2400, 1920, 1080)
        after.zoomAt(2.5f, cx, cy)
        assertEquals(2.5f, after.zoom, 1e-6f)
        val (x, y) = after.toRemote(540f, 1200f)
        assertEquals(0.7f, x, 1e-3f)
        // Upright, the zoomed picture is shorter than the view: centred that way, as clampPan keeps it.
        assertEquals(0.5f, y, 1e-3f)
        // A point near the edge goes only as far as the picture reaches (no empty band).
        val edge = layout(2400, 1080, 2560, 1440)
        edge.zoomAt(2f, 1f, 0f)
        assertEquals(edge.viewWidth.toFloat(), edge.shown().left + edge.shown().width, 1e-2f)
        assertEquals(0f, edge.shown().top, 1e-2f)
        // Not zoomed: centred whatever the point.
        val whole = layout(2400, 1080, 2560, 1440)
        whole.zoomAt(1f, 0.9f, 0.9f)
        assertEquals(0f, whole.panX, 1e-6f)
        assertEquals(0f, whole.panY, 1e-6f)
    }

    @Test
    fun touchesMapOntoTheRemoteScreen() {
        val l = layout(2400, 1080, 1920, 1080)
        assertEquals(0f to 0f, l.toRemote(240f, 0f))
        assertEquals(1f to 1f, l.toRemote(2160f, 1080f))
        assertEquals(0.5f to 0.5f, l.toRemote(1200f, 540f))
        // Beside the picture: its nearest edge.
        assertEquals(0f to 0.5f, l.toRemote(10f, 540f))
        val zoomed = layout(2400, 1080, 1920, 1080, zoom = 2f)
        assertEquals(0.5f to 0.5f, zoomed.toRemote(1200f, 540f))
        assertEquals(0.25f, zoomed.toRemote(240f, 540f).first, 1e-6f)
    }

    /** The layout as SessionView had it before the renderer (view pixels; it moved the SurfaceView there). */
    private fun oldToRemote(width: Int, height: Int, pictureWidth: Int, pictureHeight: Int, zoom: Float,
                            panX: Float, panY: Float, x: Float, y: Float): Pair<Float, Float> {
        val pw = if (pictureWidth > 0) pictureWidth.toFloat() else 16f
        val ph = if (pictureHeight > 0) pictureHeight.toFloat() else 9f
        val scale = min(width / pw, height / ph)
        val fw = pw * scale
        val fh = ph * scale
        val f = floatArrayOf((width - fw) / 2, (height - fh) / 2, fw, fh)
        var px = panX
        var py = panY
        val w = f[2] * zoom
        val h = f[3] * zoom
        val limitX = max(0f, (w - width) / 2)
        val limitY = max(0f, (h - height) / 2)
        px = px.coerceIn(-limitX, limitX)
        py = py.coerceIn(-limitY, limitY)
        if (w <= width) px = 0f
        if (h <= height) py = 0f
        val s = floatArrayOf(f[0] - (w - f[2]) / 2 + px, f[1] - (h - f[3]) / 2 + py, w, h)
        return ((x - s[0]) / s[2]).coerceIn(0f, 1f) to ((y - s[1]) / s[3]).coerceIn(0f, 1f)
    }

    @Test
    fun touchMappingIsTheSameAsBefore() {
        val random = Random(7)
        repeat(2000) {
            val vw = random.nextInt(200, 3000)
            val vh = random.nextInt(200, 3000)
            val pw = if (random.nextInt(10) == 0) 0 else random.nextInt(320, 4000)
            val ph = if (pw == 0) 0 else random.nextInt(240, 2400)
            val zoom = 1f + random.nextFloat() * 4f
            val panX = (random.nextFloat() - 0.5f) * 4000f
            val panY = (random.nextFloat() - 0.5f) * 4000f
            val x = random.nextFloat() * vw
            val y = random.nextFloat() * vh
            val l = layout(vw, vh, pw, ph, zoom, panX, panY)
            l.clampPan()
            val expected = oldToRemote(vw, vh, pw, ph, zoom, panX, panY, x, y)
            val actual = l.toRemote(x, y)
            assertEquals(expected.first, actual.first, 0f)
            assertEquals(expected.second, actual.second, 0f)
        }
    }

    @Test
    fun placementIsTheShownAreaAsFractionsOfTheView() {
        val l = layout(2400, 1080, 1920, 1080, zoom = 2f, panX = 100f)
        assertArea(Area((240f - 960f + 100f) / 2400f, -0.5f, 1.6f, 2f), l.placement())
    }

    @Test
    fun cornersAreClipSpaceOfThePlacement() {
        // The whole view: the whole window.
        assertArrayEquals(floatArrayOf(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f), PictureLayout.corners(Area(0f, 0f, 1f, 1f)), 0f)
        // Left half, top quarter: x -1..0, y 1..0.5 (y up in clip space).
        assertArrayEquals(
            floatArrayOf(-1f, 0.5f, 0f, 0.5f, -1f, 1f, 0f, 1f),
            PictureLayout.corners(Area(0f, 0f, 0.5f, 0.25f)), 1e-6f,
        )
    }

    @Test
    fun whatIsDrawnIsWhereTouchesMap() {
        // A window the size of the view: the drawn rectangle back in view pixels is the one touches map through.
        val random = Random(11)
        repeat(500) {
            val vw = random.nextInt(200, 3000)
            val vh = random.nextInt(200, 3000)
            val l = layout(vw, vh, random.nextInt(320, 4000), random.nextInt(240, 2400), 1f + random.nextFloat() * 4f,
                (random.nextFloat() - 0.5f) * 4000f, (random.nextFloat() - 0.5f) * 4000f)
            l.clampPan()
            val c = PictureLayout.corners(l.placement())
            val left = (c[0] + 1) / 2 * vw
            val right = (c[2] + 1) / 2 * vw
            val top = (1 - c[5]) / 2 * vh
            val bottom = (1 - c[1]) / 2 * vh
            val s = l.shown()
            val tolerance = 1e-3f * max(vw, vh) * l.zoom
            assertEquals(s.left, left, tolerance)
            assertEquals(s.left + s.width, right, tolerance)
            assertEquals(s.top, top, tolerance)
            assertEquals(s.top + s.height, bottom, tolerance)
        }
    }

    @Test
    fun aCoveredPortraitViewMovesThePictureUpJustAboveTheCover() {
        // 1080x2400 portrait, the picture 607.5 high centred at 896.25; the keyboard panel covers 1200 px.
        val l = layout(1080, 2400, 1920, 1080)
        l.coveredBottom = 1200f
        l.clampPan()
        assertEquals(1200f - 607.5f, l.shown().top, 1e-3f)
        // It fits the uncovered part whole: nothing to move with a finger, and a pan does not move it.
        assertEquals(false, l.movable())
        l.panY = 300f
        l.clampPan()
        assertEquals(1200f - 607.5f, l.shown().top, 1e-3f)
        // A cover that leaves it where it is (below the centred picture's bottom) changes nothing.
        l.coveredBottom = 500f
        l.clampPan()
        assertEquals(0f, l.panY, 0f)
        // Uncovered again: centred.
        l.coveredBottom = 0f
        l.clampPan()
        assertEquals(896.25f, l.shown().top, 1e-3f)
    }

    @Test
    fun aCoveredLandscapeViewLetsThePictureMoveUpAsFarAsTheCover() {
        // 2400x1080 landscape, the picture its whole height; the panel covers 600 px: the picture may move up 600.
        val l = layout(2400, 1080, 1920, 1080)
        l.coveredBottom = 600f
        l.clampPan()
        assertEquals(0f, l.panY, 0f)
        assertEquals(true, l.movable())
        l.panY = -5000f
        l.clampPan()
        assertEquals(-600f, l.panY, 0f)
        l.panY = 5000f
        l.clampPan()
        assertEquals(0f, l.panY, 0f)
        // Without the cover it is fitted again and stays put.
        l.panY = -600f
        l.coveredBottom = 0f
        l.clampPan()
        assertEquals(0f, l.panY, 0f)
        assertEquals(false, l.movable())
    }

    @Test
    fun thePointerIsBroughtAboveTheCover() {
        val l = layout(2400, 1080, 1920, 1080)
        l.coveredBottom = 600f
        // The pointer at 80 % of the picture's height (864 px): moved to 480 - 40 = 440, so up by 424.
        l.bringIntoSight(0.8f, 40f)
        assertEquals(-424f, l.panY, 1e-3f)
        // Near the top already: nothing moves.
        val top = layout(2400, 1080, 1920, 1080).apply { coveredBottom = 600f }
        top.bringIntoSight(0.1f, 40f)
        assertEquals(0f, top.panY, 0f)
        // At the very bottom: as far as the cover allows.
        val bottom = layout(2400, 1080, 1920, 1080).apply { coveredBottom = 600f }
        bottom.bringIntoSight(1f, 40f)
        assertEquals(-600f, bottom.panY, 1e-3f)
    }

    @Test
    fun aZoomedCoveredPictureMovesAcrossTheUncoveredPartOnly() {
        // Twice zoomed in landscape: 2160 high; uncovered 480: its top from 480 - 2160 = -1680 to 0.
        val l = layout(2400, 1080, 1920, 1080, zoom = 2f, panY = -5000f)
        l.coveredBottom = 600f
        l.clampPan()
        assertEquals(480f - 2160f, l.shown().top, 1e-3f)
        l.panY = 5000f
        l.clampPan()
        assertEquals(0f, l.shown().top, 1e-3f)
    }
}
