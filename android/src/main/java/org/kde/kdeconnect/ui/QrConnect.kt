/*
 * SPDX-FileCopyrightText: 2026 Toren Linux
 *
 * SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
 */
package org.kde.kdeconnect.ui

import android.net.Uri
import android.os.SystemClock
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.lifecycle.lifecycleScope
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.kde.kdeconnect.BackgroundService
import org.kde.kdeconnect.KdeConnect
import org.kde.kdeconnect.PairingHandler.PairState
import org.kde.kdeconnect.QrInvite
import org.kde.kdeconnect_tp.R

/** Connects to the computer whose QR code was scanned. */
class QrConnect(private val activity: AppCompatActivity, private val onConnected: (String) -> Unit) {
    private var dialog: AlertDialog? = null
    private var job: Job? = null

    /** Any web page can open such a link, so always ask first. */
    fun open(uri: Uri) {
        stop()
        val invite = QrInvite.parse(uri) ?: return tell(activity.getString(R.string.qr_not_valid))
        dialog = MaterialAlertDialogBuilder(activity)
            .setTitle(activity.getString(R.string.qr_connect_title, invite.name))
            .setMessage(R.string.qr_connect_message)
            .setPositiveButton(R.string.qr_connect) { _, _ -> connect(invite) }
            .setNegativeButton(R.string.cancel, null)
            .show()
    }

    fun stop() {
        job?.cancel()
        job = null
        dialog?.dismiss()
        dialog = null
    }

    private fun tell(text: String) {
        dialog?.dismiss()
        dialog = MaterialAlertDialogBuilder(activity).setMessage(text).setPositiveButton(R.string.ok, null).show()
    }

    private fun connect(invite: QrInvite) {
        QrInvite.accept(invite)
        dialog = MaterialAlertDialogBuilder(activity)
            .setMessage(activity.getString(R.string.qr_connecting, invite.name))
            .setNegativeButton(R.string.cancel) { _, _ -> stop() }
            .setCancelable(false)
            .show()
        job = activity.lifecycleScope.launch {
            try {
                val error = pair(invite)
                if (error == null) {
                    dialog?.dismiss()
                    onConnected(invite.deviceId)
                } else {
                    tell(error)
                }
            } finally {
                QrInvite.forget()
            }
        }
    }

    /** Returns what went wrong, or null. */
    private suspend fun pair(invite: QrInvite): String? {
        val start = SystemClock.elapsedRealtime()
        var called = 0L
        var asked = false
        var pairedSince = 0L
        while (true) {
            val now = SystemClock.elapsedRealtime()
            val device = KdeConnect.getInstance().getDevice(invite.deviceId)?.takeIf { it.isReachable }
            if (device == null) {
                pairedSince = 0L
                if (now - start > 25_000) {
                    return activity.getString(R.string.qr_not_found, invite.name)
                }
                // calling again also covers a permission that was only just given
                if (now - called > 4_000) {
                    called = now
                    BackgroundService.ForceRefreshConnections(activity)
                }
            } else if (!invite.matches(device.certificate)) {
                return activity.getString(R.string.qr_wrong_key)
            } else when (device.pairStatus) {
                PairState.Paired -> {
                    // a computer that forgot us says so right away
                    if (pairedSince == 0L) pairedSince = now
                    if (asked || now - pairedSince > 1_500) return null
                }
                PairState.Requested -> if (now - start > 40_000) return activity.getString(R.string.qr_old_code)
                PairState.RequestedByPeer -> device.cancelPairing()
                PairState.NotPaired -> {
                    pairedSince = 0L
                    if (asked) return activity.getString(R.string.qr_old_code)
                    asked = true
                    device.requestPairing()
                }
            }
            delay(200)
        }
    }
}
