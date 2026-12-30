//! The engine of Toren Connect inside the phone apps.
//!
//! The apps draw the screens and talk to the phone; everything about devices,
//! keys, pairing and files is the same code the computer runs. It is a small
//! bridge: the app asks with one JSON object and gets one back, and a thread
//! of the app waits for what happens.

mod bridge;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use std::fs::File;
use std::net::Ipv4Addr;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use toren_connect::core::Core;
use toren_connect::invite::Scanned;
use toren_connect::jobs::{Job, web_link};
use toren_connect::packet::{self, Packet};
use toren_connect::tls::Role;
use toren_connect::{Config, PORT, lan, rfcomm};

pub struct Phone {
    rt: Runtime,
    pub core: Arc<Core>,
    events: Mutex<mpsc::Receiver<Value>>,
    tell: mpsc::Sender<Value>,
    /// The computer this app was made for. It talks to no other.
    made_for: Option<String>,
}

impl Phone {
    /// `cfg` has the folders `data` and `downloads`, and the `name` to show.
    pub fn start(cfg: &Value) -> Result<Phone> {
        Self::with(cfg, Ipv4Addr::UNSPECIFIED, PORT, true)
    }

    pub fn with(cfg: &Value, bind: Ipv4Addr, udp_port: u16, broadcast: bool) -> Result<Phone> {
        let text = |k: &str| cfg[k].as_str().filter(|t| !t.is_empty()).with_context(|| format!("no {k}"));
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let data = Path::new(text("data")?);
        let core = Core::new(Config {
            data: data.into(),
            downloads: text("downloads")?.into(),
            socket: data.join("unused"),
            name: packet::clean_name(text("name")?).unwrap_or_else(|| "Phone".into()),
            bind,
            udp_port,
            announce: vec![],
            broadcast,
            bluetooth: false,
            notify: true,
            codes: false,
            phone: true,
        })?;
        // how new this app is; the computer says when it has a newer one
        let version = cfg["version"].as_u64();
        let (tell, events) = mpsc::channel(256);
        rt.block_on(lan::start(&core))?;
        let mut jobs = core.take_jobs().context("started twice")?;
        let (c, t) = (core.clone(), tell.clone());
        rt.spawn(async move {
            let mut changes = c.changes();
            let mut known = std::collections::HashSet::new();
            loop {
                let v = tokio::select! {
                    r = changes.changed() => {
                        if r.is_err() {
                            return;
                        }
                        changes.borrow_and_update();
                        let here = c.connected();
                        for id in here.difference(&known) {
                            c.ask_media(id);
                            if let Some(v) = version {
                                let _ = c.send(id, packet::APP, json!({ "version": v }));
                            }
                        }
                        known = here;
                        json!({ "event": "devices", "devices": c.list() })
                    }
                    j = jobs.recv() => match j {
                        Some(j) => event(j),
                        None => return,
                    },
                };
                if t.send(v).await.is_err() {
                    return;
                }
            }
        });
        Ok(Phone { rt, core, events: Mutex::new(events), tell, made_for: cfg["computer"].as_str().map(|l| l.trim().to_string()) })
    }

    /// Wait for the next thing that happens. None when nothing did for a while.
    pub fn next(&self, wait: Duration) -> Option<Value> {
        let mut e = self.events.lock().unwrap_or_else(|e| e.into_inner());
        self.rt.block_on(async { tokio::time::timeout(wait, e.recv()).await.ok().flatten() })
    }

    pub fn ask(&self, q: &Value) -> Value {
        self.answer(q).unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
    }

    fn answer(&self, q: &Value) -> Result<Value> {
        let text = |k: &str| q[k].as_str().unwrap_or_default();
        let (id, core) = (text("id"), &self.core);
        match text("do") {
            "list" => return Ok(json!({ "devices": core.list() })),
            "look" => self.rt.block_on(lan::announce(core)),
            // the newer app comes as an event
            "update" => core.ask_app(id)?,
            "unpair" => core.unpair(id)?,
            "allow" => core.allow(id, text("what"), q["on"] == true)?,
            // look at a code before asking the person
            "read" => {
                self.check(text("link"))?;
                let s = Scanned::read(text("link")).context("this is not a complete code")?;
                return Ok(json!({ "id": s.id, "name": s.name, "radio": s.radio }));
            }
            // takes up to 40 seconds
            "scan" => {
                self.check(text("link"))?;
                let s = Scanned::read(text("link")).context("this is not a complete code")?;
                self.rt.block_on(core.scan(&s))?;
            }
            "share" => match text("text") {
                "" => bail!("nothing to send"),
                t if web_link(t) => core.send(id, packet::SHARE, json!({ "url": t.trim() }))?,
                t => core.send(id, packet::SHARE, json!({ "text": t }))?,
            },
            "send" => core.send(id, text("type"), q["body"].clone())?,
            "note" => self.note(id, q)?,
            other => bail!("unknown request {other:?}"),
        }
        Ok(json!({}))
    }

