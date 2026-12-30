package io.github.toren_linux.connect

import android.annotation.SuppressLint
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * What fingers on the picture mean: a tap clicks, moving scrolls, holding is the
 * right button, and holding and then moving drags. pc/src/touch.rs reads it.
 */
class Fingers(private val view: View, private val send: (ByteArray) -> Unit) : View.OnTouchListener {
    /** Points of the computer's screen for one of this one's. */
    var points = 1f

    private enum class Now { NOTHING, DOWN, SCROLLS, HELD, DRAGS }

    private var now = Now.NOTHING
    private var fromX = 0f
    private var fromY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private val slop = ViewConfiguration.get(view.context).scaledTouchSlop
    private val hold = Runnable {
        if (now != Now.DOWN) return@Runnable
        now = Now.HELD
        view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
    }

    // it clicks on the computer, not here
    @SuppressLint("ClickableViewAccessibility")
    override fun onTouch(v: View, e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                now = Now.DOWN
                fromX = e.x
                fromY = e.y
                view.postDelayed(hold, ViewConfiguration.getLongPressTimeout().toLong())
            }
            MotionEvent.ACTION_MOVE -> moved(e)
            // with another finger the middle jumps; go on from there
            MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_POINTER_UP -> {
                view.removeCallbacks(hold)
                if (now == Now.DOWN || now == Now.HELD) scroll()
                lastX = middle(e, true)
                lastY = middle(e, false)
            }
            MotionEvent.ACTION_UP -> {
                when (now) {
                    Now.DOWN -> click(false)
                    Now.HELD -> click(true)
                    Now.SCROLLS -> say(SCROLL, 0, 0)
                    Now.DRAGS -> say(RELEASE, 0, 0)
                    Now.NOTHING -> Unit
                }
                end()
            }
            MotionEvent.ACTION_CANCEL -> {
                if (now == Now.DRAGS) say(RELEASE, 0, 0)
                if (now == Now.SCROLLS) say(SCROLL, 0, 0)
                end()
            }
        }
        return true
    }

    private fun end() {
        view.removeCallbacks(hold)
        now = Now.NOTHING
    }

    private fun moved(e: MotionEvent) {
        val far = abs(e.x - fromX) > slop || abs(e.y - fromY) > slop
        if (now == Now.DOWN && far) {
            view.removeCallbacks(hold)
            scroll()
            lastX = e.x
            lastY = e.y
        } else if (now == Now.HELD && far) {
            now = Now.DRAGS
            to(fromX, fromY)
            say(PRESS, 0, 0)
        }
        if (now == Now.DRAGS) to(e.x, e.y)
        if (now == Now.SCROLLS) {
            val x = middle(e, true)
            val y = middle(e, false)
            val (a, b) = tenths(lastX - x) to tenths(lastY - y)
            if (a == 0 && b == 0) return
            say(SCROLL, a, b)
            // what was too little to say counts next time
            if (a != 0) lastX = x
            if (b != 0) lastY = y
        }
    }

    private fun scroll() {
        now = Now.SCROLLS
        to(fromX, fromY)
    }

    private fun tenths(by: Float) = (by * points * 10).roundToInt().coerceIn(-32768, 32767)

    private fun middle(e: MotionEvent, x: Boolean): Float {
        val gone = if (e.actionMasked == MotionEvent.ACTION_POINTER_UP) e.actionIndex else -1
        val here = (0 until e.pointerCount).filter { it != gone }
        return here.sumOf { (if (x) e.getX(it) else e.getY(it)).toDouble() }.toFloat() / here.size
    }

    private fun click(right: Boolean) {
        to(fromX, fromY)
        say(PRESS, 0, 0, right)
        say(RELEASE, 0, 0, right)
    }

    private fun to(x: Float, y: Float) = say(TO, part(x, view.width), part(y, view.height))

    private fun part(at: Float, all: Int) = (at / all.coerceAtLeast(1) * 65535).roundToInt().coerceIn(0, 65535)

    private fun say(what: Int, a: Int, b: Int, right: Boolean = false) =
        send(byteArrayOf(a.toByte(), (a shr 8).toByte(), b.toByte(), (b shr 8).toByte(), if (right) 1 else 0, 0, 0, what.toByte()))

    private companion object {
        const val TO = 1
        const val PRESS = 2
        const val RELEASE = 3
        const val SCROLL = 4
    }
}
