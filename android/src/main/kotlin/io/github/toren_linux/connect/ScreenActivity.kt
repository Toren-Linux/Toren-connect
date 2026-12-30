package io.github.toren_linux.connect

import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.media.MediaCodec
import android.media.MediaFormat
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.DisplayMetrics
import android.util.Log
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.DataInputStream
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors
import kotlin.concurrent.thread

/** This device as one more screen of the computer. The computer ignores touches until they are allowed there. */
class ScreenActivity : ComponentActivity(), SurfaceHolder.Callback {
    private lateinit var picture: SurfaceView
    private lateinit var words: TextView
    private lateinit var wifi: WifiManager.WifiLock
    private lateinit var computer: String
    private lateinit var fingers: Fingers
    private var ready = false
    private var show: Show? = null

    /** The computer said yes while the question was still on its way. */
    private var again = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        computer = intent.getStringExtra("id") ?: return finish()
        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        window.attributes = window.attributes.apply { layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES }
        WindowCompat.setDecorFitsSystemWindows(window, false)
        picture = SurfaceView(this)
        fingers = Fingers(picture) { show?.tell(it) }
        picture.setOnTouchListener(fingers)
        words = TextView(this).apply {
            setTextColor(0xffeceaf2.toInt())
            textSize = 18f
            gravity = Gravity.CENTER
            setPadding(64, 64, 64, 64)
            setOnClickListener { begin() }
        }
        setContentView(FrameLayout(this).apply {
            setBackgroundColor(0xff000000.toInt())
            addView(picture, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
            addView(words, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
        })
        WindowInsetsControllerCompat(window, picture).apply {
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            hide(WindowInsetsCompat.Type.systemBars())
        }
        // without it Wi-Fi sleeps between the pictures
        @Suppress("DEPRECATION")
        wifi = getSystemService(WifiManager::class.java).createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "toren-connect:screen").apply { setReferenceCounted(false) }
        picture.holder.addCallback(this)
    }

    override fun onStart() {
        super.onStart()
        running = this
        if (::wifi.isInitialized) wifi.acquire()
    }

    override fun onStop() {
        if (running === this) running = null
        end()
        if (::wifi.isInitialized) wifi.release()
        super.onStop()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        ready = true
        begin()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        ready = false
        end()
    }

    private fun end() {
        show?.close()
        show = null
    }

    private fun begin() {
        if (!ready || show != null) return
        say("Connecting…")
        val now = Show(this, computer, picture.holder.surface, size())
        show = now
        now.start()
    }

    private fun size(): String {
        val m = DisplayMetrics()
        @Suppress("DEPRECATION")
        windowManager.defaultDisplay.getRealMetrics(m)
        return json("width" to maxOf(m.widthPixels, m.heightPixels), "height" to minOf(m.widthPixels, m.heightPixels), "scale" to scale()).toString()
    }

    /** The computer draws everything this much bigger. */
    private fun scale() = if (resources.displayMetrics.densityDpi >= 200) 2 else 1

    /** The shape of the computer's picture may be a little different from this screen's. */
    fun shape(from: Show, w: Int, h: Int) = runOnUiThread {
        if (from !== show) return@runOnUiThread
        again = false
        words.visibility = View.GONE
        val all = picture.parent as View
        val fit = minOf(all.width.toFloat() / w, all.height.toFloat() / h)
        fingers.points = 1 / fit / scale()
        picture.layoutParams = FrameLayout.LayoutParams((w * fit).toInt(), (h * fit).toInt(), Gravity.CENTER)
    }

    fun ended(from: Show, why: String) = runOnUiThread {
        if (from !== show) return@runOnUiThread
        end()
        if (again) {
            again = false
            return@runOnUiThread begin()
        }
        say("${why.replaceFirstChar { it.uppercase() }}\n\nTap to try again")
    }

    private fun say(text: String) {
        words.text = text
        words.visibility = View.VISIBLE
    }

    companion object {
        private var running: ScreenActivity? = null

        fun open(c: Context, id: String) = c.startActivity(Intent(c, ScreenActivity::class.java).putExtra("id", id))

        /** The person at the computer said yes. On the main thread. */
        fun allowed(id: String) {
            val a = running?.takeIf { it.computer == id } ?: return
            if (a.show == null) a.begin() else a.again = true
        }

        fun problem(id: String, why: String) {
            val a = running?.takeIf { it.computer == id } ?: return
            a.end()
            a.say("$why\n\nTap to try again")
        }
    }
}

/** One connection for pictures. The format is described in pc/src/screen.rs. */
class Show(private val to: ScreenActivity, private val computer: String, private val surface: android.view.Surface, private val size: String) {
    @Volatile
    private var closed = false
    private var pipe: ParcelFileDescriptor? = null
    private var decoder: Decoder? = null
    private val teller = Executors.newSingleThreadExecutor()

