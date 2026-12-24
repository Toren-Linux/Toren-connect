//! The service against a pretend phone.

mod common;
use common::*;
use serde_json::json;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::sync::watch;
use toren_connect::core::Core;
use toren_connect::jobs::Job;
use toren_connect::identity::{Me, check_code};
use toren_connect::invite;
use toren_connect::packet::{now, read_line};
use toren_connect::rfcomm;

#[tokio::test]
async fn a_phone_pairs_reports_its_battery_and_sends_a_file() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.pair(&pc).await;
    phone.say("kdeconnect.battery", json!({ "currentCharge": 83, "isCharging": true, "thresholdEvent": 0 })).await;
    let d = pc.until(&me.id, "charged", |d| !d["battery"].is_null()).await;
    assert_eq!(d["battery"], json!({ "charge": 83, "charging": true }));
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 253) as u8).collect();
    assert!(phone.offer("../../photo.jpg", &big, big.len()).await);
    assert!(pc.file("photo.jpg").await == big);
    // one that stops halfway leaves nothing behind
    assert!(phone.offer("half.bin", &big[..1000], big.len()).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(pc.files(), 1);
    // it comes back without asking again, and the pairing outlives a restart
    drop(phone);
    pc.until(&me.id, "gone", |d| d["connected"] == json!([])).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    pc.until(&me.id, "back", |d| d["connected"] == json!(["wifi"])).await;
    let again = Core::new(config(pc.dir.path(), "pc", 0, vec![])).unwrap();
    assert_eq!(again.list()[0]["paired"], true);
    // and it can end the pairing
    phone.say("kdeconnect.pair", json!({ "pair": false })).await;
    pc.until(&me.id, "unpaired", |d| d["paired"] == false).await;
}

#[tokio::test]
async fn pairing_goes_on_when_the_phone_reconnects() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let mut old = Phone::connect(&me, &pc).await.unwrap();
    old.say("kdeconnect.pair", json!({ "pair": true, "timestamp": now().as_secs() })).await;
    let d = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut new = Phone::connect(&me, &pc).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    pc.core.answer(&me.id, d["code"].as_str().unwrap(), true).unwrap();
    assert!(new.hear().await.flag("pair"));
    assert_eq!(pc.device(&me.id)["connected"], json!(["wifi"]));
}

/// Both people press "pair". Neither question may pass for the other's yes.
#[tokio::test]
async fn questions_that_cross_are_not_answers() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    pc.until(&me.id, "here", |d| !d.is_null()).await;
    pc.core.ask(&me.id).await.unwrap();
    assert!(phone.hear().await.flag("pair"));
    let time = now().as_secs() as i64 + 1;
    phone.say("kdeconnect.pair", json!({ "pair": true, "timestamp": time })).await;
    let d = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await;
    assert_eq!((&d["paired"], &d["code"]), (&json!(false), &json!(check_code(&me.cert, &pc.core.me.cert, time).unwrap())));
    pc.core.answer(&me.id, d["code"].as_str().unwrap(), true).unwrap();
    assert!(phone.hear().await.flag("pair"), "the phone waits for this");
}

/// A phone that takes our question for a yes starts to talk at once. It must
/// not be told that it is not paired.
#[tokio::test]
async fn a_phone_that_acts_as_paired_said_yes() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    pc.until(&me.id, "here", |d| !d.is_null()).await;
    pc.core.ask(&me.id).await.unwrap();
    assert!(phone.hear().await.flag("pair"));
    phone.say("kdeconnect.battery", json!({ "currentCharge": 27, "isCharging": true })).await;
    let d = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await;
    assert_eq!(d["paired"], false, "only the person says that the codes are the same");
    pc.core.answer(&me.id, d["code"].as_str().unwrap(), true).unwrap();
    phone.say("kdeconnect.battery", json!({ "currentCharge": 27, "isCharging": true })).await;
    let d = pc.until(&me.id, "paired", |d| d["paired"] == true && !d["battery"].is_null()).await;
    assert_eq!(d["battery"]["charge"], 27);
    assert!(tokio::time::timeout(Duration::from_millis(300), read_line(&mut phone.tls, 100)).await.is_err(), "it was answered");
}

