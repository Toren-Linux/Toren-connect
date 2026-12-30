//! This computer's desktop: notifications, the clipboard and the browser.
//! One worker takes the jobs in order, so a notification that is taken back
//! right after it was sent does not come up late and stay.

use crate::core::Core;
use crate::jobs::{Job, Note, plain, web_link};
use crate::{media, packet, ring, screen};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;
use zbus::Variant;

/// What a notification on the screen stands for.
enum Shown {
    Pair { id: String, code: String },
    File(PathBuf),
    Phone { id: String, key: String, buttons: Vec<String>, clearable: bool, reply: Option<String> },
    Call(String),
    /// It wants to be a screen of this computer.
    Screen(String),
    /// It wants to click there.
    Touch(String),
    /// This computer rings. Taking it off the screen ends that.
    Ring(Arc<Notify>),
}

/// The desktop has a field to write an answer in.
static REPLIES: AtomicBool = AtomicBool::new(false);

type OnScreen = Arc<Mutex<HashMap<u32, Shown>>>;

const MAX_ICON: usize = 1024 * 1024;
const MAX_CLIPBOARD: usize = 1024 * 1024;

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub async fn run(core: Arc<Core>, mut jobs: mpsc::Receiver<Job>) {
    let on_screen = OnScreen::default();
    let mut bus: Option<zbus::Connection> = None;
    tokio::spawn(watch_clipboard(core.clone()));
    let (ask, asks) = mpsc::channel(64);
    tokio::spawn(media::run(core.clone(), asks));
    while let Some(job) = jobs.recv().await {
        let job = match job {
            Job::Message { id, kind, body, .. } if kind == packet::MEDIA_REQUEST || kind == packet::VOLUME_REQUEST => {
                if let Some(a) = media::ask(id, &kind, body) {
                    let _ = ask.try_send(a);
                }
                continue;
            }
            Job::Message { ref kind, ref body, .. } if kind == packet::CALL => {
                let ends = body.get("isCancel") == Some(&true.into());
                if ends || matches!(body.get("event").and_then(|e| e.as_str()), Some("ringing" | "talking")) {
                    let _ = ask.try_send(media::Ask::Call(!ends));
                }
                job
            }
            j => j,
        };
        if bus.as_ref().is_none_or(|b| b.is_closed()) {
            bus = match listen(&core, &on_screen).await {
                Ok(b) => Some(b),
                Err(e) => {
                    eprintln!("notifications: {e:#}");
                    None
                }
            };
        }
        if let Err(e) = work(&core, bus.as_ref(), &on_screen, job).await {
            eprintln!("desktop: {e:#}");
        }
    }
}

