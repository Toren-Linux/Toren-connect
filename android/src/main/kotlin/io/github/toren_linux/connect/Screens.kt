package io.github.toren_linux.connect

import android.os.Build
import android.provider.Settings
import androidx.annotation.DrawableRes
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.selection.toggleable
import kotlinx.coroutines.delay

/** Toren's look: straight edges, thin lines, and marks on the corners of what is chosen. */
val sharp = RoundedCornerShape(2.dp)

@Composable
private fun Pic(@DrawableRes id: Int, label: String? = null, modifier: Modifier = Modifier.size(24.dp)) = Icon(painterResource(id), label, modifier)

private fun Modifier.corners(color: Color) = drawWithContent {
    drawContent()
    val long = 14.dp.toPx()
    val thick = 2.dp.toPx()
    for (right in listOf(false, true)) for (low in listOf(false, true)) {
        drawRect(color, Offset(if (right) size.width - long else 0f, if (low) size.height - thick else 0f), Size(long, thick))
        drawRect(color, Offset(if (right) size.width - thick else 0f, if (low) size.height - long else 0f), Size(thick, long))
    }
}

@Composable
private fun Card(title: String? = null, marked: Boolean = false, color: Color = MaterialTheme.colorScheme.surfaceContainerLow, content: @Composable ColumnScope.() -> Unit) = Surface(
    Modifier.fillMaxWidth().then(if (marked) Modifier.corners(MaterialTheme.colorScheme.primary) else Modifier),
    shape = sharp,
    color = color,
    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f)),
) {
    Column(Modifier.padding(18.dp)) {
        if (title != null) Label(title)
        content()
    }
}

/** The small heading of a card, with a line to its end. */
@Composable
private fun Label(text: String) = Row(Modifier.fillMaxWidth().padding(bottom = 14.dp), verticalAlignment = Alignment.CenterVertically) {
    Box(Modifier.size(6.dp).background(MaterialTheme.colorScheme.primary))
    Text(text.uppercase(), Modifier.padding(horizontal = 10.dp), fontFamily = FontFamily.Monospace, fontSize = 11.sp, letterSpacing = 2.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
    Box(Modifier.weight(1f).height(1.dp).background(MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f)))
}

@Composable
private fun Main(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) = Button(onClick, modifier, shape = sharp) { Text(text) }

@Composable
private fun Other(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) =
    OutlinedButton(onClick, modifier, shape = sharp, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant)) { Text(text) }

@Composable
fun Home(visits: Int, onFiles: (Computer) -> Unit, onSlides: (Computer) -> Unit, onAllow: (Array<String>) -> Unit, onConnect: () -> Unit) {
    val paired = Link.computers.filter { it.paired }
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        Column(
            Modifier.widthIn(max = 600.dp).verticalScroll(rememberScrollState()).safeDrawingPadding().padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(Modifier.padding(start = 4.dp, top = 20.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_launcher_foreground), null, Modifier.size(64.dp), tint = MaterialTheme.colorScheme.primary)
                Text("Toren Connect", Modifier.padding(start = 8.dp), style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold)
            }
            Link.problem?.let { Card(color = MaterialTheme.colorScheme.errorContainer) { Text("The connection could not start: $it") } }
            if (Ring.ringing) Card(color = MaterialTheme.colorScheme.errorContainer) {
                val context = LocalContext.current
                Text("Your computer is looking for this phone", style = MaterialTheme.typography.titleLarge)
                Main("Found it", Modifier.padding(top = 12.dp)) { Ring.stop(context) }
            }
            if (paired.isEmpty()) if (Link.own != null) Mine(onConnect) else Welcome()
            if (paired.any { it.id == Update.from }) Newer()
            for (c in paired) One(c, visits, onFiles, onSlides, onAllow)
            Spacer(Modifier.height(24.dp))
        }
    }
}

