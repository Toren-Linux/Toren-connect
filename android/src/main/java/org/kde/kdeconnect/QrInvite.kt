/*
 * SPDX-FileCopyrightText: 2026 Toren Linux
 *
 * SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
 */
package org.kde.kdeconnect

import android.net.Uri
import android.os.SystemClock
import android.util.Base64
import org.kde.kdeconnect.helpers.security.SslHelper
import java.net.InetAddress
import java.security.MessageDigest
import java.security.cert.Certificate
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * A QR code of a computer, scanned. It holds the fingerprint of the computer's key, so we
 * know that we talk to the right one, and a secret that proves to it that we saw the code.
 */
class QrInvite(
    val deviceId: String,
    val name: String,
    private val fingerprint: ByteArray,
    private val secret: ByteArray,
    val addresses: List<InetAddress>,
) {
    fun matches(certificate: Certificate): Boolean =
        MessageDigest.isEqual(fingerprint, sha256(certificate.encoded))

    companion object {
        private const val VALID_MILLIS = 60_000L
        private const val FLAGS = Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP
        private val ID = Regex("[a-zA-Z0-9_-]{32,38}")
        private val IPV4 = Regex("""\d{1,3}(\.\d{1,3}){3}""")

        private var current: QrInvite? = null
        private var until = 0L

        /** The invite that the person said yes to, for a minute. */
        @get:Synchronized
        val accepted: QrInvite?
            get() = current?.takeIf { SystemClock.elapsedRealtime() < until }

        @Synchronized
        fun accept(invite: QrInvite) {
            current = invite
            until = SystemClock.elapsedRealtime() + VALID_MILLIS
        }

        @Synchronized
        fun forget() {
            current = null
        }

        /** Read the link of a QR code. Null if it is not one of ours, or not complete. */
        fun parse(uri: Uri): QrInvite? {
            val parts = uri.encodedFragment?.split('&')?.associate {
                it.substringBefore('=') to Uri.decode(it.substringAfter('=', ""))
            } ?: return null
            if (parts["v"] != "1") return null
            val id = parts["i"]?.takeIf { ID.matches(it) } ?: return null
            val name = parts["n"]?.filterNot { it.isISOControl() }?.trim()?.take(32)?.ifEmpty { null } ?: return null
            val fingerprint = decode(parts["k"])?.takeIf { it.size == 32 } ?: return null
            val secret = decode(parts["s"])?.takeIf { it.size == 16 } ?: return null
            val addresses = parts["a"].orEmpty().split(',').filter { IPV4.matches(it) }.take(4)
                .mapNotNull { runCatching { InetAddress.getByName(it) }.getOrNull() }
                .filter { it.isSiteLocalAddress || it.isLinkLocalAddress || isShared(it) }
            return QrInvite(id, name, fingerprint, secret, addresses)
        }

        // 100.64.0.0/10, used by Tailscale and some networks
        private fun isShared(ip: InetAddress): Boolean =
            ip.address.let { it.size == 4 && it[0] == 100.toByte() && (it[1].toInt() and 0xc0) == 64 }

        private fun decode(text: String?): ByteArray? =
            runCatching { Base64.decode(text, FLAGS) }.getOrNull()

        private fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)

        /** What to add to a pair request, if this is the computer whose code was scanned. */
        fun proofFor(deviceId: String, certificate: Certificate, timestamp: Long): String? {
            val invite = accepted?.takeIf { it.deviceId == deviceId && it.matches(certificate) } ?: return null
            return proof(invite.secret, SslHelper.certificate.encoded, certificate.encoded, timestamp)
        }

        // the service has a test with the same values
        internal fun proof(secret: ByteArray, phone: ByteArray, computer: ByteArray, timestamp: Long): String {
            val mac = Mac.getInstance("HmacSHA256").apply { init(SecretKeySpec(secret, "HmacSHA256")) }
            mac.update("toren-connect pair 1\n".toByteArray())
            mac.update(sha256(phone))
            mac.update(sha256(computer))
            return Base64.encodeToString(mac.doFinal(timestamp.toString().toByteArray()), FLAGS)
        }
    }
}
