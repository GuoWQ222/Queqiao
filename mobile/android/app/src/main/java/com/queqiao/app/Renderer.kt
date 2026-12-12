package com.queqiao.app

import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * Draws the decoder's pictures onto the session's view. The decoder writes into its own [texture] (a SurfaceTexture,
 * never the view's surface); this attaches it to a GL context of its own thread and draws it, as an external texture,
 * onto the view's surface through an EGL window surface ([setWindow]).
 *
 * - When the view's surface changes (the phone turned, the keyboard came up) or goes (the app left the screen), only
 *   the EGL window surface is made again, and the last picture is drawn at once at the new size. The decoder is not
 *   touched and needs no keyframe for it.
 * - Fit, zoom and pan are where the picture is drawn ([place]), not the view's size or position.
 * - No waiting for the display's refresh (swap interval 0), and a picture already replaced by a newer one is skipped:
 *   each drawing takes the newest picture there is.
 * - Without a window the pictures are still taken from the decoder (into a 1x1 off-screen surface), so the last one is
 *   there to draw when the window comes back.
 *
 * [onBroken]: GL could not be set up; the owner makes the decoder and renderer again.
 */
class Renderer(private val texture: SurfaceTexture, private val onBroken: () -> Unit) {
    private val thread = HandlerThread("queqiao-render", Process.THREAD_PRIORITY_DISPLAY).apply { start() }
    private val handler = Handler(thread.looper)
    @Volatile private var placement = Area(0f, 0f, 1f, 1f)
    @Volatile private var stopped = false
    /** Pictures the decoder put into [texture] since the last drawing took them. */
    private val framesWaiting = AtomicInteger()
    private val drawPosted = AtomicBoolean()

    // The render thread's own.
    private var display: EGLDisplay = EGL14.EGL_NO_DISPLAY
    private var config: EGLConfig? = null
    private var context: EGLContext = EGL14.EGL_NO_CONTEXT
    /** A 1x1 off-screen surface to take pictures with while there is no window (none if the GPU has no such config). */
    private var idle: EGLSurface = EGL14.EGL_NO_SURFACE
    private var window: EGLSurface = EGL14.EGL_NO_SURFACE
    private var windowWidth = 0
    private var windowHeight = 0
    private var program = 0
    private var textureId = 0
    private var attached = false
    private var positionAt = 0
    private var coordAt = 0
    private var matrixAt = 0
    private var frameAt = 0
    private var haveFrame = false
    /** GL failed here: nothing more is drawn, the owner was told. */
    private var gaveUp = false
    private val frameMatrix = FloatArray(16)
    private val corners: FloatBuffer = floats(8)
    private val coords: FloatBuffer = floats(8).apply {
        put(floatArrayOf(0f, 0f, 1f, 0f, 0f, 1f, 1f, 1f))
        position(0)
    }
    private val drawTask = Runnable {
        drawPosted.set(false)
        draw()
    }

    init {
        handler.post {
            texture.setOnFrameAvailableListener({
                framesWaiting.incrementAndGet()
                requestDraw()
            }, handler)
            if (!setUp()) broken("GL could not be set up")
        }
    }

    /** Where the picture goes, as fractions of the view ([PictureLayout.placement]); drawn again at once. */
    fun place(area: Area) {
        placement = area
        requestDraw()
    }

    /** The view's surface (new, or of a new size): a new EGL window surface for it, and the last picture drawn on it. */
    fun setWindow(surface: Surface, width: Int, height: Int) {
        handler.post { attachWindow(surface, width, height) }
    }

    /** The view's surface is going: returns once nothing draws on it any more (SurfaceHolder's rule). */
    fun dropWindow() {
        runAndWait(WAIT_MS) { detachWindow() }
    }

    /** Draws the last picture, then runs [done] (the view waits for it before showing a new size). */
    fun redraw(done: Runnable) {
        val posted = handler.post {
            try {
                draw()
            } finally {
                done.run()
            }
        }
        if (!posted) done.run()
    }

    fun redrawAndWait() {
        runAndWait(WAIT_MS) { draw() }
    }

    fun stop(afterTeardown: () -> Unit) {
        stopped = true
        val posted = handler.post {
            try {
                tearDown()
            } finally {
                thread.quitSafely()
                afterTeardown()
            }
        }
        if (!posted) afterTeardown()
    }

    private fun requestDraw() {
        if (!stopped && !drawPosted.getAndSet(true)) handler.post(drawTask)
    }

    private fun runAndWait(ms: Long, task: () -> Unit) {
        val done = CountDownLatch(1)
        val posted = handler.post {
            try {
                task()
            } finally {
                done.countDown()
            }
        }
        if (posted) done.await(ms, TimeUnit.MILLISECONDS)
    }

    private fun broken(why: String) {
        if (gaveUp) return
        gaveUp = true
        Log.w(TAG, "renderer: $why (EGL error ${EGL14.eglGetError()})")
        if (!stopped) onBroken()
    }

    // EGL and GL, on the render thread.

    private fun setUp(): Boolean {
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        if (display == EGL14.EGL_NO_DISPLAY) return false
        val version = IntArray(2)
        if (!EGL14.eglInitialize(display, version, 0, version, 1)) {
            display = EGL14.EGL_NO_DISPLAY
            return false
        }
        val withIdle = chooseConfig(EGL14.EGL_WINDOW_BIT or EGL14.EGL_PBUFFER_BIT)
        config = withIdle ?: chooseConfig(EGL14.EGL_WINDOW_BIT) ?: return false
        context = EGL14.eglCreateContext(
            display, config, EGL14.EGL_NO_CONTEXT,
            intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE), 0,
        )
        if (context == EGL14.EGL_NO_CONTEXT) return false
        if (withIdle != null) {
            idle = EGL14.eglCreatePbufferSurface(
                display, config, intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE), 0,
            ) ?: EGL14.EGL_NO_SURFACE
        }
        // GL's objects are made with the first surface there is (the off-screen one, or the first window).
        return !makeIdle() || prepareGl()
    }

    /**
     * A config for GLES 2 with [surfaces]: 8-bit RGB without alpha (as GLSurfaceView's default), else with alpha,
     * else the first (EGL lists deeper colour first, such as 10-bit, which a phone's picture does not need).
     */
    private fun chooseConfig(surfaces: Int): EGLConfig? {
        val attributes = intArrayOf(
            EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
            EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT, EGL14.EGL_SURFACE_TYPE, surfaces, EGL14.EGL_NONE,
        )
        val configs = arrayOfNulls<EGLConfig>(64)
        val count = IntArray(1)
        if (!EGL14.eglChooseConfig(display, attributes, 0, configs, 0, configs.size, count, 0)) return null
        val found = configs.take(count[0].coerceIn(0, configs.size)).filterNotNull()
        val value = IntArray(1)
        fun size(config: EGLConfig, attribute: Int): Int =
            if (EGL14.eglGetConfigAttrib(display, config, attribute, value, 0)) value[0] else -1
        fun rgb8(config: EGLConfig): Boolean = size(config, EGL14.EGL_RED_SIZE) == 8 &&
            size(config, EGL14.EGL_GREEN_SIZE) == 8 && size(config, EGL14.EGL_BLUE_SIZE) == 8
        return found.firstOrNull { rgb8(it) && size(it, EGL14.EGL_ALPHA_SIZE) == 0 }
            ?: found.firstOrNull { rgb8(it) }
            ?: found.firstOrNull()
    }

    /** The context current without a window: on the off-screen surface, or on none where the GPU allows that. */
    private fun makeIdle(): Boolean {
        if (context == EGL14.EGL_NO_CONTEXT) return false
        val surface = idle
        return EGL14.eglMakeCurrent(display, surface, surface, context)
    }

    private fun releaseCurrent() {
        if (display != EGL14.EGL_NO_DISPLAY) {
            EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
        }
    }

    /** The shader program and the texture the decoder's pictures land in (the context is current). */
    private fun prepareGl(): Boolean {
        if (attached) return true
        if (program == 0) {
            program = buildProgram()
            if (program == 0) return false
            positionAt = GLES20.glGetAttribLocation(program, "position")
            coordAt = GLES20.glGetAttribLocation(program, "coord")
            matrixAt = GLES20.glGetUniformLocation(program, "frameMatrix")
            frameAt = GLES20.glGetUniformLocation(program, "frame")
        }
        val ids = IntArray(1)
        GLES20.glGenTextures(1, ids, 0)
        textureId = ids[0]
        GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, textureId)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)
        try {
            texture.attachToGLContext(textureId)
            attached = true
        } catch (e: Exception) {
            Log.w(TAG, "renderer: the decoder's texture could not be attached: $e")
            GLES20.glDeleteTextures(1, ids, 0)
            textureId = 0
            return false
        }
        return true
    }

    private fun buildProgram(): Int {
        val vertex = compile(GLES20.GL_VERTEX_SHADER, VERTEX)
        val fragment = compile(GLES20.GL_FRAGMENT_SHADER, FRAGMENT)
        if (vertex == 0 || fragment == 0) return 0
        val p = GLES20.glCreateProgram()
        GLES20.glAttachShader(p, vertex)
        GLES20.glAttachShader(p, fragment)
        GLES20.glLinkProgram(p)
        GLES20.glDeleteShader(vertex)
        GLES20.glDeleteShader(fragment)
        val linked = IntArray(1)
        GLES20.glGetProgramiv(p, GLES20.GL_LINK_STATUS, linked, 0)
        if (linked[0] == 0) {
            Log.w(TAG, "renderer: program: ${GLES20.glGetProgramInfoLog(p)}")
            GLES20.glDeleteProgram(p)
            return 0
        }
        return p
    }

    private fun compile(type: Int, source: String): Int {
        val shader = GLES20.glCreateShader(type)
        GLES20.glShaderSource(shader, source)
        GLES20.glCompileShader(shader)
        val compiled = IntArray(1)
        GLES20.glGetShaderiv(shader, GLES20.GL_COMPILE_STATUS, compiled, 0)
        if (compiled[0] == 0) {
            Log.w(TAG, "renderer: shader: ${GLES20.glGetShaderInfoLog(shader)}")
            GLES20.glDeleteShader(shader)
            return 0
        }
        return shader
    }

    private fun attachWindow(surface: Surface, width: Int, height: Int) {
        if (stopped || gaveUp || context == EGL14.EGL_NO_CONTEXT) return
        detachWindow()
        if (!surface.isValid) return
        val made = try {
            EGL14.eglCreateWindowSurface(display, config, surface, intArrayOf(EGL14.EGL_NONE), 0)
        } catch (e: Exception) {
            Log.w(TAG, "renderer: window surface: $e")
            null
        }
        if (made == null || made == EGL14.EGL_NO_SURFACE) {
            Log.w(TAG, "renderer: no window surface (EGL error ${EGL14.eglGetError()})")
            return
        }
        window = made
        val size = IntArray(1)
        windowWidth = if (EGL14.eglQuerySurface(display, made, EGL14.EGL_WIDTH, size, 0)) size[0] else width
        windowHeight = if (EGL14.eglQuerySurface(display, made, EGL14.EGL_HEIGHT, size, 0)) size[0] else height
        if (EGL14.eglMakeCurrent(display, made, made, context)) {
            // Each picture is shown as soon as it is drawn, not at the display's next refresh.
            EGL14.eglSwapInterval(display, 0)
        }
        draw()
    }

    private fun detachWindow() {
        if (window == EGL14.EGL_NO_SURFACE) return
        // Not current any more first, or the surface would stay connected to the view's window after it is destroyed.
        if (!makeIdle()) releaseCurrent()
        EGL14.eglDestroySurface(display, window)
        window = EGL14.EGL_NO_SURFACE
    }

    /** Takes the newest picture from the decoder (the ones before it are skipped); false if none came. */
    private fun latch(): Boolean {
        val waiting = framesWaiting.getAndSet(0)
        if (waiting == 0 || !attached) {
            if (!attached) framesWaiting.addAndGet(waiting)
            return false
        }
        return try {
            repeat(waiting) { texture.updateTexImage() }
            texture.getTransformMatrix(frameMatrix)
            haveFrame = true
            true
        } catch (e: Exception) {
            Log.w(TAG, "renderer: picture not taken: $e")
            false
        }
    }

    private fun draw() {
        if (stopped || gaveUp || context == EGL14.EGL_NO_CONTEXT) return
        val target = window
        if (target == EGL14.EGL_NO_SURFACE) {
            // No window: take the pictures anyway, so the newest is there for the next one.
            if (makeIdle()) {
                if (prepareGl()) latch() else broken("GL objects could not be made")
            }
            return
        }
        if (!EGL14.eglMakeCurrent(display, target, target, context)) {
            if (EGL14.eglGetError() == EGL14.EGL_CONTEXT_LOST) broken("GL context lost") else detachWindow()
            return
        }
        if (!prepareGl()) {
            broken("GL objects could not be made")
            return
        }
        val fresh = latch()
        GLES20.glViewport(0, 0, windowWidth, windowHeight)
        GLES20.glClearColor(0f, 0f, 0f, 1f)
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT)
        if (haveFrame) {
            GLES20.glUseProgram(program)
            GLES20.glActiveTexture(GLES20.GL_TEXTURE0)
            GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, textureId)
            GLES20.glUniform1i(frameAt, 0)
            GLES20.glUniformMatrix4fv(matrixAt, 1, false, frameMatrix, 0)
            corners.put(PictureLayout.corners(placement)).position(0)
            GLES20.glVertexAttribPointer(positionAt, 2, GLES20.GL_FLOAT, false, 0, corners)
            GLES20.glEnableVertexAttribArray(positionAt)
            GLES20.glVertexAttribPointer(coordAt, 2, GLES20.GL_FLOAT, false, 0, coords)
            GLES20.glEnableVertexAttribArray(coordAt)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
        }
        if (!EGL14.eglSwapBuffers(display, target)) {
            when (EGL14.eglGetError()) {
                EGL14.EGL_CONTEXT_LOST -> broken("GL context lost")
                // The view's surface went away under it: wait for the next one.
                else -> detachWindow()
            }
            return
        }
        if (fresh) drawnTotal++
    }

    private fun tearDown() {
        texture.setOnFrameAvailableListener(null)
        detachWindow()
        if (context != EGL14.EGL_NO_CONTEXT && makeIdle()) {
            if (attached) {
                try {
                    texture.detachFromGLContext()
                } catch (_: Exception) {
                }
            }
            if (program != 0) GLES20.glDeleteProgram(program)
        }
        attached = false
        program = 0
        releaseCurrent()
        if (idle != EGL14.EGL_NO_SURFACE) EGL14.eglDestroySurface(display, idle)
        idle = EGL14.EGL_NO_SURFACE
        if (context != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(display, context)
        context = EGL14.EGL_NO_CONTEXT
        if (display != EGL14.EGL_NO_DISPLAY) EGL14.eglTerminate(display)
        display = EGL14.EGL_NO_DISPLAY
        EGL14.eglReleaseThread()
    }

    companion object {
        private const val TAG = "Queqiao"
        private const val WAIT_MS = 1000L

        /** New pictures drawn on the screen since the app started (the tests read it). */
        @Volatile @JvmStatic var drawnTotal = 0L
            private set

        private fun floats(count: Int): FloatBuffer =
            ByteBuffer.allocateDirect(count * 4).order(ByteOrder.nativeOrder()).asFloatBuffer()

        private const val VERTEX = """
attribute vec4 position;
attribute vec4 coord;
uniform mat4 frameMatrix;
varying vec2 at;
void main() {
    gl_Position = position;
    at = (frameMatrix * coord).xy;
}
"""

        // High precision where there is any: a 4K picture's texels are finer than mediump's steps.
        private const val FRAGMENT = """#extension GL_OES_EGL_image_external : require
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying vec2 at;
uniform samplerExternalOES frame;
void main() {
    gl_FragColor = texture2D(frame, at);
}
"""
    }
}