/** The computer has a newer version of this app. */
@Composable
private fun Newer() = Card(marked = true) {
    val context = LocalContext.current
    Text("Update ready", Modifier.padding(bottom = 10.dp), style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
    Text("Your computer has a newer version of this app. You stay connected to it.")
    Main(if (Update.busy) "Getting it…" else "Update", Modifier.fillMaxWidth().padding(top = 10.dp)) { Update.get(context) }
}

/** An app that a computer made for itself. */
@Composable
private fun Mine(onConnect: () -> Unit) = Card(marked = true) {
    Text("Connect your computer", Modifier.padding(bottom = 10.dp), style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
    Text("Your computer made this app for itself. It works with that computer only.")
    Main("Connect", Modifier.fillMaxWidth().padding(vertical = 10.dp), onClick = onConnect)
    Text("Refused? The computer has forgotten this app, or it is over an hour old. Make a new one there: Settings, then Phone.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun Welcome() = Card(marked = true) {
    val context = LocalContext.current
    Text("Connect your computer", Modifier.padding(bottom = 10.dp), style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold)
    listOf("On the computer, open Settings and then Phone.", "Turn on “Connect to phones”, then click “Show code”.", "Point this phone's camera at the code and open the link.").forEachIndexed { i, t ->
        Row(Modifier.padding(vertical = 9.dp)) {
            Text("0${i + 1}", Modifier.padding(top = 2.dp), fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Bold)
            Text(t, Modifier.padding(start = 16.dp))
        }
    }
    Main("Open the camera", Modifier.fillMaxWidth().padding(vertical = 10.dp)) { camera(context) }
    Text("Without Settings, run “toren-connect qr” in a terminal.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@Composable
private fun One(c: Computer, visits: Int, onFiles: (Computer) -> Unit, onSlides: (Computer) -> Unit, onAllow: (Array<String>) -> Unit) {
    Card(marked = c.connected) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(R.drawable.computer), null, Modifier.size(40.dp), tint = if (c.connected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
            Column(Modifier.padding(start = 16.dp)) {
                Text(c.name, style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                val how = when {
                    c.wifi -> "Connected over Wi-Fi"
                    c.bluetooth -> "Connected over Bluetooth"
                    else -> "Not connected"
                }
                val battery = c.battery?.let { " · $it%" + if (c.charging) ", charging" else "" }.orEmpty()
                Text(how + battery, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        if (!c.connected) {
            var looking by remember { mutableStateOf(false) }
            Text("Is the computer on, and is “Connect to phones” switched on there? Both need the same Wi-Fi" + if (c.radio != null) ", or Bluetooth." else ".", Modifier.padding(top = 14.dp))
            Other(if (looking) "Looking…" else "Look again", Modifier.padding(top = 10.dp)) { looking = true }
            if (looking) LaunchedEffect(Unit) {
                Link.later("look") {}
                Radio.hurry()
                delay(5000)
                looking = false
            }
        }
        if (c.connected) {
            Row(Modifier.fillMaxWidth().padding(top = 18.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                val context = LocalContext.current
                Act("Send files", R.drawable.file, Modifier.weight(1f)) { onFiles(c) }
                Act("Clipboard", R.drawable.clipboard, Modifier.weight(1f)) { Clip.send(context, listOf(c)) }
                Act("Slideshow", R.drawable.slides, Modifier.weight(1f)) { onSlides(c) }
            }
            if (c.wifi) {
                val context = LocalContext.current
                Other("Use as second screen", Modifier.fillMaxWidth().padding(top = 10.dp)) { ScreenActivity.open(context, c.id) }
            }
            val rings = Link.ringing == c.id
            Other(if (rings) "Stop ringing" else "Find my laptop", Modifier.fillMaxWidth().padding(top = 10.dp)) { Link.send(c.id, Kind.FIND, "ring" to !rings) }
            if (rings) Text("It rings for up to a minute, also when it is muted.", Modifier.padding(top = 4.dp), style = MaterialTheme.typography.bodySmall)
        }
    }
    val sound = c.sound
    if (c.connected && c.allows("media") && (sound != null || c.players.isNotEmpty())) Card("Playing there") {
        c.players.sortedBy { !it.playing }.take(3).forEach { Playing(c, it) }
        if (sound != null) Volume(c, sound)
    }
    Switches(c, visits, onAllow)
}

@Composable
private fun Act(label: String, @DrawableRes icon: Int, modifier: Modifier, onClick: () -> Unit) = Surface(onClick, modifier, shape = sharp, color = MaterialTheme.colorScheme.surfaceContainerHigh, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f))) {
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
    FilledIconButton({ press("PlayPause") }, shape = sharp) { Pic(if (p.playing) R.drawable.pause else R.drawable.play, if (p.playing) "Pause" else "Play") }
    IconButton({ press("Next") }, enabled = p.next) { Pic(R.drawable.next, "Next") }
}

@OptIn(ExperimentalMaterial3Api::class)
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
        thumb = { Box(Modifier.size(4.dp, 26.dp).background(MaterialTheme.colorScheme.primary)) },
        track = { state ->
            val on = MaterialTheme.colorScheme.primary
            val off = MaterialTheme.colorScheme.outlineVariant
            Canvas(Modifier.fillMaxWidth().height(14.dp)) {
                val count = 40
                for (i in 0..count) {
                    val x = (size.width - 2.dp.toPx()) * i / count
                    drawRect(if (i * 100f / count <= state.value) on else off, Offset(x, 0f), Size(2.dp.toPx(), size.height))
                }
            }
        },
    )
    Text("${(held?.toInt() ?: s.percent)}%", Modifier.widthIn(min = 48.dp), textAlign = TextAlign.End, fontFamily = FontFamily.Monospace)
}

@Composable
private fun Switches(c: Computer, visits: Int, onAllow: (Array<String>) -> Unit) = Card("Shared with this computer") {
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
        text = { Text("To connect again you need a new " + (if (Link.own != null) "app from the computer." else "code.")) },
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
        Tick(on)
    }
}

/** A square switch. The row around it is what is pressed. */
@Composable
private fun Tick(on: Boolean) {
    val c = MaterialTheme.colorScheme
    Box(
        Modifier.size(46.dp, 26.dp).background(if (on) c.primary else c.surfaceContainerHighest, sharp).border(1.dp, if (on) c.primary else c.outline, sharp).padding(5.dp),
        contentAlignment = if (on) Alignment.CenterEnd else Alignment.CenterStart,
    ) { Box(Modifier.size(16.dp).background(if (on) c.onPrimary else c.outline)) }
}

/** Android grants some things only on its own pages, and hides them for apps that are not from a store. */
@Composable
private fun Permit(label: String, onClick: () -> Unit, text: String? = null, restricted: Boolean = false) = Column(Modifier.padding(bottom = 6.dp)) {
    val context = LocalContext.current
    Main(label, onClick = onClick)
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
            s.busy -> Column {
                val code = Link.computers.firstNotNullOfOrNull { it.code }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    CircularProgressIndicator(Modifier.size(28.dp))
                    Text(if (code != null && Link.own != null) "Now say yes on the computer. It has to show this code:" else "Connecting…", Modifier.padding(start = 16.dp))
                }
                if (code != null && Link.own != null) Text(code, Modifier.fillMaxWidth().padding(top = 18.dp), textAlign = TextAlign.Center, fontFamily = FontFamily.Monospace, fontSize = 28.sp, letterSpacing = 4.sp, color = MaterialTheme.colorScheme.primary)
            }
            s.error != null && Link.own != null -> Text("It did not work: ${s.error}. Check that both are on the same Wi-Fi and that “Connect to phones” is on. If the computer refused, make a new app there: Settings, then Phone.")
            s.error != null -> Text("It did not work: ${s.error}. Check that both are on the same Wi-Fi or have Bluetooth on, and that the code is still on the screen.")
            else -> Text("Only connect to a computer you know. It can see your notifications and send you files.")
        }
    },
    confirmButton = { if (!s.busy) Main(if (s.error == null) "Connect" else "Try again", onClick = onYes) },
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
    Surface({ onTurn(true) }, Modifier.fillMaxWidth().weight(3f).alpha(if (c.connected) 1f else 0.4f).corners(MaterialTheme.colorScheme.primary), shape = sharp, color = MaterialTheme.colorScheme.surfaceContainer, contentColor = MaterialTheme.colorScheme.primary, enabled = c.connected) {
        Column(verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
            Pic(R.drawable.forward, modifier = Modifier.size(96.dp))
            Text("Next", style = MaterialTheme.typography.headlineMedium)
        }
    }
    Surface({ onTurn(false) }, Modifier.fillMaxWidth().weight(1f).alpha(if (c.connected) 1f else 0.4f), shape = sharp, color = MaterialTheme.colorScheme.surfaceContainerLow, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.6f)), enabled = c.connected) {
        Column(verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
            Pic(R.drawable.back, modifier = Modifier.size(40.dp))
            Text("Previous", style = MaterialTheme.typography.titleMedium)
        }
    }
    Text("Nothing happens? Turn on “Slideshow remote” for this phone in the computer's Settings, under Phone.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
