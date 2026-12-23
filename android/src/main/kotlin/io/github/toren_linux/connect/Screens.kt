package io.github.toren_linux.connect

import android.os.Build
import android.provider.Settings
import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.selection.toggleable

private val round = RoundedCornerShape(28.dp)

@Composable
private fun Pic(@DrawableRes id: Int, label: String? = null, modifier: Modifier = Modifier.size(24.dp)) = Icon(painterResource(id), label, modifier)

@Composable
private fun Card(color: Color = MaterialTheme.colorScheme.surfaceContainer, content: @Composable ColumnScope.() -> Unit) =
    Surface(Modifier.fillMaxWidth(), shape = round, color = color) { Column(Modifier.padding(20.dp), content = content) }

@Composable
fun Home(visits: Int, onFiles: (Computer) -> Unit, onSlides: (Computer) -> Unit, onAllow: (Array<String>) -> Unit) {
    val all = Link.computers
    val (paired, near) = all.partition { it.paired }
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        Column(
            Modifier.widthIn(max = 600.dp).verticalScroll(rememberScrollState()).safeDrawingPadding().padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(Modifier.padding(start = 4.dp, top = 20.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_launcher_foreground), null, Modifier.size(56.dp).clip(CircleShape).background(MaterialTheme.colorScheme.primary), tint = MaterialTheme.colorScheme.onPrimary)
                Text("Toren Connect", Modifier.padding(start = 14.dp), style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.SemiBold)
            }
            Link.problem?.let { Card(MaterialTheme.colorScheme.errorContainer) { Text("The connection could not start: $it") } }
            if (Ring.ringing) Card(MaterialTheme.colorScheme.errorContainer) {
                val context = LocalContext.current
                Text("Your computer is looking for this phone", style = MaterialTheme.typography.titleLarge)
                Button({ Ring.stop(context) }, Modifier.padding(top = 12.dp)) { Text("Found it") }
            }
            for (c in near) if (c.pairing == "asks") Asks(c)
            if (paired.isEmpty()) Welcome()
            for (c in paired) One(c, visits, onFiles, onSlides, onAllow)
            val others = near.filter { it.pairing != "asks" }
            if (others.isNotEmpty()) Near(others)
            Spacer(Modifier.height(24.dp))
        }
    }
}

