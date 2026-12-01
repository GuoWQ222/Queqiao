package com.queqiao.app

import kotlin.math.hypot

/** The screen's edge the put-away rail's tab sits on. */
enum class TabEdge { Left, Top, Right, Bottom }

/**
 * Where the put-away rail's magpie tab sits: an edge of the screen and how far along it, 0..1 (left to right along the
 * top and the bottom, top to bottom along the sides). Kept for portrait and landscape each ([SessionChoices]).
 */
data class TabPlace(val edge: TabEdge, val along: Float) {
    /** As the preferences keep it: "right 0.5". */
    fun saved(): String = "${edge.name.lowercase()} $along"

    companion object {
        /** Where it sits until moved: the middle of the rail's own edge (the right in landscape, else the bottom). */
        fun default(landscape: Boolean) = TabPlace(if (landscape) TabEdge.Right else TabEdge.Bottom, 0.5f)

        /** A kept place ([saved]), or null when there is none or it cannot be read. */
        fun parse(saved: String?): TabPlace? {
            val parts = saved?.trim()?.split(' ') ?: return null
            if (parts.size != 2) return null
            val edge = TabEdge.entries.firstOrNull { it.name.lowercase() == parts[0] } ?: return null
            val along = parts[1].toFloatOrNull()?.takeIf { it.isFinite() } ?: return null
            return TabPlace(edge, along.coerceIn(0f, 1f))
        }
    }
}

/** A rectangle of the screen in pixels: a display cutout's bounding box (a camera's hole, a notch). */
data class CutoutBox(val left: Float, val top: Float, val right: Float, val bottom: Float)

/**
 * The room the tab moves in, in pixels: the screen ([width] x [height]) and the insets that take a whole edge ([left],
 * [top], [right], [bottom]: the system's bars when shown, the keyboard, a screen's curved edges), the display's cutouts
 * as they are ([cutouts]: a camera's hole takes a small part of an edge only), the tab [size] across, how far it sits
 * past the edge ([out], less than half its size, so most of it stays to be tapped), and how far it keeps from the
 * corners along an edge and from a cutout ([margin]: a screen's rounded corners). Any place on any edge leaves the
 * whole visible part of the tab inside the insets and clear of the cutouts, whatever the size and the insets are now
 * (after the phone turned or the window changed size).
 *
 * The cutouts were the whole edge's before (the safe area's inset): turned to landscape, a phone's camera hole made an
 * invisible wall along all of that side, and the tab could not reach it anywhere (the user, 2026-12-02).
 */
data class TabRoom(
    val width: Float,
    val height: Float,
    val left: Float,
    val top: Float,
    val right: Float,
    val bottom: Float,
    val size: Float,
    val out: Float,
    val margin: Float,
    val cutouts: List<CutoutBox> = emptyList(),
) {
    private val half get() = size / 2

    /** The tab's centre across an edge: on the edge, moved [out] past it. */
    private fun across(edge: TabEdge): Float = when (edge) {
        TabEdge.Left -> left + half - out
        TabEdge.Top -> top + half - out
        TabEdge.Right -> width - right - half + out
        TabEdge.Bottom -> height - bottom - half + out
    }

    /** A cutout grown by [margin] all round: how near the tab may come. */
    private fun CutoutBox.kept() = CutoutBox(left - margin, top - margin, right + margin, bottom + margin)

    /** Whether the tab with its centre at ([x], [y]) comes nearer a cutout than [margin]. */
    private fun CutoutBox.reached(x: Float, y: Float): Boolean {
        val kept = kept()
        return x + half > kept.left && x - half < kept.right && y + half > kept.top && y - half < kept.bottom
    }

    /** The tab's centre across [edge] at [along]: on the edge, or in from it past a cutout there. */
    private fun across(edge: TabEdge, along: Float): Float {
        var at = across(edge)
        // Again after each move: one cutout's way out may reach another.
        repeat(cutouts.size) {
            for (cutout in cutouts) {
                val (x, y) = if (edge == TabEdge.Left || edge == TabEdge.Right) at to along else along to at
                if (!cutout.reached(x, y)) continue
                val kept = cutout.kept()
                at = when (edge) {
                    TabEdge.Left -> kept.right + half
                    TabEdge.Top -> kept.bottom + half
                    TabEdge.Right -> kept.left - half
                    TabEdge.Bottom -> kept.top - half
                }
            }
        }
        return at
    }

    /** The range of the tab's centre along an edge (its middle only when the room is too small for the tab). */
    private fun span(edge: TabEdge): ClosedFloatingPointRange<Float> {
        val (start, end) = if (edge == TabEdge.Left || edge == TabEdge.Right) {
            top + half + margin to height - bottom - half - margin
        } else {
            left + half + margin to width - right - half - margin
        }
        return if (end >= start) start..end else ((start + end) / 2).let { it..it }
    }

    /** The tab's centre at [place]. */
    fun center(place: TabPlace): Pair<Float, Float> {
        val span = span(place.edge)
        val along = span.start + (span.endInclusive - span.start) * place.along.coerceIn(0f, 1f)
        val across = across(place.edge, along)
        return if (place.edge == TabEdge.Left || place.edge == TabEdge.Right) across to along else along to across
    }

    /**
     * The tab's centre while a finger moves it: anywhere between where it would sit on each of the four edges, and
     * clear of the cutouts (moved out of one the shortest way, so it slides round a camera's hole).
     */
    fun clamp(x: Float, y: Float): Pair<Float, Float> {
        val (minX, maxX) = across(TabEdge.Left) to across(TabEdge.Right)
        val (minY, maxY) = across(TabEdge.Top) to across(TabEdge.Bottom)
        fun inside(x: Float, y: Float) =
            (if (maxX >= minX) x.coerceIn(minX, maxX) else (minX + maxX) / 2) to
                (if (maxY >= minY) y.coerceIn(minY, maxY) else (minY + maxY) / 2)
        var at = inside(x, y)
        repeat(cutouts.size) {
            for (cutout in cutouts) {
                if (!cutout.reached(at.first, at.second)) continue
                val kept = cutout.kept()
                val (ax, ay) = at
                at = listOf(
                    kept.left - half to ay, kept.right + half to ay, ax to kept.top - half, ax to kept.bottom + half,
                ).map { (cx, cy) -> inside(cx, cy) }
                    .filter { (cx, cy) -> !cutout.reached(cx, cy) }
                    .minByOrNull { (cx, cy) -> hypot(cx - ax, cy - ay) } ?: at
            }
        }
        return at
    }

    /**
     * Where the tab let go with its centre at ([x], [y]) goes: the nearest place it can sit on any edge, so it keeps
     * its position along that edge and slides the least. Ties go to the right, the bottom, the left, then the top.
     */
    fun snap(x: Float, y: Float): TabPlace {
        var best = TabPlace.default(true)
        var bestDistance = Float.MAX_VALUE
        for (edge in listOf(TabEdge.Right, TabEdge.Bottom, TabEdge.Left, TabEdge.Top)) {
            val span = span(edge)
            val sideways = edge == TabEdge.Left || edge == TabEdge.Right
            val along = (if (sideways) y else x).coerceIn(span.start, span.endInclusive)
            val across = across(edge, along)
            val distance = if (sideways) hypot(x - across, y - along) else hypot(x - along, y - across)
            if (distance < bestDistance) {
                bestDistance = distance
                val length = span.endInclusive - span.start
                best = TabPlace(edge, if (length > 0f) (along - span.start) / length else 0.5f)
            }
        }
        return best
    }
}
