//! What the desktop is told, against a pretend notification server on a bus of
//! its own. One test in a file of its own, because it sets the environment.

mod common;
use common::*;
use serde_json::json;
use std::collections::HashMap;
use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::sync::mpsc;
use toren_connect::desktop;
use toren_connect::identity::Me;
use zbus::zvariant::OwnedValue;

#[derive(Debug, PartialEq)]
enum Told {
    Show { old: u32, app: String, title: String, text: String, buttons: Vec<String>, wait: i32 },
    Close(u32),
}

struct Server {
    told: mpsc::UnboundedSender<Told>,
    last: u32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    fn notify(&mut self, app: String, old: u32, _icon: String, title: String, text: String, buttons: Vec<String>, _hints: HashMap<String, OwnedValue>, wait: i32) -> u32 {
        self.told.send(Told::Show { old, app, title, text, buttons, wait }).unwrap();
        if old == 0 {
            self.last += 1;
        }
        if old == 0 { self.last } else { old }
    }

    fn get_capabilities(&self) -> Vec<String> {
        vec!["actions".into(), "inline-reply".into()]
    }

    fn close_notification(&self, n: u32) {
        self.told.send(Told::Close(n)).unwrap();
    }
}

/// A music player.
struct Player(mpsc::UnboundedSender<&'static str>, bool);

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    async fn next(&self) {
        self.0.send("next").unwrap();
    }
    async fn pause(&mut self, #[zbus(signal_emitter)] e: zbus::object_server::SignalEmitter<'_>) {
        self.0.send("pause").unwrap();
        self.1 = false;
        self.playback_status_changed(&e).await.unwrap();
    }
    async fn play(&mut self) {
        self.0.send("play").unwrap();
        self.1 = true;
    }
    #[zbus(property)]
    fn playback_status(&self) -> &str {
        if self.1 { "Playing" } else { "Paused" }
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, zbus::zvariant::Value<'static>> {
        [("xesam:title".to_string(), "Song".into()), ("xesam:artist".to_string(), vec!["Ana", "Bo"].into())].into()
    }
}

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Tunes"
    }
}

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_desktop_shows_notifications_and_answers() {
    let mut bus = Bus(Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).spawn().expect("needs dbus-daemon"));
    let mut address = String::new();
    std::io::BufReader::new(bus.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
    // pretend sound: a test must not make a noise or touch the volume
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("log");
    let sink = json!([{ "name": "own", "mute": true, "channel_map": "mono", "volume": { "mono": { "value": 7 } }, "active_port": "s", "ports": [{ "name": "s", "type": "Speaker", "availability": "available" }] }]);
    let pactl = format!("#!/bin/sh\ncase $1 in\nsubscribe) exec sleep 60 ;;\nset-*) echo \"$*\" >> {} ;;\nget-*) echo own ;;\n*) echo '{sink}' ;;\nesac\n", log.display());
    for (name, does) in [("pactl", pactl), ("paplay", format!("#!/bin/sh\necho play >> {}\nexec cat > /dev/null\n", log.display()))] {
        std::fs::write(bin.path().join(name), does).unwrap();
        std::fs::set_permissions(bin.path().join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    // SAFETY: no other thread runs yet
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim());
        std::env::set_var("PATH", format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap()));
    }
    tokio::runtime::Runtime::new().unwrap().block_on(talk());
    // both times: loud, and then as it was
    let once = "set-sink-volume own 65536\nset-sink-mute own 0\nplay\nset-sink-volume own 7\nset-sink-mute own 1\n";
    assert_eq!(std::fs::read_to_string(&log).unwrap(), once.repeat(2));
}