/// Something with the phone's name says yes for itself.
#[tokio::test]
async fn a_device_cannot_say_yes_for_the_person() {
    let pc = pc("pc", vec![]).await;
    let mut jobs = pc.core.take_jobs().unwrap();
    let me = Me::create("Phone").unwrap();
    let mut fake = Phone::connect(&me, &pc).await.unwrap();
    pc.until(&me.id, "here", |d| !d.is_null()).await;
    let code = pc.core.ask(&me.id).await.unwrap();
    assert!(fake.hear().await.flag("pair"));
    fake.say("kdeconnect.pair", json!({ "pair": true })).await;
    let d = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await;
    assert_eq!((&d["paired"], &d["code"]), (&json!(false), &json!(code)));
    assert_eq!(job(&mut jobs).await, Job::Pair { id: me.id.clone(), name: "Phone".into(), code: code.clone(), seconds: 25 });
    fake.say("kdeconnect.share.request", json!({ "url": "https://toren.org" })).await;
    pc.core.answer(&me.id, &code, false).unwrap();
    assert!(!fake.hear().await.flag("pair"));
    assert_eq!(pc.device(&me.id)["paired"], false);
    assert!(jobs.try_recv().is_err(), "the link opened");
}

/// While nobody is adding a phone, only paired ones are talked to.
#[tokio::test]
async fn the_door_is_closed_to_strangers() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(config(dir.path(), "pc", free_udp(), vec![])).unwrap();
    toren_connect::lan::start(&core).await.unwrap();
    let pc = Pc { core, dir };
    let me = Me::create("Stranger").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    assert!(!phone.hear().await.flag("pair"));
    assert!(read_line(&mut phone.tls, 100).await.unwrap().is_none(), "still connected");
    assert!(pc.device(&me.id).is_null());
}

/// A computer cannot talk a phone into pairing: the phone has to scan.
#[tokio::test]
async fn a_phone_only_pairs_by_scanning() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), "Pocket", free_udp(), vec![]);
    cfg.phone = true;
    let core = Core::new(cfg).unwrap();
    toren_connect::lan::start(&core).await.unwrap();
    core.open_door();
    let pocket = Pc { core, dir };
    let me = Me::create("Evil").unwrap();
    let mut evil = Phone::connect(&me, &pocket).await.unwrap();
    assert!(!evil.hear().await.flag("pair"));
    assert!(pocket.device(&me.id).is_null());
}

#[tokio::test]
async fn names_are_only_said_in_private() {
    let me = Me::create("Ana's phone").unwrap();
    assert!(!String::from_utf8(me.hello().line()).unwrap().contains("Ana"));
    assert!(String::from_utf8(me.introduction().line()).unwrap().contains("Ana"));
}

#[tokio::test]
async fn a_stranger_can_only_ask_to_pair() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Stranger").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.say("kdeconnect.battery", json!({ "currentCharge": 5 })).await;
    assert!(!phone.hear().await.flag("pair"), "told that it is not paired");
    assert!(!phone.offer("virus.sh", b"x", 1).await, "the file was fetched");
    assert_eq!(pc.files(), 0);
    assert!(pc.device(&me.id)["battery"].is_null());
    // a request from a wrong clock, and one that is turned down
    phone.hear().await;
    phone.say("kdeconnect.pair", json!({ "pair": true, "timestamp": 1000 })).await;
    pc.until(&me.id, "refused", |d| d["note"].is_string()).await;
    assert!(!phone.hear().await.flag("pair"));
    phone.say("kdeconnect.pair", json!({ "pair": true, "timestamp": now().as_secs() })).await;
    let d = pc.until(&me.id, "asked", |d| d["pairing"] == "asks").await;
    pc.core.answer(&me.id, d["code"].as_str().unwrap(), false).unwrap();
    assert!(!phone.hear().await.flag("pair"));
    assert_eq!(pc.device(&me.id)["paired"], false);
    // too much at once
    let junk = vec![b'x'; 70_000];
    let _ = phone.tls.write_all(&junk).await;
    pc.until(&me.id, "dropped", |d| d.is_null()).await;
}

#[tokio::test]
async fn a_paired_phone_cannot_be_impersonated() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.pair(&pc).await;
    drop(phone);
    pc.until(&me.id, "gone", |d| d["connected"] == json!([])).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // the same id with another key
    let mut thief = Me::create("Phone").unwrap();
    thief.id = me.id.clone();
    assert!(Phone::connect(&thief, &pc).await.is_err());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // the real certificate, without the key that belongs to it
    thief.cert = me.cert.clone();
    assert!(Phone::connect(&thief, &pc).await.is_err());
    assert_eq!(pc.device(&me.id)["connected"], json!([]));
    assert_eq!(pc.device(&me.id)["paired"], true);
}

