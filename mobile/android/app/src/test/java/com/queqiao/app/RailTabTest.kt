package com.queqiao.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.random.Random

class RailTabTest {
    /** A 1000 x 500 screen, a 40 px tab sitting 10 px past the safe area's edge, 5 px from its corners. */
    private fun room(
        width: Float = 1000f, height: Float = 500f,
        left: Float = 0f, top: Float = 0f, right: Float = 0f, bottom: Float = 0f,
        cutouts: List<CutoutBox> = emptyList(),
    ) = TabRoom(width, height, left, top, right, bottom, size = 40f, out = 10f, margin = 5f, cutouts = cutouts)

    private fun assertAt(x: Float, y: Float, actual: Pair<Float, Float>) {
        assertEquals(x, actual.first, 1e-3f)
        assertEquals(y, actual.second, 1e-3f)
    }

    private fun assertPlace(edge: TabEdge, along: Float, actual: TabPlace) {
        assertEquals(edge, actual.edge)
        assertEquals(along, actual.along, 1e-4f)
    }

    @Test
    fun theDefaultIsTheMiddleOfTheRailsOwnEdge() {
        assertEquals(TabPlace(TabEdge.Right, 0.5f), TabPlace.default(landscape = true))
        assertEquals(TabPlace(TabEdge.Bottom, 0.5f), TabPlace.default(landscape = false))
        // The middle of the safe area, the tab's centre 10 px inside its edge (20 px half, 10 px past it).
        assertAt(1000f - 30f - 20f + 10f, 250f, room(right = 30f).center(TabPlace.default(true)))
        assertAt(500f, 500f - 20f - 20f + 10f, room(height = 500f, bottom = 20f).center(TabPlace.default(false)))
        assertAt(990f, (60f + 500f) / 2, room(top = 60f).center(TabPlace.default(true)))
    }

    /**
     * A camera's hole keeps the tab from itself only (the user, 2026-12-02: in landscape the hole's inset walled off
     * the whole left side): a phone turned with its hole on the left, 80 px deep from 200 to 300 px down.
     */
    @Test
    fun aCameraHoleKeepsTheTabFromItselfOnly() {
        val hole = room(cutouts = listOf(CutoutBox(0f, 200f, 80f, 300f)))
        fun leftAt(y: Float) = hole.center(TabPlace(TabEdge.Left, (y - 25f) / 450f))
        // Away from the hole the tab reaches the left edge as it does the others: 10 px past it.
        assertAt(10f, 50f, leftAt(50f))
        assertAt(10f, 450f, leftAt(450f))
        // Beside the hole it stays its margin clear of it (80 + 5 + 20), and just past it it is back at the edge.
        assertAt(105f, 250f, leftAt(250f))
        assertAt(105f, 180f, leftAt(180f))
        assertAt(10f, 325f, leftAt(325f))
        // Let go beside the hole: on the left side there, where it sits beside it.
        assertPlace(TabEdge.Left, (250f - 25f) / 450f, hole.snap(30f, 250f))
        // Dragged into the hole it goes round it the shortest way (above it, the first of two as near), and moves freely
        // elsewhere.
        assertAt(10f, 175f, hole.clamp(10f, 250f))
        assertAt(10f, 325f, hole.clamp(10f, 290f))
        assertAt(200f, 250f, hole.clamp(200f, 250f))
        // Without a hole, as always.
        assertAt(10f, 250f, room().center(TabPlace(TabEdge.Left, (250f - 25f) / 450f)))
    }

    /** A notch at the top in portrait keeps the tab below it there, and only there. */
    @Test
    fun aNotchKeepsTheTabBelowItOnlyWhereItIs() {
        val notch = room(width = 500f, height = 1000f, cutouts = listOf(CutoutBox(200f, 0f, 300f, 60f)))
        fun topAt(x: Float) = notch.center(TabPlace(TabEdge.Top, (x - 25f) / 450f))
        assertAt(250f, 85f, topAt(250f))
        assertAt(100f, 10f, topAt(100f))
        assertAt(400f, 10f, topAt(400f))
        // The other edges do not see it.
        assertAt(490f, 500f, notch.center(TabPlace(TabEdge.Right, 0.5f)))
    }

    @Test
    fun aPlaceIsKeptAsTextAndReadBack() {
        for (place in listOf(TabPlace(TabEdge.Left, 0f), TabPlace(TabEdge.Top, 0.25f), TabPlace(TabEdge.Bottom, 1f),
            TabPlace(TabEdge.Right, 0.123456f))) {
            assertEquals(place, TabPlace.parse(place.saved()))
        }
        assertEquals("right 0.5", TabPlace.default(true).saved())
        for (bad in listOf(null, "", "right", "middle 0.5", "left x", "left 0.5 1", "left NaN", "left Infinity")) {
            assertNull(bad, TabPlace.parse(bad))
        }
        assertPlace(TabEdge.Top, 1f, TabPlace.parse("top 7")!!)
        assertPlace(TabEdge.Top, 0f, TabPlace.parse("top -2")!!)
    }

