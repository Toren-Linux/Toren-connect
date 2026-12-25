package io.github.toren_linux.connect

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaPlayer
import android.media.RingtoneManager
import android.media.ToneGenerator
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Rings loudly, also when the phone is silent, so it can be found. Main thread only. */
object Ring {
    private val main = Handler(Looper.getMainLooper())
    private var silence: (() -> Unit)? = null
    private var volume = 0

    /** Only the one that started it can stop it: every screen gets another from Android. */
    private var shaking: Vibrator? = null
    var ringing by mutableStateOf(false)
        private set

    fun toggle(c: Context) {
        main.post { if (ringing) stop(c) else start(c.applicationContext) }
    }

    private fun start(c: Context) {
        val audio = c.getSystemService(AudioManager::class.java)
        volume = audio.getStreamVolume(AudioManager.STREAM_ALARM)
        audio.setStreamVolume(AudioManager.STREAM_ALARM, audio.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0)
        ringing = true
        Alerts.ring(c)
        silence = sound(c, RingtoneManager.TYPE_ALARM) ?: sound(c, RingtoneManager.TYPE_RINGTONE) ?: tone()
        shaking = c.getSystemService(Vibrator::class.java)
        shaking?.vibrate(VibrationEffect.createWaveform(longArrayOf(0, 500, 500), 0))
        main.postAtTime({ stop(c) }, this, android.os.SystemClock.uptimeMillis() + 60_000)
    }

    /** Plays a sound of the phone until it is told to stop. Null when there is none. */
    private fun sound(c: Context, kind: Int): (() -> Unit)? {
        val uri = RingtoneManager.getActualDefaultRingtoneUri(c, kind) ?: return null
        val p = MediaPlayer()
        return try {
            p.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build())
            p.setDataSource(c, uri)
            p.isLooping = true
            p.prepare()
            p.start();
            { p.release() }
        } catch (e: Exception) {
            Log.w("ring", "cannot play $uri", e)
            p.release()
            null
        }
    }

    private fun tone(): (() -> Unit)? = try {
        val t = ToneGenerator(AudioManager.STREAM_ALARM, ToneGenerator.MAX_VOLUME)
        t.startTone(ToneGenerator.TONE_CDMA_EMERGENCY_RINGBACK);
        { t.release() }
    } catch (e: RuntimeException) {
        Log.w("ring", "no sound at all", e)
        null
    }

    fun stop(c: Context) {
        if (!ringing) return
        ringing = false
        main.removeCallbacksAndMessages(this)
        silence?.invoke()
        silence = null
        shaking?.cancel()
        shaking = null
        c.getSystemService(AudioManager::class.java).setStreamVolume(AudioManager.STREAM_ALARM, volume, 0)
        Alerts.ringDone(c)
    }
}
