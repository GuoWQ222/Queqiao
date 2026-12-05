package com.queqiao.app

import kotlin.math.max
import kotlin.math.min

/** A rectangle: left, top, width, height (view pixels, or fractions of the view for [PictureLayout.placement]). */
data class Area(val left: Float, val top: Float, val width: Float, val height: Float)

/**
 * Where the PC's picture goes in the session view: fitted whole (its aspect kept, centred), then zoomed about its
 * centre and moved with the fingers. The renderer draws it there ([placement]) and a touch is mapped back through the
 * same rectangle ([toRemote]), so the point under the finger is the point the PC gets. The view itself never moves or
 * changes size for this: zoom and pan are only a transform of the drawing. While the view's bottom is covered (the
 * keyboard panel, the phone's keyboard: [coveredBottom]) the picture keeps its size and may move up as far as that,
 * so every part of it can be brought above the cover.
 */
class PictureLayout {
    var viewWidth = 0
    var viewHeight = 0
    /** The picture's size from the decoder, 0 until the first frame (then a 16:9 picture is assumed). */
    var pictureWidth = 0
    var pictureHeight = 0
    /** 1 = fitted. */
    var zoom = 1f
    /** The zoomed picture's offset from its centred place, in view pixels. */
    var panX = 0f
    var panY = 0f
    /** How much of the view's bottom something covers (view pixels); 0: none. */
    var coveredBottom = 0f

    /** The view's height not covered at its bottom. */
    private fun openHeight(): Float = viewHeight - coveredBottom.coerceIn(0f, viewHeight.toFloat())

    /** The fitted picture at zoom 1, in view pixels. */
    fun fitted(): Area {
        val pw = if (pictureWidth > 0) pictureWidth.toFloat() else 16f
        val ph = if (pictureHeight > 0) pictureHeight.toFloat() else 9f
        val scale = min(viewWidth / pw, viewHeight / ph)
        val w = pw * scale
        val h = ph * scale
        return Area((viewWidth - w) / 2, (viewHeight - h) / 2, w, h)
    }

    /** Where the picture is now (zoomed and moved), in view pixels; parts may lie outside the view. */
    fun shown(): Area {
        val f = fitted()
        val w = f.width * zoom
        val h = f.height * zoom
        return Area(f.left - (w - f.width) / 2 + panX, f.top - (h - f.height) / 2 + panY, w, h)
    }

    /**
     * Keeps the picture over the view's uncovered part: no empty band there where the picture could cover it. A
     * picture that fits that part whole stays where it is centred, or is moved up just enough to clear the cover.
     */
    fun clampPan() {
        val f = fitted()
        val w = f.width * zoom
        val h = f.height * zoom
        val limitX = max(0f, (w - viewWidth) / 2)
        panX = panX.coerceIn(-limitX, limitX)
        if (w <= viewWidth) panX = 0f
        if (coveredBottom <= 0f) {
            val limitY = max(0f, (h - viewHeight) / 2)
            panY = panY.coerceIn(-limitY, limitY)
            if (h <= viewHeight) panY = 0f
            return
        }
        val open = openHeight()
        val centred = (viewHeight - h) / 2
        val top = if (h <= open) min(centred, open - h) else (centred + panY).coerceIn(open - h, 0f)
        panY = top - centred
    }

    /** The picture is larger than the part of the view it may be seen in: a finger may move it. */
    fun movable(): Boolean {
        val f = fitted()
        return f.width * zoom > viewWidth + 0.5f || f.height * zoom > openHeight() + 0.5f
    }

    /**
     * The picture moved up, if need be, so that the point [fy] of its height (0..1: where the PC's pointer is, so
     * where the typing goes) is at least [margin] above the cover; then kept within the view ([clampPan]).
     */
    fun bringIntoSight(fy: Float, margin: Float) {
        val s = shown()
        val y = s.top + fy.coerceIn(0f, 1f) * s.height
        val bottom = openHeight() - margin
        if (y > bottom) panY -= y - bottom
        clampPan()
    }

    /**
     * The point of the picture at the view's centre, 0..1 each way: with [zoom], where the picture is, in a form that
     * holds for another view or picture size (the zoom kept for the next session with that PC; a new picture size).
     */
    fun centre(): Pair<Float, Float> {
        val s = shown()
        if (s.width <= 0f || s.height <= 0f) return 0.5f to 0.5f
        return ((viewWidth / 2f - s.left) / s.width).coerceIn(0f, 1f) to
            ((viewHeight / 2f - s.top) / s.height).coerceIn(0f, 1f)
    }

    /** Zoomed to [zoom] (1..5) with the picture's point [cx], [cy] (0..1) at the view's centre, then kept in view. */
    fun zoomAt(zoom: Float, cx: Float, cy: Float) {
        this.zoom = zoom.coerceIn(1f, 5f)
        val f = fitted()
        // Centred, the picture's middle is at the view's: moving it by (0.5 - c) of its size brings c there.
        panX = f.width * this.zoom * (0.5f - cx.coerceIn(0f, 1f))
        panY = f.height * this.zoom * (0.5f - cy.coerceIn(0f, 1f))
        clampPan()
    }

    /** A view point on the remote screen, 0..1 each way (a point beside the picture goes to its nearest edge). */
    fun toRemote(x: Float, y: Float): Pair<Float, Float> {
        val s = shown()
        if (s.width <= 0f || s.height <= 0f) return 0.5f to 0.5f
        return ((x - s.left) / s.width).coerceIn(0f, 1f) to ((y - s.top) / s.height).coerceIn(0f, 1f)
    }

    /**
     * [shown] as fractions of the view (0..1 = the whole view): what the renderer draws, whatever size its window
     * has at that moment.
     */
    fun placement(): Area {
        if (viewWidth <= 0 || viewHeight <= 0) return Area(0f, 0f, 1f, 1f)
        val s = shown()
        return Area(s.left / viewWidth, s.top / viewHeight, s.width / viewWidth, s.height / viewHeight)
    }

    companion object {
        /**
         * The corners of a [placement] in GL's clip space (x to the right, y up, -1..1 = the window), as a triangle
         * strip: bottom left, bottom right, top left, top right (x, y each). The picture's texture coordinates go
         * (0,0), (1,0), (0,1), (1,1) in the same order.
         */
        fun corners(p: Area): FloatArray {
            val left = p.left * 2 - 1
            val right = (p.left + p.width) * 2 - 1
            val top = 1 - p.top * 2
            val bottom = 1 - (p.top + p.height) * 2
            return floatArrayOf(left, bottom, right, bottom, left, top, right, top)
        }
    }
}
