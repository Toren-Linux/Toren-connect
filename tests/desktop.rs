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

    fn close_notification(&self, n: u32) {
        self.told.send(Told::Close(n)).unwrap();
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
    // SAFETY: no other thread runs yet
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim()) };
    tokio::runtime::Runtime::new().unwrap().block_on(talk());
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
            "ActionInvoked" => server.emit_signal(None::<&str>, path, "org.freedesktop.Notifications", name, &(body.0, body.1)).await,
            _ => server.emit_signal(None::<&str>, path, "org.freedesktop.Notifications", name, &(body.0, body.2)).await,
        }
        .unwrap();
    };
    let mut next = async || tokio::time::timeout(Duration::from_secs(5), hear.recv()).await.expect("nothing shown").unwrap();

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
    assert!(phone.hear().await.flag("pair"));

    // a notification of the phone: shown as plain text, then updated in place
    let note = |text: &str| json!({ "id": "k", "appName": "Chat", "title": "Ana", "text": text, "isClearable": true, "actions": ["Read"] });
    let show = |old, text: &str| Told::Show { old, app: "Chat".into(), title: "Ana".into(), text: text.into(), buttons: vec!["0".into(), "Read".into()], wait: -1 };
    phone.say("kdeconnect.notification", note("<b>hi")).await;
    assert_eq!(next().await, show(0, "&lt;b&gt;hi"));
    phone.say("kdeconnect.notification", note("two")).await;
    assert_eq!(next().await, show(2, "two"));
    signal("ActionInvoked", (2, "0".into(), 0)).await;
    assert_eq!(phone.hear().await.text("action"), Some("Read"));

    // running out is not a dismissal, dismissing is
    phone.say("kdeconnect.notification", note("three")).await;
    assert_eq!(next().await, show(0, "three"));
    signal("NotificationClosed", (3, String::new(), 1)).await;
    phone.say("kdeconnect.notification", note("four")).await;
    assert_eq!(next().await, show(0, "four"));
    signal("NotificationClosed", (4, String::new(), 2)).await;
    assert_eq!(phone.hear().await.text("cancel"), Some("k"));

    // the phone takes one back
    phone.say("kdeconnect.notification", note("five")).await;
    assert_eq!(next().await, show(0, "five"));
    phone.say("kdeconnect.notification", json!({ "id": "k", "isCancel": true })).await;
    assert_eq!(next().await, Told::Close(5));
}
