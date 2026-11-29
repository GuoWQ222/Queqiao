package com.queqiao.app

import kotlin.math.max
import kotlin.math.min

/** A rectangle: left, top, width, height (view pixels, or fractions of the view for [PictureLayout.placement]). */
data class Area(val left: Float, val top: Float, val width: Float, val height: Float)

/**
 * Where the PC's picture goes in the session view: fitted whole (its aspect kept, centred), then zoomed about its
 * centre and moved with two fingers. The renderer draws it there ([placement]) and a touch is mapped back through the
 * same rectangle ([toRemote]), so the point under the finger is the point the PC gets. The view itself never moves or
 * changes size for this: zoom and pan are only a transform of the drawing.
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

    /** Keeps the zoomed picture over the view: no empty band where the picture could cover it. */
    fun clampPan() {
        val f = fitted()
        val w = f.width * zoom
        val h = f.height * zoom
        val limitX = max(0f, (w - viewWidth) / 2)
        val limitY = max(0f, (h - viewHeight) / 2)
        panX = panX.coerceIn(-limitX, limitX)
        panY = panY.coerceIn(-limitY, limitY)
        if (w <= viewWidth) panX = 0f
        if (h <= viewHeight) panY = 0f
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
