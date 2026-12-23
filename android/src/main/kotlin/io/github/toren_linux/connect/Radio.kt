package io.github.toren_linux.connect

import android.Manifest
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothSocket
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.util.Log
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Bluetooth. Used for a computer that is not reachable over Wi-Fi.
 *
 * The phone and the computer do not have to be paired in the Bluetooth
 * settings: the engine encrypts the connection and both sides prove their keys.
 */
object Radio {
    private val service = UUID.fromString("5a6c1b0e-7a1d-4f0e-9d55-7c2f1e8a4b60")
    private lateinit var app: Context
    private val open = ConcurrentHashMap<String, BluetoothSocket>()
    private val wake = LinkedBlockingQueue<Unit>(1)

    fun allowed(context: Context) = Build.VERSION.SDK_INT < 31 || context.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED

    fun adapter(context: Context): BluetoothAdapter? = context.getSystemService(BluetoothManager::class.java)?.adapter

    fun start(context: Context) {
        app = context.applicationContext
        thread(name = "bluetooth") {
            var wait = 10L
            while (true) {
                for (c in Link.paired()) if (!c.connected && c.radio != null) call(c.radio)
                // the longer it fails, the less often it tries
                wait = if (wake.poll(wait, TimeUnit.SECONDS) != null) 10 else (wait * 2).coerceAtMost(300)
            }
        }
    }

    /** Try again soon. */
    fun hurry() {
        wake.offer(Unit)
    }

    /** Connect to this address, unless it is connected. Waits until that worked or failed. */
    fun call(address: String): Boolean {
        val adapter = adapter(app) ?: return false
        if (!allowed(app) || !BluetoothAdapter.checkBluetoothAddress(address) || open.containsKey(address)) return false
        try {
            if (!adapter.isEnabled) return false
            val socket = adapter.getRemoteDevice(address).createInsecureRfcommSocketToServiceRecord(service)
            if (open.putIfAbsent(address, socket) != null) return false
            try {
                socket.connect()
            } catch (e: IOException) {
                Log.i("bluetooth", "no answer: ${e.message}")
                done(address, socket)
                return false
            }
            join(address, socket)
            return true
        } catch (e: SecurityException) {
            Log.w("bluetooth", "not allowed", e)
            return false
        }
    }

    /** Copy bytes between the computer and the engine until one hangs up. */
    private fun join(address: String, socket: BluetoothSocket) {
        val fd = Engine.bluetooth(address)
        if (fd < 0) return done(address, socket)
        val end = ParcelFileDescriptor.adoptFd(fd)
        val finish = {
            done(address, socket)
            try {
                end.close()
            } catch (_: IOException) {
            }
        }
        val from = ParcelFileDescriptor.AutoCloseInputStream(end.dup())
        val to = ParcelFileDescriptor.AutoCloseOutputStream(end.dup())
        thread(name = "bluetooth in") {
            pump(socket.inputStream, to)
            to.closeQuietly()
            finish()
        }
        thread(name = "bluetooth out") {
            pump(from, socket.outputStream)
            from.closeQuietly()
            finish()
        }
    }

    private fun pump(from: InputStream, to: OutputStream) {
        val buffer = ByteArray(8192)
        try {
            while (true) {
                val n = from.read(buffer)
                if (n < 0) return
                to.write(buffer, 0, n)
                to.flush()
            }
        } catch (_: IOException) {
            // hung up
        }
    }

    private fun java.io.Closeable.closeQuietly() = try {
        close()
    } catch (_: IOException) {
    }

    private fun done(address: String, socket: BluetoothSocket) {
        socket.closeQuietly()
        open.remove(address, socket)
    }
}