    /** A touch. In order, and never on the thread that draws. */
    fun tell(touch: ByteArray) {
        if (closed || teller.isShutdown) return
        teller.execute {
            val p = synchronized(this) { pipe } ?: return@execute
            try {
                FileOutputStream(p.fileDescriptor).write(touch)
            } catch (e: IOException) {
                Log.i("screen", "nobody hears", e)
            }
        }
    }

    fun start() = thread(name = "pictures", priority = Thread.MAX_PRIORITY) {
        val why = try {
            val r = org.json.JSONObject(Engine.screen(computer, size))
            if (r.has("error")) r.getString("error") else {
                val p = ParcelFileDescriptor.adoptFd(r.getInt("fd"))
                synchronized(this) { pipe = p }
                p.use { if (!closed) read(it) }
                "The computer stopped showing it"
            }
        } catch (e: IOException) {
            Log.i("screen", "ended", e)
            "The connection ended"
        } catch (e: RuntimeException) {
            // the decoder reports its troubles this way
            Log.w("screen", "failed", e)
            "This device could not show the picture"
        } finally {
            decoder?.close()
            synchronized(this) { pipe = null }
            teller.shutdown()
        }
        if (!closed) to.ended(this, why)
    }

    fun close() {
        closed = true
        // closing alone does not wake a thread that reads
        synchronized(this) {
            try {
                pipe?.let { Os.shutdown(it.fileDescriptor, OsConstants.SHUT_RDWR) }
            } catch (e: ErrnoException) {
                Log.i("screen", "closed already", e)
            }
        }
    }

    private fun read(p: ParcelFileDescriptor) {
        val from = DataInputStream(FileInputStream(p.fileDescriptor).buffered(64 * 1024))
        val back = FileOutputStream(p.fileDescriptor)
        val head = ByteBuffer.allocate(13).order(ByteOrder.LITTLE_ENDIAN)
        while (true) {
            try {
                from.readFully(head.array())
            } catch (_: java.io.EOFException) {
                return
            }
            val n = head.getInt(0)
            if (n !in 1..MOST) throw IOException("a picture of $n bytes")
            val data = ByteArray(n)
            from.readFully(data)
            if (head.get(4) == 0.toByte()) {
                decoder?.close()
                val b = ByteBuffer.wrap(data).order(ByteOrder.LITTLE_ENDIAN)
                val (w, h) = b.getShort(0).toInt() to b.getShort(2).toInt()
                decoder = Decoder(surface, w, h, data.copyOfRange(4, n), back)
                to.shape(this, w, h)
            } else {
                decoder?.take(data, head.getLong(5))
            }
        }
    }

    companion object {
        const val MOST = 8 shl 20
    }
}

/** Shows pictures as soon as they are ready, and only the newest when it is behind. */
private class Decoder(surface: android.view.Surface, w: Int, h: Int, how: ByteArray, private val back: FileOutputStream) {
    @Volatile
    private var closed = false
    private val codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    private val out: Thread

    init {
        val f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
        f.setByteBuffer("csd-0", ByteBuffer.wrap(how))
        f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 shl 20)
        f.setInteger(MediaFormat.KEY_PRIORITY, 0)
        if (Build.VERSION.SDK_INT >= 30) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        // the same for MediaTek's decoders; others do not look at it
        f.setInteger("vdec-lowlatency", 1)
        try {
            codec.configure(f, surface, null, 0)
            codec.start()
        } catch (e: RuntimeException) {
            codec.release()
            throw e
        }
        out = thread(name = "decoder", priority = Thread.MAX_PRIORITY) {
            try {
                while (!closed) give()
            } catch (e: IllegalStateException) {
                if (!closed) Log.w("screen", "the decoder stopped", e)
            } catch (e: IOException) {
                Log.i("screen", "nobody hears", e)
            }
        }
    }

    fun take(data: ByteArray, time: Long) {
        while (!closed) {
            if (!out.isAlive) throw IllegalStateException("the decoder stopped")
            val i = codec.dequeueInputBuffer(100_000)
            if (i < 0) continue
            val b = codec.getInputBuffer(i) ?: continue
            if (data.size > b.capacity()) throw IllegalStateException("a picture is too big")
            b.clear()
            b.put(data)
            codec.queueInputBuffer(i, 0, data.size, time, 0)
            return
        }
    }

    private fun give() {
        val about = MediaCodec.BufferInfo()
        var i = codec.dequeueOutputBuffer(about, 100_000)
        if (i < 0) return
        var time = about.presentationTimeUs
        while (true) {
            val newer = codec.dequeueOutputBuffer(about, 0)
            if (newer < 0) break
            codec.releaseOutputBuffer(i, false)
            i = newer
            time = about.presentationTimeUs
        }
        codec.releaseOutputBuffer(i, true)
        back.write(ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(time).array())
    }

    fun close() {
        closed = true
        out.join(1000)
        codec.release()
    }
}
