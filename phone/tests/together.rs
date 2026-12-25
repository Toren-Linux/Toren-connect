//! The phone's half and the computer's half, together.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::mpsc;
use toren_connect::core::Core;
use toren_connect::jobs::Job;
use toren_connect::tls::Role;
use toren_connect::make::Ticket;
use toren_connect::{Config, invite, lan, rfcomm};
use toren_phone::Phone;

struct Pc {
    rt: tokio::runtime::Runtime,
    core: Arc<Core>,
    jobs: mpsc::Receiver<Job>,
    dir: TempDir,
}

fn pc() -> Pc {
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = Core::new(Config {
        data: dir.path().join("data"),
        downloads: dir.path().join("Downloads"),
        socket: dir.path().join("socket"),
        name: "Desk".into(),
        bind: Ipv4Addr::LOCALHOST,
        udp_port: 0,
        announce: vec![],
        broadcast: false,
        bluetooth: false,
        notify: true,
        codes: false,
        phone: false,
    })
    .unwrap();
    rt.block_on(lan::start(&core)).unwrap();
    let jobs = core.take_jobs().unwrap();
    Pc { rt, core, jobs, dir }
}

fn phone() -> (Phone, TempDir) {
    app(None)
}

/// The app; or one that a computer made, with what is inside it.
fn app(computer: Option<&str>) -> (Phone, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = json!({ "data": dir.path().join("data"), "downloads": dir.path().join("in"), "name": "Pocket", "computer": computer, "version": 5 });
    (Phone::with(&cfg, Ipv4Addr::LOCALHOST, 0, false).unwrap(), dir)
}

/// What the app does with a Bluetooth connection: copy bytes both ways.
fn bluetooth(phone: &Phone, pc: &Pc) {
    let end = std::os::unix::net::UnixStream::from(phone.bluetooth("AA:BB:CC:00:11:22").unwrap());
    let (air, other) = std::os::unix::net::UnixStream::pair().unwrap();
    for (mut from, mut to) in [(end.try_clone().unwrap(), air.try_clone().unwrap()), (air, end)] {
        std::thread::spawn(move || {
            let mut b = [0; 990];
            while let Ok(n @ 1..) = from.read(&mut b) {
                if to.write_all(&b[..n]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Both);
        });
    }
    other.set_nonblocking(true).unwrap();
    let core = pc.core.clone();
    pc.rt.spawn(async move { rfcomm::greet_safe(&core, tokio::net::UnixStream::from_std(other).unwrap(), "PHONE".into(), Role::Server).await });
}

/// The connection comes up a moment after the scan began, as in the app: until
/// then the phone turns everyone away.
fn scan(phone: &Phone, pc: &Pc, link: &str) -> Value {
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            bluetooth(phone, pc);
        });
        phone.ask(&json!({ "do": "scan", "link": link }))
    })
}

impl Pc {
    fn job(&mut self) -> Job {
        loop {
            let j = self.rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), self.jobs.recv()).await }).expect("nothing happened").unwrap();
            // the phone asks what plays here as soon as it is connected
            if !matches!(&j, Job::Message { kind, .. } if kind == "kdeconnect.mpris.request" || kind == "kdeconnect.systemvolume.request") {
                return j;
            }
        }
    }
    fn phone(&self) -> Value {
        self.core.list()[0].clone()
    }
}

fn event(p: &Phone, what: &str) -> Value {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Some(v) = p.next(Duration::from_secs(5))
            && v["event"] == what
        {
            return v;
        }
    }
    panic!("no {what}");
}

