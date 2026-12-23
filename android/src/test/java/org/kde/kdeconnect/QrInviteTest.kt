/*
 * SPDX-FileCopyrightText: 2026 Toren Linux
 *
 * SPDX-License-Identifier: GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL
 */
package org.kde.kdeconnect

import android.net.Uri
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = android.app.Application::class, sdk = [34])
class QrInviteTest {
    private val id = "a0f52f00d73945d7b9382f29fd15e067"
    private val key = "A".repeat(43)
    private val secret = "A".repeat(22)

    private fun parse(fragment: String) = QrInvite.parse(Uri.parse("torenconnect://pair#$fragment"))

    // the service has a test with the same values
    @Test
    fun proofIsWhatTheServiceExpects() {
        val secret = ByteArray(16) { it.toByte() }
        assertEquals("vSoYcbU_YsJ3p5uO6daN3j8P9ujUOhf142FXPPpOT8A", QrInvite.proof(secret, "phone".toByteArray(), "computer".toByteArray(), 1737228658L))
    }

    @Test
    fun readsTheLinkOfTheService() {
        val invite = parse("v=1&i=$id&n=Ana%27s%20%26%20PC%231&k=$key&s=$secret&a=192.168.1.5,8.8.8.8,evil.example,100.100.1.1")!!
        assertEquals(id, invite.deviceId)
        assertEquals("Ana's & PC#1", invite.name)
        // only addresses on a network of our own
        assertEquals(listOf("192.168.1.5", "100.100.1.1"), invite.addresses.map { it.hostAddress })
        assertNotNull(parse("v=1&i=$id&n=a&k=$key&s=$secret"))
    }

    @Test
    fun refusesAnythingElse() {
        assertNull(QrInvite.parse(Uri.parse("torenconnect://pair")))
        assertNull(parse(""))
        assertNull(parse("v=2&i=$id&n=a&k=$key&s=$secret&a="))
        assertNull(parse("v=1&i=../x&n=a&k=$key&s=$secret&a="))
        assertNull(parse("v=1&i=$id&n=%0A&k=$key&s=$secret&a="))
        assertNull(parse("v=1&i=$id&n=a&k=AAAA&s=$secret&a="))
        assertNull(parse("v=1&i=$id&n=a&k=$key&s=AAAA&a="))
        assertNull(parse("v=1&i=$id&n=a&k=$key&a="))
    }
}