async fn talk() {
    let (told, mut hear) = mpsc::unbounded_channel();
    let server = zbus::connection::Builder::session().unwrap().name("org.freedesktop.Notifications").unwrap();
    let server = server.serve_at("/org/freedesktop/Notifications", Server { told, last: 0 }).unwrap().build().await.unwrap();
    let signal = async |name: &str, body: (u32, String, u32)| {
        let path = "/org/freedesktop/Notifications";
        // a person is slower than the answer to Notify
        tokio::time::sleep(Duration::from_millis(100)).await;
        match name {
            "ActionInvoked" | "NotificationReplied" => server.emit_signal(None::<&str>, path, "org.freedesktop.Notifications", name, &(body.0, body.1)).await,
            _ => server.emit_signal(None::<&str>, path, "org.freedesktop.Notifications", name, &(body.0, body.2)).await,
        }
        .unwrap();
        // it travels another way than what the phone says next
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let mut next = async || tokio::time::timeout(Duration::from_secs(5), hear.recv()).await.expect("nothing shown").unwrap();

    let (did, mut done) = mpsc::unbounded_channel();
    let _player = zbus::connection::Builder::session().unwrap().name("org.mpris.MediaPlayer2.tunes").unwrap();
    let _player = _player.serve_at("/org/mpris/MediaPlayer2", Player(did, true)).unwrap().serve_at("/org/mpris/MediaPlayer2", Root).unwrap().build().await.unwrap();

    let pc = pc("pc", vec![]).await;
    tokio::spawn(desktop::run(pc.core.clone(), pc.core.take_jobs().unwrap()));
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();

    // pairing, by the button on the notification
    phone.say("kdeconnect.pair", json!({ "pair": true, "timestamp": toren_connect::packet::now().as_secs() })).await;
    let code = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await["code"].as_str().unwrap().to_string();
    let Told::Show { title, text, buttons, wait, .. } = next().await else { panic!() };
    assert_eq!((title.as_str(), buttons, wait), ("Phone wants to pair", ["yes", "Pair", "no", "No"].map(String::from).to_vec(), 25_000));
    assert!(text.contains(&code));
    signal("ActionInvoked", (1, "yes".into(), 0)).await;
    assert!(hear_of(&mut phone).await.flag("pair"));

    // a notification of the phone: shown as plain text, then updated in place
    let note = |text: &str| json!({ "id": "k", "appName": "Chat", "title": "Ana", "text": text, "isClearable": true, "actions": ["Read"] });
    let show = |old, text: &str| Told::Show { old, app: "Chat".into(), title: "Ana".into(), text: text.into(), buttons: vec!["0".into(), "Read".into()], wait: -1 };
    phone.say("kdeconnect.notification", note("<b>hi")).await;
    assert_eq!(next().await, show(0, "&lt;b&gt;hi"));
    phone.say("kdeconnect.notification", note("two")).await;
    assert_eq!(next().await, show(2, "two"));
    signal("ActionInvoked", (2, "0".into(), 0)).await;
    assert_eq!(hear_of(&mut phone).await.text("action"), Some("Read"));

    // running out is not a dismissal, dismissing is
    phone.say("kdeconnect.notification", note("three")).await;
    assert_eq!(next().await, show(0, "three"));
    signal("NotificationClosed", (3, String::new(), 1)).await;
    phone.say("kdeconnect.notification", note("four")).await;
    assert_eq!(next().await, show(0, "four"));
    signal("NotificationClosed", (4, String::new(), 2)).await;
    assert_eq!(hear_of(&mut phone).await.text("cancel"), Some("k"));

    // the phone takes one back
    phone.say("kdeconnect.notification", note("five")).await;
    assert_eq!(next().await, show(0, "five"));
    phone.say("kdeconnect.notification", json!({ "id": "k", "isCancel": true })).await;
    assert_eq!(next().await, Told::Close(5));

    // one that can be answered with text
    let mut chat = note("six");
    chat["requestReplyId"] = "r1".into();
    phone.say("kdeconnect.notification", chat).await;
    let Told::Show { buttons, .. } = next().await else { panic!() };
    assert_eq!(buttons[..2], ["inline-reply", "Reply"]);
    signal("NotificationReplied", (6, "on my way".into(), 0)).await;
    let p = hear_of(&mut phone).await;
    assert_eq!((p.kind.as_str(), p.text("requestReplyId"), p.text("message")), ("kdeconnect.notification.reply", Some("r1"), Some("on my way")));

    // the phone's remote for the music here
    phone.say("kdeconnect.mpris.request", json!({ "requestPlayerList": true })).await;
    let p = hear_kind(&mut phone, "kdeconnect.mpris").await;
    assert_eq!(p.body["playerList"], json!(["Tunes"]));
    phone.say("kdeconnect.mpris.request", json!({ "player": "Tunes", "requestNowPlaying": true })).await;
    let p = hear_kind(&mut phone, "kdeconnect.mpris").await;
    assert_eq!((p.text("title"), p.text("artist"), p.flag("isPlaying"), p.flag("canGoNext")), (Some("Song"), Some("Ana, Bo"), true, true));
    phone.say("kdeconnect.mpris.request", json!({ "player": "Tunes", "action": "Quit" })).await;
    phone.say("kdeconnect.mpris.request", json!({ "player": "Tunes", "action": "Next" })).await;
    let mut did = async || tokio::time::timeout(Duration::from_secs(5), done.recv()).await.expect("the player heard nothing").unwrap();
    assert_eq!(did().await, "next");

    // a call: shown, the music waits, and goes on afterwards
    phone.say("kdeconnect.telephony", json!({ "event": "ringing", "phoneNumber": "+49 1" })).await;
    let Told::Show { title, text, buttons, .. } = next().await else { panic!() };
    assert_eq!((title.as_str(), text.as_str(), buttons[0].as_str()), ("Call on Phone", "+49 1", "mute"));
    assert_eq!(did().await, "pause");
    signal("ActionInvoked", (7, "mute".into(), 0)).await;
    hear_kind(&mut phone, "kdeconnect.telephony.request_mute").await;
    phone.say("kdeconnect.telephony", json!({ "event": "ringing", "isCancel": true })).await;
    assert_eq!(did().await, "play");

    // the phone looks for this computer: it stops from here, and from the phone
    let rings = async |phone: &mut Phone| hear_kind(phone, "toren.find").await.flag("ringing");
    for from_here in [true, false] {
        phone.say("toren.find", json!({ "ring": true })).await;
        let n = 8 + u32::from(!from_here);
        let Told::Show { title, buttons, .. } = next().await else { panic!() };
        assert_eq!((title.as_str(), buttons[1].as_str()), ("Phone is looking for this computer", "Found it"));
        assert!(rings(&mut phone).await);
        // until the sound plays
        tokio::time::sleep(Duration::from_millis(300)).await;
        if from_here {
            signal("ActionInvoked", (n, "found".into(), 0)).await;
        } else {
            phone.say("toren.find", json!({ "ring": false })).await;
            assert_eq!(next().await, Told::Close(n));
        }
        assert!(!rings(&mut phone).await);
    }

    // music on the phone shows in the list, and its buttons go there
    phone.say("kdeconnect.mpris", json!({ "playerList": ["Radio"] })).await;
    loop {
        let p = hear_kind(&mut phone, "kdeconnect.mpris.request").await;
        if p.text("player") == Some("Radio") {
            break;
        }
    }
    phone.say("kdeconnect.mpris", json!({ "player": "Radio", "title": "News\u{202e}", "isPlaying": true, "volume": 40 })).await;
    let d = pc.until(&me.id, "media", |d| d["players"][0]["title"] == "News").await;
    assert_eq!((&d["players"][0]["volume"], &d["players"][0]["playing"]), (&json!(40), &json!(true)));
    pc.core.allow(&me.id, "media", false).unwrap();
    assert_eq!((&pc.device(&me.id)["players"], &pc.device(&me.id)["media"]), (&json!([]), &json!(false)));
}

/// The next message that is not about music or the battery.
async fn hear_of(phone: &mut Phone) -> toren_connect::packet::Packet {
    loop {
        let p = phone.hear().await;
        if !["kdeconnect.battery", "kdeconnect.mpris", "kdeconnect.mpris.request", "kdeconnect.systemvolume"].contains(&p.kind.as_str()) {
            return p;
        }
    }
}

async fn hear_kind(phone: &mut Phone, kind: &str) -> toren_connect::packet::Packet {
    loop {
        let p = phone.hear().await;
        if p.kind == kind {
            return p;
        }
    }
}