#[tokio::test]
async fn two_computers_find_each_other_and_share() {
    let a = pc("a", vec![]).await;
    let port = a.core.cfg.udp_port;
    // junk on the port does no harm
    let s = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    s.send_to(b"\xff{}", ("127.0.0.1", port)).await.unwrap();
    let b = pc("b", vec![([127, 0, 0, 1], port).into()]).await;
    let (ia, ib) = (a.core.me.id.clone(), b.core.me.id.clone());
    a.until(&ib, "found", |d| d["not_paired_over"] == json!(["wifi"])).await;
    b.until(&ia, "found", |d| d["not_paired_over"] == json!(["wifi"])).await;
    let f = b.dir.path().join("été.txt");
    std::fs::write(&f, "hello").unwrap();
    let (tx, rx) = watch::channel(0);
    assert!(b.core.send_file(&ia, &f, &tx).await.is_err(), "sent before pairing");
    let code = b.core.ask(&ia).await.unwrap();
    let d = a.until(&ib, "asked", |d| d["pairing"] == "asks").await;
    assert_eq!(d["code"], code);
    a.core.answer(&ib, &code, true).unwrap();
    b.until(&ia, "asked", |d| d["pairing"] == "asks").await;
    b.core.answer(&ia, &code, true).unwrap();
    b.until(&ia, "paired", |d| d["paired"] == true).await;
    b.core.send_file(&ia, &f, &tx).await.unwrap();
    assert_eq!(*rx.borrow(), 5);
    assert_eq!(a.file("été.txt").await, b"hello");
    assert!(b.core.send_file(&ia, b.dir.path(), &tx).await.is_err());
    a.core.unpair(&ib).unwrap();
    b.until(&ia, "unpaired", |d| d["paired"] == false).await;
}

/// Both called at once, and each took the connection for its own call.
#[tokio::test]
async fn bluetooth_calls_that_cross_still_connect() {
    let (a, b) = (pc("a", vec![]).await, pc("b", vec![]).await);
    let (x, y) = tokio::io::duplex(990);
    let (ca, cb) = (a.core.clone(), b.core.clone());
    tokio::spawn(async move { rfcomm::greet(&ca, x, "B".into(), true).await });
    tokio::spawn(async move { rfcomm::greet(&cb, y, "A".into(), true).await });
    a.until(&b.core.me.id, "here", |d| !d.is_null()).await;
}

fn bluetooth_link(a: &Pc, b: &Pc, address_of_b: &str) {
    let (x, y) = tokio::io::duplex(990);
    let (ca, cb, addr) = (a.core.clone(), b.core.clone(), address_of_b.to_string());
    tokio::spawn(async move { rfcomm::greet(&ca, x, addr, true).await });
    tokio::spawn(async move { rfcomm::greet(&cb, y, "PC".into(), false).await });
}

#[tokio::test]
async fn bluetooth_pairs_and_carries_files() {
    let (a, b) = (pc("a", vec![]).await, pc("b", vec![]).await);
    let (ia, ib) = (a.core.me.id.clone(), b.core.me.id.clone());
    bluetooth_link(&a, &b, "11:22");
    a.until(&ib, "here", |d| d["not_paired_over"] == json!(["bluetooth"])).await;
    b.until(&ia, "here", |d| d["not_paired_over"] == json!(["bluetooth"])).await;
    let code = a.core.ask(&ib).await.unwrap();
    b.until(&ia, "asked", |d| d["pairing"] == "asks").await;
    b.core.answer(&ia, &code, true).unwrap();
    a.until(&ib, "asked", |d| d["pairing"] == "asks").await;
    a.core.answer(&ib, &code, true).unwrap();
    a.until(&ib, "paired", |d| d["connected"] == json!(["bluetooth"])).await;
    let big: Vec<u8> = (0..400_000u32).map(|i| (i % 249) as u8).collect();
    let f = a.dir.path().join("big.bin");
    std::fs::write(&f, &big).unwrap();
    a.core.send_file(&ib, &f, &watch::channel(0).0).await.unwrap();
    assert!(b.file("big.bin").await == big);
}

