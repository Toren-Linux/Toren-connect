package io.github.toren_linux.connect

import android.app.Application
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Alerts.channels(this)
        Link.start(this)
        Radio.start(this)
    }
}

/** Starts the connection again after the phone or the app was restarted. */
class Boot : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = LinkService.start(context)
}
