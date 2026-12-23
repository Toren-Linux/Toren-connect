package io.github.toren_linux.connect

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaPlayer
import android.media.RingtoneManager
import android.os.Handler
import android.os.Looper
import android.util.Log

/** Rings loudly, also when the phone is silent, so it can be found. */
object Ring {
    private val main = Handler(Looper.getMainLooper())
    private var player: MediaPlayer? = null
    private var volume = 0

    fun toggle(c: Context) {
        main.post { if (player == null) start(c) else stop(c) }
    }

    private fun start(c: Context) {
        val audio = c.getSystemService(AudioManager::class.java)
        val p = MediaPlayer()
        try {
            p.setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build())
            p.setDataSource(c, RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM) ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE))
            p.isLooping = true
            p.prepare()
        } catch (e: Exception) {
            Log.e("ring", "no sound to play", e)
            p.release()
            return
        }
        volume = audio.getStreamVolume(AudioManager.STREAM_ALARM)
        audio.setStreamVolume(AudioManager.STREAM_ALARM, audio.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0)
        p.start()
        player = p
        Alerts.ring(c)
        main.postDelayed({ if (player === p) stop(c) }, 60_000)
    }

    fun stop(c: Context) {
        val p = player ?: return
        player = null
        p.release()
        c.getSystemService(AudioManager::class.java).setStreamVolume(AudioManager.STREAM_ALARM, volume, 0)
        Alerts.ringDone(c)
    }
}