/// Over Bluetooth a certificate is shown, not proven. Someone who copied the
/// phone's gets nothing from another address.
#[tokio::test]
async fn a_copied_certificate_is_worth_nothing_over_bluetooth() {
    let (a, b) = (pc("a", vec![]).await, pc("b", vec![]).await);
    let (ia, ib) = (a.core.me.id.clone(), b.core.me.id.clone());
    bluetooth_link(&a, &b, "11:22");
    a.until(&ib, "here", |d| !d.is_null()).await;
    b.until(&ia, "here", |d| !d.is_null()).await;
    let code = a.core.ask(&ib).await.unwrap();
    b.until(&ia, "asked", |d| d["pairing"] == "asks").await;
    b.core.answer(&ia, &code, true).unwrap();
    a.until(&ib, "asked", |d| d["pairing"] == "asks").await;
    a.core.answer(&ib, &code, true).unwrap();
    a.until(&ib, "paired", |d| d["connected"] == json!(["bluetooth"])).await;
    // it cannot push the real phone out
    bluetooth_link(&a, &b, "66:66");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(a.device(&ib)["not_paired_over"], json!([]));
    // nor take its place once it is gone
    let c = Core::new(config(a.dir.path(), "a", 0, vec![])).unwrap();
    let c = Pc { core: c, dir: tempfile::tempdir().unwrap() };
    bluetooth_link(&c, &b, "66:66");
    let d = c.until(&ib, "here", |d| d["not_paired_over"] == json!(["bluetooth"])).await;
    assert_eq!((&d["connected"], &d["paired"]), (&json!([]), &json!(true)));
    let f = a.dir.path().join("secret");
    std::fs::write(&f, "x").unwrap();
    assert!(c.core.send_file(&ib, &f, &watch::channel(0).0).await.is_err());
}

#[tokio::test]
async fn notifications_come_and_go() {
    let pc = pc("pc", vec![]).await;
    let mut jobs = pc.core.take_jobs().unwrap();
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    let note = json!({ "id": "0|chat|7", "appName": "Chat", "title": "Ana", "text": "<b>hi</b>\u{202e}", "isClearable": true, "actions": ["Mark as read", 5] });
    // a stranger shows nothing, copies nothing and opens nothing
    phone.say("kdeconnect.notification", note.clone()).await;
    phone.say("kdeconnect.share.request", json!({ "url": "https://toren.org" })).await;
    phone.say("kdeconnect.clipboard", json!({ "content": "x" })).await;
    for _ in 0..3 {
        assert!(!phone.hear().await.flag("pair"));
    }
    assert!(jobs.try_recv().is_err());
    phone.pair(&pc).await;
    assert!(matches!(job(&mut jobs).await, Job::Pair { .. }));

    phone.say("kdeconnect.notification", note.clone()).await;
    let Job::Phone(n) = job(&mut jobs).await else { panic!() };
    assert_eq!((n.app.as_str(), n.title.as_str(), n.text.as_str(), n.clearable), ("Chat", "Ana", "<b>hi</b>", true));
    assert_eq!(n.buttons, ["Mark as read"]);
    pc.core.press(&me.id, &n.key, &n.buttons[0]);
    let p = phone.hear().await;
    assert_eq!((p.kind.as_str(), p.text("key"), p.text("action")), ("kdeconnect.notification.action", Some("0|chat|7"), Some("Mark as read")));
    pc.core.dismiss(&me.id, &n.key);
    let p = phone.hear().await;
    assert_eq!((p.kind.as_str(), p.text("cancel")), ("kdeconnect.notification.request", Some("0|chat|7")));
    phone.say("kdeconnect.notification", json!({ "id": "0|chat|7", "isCancel": true })).await;
    assert_eq!(job(&mut jobs).await, Job::Drop { id: me.id.clone(), key: "0|chat|7".into() });

    // switched off, and remembered
    pc.core.allow(&me.id, "notifications", false).unwrap();
    phone.say("kdeconnect.notification", note).await;
    phone.say("kdeconnect.ping", json!({})).await;
    assert!(matches!(job(&mut jobs).await, Job::Say { .. }));
    assert_eq!(Core::new(config(pc.dir.path(), "pc", 0, vec![])).unwrap().list()[0]["notifications"], false);
}