/// Scan the code with only Bluetooth between them, and use everything.
#[test]
fn scanning_connects_over_bluetooth() {
    let mut pc = pc();
    let (phone, dir) = phone();
    pc.core.set_radio(Some("AA:BB:CC:00:11:22".into()));
    let offer = pc.core.invite().unwrap();
    let id = pc.core.me.id.clone();
    let seen = phone.ask(&json!({ "do": "read", "link": offer.link }));
    assert_eq!((&seen["name"], &seen["radio"]), (&json!("Desk"), &json!("AA:BB:CC:00:11:22")));
    assert_eq!(scan(&phone, &pc, &offer.link), json!({}));
    assert_eq!((&pc.phone()["paired"], &pc.phone()["connected"], &pc.phone()["kind"]), (&json!(true), &json!(["bluetooth"]), &json!("phone")));
    // it knows where to find the computer next time
    assert_eq!(phone.ask(&json!({ "do": "list" }))["devices"][0]["radio"], "AA:BB:CC:00:11:22");
    // the computer never asked anyone
    let ask = |q: Value| assert_eq!(phone.ask(&q), json!({}), "{q}");

    ask(json!({ "do": "share", "id": id, "text": "https://toren.org" }));
    assert_eq!(pc.job(), Job::Open("https://toren.org".into()));
    let body = json!({ "id": "k", "appName": "Chat", "title": "Ana", "text": "hi", "payloadHash": "0123456789abcdef" });
    ask(json!({ "do": "note", "id": id, "body": body, "icon": "iVBORw0KGgo=" }));
    let Job::Phone(n) = pc.job() else { panic!() };
    let f = n.fetch.expect("it brings its icon");
    let mut icon = vec![];
    pc.rt.block_on(async { tokio::io::AsyncReadExt::read_to_end(&mut pc.core.payload(&f.cert, &f.route, &f.packet).await.unwrap(), &mut icon).await }).unwrap();
    assert_eq!(icon, b"\x89PNG\r\n\x1a\n");
    ask(json!({ "do": "send", "id": id, "type": "kdeconnect.telephony", "body": { "event": "ringing" } }));
    let Job::Message { kind, body, .. } = pc.job() else { panic!() };
    assert_eq!((kind.as_str(), &body["event"]), ("kdeconnect.telephony", &json!("ringing")));
    // the slideshow keys are off until the person wants them
    ask(json!({ "do": "send", "id": id, "type": "kdeconnect.mousepad.request", "body": { "specialKey": 9 } }));

    let big: Vec<u8> = (0..500_000u32).map(|i| (i % 241) as u8).collect();
    std::fs::write(dir.path().join("x"), &big).unwrap();
    phone.send_file(&id, std::fs::File::open(dir.path().join("x")).unwrap(), "photo.jpg", big.len() as u64).unwrap();
    let Job::File { path, .. } = pc.job() else { panic!("the key was not ignored") };
    assert!(std::fs::read(path).unwrap() == big);

    // and back
    pc.core.send(&phone.core.me.id, "kdeconnect.findmyphone.request", json!({})).unwrap();
    assert_eq!(event(&phone, "message")["type"], "kdeconnect.findmyphone.request");
    let f = pc.dir.path().join("back.bin");
    std::fs::write(&f, &big).unwrap();
    pc.rt.block_on(pc.core.send_file(&phone.core.me.id, &f, &tokio::sync::watch::channel(0).0)).unwrap();
    let got = event(&phone, "file");
    assert!(std::fs::read(got["path"].as_str().unwrap()).unwrap() == big);
}

