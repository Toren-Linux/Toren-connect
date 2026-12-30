package io.github.toren_linux.connect

import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.Executors
import kotlin.concurrent.thread

data class Player(val name: String, val title: String, val artist: String, val playing: Boolean, val volume: Int?, val next: Boolean, val previous: Boolean)

data class Sound(val name: String, val percent: Int, val muted: Boolean, val max: Long)

data class Computer(
    val id: String,
    val name: String,
    val paired: Boolean,
    val wifi: Boolean,
    val bluetooth: Boolean,
    /** Its Bluetooth address, when it was in the code. */
    val radio: String?,
    /** Both screens show it while the person there is asked. */
    val code: String?,
    val battery: Int?,
    val charging: Boolean,
    val switches: Map<String, Boolean>,
    val players: List<Player>,
    val sound: Sound?,
) {
    val connected get() = wifi || bluetooth

    fun allows(what: String) = switches[what] == true
}

/** Messages of the protocol that this app sends or understands. */
object Kind {
    const val BATTERY = "kdeconnect.battery"
    const val NOTE_REQUEST = "kdeconnect.notification.request"
    const val NOTE_ACTION = "kdeconnect.notification.action"
    const val NOTE_REPLY = "kdeconnect.notification.reply"
    const val CALL = "kdeconnect.telephony"
    const val CALL_MUTE = "kdeconnect.telephony.request_mute"
    const val MEDIA = "kdeconnect.mpris"
    const val MEDIA_REQUEST = "kdeconnect.mpris.request"
    const val VOLUME_REQUEST = "kdeconnect.systemvolume.request"
    const val KEY = "kdeconnect.mousepad.request"
    const val RING = "kdeconnect.findmyphone.request"
    const val APP = "toren.app"
    const val FIND = "toren.find"
    const val SCREEN = "toren.screen"
    const val SIGNAL = "kdeconnect.connectivity_report"
}

/** The one place that talks to the engine. */
object Link {
    private val main = Handler(Looper.getMainLooper())
    private val pool = Executors.newCachedThreadPool()
    private lateinit var app: Context
    private var started = false

    /** The code inside an app that a computer made for itself. This app talks to no other computer. */
    var own: String? = null
        private set

    /** For the screens. */
    var computers by mutableStateOf<List<Computer>>(emptyList())
        private set
    /** The computer that rings because we look for it. */
    var ringing by mutableStateOf<String?>(null)
        private set
    var problem by mutableStateOf<String?>(null)
        private set

    /** Called on the event thread with computers that just connected. */
    val arrivals = CopyOnWriteArraySet<(Computer) -> Unit>()
    val changes = CopyOnWriteArraySet<() -> Unit>()

    @Volatile
    private var latest: List<Computer> = emptyList()

    fun start(context: Context) {
        synchronized(this) {
            if (started) return
            started = true
        }
        app = context.applicationContext
        own = runCatching { app.assets.open("computer").bufferedReader().use { it.readText() } }.getOrNull()
        val config = json("data" to File(app.filesDir, "link").path, "downloads" to inbox().path, "name" to name(), "computer" to own, "version" to Update.version(app))
        val error = JSONObject(Engine.start(config.toString())).optString("error")
        if (error.isNotEmpty()) {
            problem = error
            Log.e("link", error)
            return
        }
        thread(name = "events") {
            update(ask("list").optJSONArray("devices"))
            while (true) {
                val event = Engine.next() ?: continue
                try {
                    happened(JSONObject(event))
                } catch (e: Exception) {
                    // one bad message must not end the connection
                    Log.e("link", "an event went wrong", e)
                }
            }
        }
    }

    fun inbox() = File(app.getExternalFilesDir(null) ?: app.filesDir, "arriving")

