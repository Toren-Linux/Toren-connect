package io.github.toren_linux.connect

import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.IBinder
import android.telephony.TelephonyManager
import android.util.Log
import org.json.JSONObject

/** Keeps the connection while the app is not on the screen. */
class LinkService : Service() {
    private lateinit var multicast: WifiManager.MulticastLock
    private var battery: JSONObject? = null
    private var signal = ""

    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = look()

        override fun onLost(network: Network) = Radio.hurry()
    }

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                Intent.ACTION_BATTERY_CHANGED -> charge(intent)
                Intent.ACTION_SCREEN_ON -> look()
            }
        }
    }

    private val arrival: (Computer) -> Unit = { c ->
        battery?.let { Link.ask("send", "id" to c.id, "type" to Kind.BATTERY, "body" to it) }
        signal = ""
        bars()
    }

    private val change: () -> Unit = {
        val text = when (val here = Link.here().map { it.name }) {
            emptyList<String>() -> "Not connected"
            else -> "Connected to " + here.joinToString(", ")
        }
        if (text != shown) {
            shown = text
            Alerts.update(this, text)
        }
    }
    private var shown = ""

    override fun onCreate() {
        super.onCreate()
        startForeground(Alerts.SERVICE, Alerts.service(this, "Not connected"), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        multicast = getSystemService(WifiManager::class.java).createMulticastLock("toren-connect").apply {
            setReferenceCounted(false)
            acquire()
        }
        Link.arrivals += arrival
        Link.changes += change
        change()
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
        val filter = IntentFilter(Intent.ACTION_BATTERY_CHANGED).apply { addAction(Intent.ACTION_SCREEN_ON) }
        registerReceiver(receiver, filter)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int) = START_STICKY

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        unregisterReceiver(receiver)
        Link.arrivals -= arrival
        Link.changes -= change
        multicast.release()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun look() {
        Link.later("look") {}
        Radio.hurry()
    }

    private fun charge(i: Intent) {
        val level = i.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
        val scale = i.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
        if (level < 0 || scale <= 0) return
        val now = json("currentCharge" to level * 100 / scale, "isCharging" to (i.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0), "thresholdEvent" to 0)
        val news = now.toString() != battery?.toString()
        battery = now
        Link.background {
            if (news) Link.tell(null, Kind.BATTERY, now)
            bars()
        }
    }

    /** The signal, looked at whenever something else happens anyway. */
    private fun bars() {
        val t = getSystemService(TelephonyManager::class.java) ?: return
        val level = try {
            t.signalStrength?.level
        } catch (_: RuntimeException) {
            null
        } ?: return
        if (t.simState != TelephonyManager.SIM_STATE_READY) return
        val kind = if (Calls.allowed(this)) generation(t) else ""
        val body = json("signalStrengths" to json("0" to json("networkType" to kind, "signalStrength" to level)))
        if (body.toString() == signal) return
        signal = body.toString()
        Link.tell(null, Kind.SIGNAL, body)
    }

    private fun generation(t: TelephonyManager): String = try {
        when (t.dataNetworkType) {
            TelephonyManager.NETWORK_TYPE_NR -> "5G"
            TelephonyManager.NETWORK_TYPE_LTE -> "LTE"
            TelephonyManager.NETWORK_TYPE_HSPA, TelephonyManager.NETWORK_TYPE_HSPAP, TelephonyManager.NETWORK_TYPE_HSDPA, TelephonyManager.NETWORK_TYPE_HSUPA, TelephonyManager.NETWORK_TYPE_UMTS -> "3G"
            TelephonyManager.NETWORK_TYPE_EDGE, TelephonyManager.NETWORK_TYPE_GPRS, TelephonyManager.NETWORK_TYPE_GSM -> "2G"
            else -> ""
        }
    } catch (_: SecurityException) {
        ""
    }

    companion object {
        fun start(context: Context) {
            try {
                context.startForegroundService(Intent(context, LinkService::class.java))
            } catch (e: IllegalStateException) {
                // not allowed from the background right now; opening the app starts it
                Log.w("link", "cannot start in the background", e)
            }
        }
    }
}