    fn check(&self, link: &str) -> Result<()> {
        match &self.made_for {
            Some(own) if own != link => bail!("this app was made for another computer. Get one from the computer you want to connect"),
            _ => Ok(()),
        }
    }

    /// A notification of the phone, with its icon if the computer needs it.
    fn note(&self, id: &str, q: &Value) -> Result<()> {
        let icon = q["icon"].as_str().and_then(|i| B64.decode(i).ok()).filter(|i| !i.is_empty());
        let Some(icon) = icon else { return self.core.send(id, packet::NOTE, q["body"].clone()) };
        let (core, id, p) = (self.core.clone(), id.to_string(), Packet::new(packet::NOTE, q["body"].clone()));
        self.rt.spawn(async move {
            let n = icon.len() as u64;
            // the computer may have the icon already and not fetch it
            let _ = core.send_with(&id, p, &icon[..], n, &watch::channel(0).0).await;
        });
        Ok(())
    }

    /// Send an open file. Returns when the computer has it.
    pub fn send_file(&self, id: &str, file: File, name: &str, size: u64) -> Result<()> {
        if size == 0 {
            bail!("the file is empty");
        }
        let p = Packet::new(packet::SHARE, json!({ "filename": name, "numberOfFiles": 1, "totalPayloadSize": size }));
        self.rt.block_on(async {
            let (tx, mut rx) = watch::channel(0u64);
            let send = self.core.send_with(id, p, tokio::fs::File::from_std(file), size, &tx);
            tokio::pin!(send);
            loop {
                tokio::select! {
                    r = &mut send => return r,
                    () = tokio::time::sleep(Duration::from_millis(200)) => {
                        if rx.has_changed().unwrap_or(false) {
                            let n = *rx.borrow_and_update();
                            let _ = self.tell.try_send(json!({ "event": "progress", "id": id, "name": name, "sent": n, "size": size }));
                        }
                    }
                }
            }
        })
    }

    /// Become a screen of the computer. What the end returned here gives and
    /// takes is in pc/src/screen.rs. Closing it ends that.
    pub fn screen(&self, id: &str, size: &Value) -> Result<OwnedFd> {
        let mut far = self.rt.block_on(self.core.ask_screen(id, size.clone()))?;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let _inside = self.rt.enter();
        let mut ours = tokio::net::UnixStream::from_std(ours)?;
        self.rt.spawn(async move {
            let _ = tokio::io::copy_bidirectional_with_sizes(&mut far, &mut ours, 64 * 1024, 1024).await;
        });
        Ok(theirs.into())
    }

    /// The app connected to a computer over Bluetooth. It copies bytes between
    /// that connection and the end returned here.
    pub fn bluetooth(&self, address: &str) -> Result<OwnedFd> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let (core, address) = (self.core.clone(), address.to_string());
        self.rt.spawn(async move {
            let r = async { rfcomm::greet_safe(&core, tokio::net::UnixStream::from_std(ours)?, address, Role::Client).await };
            if let Err(e) = r.await {
                eprintln!("bluetooth: {e:#}");
            }
        });
        Ok(theirs.into())
    }
}

fn event(j: Job) -> Value {
    match j {
        Job::Say { title, text } => json!({ "event": "say", "title": title, "text": text }),
        Job::File { from, path } => json!({ "event": "file", "from": from, "path": path }),
        Job::App(Ok(path)) => json!({ "event": "app", "path": path }),
        Job::App(Err(e)) => json!({ "event": "app", "error": e }),
        Job::Copy(t) => json!({ "event": "copy", "text": t }),
        Job::Open(l) => json!({ "event": "open", "link": l }),
        Job::Message { id, name, kind, body } => json!({ "event": "message", "id": id, "name": name, "type": kind, "body": body }),
        // only computers get these
        Job::Pair { .. } | Job::Touch { .. } | Job::Phone(_) | Job::Drop { .. } => json!({ "event": "none" }),
    }
}