    private fun name(): String = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() } ?: Build.MODEL

    /** Ask the engine. Never on the main thread for "scan". */
    fun ask(what: String, vararg fields: Pair<String, Any?>): JSONObject = JSONObject(Engine.ask(json("do" to what, *fields).toString()))

    /** Ask in the background. `done` hears the problem, or null, on the main thread. */
    fun later(what: String, vararg fields: Pair<String, Any?>, done: (String?) -> Unit = { it?.let(::toast) }) {
        pool.execute {
            val error = ask(what, *fields).optString("error").ifEmpty { null }
            main.post { done(error) }
        }
    }

    fun background(work: () -> Unit) = pool.execute(work)

    fun send(id: String, kind: String, vararg body: Pair<String, Any?>) = pool.execute { ask("send", "id" to id, "type" to kind, "body" to json(*body)) }

    /** Tell every computer that is here and has this switched on. */
    fun tell(what: String?, kind: String, body: JSONObject) {
        for (c in latest) if (c.connected && (what == null || c.allows(what))) ask("send", "id" to c.id, "type" to kind, "body" to body)
    }

    fun here(): List<Computer> = latest.filter { it.paired && it.connected }

    fun paired(): List<Computer> = latest.filter { it.paired }

    fun toast(text: String) {
        main.post { Toast.makeText(app, text.replaceFirstChar { it.uppercase() }, Toast.LENGTH_LONG).show() }
    }

    private fun update(list: JSONArray?) {
        val now = list.objects().map(::computer).sortedWith(compareBy({ !it.paired }, { !it.connected }, { it.name }))
        val before = latest.filter { it.connected }.map { it.id }
        latest = now
        main.post {
            computers = now
            // it stops by itself, but cannot tell us
            if (now.none { it.id == ringing && it.connected }) ringing = null
        }
        for (c in now) if (c.connected && c.id !in before) arrivals.forEach { it(c) }
        changes.forEach { it() }
    }

    private fun happened(e: JSONObject) {
        val name = e.optString("name")
        when (e.getString("event")) {
            "devices" -> update(e.optJSONArray("devices"))
            "say" -> Alerts.say(app, e.getString("title"), e.getString("text"))
            "file" -> Files.arrived(app, e.getString("from"), File(e.getString("path")))
            "app" -> if (e.has("path")) Update.arrived(app, File(e.getString("path"))) else Update.ended("The new app did not arrive")
            "copy" -> Clip.set(app, e.getString("text"))
            "open" -> Alerts.link(app, e.getString("link"))
            "progress" -> Alerts.progress(app, name, e.getLong("sent"), e.getLong("size"))
            "message" -> message(e.getString("id"), e.getString("type"), e.getJSONObject("body"))
        }
    }

    private fun message(id: String, kind: String, body: JSONObject) {
        when (kind) {
            Kind.APP -> if (body.has("newest")) Update.offered(app, id, body.getLong("newest")) else if (body.has("problem")) Update.ended(body.getString("problem"))
            Kind.FIND -> main.post { ringing = if (body.optBoolean("ringing")) id else null }
            Kind.SCREEN -> main.post { if (body.optBoolean("allowed")) ScreenActivity.allowed(id) else if (body.has("touch")) toast("To touch it, say yes on the computer") else if (body.has("problem")) ScreenActivity.problem(id, body.getString("problem")) }
            Kind.RING -> Ring.toggle(app)
            Kind.NOTE_REQUEST, Kind.NOTE_ACTION, Kind.NOTE_REPLY -> Notes.running?.asked(kind, body)
            Kind.MEDIA_REQUEST -> Music.asked(id, body)
            Kind.CALL_MUTE -> Calls.mute(app)
        }
    }
}

fun json(vararg fields: Pair<String, Any?>) = JSONObject().apply { for ((k, v) in fields) put(k, v ?: JSONObject.NULL) }

fun JSONArray?.objects(): List<JSONObject> = if (this == null) emptyList() else (0 until length()).mapNotNull(::optJSONObject)

private fun JSONObject.text(k: String) = if (isNull(k)) null else optString(k)

private fun computer(d: JSONObject): Computer {
    val links = d.optJSONArray("connected")?.toString().orEmpty()
    val battery = d.optJSONObject("battery")
    val sound = d.optJSONObject("sound")
    return Computer(
        id = d.getString("id"),
        name = d.text("name") ?: "Computer",
        paired = d.optBoolean("paired"),
        wifi = "wifi" in links,
        bluetooth = "bluetooth" in links,
        radio = d.text("radio"),
        code = d.text("code"),
        battery = battery?.optInt("charge"),
        charging = battery?.optBoolean("charging") == true,
        switches = listOf("notifications", "clipboard", "media", "calls").associateWith { d.optBoolean(it) },
        players = d.optJSONArray("players").objects().map {
            Player(it.getString("player"), it.optString("title"), it.optString("artist"), it.optBoolean("playing"), if (it.isNull("volume")) null else it.optInt("volume"), it.optBoolean("next"), it.optBoolean("previous"))
        },
        sound = sound?.let { Sound(it.getString("name"), it.optInt("percent"), it.optBoolean("muted"), it.optLong("max", 100)) },
    )
}