async fn work(core: &Arc<Core>, bus: Option<&zbus::Connection>, on_screen: &OnScreen, job: Job) -> Result<()> {
    let phone = "phone";
    match job {
        Job::Copy(text) => return copy(&text).await,
        Job::Open(link) => return open(&link),
        Job::Message { kind, body, .. } if kind == packet::KEY => return slide(body.get("specialKey").and_then(|k| k.as_i64())).await,
        // also without a notification: the sound is what matters
        Job::Message { id, name, kind, body } if kind == packet::FIND => {
            find_me(core, bus, on_screen, id, &name, body.get("ring") == Some(&true.into())).await;
            return Ok(());
        }
        Job::Message { id, name, kind, body } if kind == packet::SCREEN && core.allows(&id, "screen") => {
            tokio::spawn(screen::show(core.clone(), id, name, body));
            return Ok(());
        }
        _ => {}
    }
    let Some(bus) = bus else { return Ok(()) };
    match job {
        Job::Pair { id, name, code, seconds } => {
            let text = format!("Pair only if the phone shows this code: {code}");
            let n = notify(bus, 0, "Toren Connect", phone, &format!("{name} wants to pair"), &text, &[("yes", "Pair"), ("no", "No")], 2, seconds as i32 * 1000).await?;
            keep(on_screen, n, Shown::Pair { id, code });
        }
        Job::Say { title, text } => {
            notify(bus, 0, "Toren Connect", phone, &title, &escape(&text), &[], 1, -1).await?;
        }
        Job::File { from, path } => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let n = notify(bus, 0, "Toren Connect", phone, &format!("File from {from}"), &escape(&name), &[("open", "Open"), ("folder", "Show in folder")], 1, -1).await?;
            keep(on_screen, n, Shown::File(path));
        }
        Job::Phone(note) => {
            let icon = icon(core, &note).await;
            let old = find(on_screen, &note.id, &note.key).unwrap_or(0);
            let keys: Vec<String> = (0..note.buttons.len()).map(|i| i.to_string()).collect();
            let mut buttons: Vec<(&str, &str)> = keys.iter().map(String::as_str).zip(note.buttons.iter().map(String::as_str)).collect();
            if note.reply.is_some() && REPLIES.load(Ordering::Relaxed) {
                buttons.insert(0, ("inline-reply", "Reply"));
            }
            let picture = icon.as_deref().and_then(Path::to_str).unwrap_or(phone);
            let n = notify(bus, old, &note.app, picture, &note.title, &escape(&note.text), &buttons, u8::from(!note.quiet), -1).await?;
            keep(on_screen, n, Shown::Phone { id: note.id, key: note.key, buttons: note.buttons, clearable: note.clearable, reply: note.reply });
        }
        Job::Drop { id, key } => {
            if let Some(n) = find(on_screen, &id, &key) {
                // forget it first, so closing it is not taken for a dismissal
                lock(on_screen).remove(&n);
                bus.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(n,)).await?;
            }
        }
        Job::Message { id, name, kind, body } if kind == packet::CALL => {
            let old = lock(on_screen).iter().find(|(_, w)| matches!(w, Shown::Call(i) if *i == id)).map(|(n, _)| *n);
            let text = |k: &str| body.get(k).and_then(|t| t.as_str()).map(|t| plain(t, 60)).filter(|t| !t.is_empty());
            let who = text("contactName").or_else(|| text("phoneNumber")).unwrap_or_else(|| "Unknown number".into());
            let event = text("event").unwrap_or_default();
            // answered on the phone, or over
            if event == "talking" || body.get("isCancel") == Some(&true.into()) {
                if let Some(n) = old {
                    lock(on_screen).remove(&n);
                    bus.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(n,)).await?;
                }
            } else if event == "ringing" {
                let n = notify(bus, old.unwrap_or(0), "Toren Connect", "call-start", &format!("Call on {name}"), &escape(&who), &[("mute", "Mute ringer")], 2, 0).await?;
                keep(on_screen, n, Shown::Call(id));
            } else if event == "missedCall" {
                notify(bus, 0, "Toren Connect", "call-stop", &format!("Missed call on {name}"), &escape(&who), &[], 1, -1).await?;
            }
        }
        Job::Message { id, name, kind, .. } if kind == packet::SCREEN => {
            // first, so that it stops waiting also when nothing can be shown here
            let _ = core.send(&id, packet::SCREEN, serde_json::json!({ "asks": true, "problem": "Say yes on the computer. It asks there now." }));
            let old = lock(on_screen).iter().find(|(_, w)| matches!(w, Shown::Screen(i) if *i == id)).map(|(n, _)| *n);
            let text = "It becomes one more screen beside yours. Touching it does nothing until you allow that too.";
            let n = notify(bus, old.unwrap_or(0), "Toren Connect", phone, &format!("Use {} as a second screen?", plain(&name, 60)), text, &[("yes", "Allow"), ("no", "No")], 2, 60_000).await?;
            keep(on_screen, n, Shown::Screen(id.clone()));
        }
        Job::Touch { id, name } => {
            let text = "Whoever holds it can then click, scroll and drag on that screen, and so start programs. It cannot type.";
            let n = notify(bus, 0, "Toren Connect", phone, &format!("Let {} be touched?", plain(&name, 60)), text, &[("yes", "Allow"), ("no", "No")], 2, 60_000).await?;
            keep(on_screen, n, Shown::Touch(id));
        }
        Job::App(_) | Job::Copy(_) | Job::Open(_) | Job::Message { .. } => {}
    }
    Ok(())
}

