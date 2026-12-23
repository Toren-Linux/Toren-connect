package io.github.toren_linux.connect

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.telephony.TelephonyManager

/** Tells the computer about calls: the number, and when to pause the music. */
class Calls : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != TelephonyManager.ACTION_PHONE_STATE_CHANGED) return
        // Android sends this twice, once without and once with the number
        @Suppress("DEPRECATION")
        intent.getStringExtra(TelephonyManager.EXTRA_INCOMING_NUMBER)?.let { number = it }
        val state = intent.getStringExtra(TelephonyManager.EXTRA_STATE) ?: return
        val same = state == last
        val before = last
        last = state
        when (state) {
            TelephonyManager.EXTRA_STATE_RINGING -> tell("ringing", false)
            TelephonyManager.EXTRA_STATE_OFFHOOK -> if (!same) tell("talking", false)
            TelephonyManager.EXTRA_STATE_IDLE -> if (!same && before != null) {
                unmute(context)
                val missed = before == TelephonyManager.EXTRA_STATE_RINGING
                tell(if (missed) "ringing" else "talking", true)
                if (missed) tell("missedCall", false)
                number = ""
            }
        }
    }

    private fun tell(event: String, over: Boolean) {
        val body = json("event" to event, "phoneNumber" to number)
        if (over) body.put("isCancel", true)
        orders.execute { Link.tell("calls", Kind.CALL, body) }
    }

    companion object {
        private val orders = java.util.concurrent.Executors.newSingleThreadExecutor()
        private var last: String? = null
        private var number = ""
        private var ringer: Int? = null

        val permissions = arrayOf(Manifest.permission.READ_PHONE_STATE, Manifest.permission.READ_CALL_LOG)

        fun allowed(c: Context) = c.checkSelfPermission(Manifest.permission.READ_PHONE_STATE) == PackageManager.PERMISSION_GRANTED

        /** Stop the ringing of this call; the next one rings again. */
        fun mute(c: Context) {
            val audio = c.getSystemService(AudioManager::class.java)
            if (last == TelephonyManager.EXTRA_STATE_RINGING && audio.ringerMode == AudioManager.RINGER_MODE_NORMAL) {
                ringer = audio.ringerMode
                audio.ringerMode = AudioManager.RINGER_MODE_VIBRATE
            }
        }

        private fun unmute(c: Context) {
            ringer?.let { c.getSystemService(AudioManager::class.java).ringerMode = it }
            ringer = null
        }
    }
}
