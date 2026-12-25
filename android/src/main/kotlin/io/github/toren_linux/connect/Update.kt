package io.github.toren_linux.connect

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.IntentCompat
import androidx.core.content.edit
import java.io.File

/**
 * A newer version of this app. It comes from the computer that made this one,
 * over the same connection as everything else. Android only takes it when it is
 * signed with the key of that computer.
 */
object Update {
    private val main = Handler(Looper.getMainLooper())

    /** The computer that has a newer app. */
    var from by mutableStateOf<String?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    private val tooLong = Runnable { ended("The computer did not send the app") }

    fun version(c: Context): Long = c.packageManager.getPackageInfo(c.packageName, 0).longVersionCode

    /** The computer said which one is the newest. */
    fun offered(c: Context, id: String, newest: Long) {
        if (Link.own == null || newest <= version(c)) return
        main.post { from = id }
        // tell the person once, not on every connection
        val told = c.getSharedPreferences("update", Context.MODE_PRIVATE)
        if (told.getLong("told", 0) >= newest) return
        told.edit { putLong("told", newest) }
        Alerts.newer(c)
    }

    /** The person wants it. */
    fun get(c: Context) {
        val id = from ?: return
        if (busy) return
        if (!c.packageManager.canRequestPackageInstalls()) {
            Link.toast("Allow this once, then come back and tap Update")
            return settings(c, Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, true)
        }
        busy = true
        main.postDelayed(tooLong, 60_000)
        Link.later("update", "id" to id) { if (it != null) ended(it) }
    }

    /** It is here. Android asks the person, unless it lets this app update itself. */
    fun arrived(c: Context, app: File) {
        try {
            val about = c.packageManager.getPackageArchiveInfo(app.path, 0)
            if (about == null || about.packageName != c.packageName || about.longVersionCode <= version(c)) return ended("The computer sent something else")
            install(c, app)
        } catch (e: Exception) {
            Log.e("update", "cannot install", e)
            ended("The new app could not be installed")
        } finally {
            app.delete()
        }
    }

    private fun install(c: Context, app: File) {
        val installer = c.packageManager.packageInstaller
        // what was left when the person did not answer
        for (old in installer.mySessions) runCatching { installer.abandonSession(old.sessionId) }
        val how = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        how.setAppPackageName(c.packageName)
        how.setSize(app.length())
        if (Build.VERSION.SDK_INT >= 31) how.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        installer.openSession(installer.createSession(how)).use { s ->
            s.openWrite("app", 0, app.length()).use { out ->
                app.inputStream().use { it.copyTo(out) }
                s.fsync(out)
            }
            // Android writes the answer into it
            val open = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
            val answer = Intent(c, Buttons::class.java).setAction("install")
            s.commit(PendingIntent.getBroadcast(c, 5, answer, PendingIntent.FLAG_UPDATE_CURRENT or open).intentSender)
        }
    }

    fun answered(c: Context, i: Intent) {
        when (val status = i.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                ended(null)
                IntentCompat.getParcelableExtra(i, Intent.EXTRA_INTENT, Intent::class.java)?.let { c.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            }
            // this app is replaced in a moment
            PackageInstaller.STATUS_SUCCESS -> ended(null)
            PackageInstaller.STATUS_FAILURE_ABORTED -> ended(null)
            else -> {
                Log.w("update", "status $status: ${i.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)}")
                ended("Android did not install the new app")
            }
        }
    }

    fun ended(problem: String?) {
        main.removeCallbacks(tooLong)
        main.post { busy = false }
        problem?.let(Link::toast)
    }
}
