package io.github.toren_linux.connect

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.service.quicksettings.TileService
import android.util.Log
import android.webkit.MimeTypeMap
import androidx.core.content.IntentCompat
import org.json.JSONObject
import java.io.File
import java.io.IOException

object Files {
    /** Move a file that arrived into Downloads, where every app finds it. */
    fun arrived(c: Context, from: String, file: File) {
        val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "application/octet-stream"
        val resolver = c.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, file.name)
            put(MediaStore.Downloads.MIME_TYPE, type)
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
        try {
            if (uri == null) throw IOException("Downloads is not available")
            (resolver.openOutputStream(uri) ?: throw IOException("cannot write")).use { out -> file.inputStream().use { it.copyTo(out) } }
            resolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
            file.delete()
            Alerts.file(c, from, file.name, uri, type)
        } catch (e: IOException) {
            Log.e("files", "cannot save ${file.name}", e)
            uri?.let { resolver.delete(it, null, null) }
            file.delete()
            Alerts.say(c, "A file from $from could not be saved", file.name)
        }
    }

    private class Open(val fd: Int, val name: String, val size: Long)

    /** Open the files now, while we may, and send them one after another. */
    fun send(c: Context, to: Computer, uris: List<Uri>) {
        val app = c.applicationContext
        val files = uris.mapNotNull { open(app, it) }
        if (files.size < uris.size) Link.toast("Some files could not be opened")
        if (files.isEmpty()) return
        Link.toast("Sending to ${to.name}")
        Link.background {
            var error = ""
            for (f in files) {
                val e = JSONObject(Engine.sendFile(to.id, f.fd, f.name, f.size)).optString("error")
                if (e.isNotEmpty()) error = "${f.name}: $e"
            }
            Alerts.progressDone(app)
            if (error.isEmpty()) Link.toast(if (files.size == 1) "Sent to ${to.name}" else "Sent ${files.size} files to ${to.name}") else Alerts.say(app, "Not everything was sent", error)
        }
    }

    private fun open(c: Context, uri: Uri): Open? = try {
        // only what other apps hand over, never this app's own files
        if (uri.scheme != "content") throw IOException("not a shared file")
        val name = c.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
        val fd = c.contentResolver.openFileDescriptor(uri, "r") ?: throw IOException("cannot open")
        if (fd.statSize > 0) {
            val size = fd.statSize
            Open(fd.detachFd(), name ?: "file", size)
        } else {
            // some apps give a stream without a size
            val copy = File.createTempFile("send", null, c.cacheDir)
            android.os.ParcelFileDescriptor.AutoCloseInputStream(fd).use { from -> copy.outputStream().use { from.copyTo(it) } }
            val again = android.os.ParcelFileDescriptor.open(copy, android.os.ParcelFileDescriptor.MODE_READ_ONLY)
            val size = copy.length()
            copy.delete()
            Open(again.detachFd(), name ?: "file", size)
        }
    } catch (e: Exception) {
        Log.w("files", "cannot open $uri", e)
        null
    }
}

object Clip {
    fun set(c: Context, text: String) = c.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("From the computer", text))

    /** Send what was copied. Android only shows it to the app on the screen. */
    fun send(c: Context, to: List<Computer>) {
        val text = c.getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(c)?.toString()
        when {
            to.isEmpty() -> Link.toast("No computer is connected")
            text.isNullOrEmpty() -> Link.toast("The clipboard is empty")
            else -> for (t in to) Link.later("share", "id" to t.id, "text" to text) { Link.toast(it ?: "Copied to ${t.name}") }
        }
    }
}

/** The quick settings tile. It opens a screen nobody sees, to be allowed to read the clipboard. */
class ClipTile : TileService() {
    override fun onClick() {
        val i = Intent(this, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (android.os.Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(android.app.PendingIntent.getActivity(this, 0, i, android.app.PendingIntent.FLAG_IMMUTABLE))
        } else {
            @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
            startActivityAndCollapse(i)
        }
    }
}

class ClipActivity : Activity() {
    private var done = false

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || done) return
        done = true
        Clip.send(this, Link.here())
        finish()
    }
}

/** "Send to computer" in the share menu of other apps. */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        LinkService.start(this)
        val here = Link.here()
        when (here.size) {
            0 -> {
                Link.toast(if (Link.paired().isEmpty()) "Connect a computer in Toren Connect first" else "Your computer is not connected")
                finish()
            }
            1 -> send(here[0])
            else -> android.app.AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert).setTitle(R.string.share)
                .setItems(here.map { it.name }.toTypedArray()) { _, i -> send(here[i]) }.setOnCancelListener { finish() }.show()
        }
    }

    private fun send(to: Computer) {
        val uris = when (intent.action) {
            Intent.ACTION_SEND_MULTIPLE -> IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
        }
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
        when {
            uris.isNotEmpty() -> Files.send(this, to, uris)
            !text.isNullOrBlank() -> Link.later("share", "id" to to.id, "text" to text) { Link.toast(it ?: "Sent to ${to.name}") }
            else -> Link.toast("There is nothing to send")
        }
        finish()
    }
}