/// A phone looks for this computer, or found it.
async fn find_me(core: &Arc<Core>, bus: Option<&zbus::Connection>, on_screen: &OnScreen, id: String, name: &str, ring: bool) {
    let rings = lock(on_screen).values().find_map(|w| if let Shown::Ring(s) = w { Some(s.clone()) } else { None });
    match (rings, ring) {
        (Some(stop), false) => return stop.notify_one(),
        (None, true) => {}
        _ => {
            let _ = core.send(&id, packet::FIND, serde_json::json!({ "ringing": ring }));
            return;
        }
    }
    eprintln!("{name} looks for this computer");
    let title = format!("{name} is looking for this computer");
    let n = match bus {
        Some(b) => notify(b, 0, "Toren Connect", "phone", &title, "It rings for up to a minute.", &[("found", "Found it")], 2, 0).await.unwrap_or(0),
        None => 0,
    };
    let stop = Arc::new(Notify::new());
    keep(on_screen, n, Shown::Ring(stop.clone()));
    let _ = core.send(&id, packet::FIND, serde_json::json!({ "ringing": true }));
    let (core, bus, on_screen) = (core.clone(), bus.cloned(), on_screen.clone());
    tokio::spawn(async move {
        ring::ring(&stop).await;
        eprintln!("it stopped ringing");
        let shown = lock(&on_screen).remove(&n).is_some();
        if let Some(b) = bus.filter(|_| shown && n != 0) {
            let _ = b.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &(n,)).await;
        }
        let _ = core.send(&id, packet::FIND, serde_json::json!({ "ringing": false }));
    });
}

fn lock(s: &OnScreen) -> std::sync::MutexGuard<'_, HashMap<u32, Shown>> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

fn keep(s: &OnScreen, n: u32, what: Shown) {
    let mut s = lock(s);
    if s.len() > 500 {
        s.clear();
    }
    s.insert(n, what);
}

fn find(s: &OnScreen, device: &str, note: &str) -> Option<u32> {
    lock(s).iter().find(|(_, w)| matches!(w, Shown::Phone { id, key, .. } if id == device && key == note)).map(|(n, _)| *n)
}

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

#[allow(clippy::too_many_arguments)]
async fn notify(bus: &zbus::Connection, old: u32, app: &str, icon: &str, title: &str, text: &str, buttons: &[(&str, &str)], urgency: u8, wait: i32) -> Result<u32> {
    let actions: Vec<&str> = buttons.iter().flat_map(|(k, l)| [*k, *l]).collect();
    let mut hints: HashMap<&str, Variant> = HashMap::new();
    hints.insert("urgency", urgency.into());
    if icon.starts_with('/') {
        hints.insert("image-path", icon.into());
    }
    let m = bus.call_method(Some(NAME), PATH, Some(NAME), "Notify", &(app, old, icon, title, text, actions, hints, wait)).await?;
    Ok(m.body().deserialize()?)
}

/// Connect to the session bus and hear what people do with the notifications.
async fn listen(core: &Arc<Core>, on_screen: &OnScreen) -> Result<zbus::Connection> {
    use futures_lite::StreamExt;
    let bus = zbus::Connection::session().await.context("no session bus")?;
    let proxy = zbus::Proxy::new(&bus, NAME, PATH, NAME).await?;
    let mut signals = proxy.receive_all_signals().await?;
    let can: Vec<String> = proxy.call("GetCapabilities", &()).await.unwrap_or_default();
    REPLIES.store(can.iter().any(|c| c == "inline-reply"), Ordering::Relaxed);
    let (core, on_screen) = (core.clone(), on_screen.clone());
    tokio::spawn(async move {
        while let Some(m) = signals.next().await {
            let member = m.header().member().map(|n| n.to_string()).unwrap_or_default();
            match member.as_str() {
                "ActionInvoked" => {
                    let Ok((n, key)) = m.body().deserialize::<(u32, String)>() else { continue };
                    let done = lock(&on_screen).remove(&n);
                    if let Some(w) = done {
                        pressed(&core, w, &key);
                    }
                }
                "NotificationReplied" => {
                    let Ok((n, text)) = m.body().deserialize::<(u32, String)>() else { continue };
                    let done = lock(&on_screen).remove(&n);
                    if let Some(Shown::Phone { id, reply: Some(r), .. }) = done.filter(|_| !text.trim().is_empty()) {
                        core.reply(&id, &r, &text);
                    }
                }
                "NotificationClosed" => {
                    let Ok((n, why)) = m.body().deserialize::<(u32, u32)>() else { continue };
                    let gone = lock(&on_screen).remove(&n);
                    if let Some(Shown::Ring(stop)) = &gone {
                        stop.notify_one();
                    }
                    // 2: the person dismissed it. Running out is not that.
                    if let (Some(Shown::Phone { id, key, clearable: true, .. }), 2) = (gone, why) {
                        core.dismiss(&id, &key);
                    }
                }
                _ => {}
            }
        }
    });
    Ok(bus)
}