@Composable
private fun Welcome() = Card {
    Text("Connect your computer", style = MaterialTheme.typography.titleLarge)
    Spacer(Modifier.height(12.dp))
    listOf("On the computer, open Settings and then Phone.", "Turn on “Connect to phones”, then click “Show code”.", "Point this phone's camera at the code and open the link.").forEachIndexed { i, t ->
        Row(Modifier.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(32.dp).background(MaterialTheme.colorScheme.primaryContainer, CircleShape), contentAlignment = Alignment.Center) {
                Text("${i + 1}", color = MaterialTheme.colorScheme.onPrimaryContainer, fontWeight = FontWeight.Bold)
            }
            Text(t, Modifier.padding(start = 14.dp))
        }
    }
    Text("Without Settings, run “toren-connect qr” in a terminal.", Modifier.padding(top = 8.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun Asks(c: Computer) = Card(MaterialTheme.colorScheme.primaryContainer) {
    Text("${c.name} wants to pair", style = MaterialTheme.typography.titleLarge)
    Text("Pair only if the computer shows the same code.", Modifier.padding(vertical = 6.dp))
    Text(c.code.orEmpty(), style = MaterialTheme.typography.headlineMedium, fontFamily = FontFamily.Monospace)
    Row(Modifier.padding(top = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button({ Link.later("answer", "id" to c.id, "code" to c.code, "yes" to true) }) { Text("Pair") }
        TextButton({ Link.later("answer", "id" to c.id, "code" to c.code, "yes" to false) }) { Text("No") }
    }
}

@Composable
private fun Near(list: List<Computer>) = Card {
    Text("Nearby", style = MaterialTheme.typography.titleMedium)
    for (c in list) Row(Modifier.fillMaxWidth().padding(top = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Pic(R.drawable.computer)
        Column(Modifier.weight(1f).padding(horizontal = 14.dp)) {
            Text(c.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val below = if (c.pairing == "waiting") "Say yes on the computer if it shows ${c.code}" else c.note
            if (below != null) Text(below, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (c.pairing == "waiting") CircularProgressIndicator(Modifier.size(24.dp)) else TextButton({ Link.later("pair", "id" to c.id) }) { Text("Pair") }
    }
}

@Composable
private fun One(c: Computer, visits: Int, onFiles: (Computer) -> Unit, onSlides: (Computer) -> Unit, onAllow: (Array<String>) -> Unit) {
    Card(if (c.connected) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainer) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Pic(R.drawable.computer, modifier = Modifier.size(40.dp))
            Column(Modifier.padding(start = 16.dp)) {
                Text(c.name, style = MaterialTheme.typography.headlineSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                val how = when {
                    c.wifi -> "Connected over Wi-Fi"
                    c.bluetooth -> "Connected over Bluetooth"
                    else -> "Not connected"
                }
                val battery = c.battery?.let { " · $it%" + if (c.charging) ", charging" else "" }.orEmpty()
                Text(how + battery, style = MaterialTheme.typography.bodyMedium)
            }
        }
        if (c.connected) {
            Row(Modifier.fillMaxWidth().padding(top = 18.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                val context = LocalContext.current
                Act("Send files", R.drawable.file, Modifier.weight(1f)) { onFiles(c) }
                Act("Clipboard", R.drawable.clipboard, Modifier.weight(1f)) { Clip.send(context, listOf(c)) }
                Act("Slideshow", R.drawable.slides, Modifier.weight(1f)) { onSlides(c) }
            }
        }
    }
    val sound = c.sound
    if (c.connected && c.allows("media") && (sound != null || c.players.isNotEmpty())) Card {
        c.players.sortedBy { !it.playing }.take(3).forEach { Playing(c, it) }
        if (sound != null) Volume(c, sound)
    }
    Switches(c, visits, onAllow)
}

@Composable
private fun Act(label: String, @DrawableRes icon: Int, modifier: Modifier, onClick: () -> Unit) = Surface(onClick, modifier, shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface.copy(alpha = 0.6f)) {
    Column(Modifier.padding(vertical = 14.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Pic(icon)
        Text(label, Modifier.padding(top = 6.dp), style = MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}

@Composable
private fun Playing(c: Computer, p: Player) = Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
    fun press(what: String) = Link.send(c.id, Kind.MEDIA_REQUEST, "player" to p.name, "action" to what)
    Column(Modifier.weight(1f)) {
        Text(p.title.ifEmpty { p.name }, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(if (p.title.isEmpty()) "Nothing is playing" else p.artist.ifEmpty { p.name }, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    IconButton({ press("Previous") }, enabled = p.previous) { Pic(R.drawable.previous, "Previous") }
    FilledIconButton({ press("PlayPause") }) { Pic(if (p.playing) R.drawable.pause else R.drawable.play, if (p.playing) "Pause" else "Play") }
    IconButton({ press("Next") }, enabled = p.next) { Pic(R.drawable.next, "Next") }
}

@Composable
private fun Volume(c: Computer, s: Sound) = Row(verticalAlignment = Alignment.CenterVertically) {
    var held by remember { mutableStateOf<Float?>(null) }
    IconButton({ Link.send(c.id, Kind.VOLUME_REQUEST, "name" to s.name, "muted" to !s.muted) }) {
        Pic(if (s.muted) R.drawable.muted else R.drawable.volume, if (s.muted) "Sound on" else "Sound off")
    }
    Slider(
        value = held ?: s.percent.coerceIn(0, 100).toFloat(),
        onValueChange = {
            val now = it.toInt()
            if (now != held?.toInt()) Link.send(c.id, Kind.VOLUME_REQUEST, "name" to s.name, "volume" to s.max * now / 100)
            held = it
        },
        onValueChangeFinished = { held = null },
        valueRange = 0f..100f,
        modifier = Modifier.weight(1f),
    )
    Text("${(held?.toInt() ?: s.percent)}%", Modifier.widthIn(min = 48.dp), textAlign = TextAlign.End)
}

@Composable
private fun Switches(c: Computer, visits: Int, onAllow: (Array<String>) -> Unit) = Card {
    val context = LocalContext.current
    val notes = remember(visits) { Notes.allowed(context) }
    val calls = remember(visits) { Calls.allowed(context) }
    val radio = remember(visits) { Radio.allowed(context) }
    var forget by remember { mutableStateOf(false) }
    val grant = { settings(context, Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS, false) }

    Toggle(c, "notifications", "Notifications", if (notes) "Show them on the computer, and answer from there" else "Needs your permission")
    if (c.allows("notifications") && !notes) Permit("Allow notification access", grant, restricted = true)
    Toggle(c, "calls", "Calls", if (calls) "Show who calls and pause the music" else "Needs your permission")
    if (c.allows("calls") && !calls) Permit("Allow calls", { onAllow(Calls.permissions) }, restricted = true)
    Toggle(c, "media", "Music and volume", if (notes) "Control each other's music" else "Control the computer's music")
    Toggle(c, "clipboard", "Shared clipboard", "What you copy on the computer can be pasted here")
    if (!radio && Build.VERSION.SDK_INT >= 31) Permit("Allow Bluetooth", { onAllow(arrayOf(android.Manifest.permission.BLUETOOTH_CONNECT)) }, "Then it also connects without Wi-Fi.")
    TextButton({ forget = true }, Modifier.padding(top = 4.dp)) { Text("Forget this computer", color = MaterialTheme.colorScheme.error) }
    if (forget) AlertDialog(
        onDismissRequest = { forget = false },
        title = { Text("Forget ${c.name}?") },
        text = { Text("To connect again you have to scan a new code.") },
        confirmButton = {
            TextButton({
                forget = false
                Link.later("unpair", "id" to c.id)
            }) { Text("Forget") }
        },
        dismissButton = { TextButton({ forget = false }) { Text("Cancel") } },
    )
}

@Composable
private fun Toggle(c: Computer, key: String, title: String, text: String) {
    val on = c.allows(key)
    Row(
        Modifier.fillMaxWidth().toggleable(on, role = Role.Switch) { Link.later("allow", "id" to c.id, "what" to key, "on" to it) }.padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(end = 16.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Switch(on, onCheckedChange = null)
    }
}

/** Android grants some things only on its own pages, and hides them for apps that are not from a store. */
@Composable
private fun Permit(label: String, onClick: () -> Unit, text: String? = null, restricted: Boolean = false) = Column(Modifier.padding(bottom = 6.dp)) {
    val context = LocalContext.current
    Button(onClick) { Text(label) }
    if (text != null) Text(text, style = MaterialTheme.typography.bodySmall)
    if (restricted && Build.VERSION.SDK_INT >= 33) {
        Text(
            "Greyed out or refused? Tap here for App info, then the ⋮ menu and “Allow restricted settings”.",
            Modifier.clickable { settings(context, Settings.ACTION_APPLICATION_DETAILS_SETTINGS, true) }.padding(vertical = 4.dp),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.primary,
        )
    }
}

@Composable
fun ScanDialog(s: Scan, onYes: () -> Unit, onNo: () -> Unit) = AlertDialog(
    onDismissRequest = { if (!s.busy) onNo() },
    icon = { Pic(R.drawable.computer) },
    title = { Text("Connect to ${s.name}?") },
    text = {
        when {
            s.busy -> Row(verticalAlignment = Alignment.CenterVertically) {
                CircularProgressIndicator(Modifier.size(28.dp))
                Text("Connecting…", Modifier.padding(start = 16.dp))
            }
            s.error != null -> Text("It did not work: ${s.error}. Check that both are on the same Wi-Fi or have Bluetooth on, and that the code is still on the screen.")
            else -> Text("Only connect to a computer you know. It can see your notifications and send you files.")
        }
    },
    confirmButton = { if (!s.busy) Button(onYes) { Text(if (s.error == null) "Connect" else "Try again") } },
    dismissButton = { TextButton(onNo) { Text("Cancel") } },
)

@Composable
fun Slides(c: Computer, onBack: () -> Unit, onTurn: (Boolean) -> Unit) = Column(Modifier.fillMaxSize().safeDrawingPadding().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        IconButton(onBack) { Pic(R.drawable.back, "Back") }
        Column {
            Text("Slideshow on ${c.name}", style = MaterialTheme.typography.titleLarge)
            Text(if (c.connected) "The volume keys work too" else "Not connected", style = MaterialTheme.typography.bodySmall)
        }
    }
    Surface({ onTurn(true) }, Modifier.fillMaxWidth().weight(3f), shape = round, color = MaterialTheme.colorScheme.primaryContainer, enabled = c.connected) {
        Column(verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
            Pic(R.drawable.forward, modifier = Modifier.size(96.dp))
            Text("Next", style = MaterialTheme.typography.headlineMedium)
        }
    }
    Surface({ onTurn(false) }, Modifier.fillMaxWidth().weight(1f), shape = round, color = MaterialTheme.colorScheme.surfaceContainer, enabled = c.connected) {
        Column(verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
            Pic(R.drawable.back, modifier = Modifier.size(40.dp))
            Text("Previous", style = MaterialTheme.typography.titleMedium)
        }
    }
    Text("Nothing happens? Turn on “Slideshow remote” for this phone in the computer's Settings, under Phone.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
