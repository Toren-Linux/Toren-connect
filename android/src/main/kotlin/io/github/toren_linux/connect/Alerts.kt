package io.github.toren_linux.connect

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.Uri

/** Every notification this app shows. */
object Alerts {
    const val SERVICE = 1
    private const val PAIR = 2
    private const val PROGRESS = 3
    private const val RING = 4
    private var next = 100

    private fun manager(c: Context) = c.getSystemService(NotificationManager::class.java)

    fun channels(c: Context) = manager(c).createNotificationChannels(
        listOf(
            NotificationChannel("link", "Connection", NotificationManager.IMPORTANCE_MIN),
            NotificationChannel("news", "Files and messages", NotificationManager.IMPORTANCE_DEFAULT),
            NotificationChannel("ask", "Pairing and ringing", NotificationManager.IMPORTANCE_HIGH).apply { setSound(null, null) },
        ),
    )

    private fun build(c: Context, channel: String, title: String, text: String): Notification.Builder =
        Notification.Builder(c, channel).setSmallIcon(R.drawable.ic_launcher_foreground).setContentTitle(title).setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text)).setContentIntent(app(c)).setAutoCancel(true).setColor(0xff8b7cf6.toInt())

    private fun app(c: Context): PendingIntent = PendingIntent.getActivity(c, 0, Intent(c, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun button(c: Context, code: Int, label: String, what: String, vararg extra: Pair<String, String>): Notification.Action {
        val i = Intent(c, Buttons::class.java).setAction(what)
        for ((k, v) in extra) i.putExtra(k, v)
        val p = PendingIntent.getBroadcast(c, code, i, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        return Notification.Action.Builder(null, label, p).build()
    }

    fun service(c: Context, text: String): Notification = build(c, "link", "Toren Connect", text).setOngoing(true).setAutoCancel(false).setShowWhen(false).build()

    fun update(c: Context, text: String) = manager(c).notify(SERVICE, service(c, text))

    fun say(c: Context, title: String, text: String) = manager(c).notify(next++, build(c, "news", title, text).build())

    fun pair(c: Context, id: String, name: String, code: String) {
        val n = build(c, "ask", "$name wants to pair", "Pair only if the computer shows this code: $code").setTimeoutAfter(25_000)
            .addAction(button(c, 1, "Pair", "yes", "id" to id, "code" to code)).addAction(button(c, 2, "No", "no", "id" to id, "code" to code))
        manager(c).notify(PAIR, n.build())
    }

    fun pairDone(c: Context) = manager(c).cancel(PAIR)

    fun link(c: Context, link: String) {
        val open = PendingIntent.getActivity(c, next, Intent(Intent.ACTION_VIEW, Uri.parse(link)), PendingIntent.FLAG_IMMUTABLE)
        manager(c).notify(next++, build(c, "news", "Link from the computer", link).setContentIntent(open).build())
    }

    fun file(c: Context, from: String, name: String, uri: Uri, type: String) {
        val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        val open = PendingIntent.getActivity(c, next, view, PendingIntent.FLAG_IMMUTABLE)
        manager(c).notify(next++, build(c, "news", "File from $from", "$name is in Downloads").setContentIntent(open).build())
    }

    fun progress(c: Context, name: String, sent: Long, size: Long) =
        manager(c).notify(PROGRESS, build(c, "link", "Sending", name).setProgress(100, (sent * 100 / size.coerceAtLeast(1)).toInt(), false).setOngoing(true).build())

    fun progressDone(c: Context) = manager(c).cancel(PROGRESS)

    fun ring(c: Context) {
        val stop = button(c, 3, "Found it", "found")
        manager(c).notify(RING, build(c, "ask", "Your computer is looking for this phone", "Tap to stop the sound").setContentIntent(stop.actionIntent).setDeleteIntent(stop.actionIntent).addAction(stop).build())
    }

    fun ringDone(c: Context) = manager(c).cancel(RING)
}

/** The buttons on our notifications. */
class Buttons : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            "yes", "no" -> {
                Link.later("answer", "id" to intent.getStringExtra("id"), "code" to intent.getStringExtra("code"), "yes" to (intent.action == "yes"))
                Alerts.pairDone(context)
            }
            "found" -> Ring.stop(context)
        }
    }
}