fn pressed(core: &Arc<Core>, what: Shown, key: &str) {
    match what {
        Shown::Pair { id, code } if key == "yes" || key == "no" => {
            if let Err(e) = core.answer(&id, &code, key == "yes") {
                core.say("Not paired", &format!("{e:#}. Try again from the phone."));
            }
        }
        Shown::File(path) => {
            let target = if key == "folder" { path.parent().unwrap_or(&path) } else { &path };
            if let Err(e) = xdg_open(target.as_os_str()) {
                eprintln!("desktop: {e:#}");
            }
        }
        Shown::Phone { id, key: note, buttons, .. } => {
            if let Some(b) = key.parse::<usize>().ok().and_then(|i| buttons.get(i)) {
                core.press(&id, &note, b);
            }
        }
        Shown::Call(id) => {
            let _ = core.send(&id, packet::CALL_MUTE, serde_json::json!({}));
        }
        Shown::Ring(stop) => stop.notify_one(),
        Shown::Screen(id) => {
            if key != "yes" || core.allow(&id, "screen", true).is_err() {
                let _ = core.send(&id, packet::SCREEN, serde_json::json!({ "problem": "The computer said no" }));
            }
        }
        Shown::Touch(id) => {
            if key == "yes" {
                let _ = core.allow(&id, "touch", true);
            }
        }
        Shown::Pair { .. } => {}
    }
}

/// The icon as a file, fetched once and named by its hash.
async fn icon(core: &Core, note: &Note) -> Option<PathBuf> {
    let hash = note.icon.as_ref().filter(|h| (8..=128).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let dir = core.cfg.socket.with_extension("icons");
    let file = dir.join(format!("{hash}.png"));
    if file.exists() {
        if let Some(f) = &note.fetch {
            core.discard(&f.route, &f.packet);
        }
        return Some(file);
    }
    let f = note.fetch.as_ref()?;
    let get = async {
        let mut s = core.payload(&f.cert, &f.route, &f.packet).await?;
        let mut data = Vec::new();
        let size = f.packet.payload_size.filter(|n| *n > 0).map_or(MAX_ICON, |n| n as usize);
        if size > MAX_ICON {
            bail!("too big");
        }
        (&mut s).take(size as u64).read_to_end(&mut data).await?;
        if !data.starts_with(b"\x89PNG") {
            bail!("not a picture");
        }
        anyhow::Ok(data)
    };
    let data = timeout(Duration::from_secs(4), get).await.ok()?.ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    if std::fs::read_dir(&dir).ok()?.count() > 200 {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).ok()?;
    }
    std::fs::write(&file, data).ok()?;
    Some(file)
}

fn xdg_open(what: &std::ffi::OsStr) -> Result<()> {
    let mut c = Command::new("xdg-open");
    c.arg(what).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = with_display(&mut c).spawn().context("cannot run xdg-open")?;
    tokio::spawn(async move { child.wait().await });
    Ok(())
}

