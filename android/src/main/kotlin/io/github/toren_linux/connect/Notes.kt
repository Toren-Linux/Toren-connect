package io.github.toren_linux.connect

import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Bundle
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.util.concurrent.Executors

/** Sends the phone's notifications to the computers that may show them. */
class Notes : NotificationListenerService() {
    private val work = Executors.newSingleThreadExecutor()
    private val answers = object : LinkedHashMap<String, Notification.Action>() {
        override fun removeEldestEntry(eldest: Map.Entry<String, Notification.Action>?) = size > 200
    }
    private val last = object : LinkedHashMap<String, String>() {
        override fun removeEldestEntry(eldest: Map.Entry<String, String>?) = size > 200
    }

    /** Icons that a computer already got, by computer. Used on `work` only. */
    private val given = HashMap<String, MutableSet<String>>()
    private val arrival: (Computer) -> Unit = { c -> work.execute { given.remove(c.id) } }

    override fun onListenerConnected() {
        running = this
        Link.arrivals += arrival
        Music.start(this)
    }

    override fun onListenerDisconnected() {
        running = null
        Link.arrivals -= arrival
        Music.stop()
    }

    private fun wanted(n: StatusBarNotification): Boolean {
        val flags = n.notification.flags
        val noise = Notification.FLAG_ONGOING_EVENT or Notification.FLAG_FOREGROUND_SERVICE or Notification.FLAG_GROUP_SUMMARY or Notification.FLAG_LOCAL_ONLY
        // music has a card of its own, and calls too
        val category = n.notification.category
        return n.packageName != packageName && flags and noise == 0 && category != Notification.CATEGORY_TRANSPORT && category != Notification.CATEGORY_CALL
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (!wanted(sbn) || Link.here().none { it.allows("notifications") }) return
        val quiet = Ranking().let { currentRanking.getRanking(sbn.key, it) && it.importance < android.app.NotificationManager.IMPORTANCE_DEFAULT }
        work.execute {
            try {
                tell(sbn, quiet)
            } catch (e: Exception) {
                Log.w("notes", "a notification was not sent", e)
            }
        }
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        if (!wanted(sbn)) return
        work.execute {
            last.remove(sbn.key)
            Link.tell("notifications", "kdeconnect.notification", json("id" to sbn.key, "isCancel" to true))
        }
    }

    private fun tell(sbn: StatusBarNotification, quiet: Boolean) {
        val n = sbn.notification
        val x = n.extras
        val title = (x.getCharSequence(Notification.EXTRA_CONVERSATION_TITLE) ?: x.getCharSequence(Notification.EXTRA_TITLE))?.toString().orEmpty()
        val text = (x.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: x.getCharSequence(Notification.EXTRA_TEXT))?.toString().orEmpty()
        if (title.isEmpty() && text.isEmpty()) return
        val actions = n.actions.orEmpty()
        val answer = actions.firstOrNull { a -> a.remoteInputs?.any { it.allowFreeFormInput } == true }
        val body = json(
            "id" to sbn.key,
            "appName" to app(sbn.packageName),
            "title" to title,
            "text" to text,
            "ticker" to if (title.isEmpty()) text else "$title: $text",
            "isClearable" to sbn.isClearable,
            "silent" to quiet,
            "time" to sbn.postTime.toString(),
            "actions" to JSONArray(actions.filter { it.remoteInputs.isNullOrEmpty() && !it.title.isNullOrBlank() }.map { it.title.toString() }),
        )
        if (answer != null) {
            val id = hash(sbn.key.toByteArray())
            answers[id] = answer
            body.put("requestReplyId", id)
        }
        // apps post the same again and again, a download's percent for example
        if (last.put(sbn.key, body.toString()) == body.toString()) return
        val icon = icon(sbn.packageName)
        val name = icon?.let(::hash)
        for (c in Link.here()) {
            if (!c.allows("notifications")) continue
            if (name != null) body.put("payloadHash", name)
            val new = name != null && given.getOrPut(c.id) { HashSet() }.add(name)
            Link.ask("note", "id" to c.id, "body" to body, "icon" to if (new) Base64.encodeToString(icon, Base64.NO_WRAP) else null)
        }
    }

    private fun app(name: String): String = try {
        packageManager.getApplicationLabel(packageManager.getApplicationInfo(name, 0)).toString()
    } catch (_: PackageManager.NameNotFoundException) {
        name
    }

    private fun icon(name: String): ByteArray? = try {
        val d = packageManager.getApplicationIcon(name)
        val b = Bitmap.createBitmap(96, 96, Bitmap.Config.ARGB_8888)
        d.setBounds(0, 0, 96, 96)
        d.draw(Canvas(b))
        ByteArrayOutputStream().also { b.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    } catch (_: PackageManager.NameNotFoundException) {
        null
    }

    private fun hash(b: ByteArray) = MessageDigest.getInstance("SHA-256").digest(b).take(16).joinToString("") { "%02x".format(it) }

    /** The computer dismissed one, pressed a button on it, or answered it. */
    fun asked(kind: String, body: JSONObject) = work.execute {
        try {
            when (kind) {
                Kind.NOTE_REQUEST -> body.optString("cancel").takeIf { it.isNotEmpty() }?.let(::cancelNotification)
                Kind.NOTE_ACTION -> {
                    val n = activeNotifications.firstOrNull { it.key == body.optString("key") && wanted(it) }
                    n?.notification?.actions?.firstOrNull { it.title?.toString() == body.optString("action") && it.remoteInputs.isNullOrEmpty() }?.actionIntent?.send()
                }
                Kind.NOTE_REPLY -> answers[body.optString("requestReplyId")]?.let { reply(it, body.optString("message")) }
            }
        } catch (e: PendingIntent.CanceledException) {
            Log.i("notes", "the notification is gone", e)
        }
    }

    private fun reply(a: Notification.Action, text: String) {
        if (text.isBlank()) return
        val results = Bundle()
        for (i in a.remoteInputs) if (i.allowFreeFormInput) results.putCharSequence(i.resultKey, text)
        val fill = Intent()
        RemoteInput.addResultsToIntent(a.remoteInputs, fill, results)
        a.actionIntent.send(this, 0, fill)
    }

    companion object {
        @Volatile
        var running: Notes? = null
            private set

        fun component(c: Context) = ComponentName(c, Notes::class.java)

        fun allowed(c: Context) = c.getSystemService(android.app.NotificationManager::class.java).isNotificationListenerAccessGranted(component(c))
    }
}