#[test]
fn a_code_of_another_computer_does_not_connect() {
    let (real, fake) = (pc(), pc());
    let (phone, _dir) = phone();
    let offer = real.core.invite().unwrap();
    // the fake one answers with the id of the real one, but has another key
    let link = offer.link.replace(&real.core.me.id, &fake.core.me.id);
    let r = scan(&phone, &fake, &link);
    assert_eq!(r["error"], "another device answered with a different key");
    assert_ne!(phone.ask(&json!({ "do": "list" }))["devices"][0]["paired"], true);
    // nor can a computer ask a phone that is not scanning
    for q in ["pair", "answer"] {
        assert!(phone.ask(&json!({ "do": q, "id": fake.core.me.id, "yes": true }))["error"].is_string());
    }
    // the right computer, but the code was already taken off its screen
    let gone = real.core.invite().unwrap();
    real.core.end_invite(&gone.secret);
    let link = gone.link.clone();
    std::thread::scope(|s| {
        let h = s.spawn(|| scan(&phone, &real, &link));
        let id = phone.core.me.id.clone();
        for _ in 0..100 {
            let d = real.phone();
            if d["pairing"] == "asks" {
                real.core.answer(&id, d["code"].as_str().unwrap(), false).unwrap();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(h.join().unwrap()["error"], "the computer did not accept the code");
    });
}

impl Pc {
    /// What is inside an app that this computer makes now.
    fn note(&self) -> String {
        invite::link(&self.core.me, &[], None, &Ticket::issue(&self.core.cfg.data).unwrap()) + "&t=app"
    }
    /// Open the app; the person at the computer answers, if they are asked.
    fn open(&self, phone: &Phone, link: &str, yes: bool) -> (Value, bool) {
        std::thread::scope(|s| {
            let h = s.spawn(|| scan(phone, self, link));
            let id = &phone.core.me.id;
            let mut asked = false;
            while !h.is_finished() {
                let d = self.core.list().as_array().unwrap().iter().find(|d| d["id"] == **id && d["pairing"] == "asks").cloned();
                if let Some(d) = d
                    && !asked
                {
                    let code = d["code"].as_str().unwrap();
                    assert_eq!(d["paired"], false, "not before somebody said yes");
                    assert_eq!(phone.core.list()[0]["code"], code, "both show the same code");
                    self.core.answer(id, code, yes).unwrap();
                    asked = true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            (h.join().unwrap(), asked)
        })
    }
}

/// The app is made by one computer, for one phone, until it is revoked.
#[test]
fn an_app_belongs_to_the_computer_that_made_it() {
    const REFUSED: &str = "the computer did not accept the code";
    let (pc, other) = (pc(), pc());
    let link = pc.note();
    let (mine, _a) = app(Some(&link));
    // it looks at no other computer
    for q in ["read", "scan"] {
        let e = mine.ask(&json!({ "do": q, "link": other.note() }));
        assert!(e["error"].as_str().unwrap().starts_with("this app was made for another computer"), "{e}");
    }
    assert_eq!(pc.open(&mine, &link, true), (json!({}), true));
    assert_eq!(pc.phone()["paired"], true);
    // and its screen heard of the code, not only who looked it up
    let shown = std::iter::from_fn(|| mine.next(Duration::from_millis(200))).any(|e| e["devices"][0]["code"].is_string());
    assert!(shown, "the app was not told the code");

    // a copy of the app on another phone comes too late, and nobody is asked
    let (copy, _b) = app(Some(&link));
    assert_eq!(pc.open(&copy, &link, true), (json!({ "error": REFUSED }), false));

    // revoked: the app is worth nothing, also once a new one was made
    pc.core.unpair(&mine.core.me.id).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(mine.core.list().as_array().unwrap().iter().all(|d| d["paired"] == false), "the phone knows");
    assert!(!pc.open(&mine, &link, true).1);
    let new = pc.note();
    assert_ne!(new, link);
    assert_eq!(pc.open(&mine, &link, true), (json!({ "error": REFUSED }), false));

    // switching phones off forgets every one, and the app that waits for a phone
    let off = pc.note();
    pc.core.forget_all().unwrap();
    assert!(pc.core.list().as_array().unwrap().iter().all(|d| d["paired"] == false));
    assert!(Ticket::read(&pc.core.cfg.data).is_none());
    let (late, _e) = app(Some(&off));
    assert_eq!(pc.open(&late, &off, true), (json!({ "error": REFUSED }), false));
    let new = pc.note();
    assert_ne!(new, off);

    // the new one works, unless the person says no: then it is used up too
    let (next, _c) = app(Some(&new));
    assert_eq!(pc.open(&next, &new, false), (json!({ "error": REFUSED }), true));
    assert!(!pc.open(&next, &new, true).1);
    let last = pc.note();
    let (last_app, _d) = app(Some(&last));
    assert_eq!(pc.open(&last_app, &last, true), (json!({}), true));
    pc.core.forget_all().unwrap();
    assert_eq!(pc.core.list().as_array().unwrap().iter().filter(|d| d["paired"] == true).count(), 0, "a connected one too");
}

/// An app file that is as small as it gets: one empty file, with this name.
fn base(name: &str) -> Vec<u8> {
    let n = [name.len() as u8, 0, 0, 0];
    let about = [&[10u8, 0, 0, 0, 0, 0, 0, 0, 0x21, 0][..], &[0; 12], &n].concat();
    let files = [&b"PK\x03\x04"[..], &about, name.as_bytes()].concat();
    let list = [&b"PK\x01\x02"[..], &[10, 0], &about, &[0; 14], name.as_bytes()].concat();
    let end = [&b"PK\x05\x06"[..], &[0; 4], &[1, 0, 1, 0], &(list.len() as u32).to_le_bytes(), &(files.len() as u32).to_le_bytes(), &[0, 0]].concat();
    [files, list, end].concat()
}

/// A paired phone hears of a newer app and gets it from its computer.
#[test]
fn the_computer_brings_a_newer_app() {
    let pc = pc();
    let link = pc.note();
    let (phone, _d) = app(Some(&link));
    assert_eq!(pc.open(&phone, &link, true), (json!({}), true));
    let (id, me) = (pc.core.me.id.clone(), phone.core.me.id.clone());
    let is = |n: u64| std::fs::write(pc.core.cfg.data.join("toren-connect.apk"), base(&format!("assets/version-{n}"))).unwrap();
    // newer than any that is installed on the machine of the test
    is(4_000_000);
    pc.rt.block_on(pc.core.offer_apps());
    let e = event(&phone, "message");
    assert_eq!((&e["type"], &e["body"]["newest"]), (&json!("toren.app"), &json!(4_000_000)));

    // nothing is taken that the person did not ask for
    let push = |name: &str| {
        let p = toren_connect::packet::Packet::new("toren.app", json!({ "version": 9 }));
        pc.rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), pc.core.send_with(&me, p, name.as_bytes(), name.len() as u64, &tokio::sync::watch::channel(0).0)).await }).ok();
    };
    push("not asked for");
    assert!(std::iter::from_fn(|| phone.next(Duration::from_millis(300))).all(|e| e["event"] != "app"));

    assert_eq!(phone.ask(&json!({ "do": "update", "id": id })), json!({}));
    let e = event(&phone, "app");
    let got = std::fs::read(e["path"].as_str().unwrap_or_else(|| panic!("{e}"))).unwrap();
    assert_eq!(toren_connect::make::version(&got), 4_000_000);
    // it belongs to the same computer, and lets nobody in
    assert!(got.windows(id.len()).any(|w| w == id.as_bytes()));
    assert!(Ticket::read(&pc.core.cfg.data).is_none());
    assert_eq!(pc.phone()["paired"], true);

    // once: another needs another question
    push("a second one");
    assert!(std::iter::from_fn(|| phone.next(Duration::from_millis(300))).all(|e| e["event"] != "app"));
}