/// The slideshow remote: the next page or the one before. No other key.
async fn slide(key: Option<i64>) -> Result<()> {
    let key = match key {
        Some(8) => "Prior",
        Some(9) => "Next",
        _ => bail!("the phone sent a key that is not allowed"),
    };
    // Hyprland with a Lua config takes only the first form, an older one only the second.
    let new = hyprctl(&[&format!(r#"hl.dsp.send_shortcut({{ mods = "", key = "{key}", window = "activewindow" }})"#)]).await?;
    if new == "ok" {
        return Ok(());
    }
    if hyprctl(&["sendshortcut", &format!(", {key}, activewindow")]).await? == "ok" {
        return Ok(());
    }
    bail!("the key was not pressed: {new}")
}

/// Asks Hyprland to do something, and gives its answer: "ok" when it did.
async fn hyprctl(what: &[&str]) -> Result<String> {
    let mut c = Command::new("hyprctl");
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        c.args(["--instance", "0"]);
    }
    c.arg("dispatch").args(what);
    let out = timeout(Duration::from_secs(3), c.stdin(Stdio::null()).kill_on_drop(true).output()).await.context("hyprctl hangs")?.context("the slideshow remote needs Hyprland")?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Only web pages: a phone may not start anything else here.
fn open(link: &str) -> Result<()> {
    if !web_link(link) {
        bail!("not a web link");
    }
    xdg_open(link.trim().as_ref())
}

/// The service may have started before the desktop did.
pub(crate) fn with_display(c: &mut Command) -> &mut Command {
    if let Some(d) = display() {
        c.env("WAYLAND_DISPLAY", d);
    }
    c
}

/// The desktop's socket. This service may have started before it.
pub(crate) fn display() -> Option<std::ffi::OsString> {
    std::env::var_os("WAYLAND_DISPLAY").or_else(|| {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_default();
        let found = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        found.filter(|n| n.starts_with("wayland-") && !n.contains('.')).min().map(Into::into)
    })
}

async fn copy(text: &str) -> Result<()> {
    let mut c = Command::new("wl-copy");
    c.args(["--type", "text/plain"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = with_display(&mut c).spawn().context("copying needs wl-clipboard")?;
    let mut stdin = child.stdin.take().context("copying failed")?;
    stdin.write_all(text.as_bytes()).await?;
    drop(stdin);
    timeout(Duration::from_secs(5), child.wait()).await.context("copying took too long")??;
    Ok(())
}

/// While a phone that shares the clipboard is here, hear about every change.
async fn watch_clipboard(core: Arc<Core>) {
    let mut changes = core.changes();
    let mut watcher: Option<Child> = None;
    loop {
        changes.borrow_and_update();
        if !core.shares_clipboard() {
            watcher = None;
        } else if watcher.as_mut().is_none_or(|w| !matches!(w.try_wait(), Ok(None))) {
            watcher = start_watcher().map_err(|e| eprintln!("clipboard: {e:#}")).ok();
            core.clipboard_watched();
        }
        // look again now and then: the desktop may have restarted
        if let Ok(Err(_)) = timeout(Duration::from_secs(60), changes.changed()).await {
            return;
        }
    }
}

fn start_watcher() -> Result<Child> {
    let me = std::env::current_exe()?;
    let mut c = Command::new("wl-paste");
    c.args(["--no-newline", "--type", "text", "--watch"]).arg(me).arg("clipboard-changed");
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    with_display(&mut c).spawn().context("sharing the clipboard needs wl-clipboard")
}

/// What `wl-paste --watch` runs: the new text is on standard input. Passwords
/// are marked by the apps that copy them, and stay here.
pub fn changed_text() -> Option<String> {
    use std::io::Read;
    if std::env::var("CLIPBOARD_STATE").is_ok_and(|s| s != "data") {
        return None;
    }
    let mut b = Vec::new();
    std::io::stdin().take(MAX_CLIPBOARD as u64 + 1).read_to_end(&mut b).ok()?;
    if b.len() > MAX_CLIPBOARD {
        return None;
    }
    String::from_utf8(b).ok().filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presses a real key, so it only runs when asked for, on a Hyprland desktop.
    #[tokio::test]
    #[ignore]
    async fn the_slideshow_keys_are_pressed() {
        slide(Some(9)).await.unwrap();
        slide(Some(8)).await.unwrap();
        assert!(slide(Some(1)).await.is_err());
    }

    #[test]
    fn text_from_a_phone_is_only_text() {
        assert_eq!(plain(" a\u{202e}\u{7}b\nc ", 10), "ab\nc");
        assert_eq!(plain("aaaa", 2), "aa");
        assert_eq!(escape("<a href='x'>&"), "&lt;a href='x'&gt;&amp;");
    }
}
