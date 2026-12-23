package io.github.toren_linux.connect

import android.content.Context
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.Handler
import android.os.Looper
import org.json.JSONArray
import org.json.JSONObject

/** What plays on this phone, for the computer to show and control. Main thread only. */
object Music {
    private val main = Handler(Looper.getMainLooper())
    private var context: Context? = null
    private var players = LinkedHashMap<String, MediaController>()
    private val hooks = HashMap<MediaController, MediaController.Callback>()
    private val listener = MediaSessionManager.OnActiveSessionsChangedListener { list -> sessions(list.orEmpty()) }

    fun start(c: Context) {
        main.post {
            val m = c.getSystemService(MediaSessionManager::class.java)
            context = c
            try {
                m.addOnActiveSessionsChangedListener(listener, Notes.component(c), main)
                sessions(m.getActiveSessions(Notes.component(c)))
            } catch (_: SecurityException) {
                context = null
            }
        }
    }

    fun stop() {
        main.post {
            context?.getSystemService(MediaSessionManager::class.java)?.removeOnActiveSessionsChangedListener(listener)
            sessions(emptyList())
            context = null
        }
    }

    private fun sessions(list: List<MediaController>) {
        val c = context ?: return
        for ((m, h) in hooks) m.unregisterCallback(h)
        hooks.clear()
        val now = LinkedHashMap<String, MediaController>()
        for (m in list) {
            val label = try {
                c.packageManager.getApplicationLabel(c.packageManager.getApplicationInfo(m.packageName, 0)).toString()
            } catch (_: Exception) {
                m.packageName
            }
            // one app may have more than one; the first is the newest
            if (label in now) continue
            now[label] = m
            val h = object : MediaController.Callback() {
                override fun onPlaybackStateChanged(state: PlaybackState?) = news(label)

                override fun onMetadataChanged(metadata: MediaMetadata?) = news(label)
            }
            m.registerCallback(h, main)
            hooks[m] = h
        }
        players = now
        tell(null, names())
        now.keys.forEach(::news)
    }

    private fun names() = json("playerList" to JSONArray(players.keys), "supportAlbumArtPayload" to false)

    private fun news(name: String) {
        // a new song comes as several changes in a row
        main.removeCallbacksAndMessages(name)
        main.postAtTime({ state(name)?.let { tell(null, it) } }, name, android.os.SystemClock.uptimeMillis() + 150)
    }

    private fun tell(id: String?, body: JSONObject) = Link.background {
        if (id == null) Link.tell("media", Kind.MEDIA, body) else Link.ask("send", "id" to id, "type" to Kind.MEDIA, "body" to body)
    }

    private fun audio() = context?.getSystemService(AudioManager::class.java)

    private fun state(name: String): JSONObject? {
        val m = players[name] ?: return null
        val s = m.playbackState
        val d = m.metadata
        fun can(what: Long) = (s?.actions ?: 0) and what != 0L
        val audio = audio()
        val loud = audio?.let { it.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / it.getStreamMaxVolume(AudioManager.STREAM_MUSIC) } ?: 0
        return json(
            "player" to name,
            "title" to (d?.getString(MediaMetadata.METADATA_KEY_TITLE) ?: d?.getString(MediaMetadata.METADATA_KEY_DISPLAY_TITLE)).orEmpty(),
            "artist" to (d?.getString(MediaMetadata.METADATA_KEY_ARTIST) ?: d?.getString(MediaMetadata.METADATA_KEY_ALBUM_ARTIST)).orEmpty(),
            "album" to d?.getString(MediaMetadata.METADATA_KEY_ALBUM).orEmpty(),
            "isPlaying" to (s?.state == PlaybackState.STATE_PLAYING),
            "pos" to (s?.position ?: 0),
            "length" to (d?.getLong(MediaMetadata.METADATA_KEY_DURATION) ?: 0),
            "volume" to loud,
            "canPlay" to can(PlaybackState.ACTION_PLAY or PlaybackState.ACTION_PLAY_PAUSE),
            "canPause" to can(PlaybackState.ACTION_PAUSE or PlaybackState.ACTION_PLAY_PAUSE),
            "canGoNext" to can(PlaybackState.ACTION_SKIP_TO_NEXT),
            "canGoPrevious" to can(PlaybackState.ACTION_SKIP_TO_PREVIOUS),
            "canSeek" to false,
        )
    }

    fun asked(id: String, body: JSONObject) {
        main.post {
            if (body.optBoolean("requestPlayerList")) tell(id, names())
            val name = body.optString("player")
            val m = players[name] ?: return@post
            if (body.optBoolean("requestNowPlaying") || body.optBoolean("requestVolume")) state(name)?.let { tell(id, it) }
            val c = m.transportControls
            when (body.optString("action")) {
                "Play" -> c.play()
                "Pause", "Stop" -> c.pause()
                "PlayPause" -> if (m.playbackState?.state == PlaybackState.STATE_PLAYING) c.pause() else c.play()
                "Next" -> c.skipToNext()
                "Previous" -> c.skipToPrevious()
            }
            if (body.has("setVolume")) {
                audio()?.let {
                    val max = it.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
                    it.setStreamVolume(AudioManager.STREAM_MUSIC, (body.optInt("setVolume").coerceIn(0, 100) * max + 50) / 100, 0)
                }
                news(name)
            }
        }
    }
}