    @Test
    fun letGoNearASideItGoesToThatSideAtTheSameHeight() {
        // Left: 90 px from where it sits there; the top 190, the bottom 290, the right 890.
        assertPlace(TabEdge.Left, (200f - 25f) / 450f, room().snap(100f, 200f))
        assertPlace(TabEdge.Right, (400f - 25f) / 450f, room().snap(930f, 400f))
    }

    @Test
    fun letGoNearTheTopOrBottomItGoesThereAtTheSameDistanceAlong() {
        assertPlace(TabEdge.Top, (700f - 25f) / 950f, room().snap(700f, 60f))
        assertPlace(TabEdge.Bottom, (300f - 25f) / 950f, room().snap(300f, 420f))
    }

    @Test
    fun theNearestEdgeCountsFromWhereTheTabSitsThere() {
        // 70 px from the screen's left edge and 50 px from its top, but the left's safe area starts 60 px in (a
        // cutout): the tab sits at 70 there already, and 40 px further to the top. Moved right, the top is nearer.
        assertPlace(TabEdge.Left, (50f - 25f) / 450f, room(left = 60f).snap(70f, 50f))
        assertPlace(TabEdge.Top, (90f - 85f) / 890f, room(left = 60f).snap(90f, 25f))
    }

    @Test
    fun inACornerItStaysWithinTheEdgesReach() {
        // Past the corner both ways: on the left side, as near the top as it may go.
        assertPlace(TabEdge.Left, 0f, room().snap(8f, 14f))
        assertPlace(TabEdge.Bottom, 1f, room().snap(995f, 499f))
        // Equally near two edges: the right and the bottom come first, then the left, then the top.
        assertEquals(TabEdge.Left, room().snap(30f, 30f).edge)
        assertEquals(TabEdge.Right, room().snap(970f, 470f).edge)
    }

    @Test
    fun aMovingTabStaysBetweenItsPlacesOnTheFourEdges() {
        assertAt(10f, 10f, room().clamp(-100f, -100f))
        assertAt(990f, 490f, room().clamp(2000f, 900f))
        assertAt(300f, 200f, room().clamp(300f, 200f))
        assertAt(70f, 990f, room(left = 60f, right = 50f, height = 1000f).clamp(0f, 2000f))
    }

    @Test
    fun aRoomTooSmallForTheTabPutsItInTheMiddle() {
        val small = room(width = 40f, height = 30f)
        assertAt(20f, 10f, small.center(TabPlace(TabEdge.Top, 0f)))
        assertAt(10f, 15f, small.center(TabPlace(TabEdge.Left, 1f)))
        assertPlace(TabEdge.Left, 0.5f, small.snap(0f, 15f))
    }

    @Test
    fun turnedOrResizedTheTabKeepsItsShareOfTheEdgeAndStaysWhole() {
        val wide = room(width = 2400f, height = 1080f, left = 90f)
        val tall = room(width = 1080f, height = 2400f, top = 90f, bottom = 60f)
        val place = wide.snap(2330f, 900f)
        assertPlace(TabEdge.Right, (900f - 25f) / 1030f, place)
        assertAt(1080f - 10f, 90f + 25f + place.along * (2400f - 60f - 25f - 90f - 25f), tall.center(place))
    }

    @Test
    fun everyPlaceLeavesTheTabWholeAlongItsEdgeAndInsideTheSafeAreaAcross() {
        val random = Random(7)
        repeat(2000) {
            val r = room(
                width = 400f + random.nextFloat() * 2400f, height = 400f + random.nextFloat() * 2400f,
                left = random.nextFloat() * 120f, top = random.nextFloat() * 120f,
                right = random.nextFloat() * 120f, bottom = random.nextFloat() * 120f,
            )
            val x = random.nextFloat() * 3200f - 200f
            val y = random.nextFloat() * 3200f - 200f
            val place = r.snap(x, y)
            assertTrue(place.along in 0f..1f)
            val (cx, cy) = r.center(place)
            // Along: the whole tab and the margin within the safe area. Across: on its edge, 10 of its 40 px past it.
            when (place.edge) {
                TabEdge.Left, TabEdge.Right -> {
                    assertTrue("$r $place", cy - 20f >= r.top + 5f - 1e-3f)
                    assertTrue("$r $place", cy + 20f <= r.height - r.bottom - 5f + 1e-3f)
                    val inner = if (place.edge == TabEdge.Left) cx + 20f - r.left else r.width - r.right - (cx - 20f)
                    assertEquals(30f, inner, 1e-3f)
                }
                else -> {
                    assertTrue("$r $place", cx - 20f >= r.left + 5f - 1e-3f)
                    assertTrue("$r $place", cx + 20f <= r.width - r.right - 5f + 1e-3f)
                    val inner = if (place.edge == TabEdge.Top) cy + 20f - r.top else r.height - r.bottom - (cy - 20f)
                    assertEquals(30f, inner, 1e-3f)
                }
            }
            // Where it sits is where it stays: let go there, it goes nowhere.
            val again = r.snap(cx, cy)
            assertEquals(place.edge, again.edge)
            assertEquals(place.along, again.along, 1e-3f)
        }
    }
}