#[tokio::test]
async fn links_text_and_the_clipboard() {
    let pc = pc("pc", vec![]).await;
    let mut jobs = pc.core.take_jobs().unwrap();
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.pair(&pc).await;
    job(&mut jobs).await;
    // only web links open
    phone.say("kdeconnect.share.request", json!({ "url": "file:///etc/passwd" })).await;
    phone.say("kdeconnect.share.request", json!({ "url": "https://toren.org/a" })).await;
    assert_eq!(job(&mut jobs).await, Job::Open("https://toren.org/a".into()));
    phone.say("kdeconnect.share.request", json!({ "text": "a note" })).await;
    assert_eq!(job(&mut jobs).await, Job::Copy("a note".into()));
    assert!(matches!(job(&mut jobs).await, Job::Say { .. }));

    // the clipboard is private until it is switched on, both ways
    assert!(!pc.core.shares_clipboard());
    pc.core.clipboard_watched();
    phone.say("kdeconnect.clipboard", json!({ "content": "early" })).await;
    phone.say("kdeconnect.ping", json!({})).await;
    assert!(matches!(job(&mut jobs).await, Job::Say { .. }), "it was copied");
    pc.core.copied("before the switch");
    pc.core.allow(&me.id, "clipboard", true).unwrap();
    assert!(pc.core.shares_clipboard());
    // what was there before the watcher started is old
    pc.core.copied("old");
    tokio::time::sleep(Duration::from_millis(1050)).await;
    pc.core.copied("from the pc");
    let p = phone.hear().await;
    assert_eq!((p.kind.as_str(), p.text("content")), ("kdeconnect.clipboard", Some("from the pc")));
    // what the phone sends does not go back to it
    phone.say("kdeconnect.clipboard", json!({ "content": "from the phone" })).await;
    assert_eq!(job(&mut jobs).await, Job::Copy("from the phone".into()));
    pc.core.copied("from the phone");
    pc.core.copied("next");
    assert_eq!(phone.hear().await.text("content"), Some("next"));
}

#[tokio::test]
async fn low_battery_is_told_once_and_the_signal_is_shown() {
    let pc = pc("pc", vec![]).await;
    let mut jobs = pc.core.take_jobs().unwrap();
    let me = Me::create("Phone").unwrap();
    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.pair(&pc).await;
    job(&mut jobs).await;
    for (charge, charging) in [(16, false), (15, false), (14, false), (14, true), (15, false)] {
        phone.say("kdeconnect.battery", json!({ "currentCharge": charge, "isCharging": charging })).await;
    }
    let card = json!({ "networkType": "5G", "signalStrength": 9, "name": "Net" });
    phone.say("kdeconnect.connectivity_report", json!({ "signalStrengths": { "6": card } })).await;
    let d = pc.until(&me.id, "signal", |d| d["signal"].as_array().is_some_and(|s| !s.is_empty())).await;
    assert_eq!(d["signal"], json!([{ "name": "Net", "kind": "5G", "bars": 4 }]));
    // once at 15, and once more after it was charged in between
    for _ in 0..2 {
        assert!(matches!(job(&mut jobs).await, Job::Say { .. }));
    }
    assert!(jobs.try_recv().is_err());
}

#[tokio::test]
async fn a_scanned_code_pairs_once_without_questions() {
    let pc = pc("pc", vec![]).await;
    let me = Me::create("Phone").unwrap();
    let offer = pc.core.invite().unwrap();
    let time = now().as_secs() as i64;
    let ask = |secret: &[u8], cert: &[u8]| json!({ "pair": true, "timestamp": time, "proof": invite::proof(secret, cert, &pc.core.me.cert, time) });

    // someone who did not see the code is turned away while it is shown
    let other = Me::create("Other").unwrap();
    let mut stranger = Phone::connect(&other, &pc).await.unwrap();
    stranger.say("kdeconnect.pair", ask(&[7; 16], &other.cert)).await;
    assert!(!stranger.hear().await.flag("pair"));
    assert_eq!((&pc.device(&other.id)["paired"], &pc.device(&other.id)["pairing"]), (&json!(false), &json!(null)));
    // and a proof made for another phone does not help
    let third = Me::create("Third").unwrap();
    let mut thief = Phone::connect(&third, &pc).await.unwrap();
    thief.say("kdeconnect.pair", ask(&offer.secret, &me.cert)).await;
    assert!(!thief.hear().await.flag("pair"));
    assert_eq!(pc.device(&third.id)["paired"], false);

    let mut phone = Phone::connect(&me, &pc).await.unwrap();
    phone.say("kdeconnect.pair", ask(&offer.secret, &me.cert)).await;
    let yes = phone.hear().await;
    assert!(yes.flag("pair") && yes.number("timestamp").is_none());
    assert_eq!(pc.until(&me.id, "paired", |d| d["paired"] == true).await["pairing"], json!(null));
    assert_eq!(offer.used.await.unwrap(), "Phone");

    // the code is used up
    let late = Me::create("Late").unwrap();
    let mut phone = Phone::connect(&late, &pc).await.unwrap();
    phone.say("kdeconnect.pair", ask(&offer.secret, &late.cert)).await;
    assert_eq!(pc.until(&late.id, "asked", |d| d["pairing"] == "asks").await["paired"], false);
    // and one that was taken off the screen does not work either
    let gone = pc.core.invite().unwrap();
    pc.core.end_invite(&gone.secret);
    assert!(gone.used.await.is_err());
}
