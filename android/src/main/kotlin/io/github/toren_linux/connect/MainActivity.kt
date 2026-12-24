package io.github.toren_linux.connect

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Surface
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight

/** A code that was scanned and that the person has not said yes to yet. */
data class Scan(val link: String, val name: String, val radio: String?, val busy: Boolean = false, val error: String? = null)

class MainActivity : ComponentActivity() {
    private var scan by mutableStateOf<Scan?>(null)
    private var slides by mutableStateOf<String?>(null)

    /** Counts up when the app comes back, to look at the permissions again. */
    private var visits by mutableIntStateOf(0)

    private var sendTo: Computer? = null
    private val pick = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        val to = sendTo
        if (to != null && uris.isNotEmpty()) Files.send(this, to, uris)
    }

    private var asked: (() -> Unit)? = null
    private val permission = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        visits++
        asked?.invoke()
        asked = null
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // no other app may draw over the question whether to connect
        if (Build.VERSION.SDK_INT >= 31) window.setHideOverlayWindows(true)
        if (savedInstanceState == null) {
            opened(intent)
            // a new app asks for its own computer straight away
            if (scan == null && Link.ask("list").optJSONArray("devices").objects().none { it.optBoolean("paired") }) mine()
        }
        setContent {
            Look {
                val to = Link.computers.firstOrNull { it.id == slides }
                if (to != null) {
                    BackHandler { slides = null }
                    Slides(to, onBack = { slides = null }) { next -> turn(to.id, next) }
                    LaunchedEffect(Unit) { window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
                } else {
                    LaunchedEffect(Unit) { window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
                    Home(
                        visits,
                        onFiles = {
                            sendTo = it
                            pick.launch(arrayOf("*/*"))
                        },
                        onSlides = { slides = it.id },
                        onAllow = { wanted -> allow(wanted) {} },
                        onConnect = ::mine,
                    )
                }
                scan?.let { s -> ScanDialog(s, onYes = { connect(s) }, onNo = { scan = null }) }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        LinkService.start(this)
        if (Build.VERSION.SDK_INT >= 33 && Link.paired().isNotEmpty()) allow(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS)) {}
    }

    override fun onResume() {
        super.onResume()
        visits++
        Link.later("look") {}
        Radio.hurry()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        opened(intent)
    }

    private fun opened(i: Intent) {
        read(i.takeIf { it.action == Intent.ACTION_VIEW }?.dataString ?: return)
    }

    private fun mine() {
        read(Link.own ?: return)
    }

    private fun read(link: String) {
        val r = Link.ask("read", "link" to link)
        val error = r.optString("error")
        if (error.isNotEmpty()) return Link.toast(if (Link.own != null) error else "This code is not complete. Scan it again.")
        scan = Scan(link, r.getString("name"), if (r.isNull("radio")) null else r.getString("radio"))
    }

    private fun allow(wanted: Array<String>, then: () -> Unit) {
        val missing = wanted.filter { checkSelfPermission(it) != android.content.pm.PackageManager.PERMISSION_GRANTED }
        if (missing.isEmpty()) return then()
        asked = then
        permission.launch(missing.toTypedArray())
    }

    private fun connect(s: Scan) {
        scan = s.copy(busy = true, error = null)
        val wanted = buildList {
            if (Build.VERSION.SDK_INT >= 31 && s.radio != null) add(android.Manifest.permission.BLUETOOTH_CONNECT)
            if (Build.VERSION.SDK_INT >= 33) add(android.Manifest.permission.POST_NOTIFICATIONS)
        }
        // without Bluetooth it still works over Wi-Fi
        allow(wanted.toTypedArray()) {
            LinkService.start(this)
            Link.later("scan", "link" to s.link) { error ->
                if (scan?.link != s.link) return@later
                if (error == null) {
                    scan = null
                    Link.toast("Connected to ${s.name}")
                } else {
                    scan = s.copy(error = error)
                }
            }
            // after the scan began: until then the engine turns everyone away
            if (s.radio != null) Link.background {
                Thread.sleep(300)
                Radio.call(s.radio)
            }
        }
    }

    private fun turn(id: String, next: Boolean) = Link.send(id, Kind.KEY, "specialKey" to if (next) 9 else 8)

    /** The volume keys turn the pages too. */
    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        val id = slides
        if (id == null || !isVolume(keyCode)) return super.onKeyDown(keyCode, event)
        if (event.repeatCount == 0) turn(id, keyCode == KeyEvent.KEYCODE_VOLUME_DOWN)
        return true
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent) = if (slides != null && isVolume(keyCode)) true else super.onKeyUp(keyCode, event)

    private fun isVolume(key: Int) = key == KeyEvent.KEYCODE_VOLUME_DOWN || key == KeyEvent.KEYCODE_VOLUME_UP
}

private val letters = FontFamily(Font(R.font.grotesk_regular), Font(R.font.grotesk_medium, FontWeight.Medium), Font(R.font.grotesk_bold, FontWeight.Bold)).let { f ->
    Typography().run {
        copy(
            headlineMedium = headlineMedium.copy(fontFamily = f),
            headlineSmall = headlineSmall.copy(fontFamily = f),
            titleLarge = titleLarge.copy(fontFamily = f),
            titleMedium = titleMedium.copy(fontFamily = f),
            bodyLarge = bodyLarge.copy(fontFamily = f),
            bodyMedium = bodyMedium.copy(fontFamily = f),
            bodySmall = bodySmall.copy(fontFamily = f),
            labelLarge = labelLarge.copy(fontFamily = f),
        )
    }
}

@androidx.compose.runtime.Composable
fun Look(content: @androidx.compose.runtime.Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val c = LocalContext.current
    val colors = when {
        Build.VERSION.SDK_INT >= 31 -> if (dark) dynamicDarkColorScheme(c) else dynamicLightColorScheme(c)
        dark -> darkColorScheme(primary = Color(0xffb9aeff), background = Color(0xff121015), surface = Color(0xff121015))
        else -> lightColorScheme(primary = Color(0xff5b4bc4))
    }
    // the phone's colours on near black, as on the computer
    val look = if (dark) colors.copy(background = Color(0xff0b0a0e), surface = Color(0xff0b0a0e), surfaceContainerLow = Color(0xff121116), surfaceContainer = Color(0xff17161c), surfaceContainerHigh = Color(0xff1c1b22)) else colors
    MaterialTheme(look, Shapes(sharp, sharp, sharp, sharp, sharp), letters) { Surface(color = look.background, content = content) }
}

fun settings(c: android.content.Context, action: String, own: Boolean) {
    val i = Intent(action).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    if (own) i.data = Uri.fromParts("package", c.packageName, null)
    try {
        c.startActivity(i)
    } catch (_: android.content.ActivityNotFoundException) {
        Link.toast("This phone has no page for that")
    }
}

/** The phone's own camera reads the code, so this app needs no permission for it. */
fun camera(c: android.content.Context) {
    try {
        c.startActivity(Intent(android.provider.MediaStore.INTENT_ACTION_STILL_IMAGE_CAMERA).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: android.content.ActivityNotFoundException) {
        Link.toast("Open your camera app and point it at the code")
    }
}
