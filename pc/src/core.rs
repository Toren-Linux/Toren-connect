//! The devices: which are here, which are paired, and what they may do.

use crate::Config;
use crate::identity::{Me, Paired, Store, check_code};
use crate::mux::Mux;
use crate::desktop::{Fetch, Job, Note, plain, web_link};
use crate::invite::{self, Invite, Offer};
use crate::packet::{self, BATTERY, CLIPBOARD, MAX_PAIRED, MAX_UNPAIRED, PAIR, Packet, Peer, SHARE};
use crate::{files, lan};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio::time::timeout;

/// How far apart the clocks may be when pairing, as on the phone.
const CLOCK_DIFFERENCE: i64 = 1800;
/// Strangers that may be connected at once, waiting to pair.
const MAX_STRANGERS: usize = 16;

/// How a device is connected.
#[derive(Clone)]
pub enum Route {
    Wifi(IpAddr),
    Bluetooth(String, Arc<Mux>),
}

impl Route {
    fn name(&self) -> &'static str {
        match self {
            Route::Wifi(_) => "wifi",
            Route::Bluetooth(..) => "bluetooth",
        }
    }
}

struct Link {
    id: u64,
    route: Route,
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<Notify>,
}

struct Pairing {
    /// We asked; otherwise the device did, and the person has to answer.
    ours: bool,
    link: u64,
    code: String,
    /// The device already acts as if we were paired.
    settled: bool,
}

/// How long the other side waits for an answer to its own request.
const PEER_WAITS: Duration = Duration::from_secs(31);

struct Device {
    peer: Peer,
    cert: Vec<u8>,
    links: Vec<Link>,
    pairing: Option<Pairing>,
    battery: Option<(i64, bool)>,
    /// Told the person that it is low.
    warned: bool,
    signal: Vec<Value>,
    note: Option<String>,
    /// When it last asked to pair, and got no answer.
    asked: Option<Instant>,
}

struct State {
    store: Store,
    here: HashMap<String, Device>,
    next: u64,
    /// A QR code on the screen.
    invite: Option<Invite>,
}

impl State {
    /// Wi-Fi proves the key while connecting. Bluetooth does not in this
    /// protocol: a certificate there is only shown, not proven. What Bluetooth
    /// does prove is the address of a phone the computer is bonded with, so
    /// there a device also has to come from the address it was paired from.
    fn trusts(&self, id: &str, cert: &[u8], route: &Route) -> bool {
        self.store.devices.get(id).is_some_and(|p| {
            p.cert == cert
                && match route {
                    Route::Wifi(_) => true,
                    Route::Bluetooth(address, _) => p.bluetooth.as_ref() == Some(address),
                }
        })
    }

    fn trusted_link(&self, id: &str) -> Option<&Link> {
        let d = self.here.get(id)?;
        let mut links: Vec<&Link> = d.links.iter().filter(|l| self.trusts(id, &d.cert, &l.route)).collect();
        links.sort_by_key(|l| l.route.name() != "wifi");
        links.first().copied()
    }
}

pub struct Core {
    pub cfg: Config,
    pub me: Me,
    pub lan: OnceLock<lan::Lan>,
    /// Asks the Bluetooth side to look for phones now.
    pub look: Notify,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
    receiving: Arc<Semaphore>,
    jobs: mpsc::Sender<Job>,
    todo: Mutex<Option<mpsc::Receiver<Job>>>,
    clip: Mutex<Clip>,
}

#[derive(Default)]
struct Clip {
    last: String,
    since: Option<Instant>,
}

impl Core {
    pub fn new(cfg: Config) -> Result<Arc<Core>> {
        let me = Me::load(&cfg.data, &cfg.name)?;
        let store = Store::load(&cfg.data)?;
        let (jobs, todo) = mpsc::channel(256);
        Ok(Arc::new(Core {
            cfg,
            me,
            lan: OnceLock::new(),
            look: Notify::new(),
            state: Mutex::new(State { store, here: HashMap::new(), next: 0, invite: None }),
            changed: watch::channel(0).0,
            receiving: Arc::new(Semaphore::new(16)),
            jobs,
            todo: Mutex::new(Some(todo)),
            clip: Mutex::default(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes whenever a device changes.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn touch(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// The certificate a device must show, if it is paired.
    pub fn expected_cert(&self, id: &str) -> Option<Vec<u8>> {
        self.state().store.devices.get(id).map(|p| p.cert.clone())
    }

    /// A paired device is not connected over Wi-Fi.
    pub fn missing_on_wifi(&self) -> bool {
        let s = self.state();
        s.store.devices.keys().any(|id| s.here.get(id).is_none_or(|d| !d.links.iter().any(|l| l.route.name() == "wifi")))
    }

    pub fn on_bluetooth(&self, address: &str) -> bool {
        let s = self.state();
        s.here.values().flat_map(|d| &d.links).any(|l| matches!(&l.route, Route::Bluetooth(a, _) if a == address))
    }

    pub fn list(&self) -> Value {
        let s = &*self.state();
        let mut out: Vec<Value> = Vec::new();
        let mut ids: Vec<&String> = s.store.devices.keys().chain(s.here.keys().filter(|id| !s.store.devices.contains_key(*id))).collect();
        ids.sort();
        for id in ids {
            let (paired, here) = (s.store.devices.get(id), s.here.get(id));
            let name = here.map(|d| &d.peer.name).or(paired.map(|p| &p.name));
            let kind = here.map(|d| &d.peer.kind).or(paired.map(|p| &p.kind));
            let links = |good: bool| -> Vec<&str> {
                here.into_iter().flat_map(|d| d.links.iter().filter(move |l| s.trusts(id, &d.cert, &l.route) == good)).map(|l| l.route.name()).collect()
            };
            let pairing = here.and_then(|d| d.pairing.as_ref());
            out.push(json!({
                "id": id, "name": name, "kind": kind, "paired": paired.is_some(),
                "connected": links(true), "not_paired_over": links(false),
                "pairing": pairing.map(|p| if p.ours { "waiting" } else { "asks" }),
                "code": pairing.map(|p| &p.code),
                "battery": here.and_then(|d| d.battery).map(|(charge, charging)| json!({ "charge": charge, "charging": charging })),
                "signal": here.map(|d| &d.signal),
                "notifications": paired.map(|p| p.notifications), "clipboard": paired.map(|p| p.clipboard),
                "note": here.and_then(|d| d.note.as_ref()),
            }));
        }
        out.into()
    }

    /// Look after one connection until it ends.
    pub async fn run<S: AsyncRead + AsyncWrite + Send + 'static>(self: &Arc<Self>, peer: Peer, cert: Vec<u8>, route: Route, stream: S) -> Result<()> {
        if peer.protocol < packet::PROTOCOL {
            bail!("{} uses an old version of the protocol; update its app", peer.name);
        }
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
        let stop = Arc::new(Notify::new());
        let id = peer.id.clone();
        let link = {
            let mut s = self.state();
            if s.store.devices.get(&id).is_some_and(|p| p.cert != cert) {
                bail!("{} does not have the key it was paired with", peer.name);
            }
            if s.here.get(&id).is_some_and(|d| d.cert != cert) {
                bail!("another device already uses the id of {}", peer.name);
            }
            let same = s.here.get(&id).and_then(|d| d.links.iter().find(|l| l.route.name() == route.name()));
            if same.is_some_and(|l| s.trusts(&id, &cert, &l.route)) && !s.trusts(&id, &cert, &route) {
                bail!("something else claims to be {}", peer.name);
            }
            let strangers = s.here.keys().filter(|i| !s.store.devices.contains_key(*i)).count();
            if !s.here.contains_key(&id) && !s.store.devices.contains_key(&id) && strangers >= MAX_STRANGERS {
                bail!("too many devices that are not paired");
            }
            s.next += 1;
            let link = s.next;
            if let Some(p) = s.store.devices.get_mut(&id) {
                (p.name, p.kind) = (peer.name.clone(), peer.kind.clone());
            }
            let d = s.here.entry(id.clone()).or_insert_with(|| Device { peer: peer.clone(), cert: cert.clone(), links: vec![], pairing: None, battery: None, warned: false, signal: vec![], note: None, asked: None });
            d.peer = peer.clone();
            // a new connection of the same kind takes the place of the old one
            d.links.retain(|l| {
                let keep = l.route.name() != route.name();
                if !keep {
                    l.stop.notify_one();
                    // Phones reconnect in the middle of pairing. Over Wi-Fi the
                    // new connection proved the same key, so go on there.
                    if let (Route::Wifi(_), Some(p)) = (&route, d.pairing.as_mut().filter(|p| p.link == l.id)) {
                        p.link = link;
                    }
                }
                keep
            });
            d.links.push(Link { id: link, route: route.clone(), tx, stop: stop.clone() });
            link
        };
        eprintln!("{} connected over {}", peer.name, route.name());
        self.touch();

        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let write = async {
            while let Some(line) = rx.recv().await {
                timeout(Duration::from_secs(30), writer.write_all(&line)).await??;
                writer.flush().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let read = async {
            loop {
                let trusted = self.state().trusts(&id, &cert, &route);
                let max = if trusted { MAX_PAIRED } else { MAX_UNPAIRED };
                let Some(line) = packet::read_line(&mut reader, max).await? else { return Ok(()) };
                if line.is_empty() {
                    continue;
                }
                match Packet::parse(&line) {
                    Ok(p) => self.arrived(&peer, &cert, &route, link, p),
                    Err(e) => eprintln!("{}: {e}", peer.name),
                }
            }
        };
        let result = tokio::select! {
            r = read => r,
            r = write => r,
            () = stop.notified() => Ok(()),
        };
        {
            let mut s = self.state();
            let paired = s.store.devices.contains_key(&id);
            if let Some(d) = s.here.get_mut(&id) {
                d.links.retain(|l| l.id != link);
                if d.pairing.as_ref().is_some_and(|p| p.link == link) {
                    d.pairing = None;
                    d.note = Some("The connection was lost while pairing".into());
                }
                if d.links.is_empty() {
                    d.battery = None;
                    d.signal.clear();
                    if !paired {
                        s.here.remove(&id);
                    }
                }
            }
        }
        eprintln!("{} disconnected from {}", peer.name, route.name());
        self.touch();
        result
    }

    fn arrived(self: &Arc<Self>, peer: &Peer, cert: &[u8], route: &Route, link: u64, p: Packet) {
        if p.kind == PAIR {
            if let Err(e) = self.pair_message(peer, link, &p) {
                eprintln!("{}: {e:#}", peer.name);
            }
            self.touch();
            return;
        }
        let mut s = self.state();
        // It sends more than pairing messages, so for the device the pairing is
        // done. If we asked, that is its yes; if it asked, ours is still to come.
        if let Some(p) = s.here.get_mut(&peer.id).and_then(|d| d.pairing.as_mut()).filter(|p| p.link == link) {
            p.settled = true;
            if !p.ours {
                return;
            }
            eprintln!("{} acts as paired (we asked)", peer.name);
            if let Err(e) = self.paired(&mut s, &peer.id, link) {
                eprintln!("{}: {e:#}", peer.name);
            }
        }
        if !s.trusts(&peer.id, cert, route) {
            // Tell a phone that still thinks it is paired. Not when it is paired
            // over Wi-Fi only: that would undo the pairing there.
            if !s.store.devices.contains_key(&peer.id) {
                eprintln!("{} sent {} but is not paired", peer.name, packet::clean_name(&p.kind).unwrap_or_default());
                answer(&s, &peer.id, link, false);
            }
            return;
        }
        match p.kind.as_str() {
            BATTERY => {
                if let (Some(d), Some(charge)) = (s.here.get_mut(&peer.id), p.number("currentCharge")) {
                    let charging = p.flag("isCharging");
                    d.battery = (0..=100).contains(&charge).then_some((charge, charging));
                    let low = d.battery.is_some() && !charging && (charge <= 15 || p.number("thresholdEvent") == Some(1));
                    if low && !d.warned {
                        self.say(&format!("{} is running low", peer.name), &format!("{charge}% battery left"));
                    }
                    d.warned = low || (d.warned && !charging && charge <= 20);
                }
                drop(s);
                self.touch();
            }
            SHARE if p.text("filename").is_some() && !p.transfer.is_empty() => {
                drop(s);
                let Ok(permit) = self.receiving.clone().try_acquire_owned() else {
                    eprintln!("{} sends too many files at once", peer.name);
                    return;
                };
                let (core, peer, cert, route) = (self.clone(), peer.clone(), cert.to_vec(), route.clone());
                tokio::spawn(async move {
                    let name = files::clean_file_name(p.text("filename").unwrap_or_default());
                    match core.receive(&cert, &route, &p).await {
                        Ok(path) => {
                            eprintln!("received {} from {}", path.display(), peer.name);
                            core.job(Job::File { from: peer.name, path });
                        }
                        Err(e) => {
                            eprintln!("{name} from {} failed: {e:#}", peer.name);
                            core.say(&format!("A file from {} did not arrive", peer.name), &name);
                        }
                    }
                    drop(permit);
                });
            }
            SHARE => {
                drop(s);
                if let Some(url) = p.text("url").filter(|u| web_link(u)) {
                    eprintln!("a link from {}", peer.name);
                    self.job(Job::Open(url.into()));
                } else if let Some(text) = p.text("text").filter(|t| !t.is_empty()) {
                    // sent on purpose, so it does not need the clipboard switch
                    self.copy_here(text);
                    self.say(&format!("Text from {}", peer.name), "It is on the clipboard.");
                }
            }
            CLIPBOARD => {
                let allowed = s.store.devices.get(&peer.id).is_some_and(|p| p.clipboard);
                drop(s);
                if let Some(text) = p.text("content").filter(|t| allowed && !t.is_empty()) {
                    self.copy_here(text);
                }
            }
            packet::PING => {
                drop(s);
                self.say(&format!("Ping from {}", peer.name), &plain(p.text("message").unwrap_or("The connection works."), 200));
            }
            packet::SIGNAL => {
                if let Some(d) = s.here.get_mut(&peer.id) {
                    let cards = p.body.get("signalStrengths").and_then(Value::as_object);
                    d.signal = cards.into_iter().flatten().take(4).map(|(_, c)| signal(c)).collect();
                }
                drop(s);
                self.touch();
            }
            packet::NOTE => {
                let allowed = s.store.devices.get(&peer.id).is_some_and(|p| p.notifications);
                drop(s);
                let Some(key) = p.text("id").filter(|k| !k.is_empty() && k.len() < 1000).map(String::from) else { return };
                if p.flag("isCancel") {
                    self.job(Job::Drop { id: peer.id.clone(), key });
                } else if allowed {
                    self.job(Job::Phone(Box::new(phone_note(peer, cert, route, key, p))));
                }
            }
            _ => {}
        }
    }

    async fn receive(&self, cert: &[u8], route: &Route, p: &Packet) -> Result<std::path::PathBuf> {
        let (size, name) = (p.payload_size.unwrap_or(-1), p.text("filename").unwrap_or_default());
        let mut s = self.payload(cert, route, p).await?;
        files::receive(&mut s, size, &self.cfg.downloads, name).await
    }

    /// The bytes that belong to a message.
    pub async fn payload(&self, cert: &[u8], route: &Route, p: &Packet) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        match route {
            Route::Wifi(ip) => {
                let port = p.transfer.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p >= 1024).context("no port to fetch it from")?;
                Ok(Box::new(lan::fetch(&self.me, *ip, port, cert).await?))
            }
            Route::Bluetooth(_, mux) => {
                let uuid = p.transfer.get("uuid").and_then(Value::as_str).and_then(crate::mux::parse_uuid).context("no channel to fetch it from")?;
                Ok(Box::new(mux.take(uuid).context("the channel is not open")?))
            }
        }
    }

    fn pair_message(self: &Arc<Self>, peer: &Peer, link: u64, p: &Packet) -> Result<()> {
        let mut s = self.state();
        let d = s.here.get(&peer.id).context("gone")?;
        let l = d.links.iter().find(|l| l.id == link).context("gone")?;
        let trusted = s.trusts(&peer.id, &d.cert, &l.route);
        let same = d.pairing.as_ref().filter(|p| p.link == link).map(|p| p.ours);
        let state = match same {
            Some(true) => "we asked",
            Some(false) => "it asked",
            None if trusted => "paired",
            None => "not paired",
        };
        let says = match (p.flag("pair"), p.number("timestamp").is_some()) {
            (true, true) => "asks to pair",
            (true, false) => "says yes",
            _ => "says no",
        };
        eprintln!("{} {says} ({state})", peer.name);
        if !p.flag("pair") {
            if same.is_some() {
                self.end_pairing(&mut s, &peer.id, "The device said no");
            } else if trusted {
                s.store.devices.remove(&peer.id);
                s.store.save()?;
                self.end_pairing(&mut s, &peer.id, "The device ended the pairing");
            }
            return Ok(());
        }
        // It scanned our QR code and proves it. Only over Wi-Fi, where it has
        // also proven its key.
        if let (Some(proof), Some(time), Route::Wifi(_)) = (p.text("proof"), p.number("timestamp"), &l.route) {
            let good = |i: &Invite| i.until > Instant::now() && invite::proves(proof, &i.secret, &d.cert, &self.me.cert, time);
            if s.invite.as_ref().is_some_and(good) {
                if !answer(&s, &peer.id, link, true) {
                    bail!("it scanned the code, but does not answer");
                }
                eprintln!("{} scanned the code", peer.name);
                self.paired(&mut s, &peer.id, link)?;
                if let Some(i) = s.invite.take() {
                    let _ = i.used.send(peer.name.clone());
                }
                return Ok(());
            }
            eprintln!("{} shows an old or wrong code", peer.name);
        }
        match same {
            // A yes carries no time. With one it is a question of its own, and
            // the device now waits for our yes.
            Some(true) if p.number("timestamp").is_none() => return self.paired(&mut s, &peer.id, link),
            Some(true) => {}
            Some(false) => return Ok(()),
            None if d.pairing.is_some() => bail!("it is already pairing another way"),
            None => {}
        }
        let time = p.number("timestamp").context("it asked to pair without a time")?;
        if (packet::now().as_secs() as i64 - time).abs() > CLOCK_DIFFERENCE {
            self.end_pairing(&mut s, &peer.id, "The clocks of the two devices are too far apart");
            answer(&s, &peer.id, link, false);
            return Ok(());
        }
        let code = check_code(&self.me.cert, &d.cert, time)?;
        if trusted {
            // it forgot us; only the person can say yes again
            s.store.devices.remove(&peer.id);
            s.store.save()?;
        }
        self.begin(&mut s, &peer.id, Pairing { ours: false, link, code: code.clone(), settled: false }, 25);
        if let Some(d) = s.here.get_mut(&peer.id) {
            d.asked = Some(Instant::now());
        }
        drop(s);
        self.job(Job::Pair { id: peer.id.clone(), name: peer.name.clone(), code });
        Ok(())
    }

    fn begin(self: &Arc<Self>, s: &mut State, id: &str, pairing: Pairing, seconds: u64) {
        let Some(d) = s.here.get_mut(id) else { return };
        let code = pairing.code.clone();
        d.pairing = Some(pairing);
        d.note = None;
        let (core, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            let mut s = core.state();
            let still = s.here.get(&id).and_then(|d| d.pairing.as_ref()).is_some_and(|p| p.code == code);
            if still {
                core.end_pairing(&mut s, &id, "Nobody answered in time");
                drop(s);
                core.touch();
            }
        });
    }

    fn end_pairing(&self, s: &mut State, id: &str, why: &str) {
        if let Some(d) = s.here.get_mut(id) {
            d.pairing = None;
            d.note = Some(why.into());
        }
    }

    fn paired(&self, s: &mut State, id: &str, link: u64) -> Result<()> {
        let d = s.here.get_mut(id).context("gone")?;
        d.pairing = None;
        d.note = None;
        d.asked = None;
        let l = d.links.iter().find(|l| l.id == link).context("gone")?;
        let old = s.store.devices.get(id).and_then(|p| p.bluetooth.clone());
        let bluetooth = if let Route::Bluetooth(address, _) = &l.route { Some(address.clone()) } else { old };
        let old = s.store.devices.get(id);
        let (notifications, clipboard) = old.map_or((true, false), |p| (p.notifications, p.clipboard));
        let p = Paired { name: d.peer.name.clone(), kind: d.peer.kind.clone(), cert: d.cert.clone(), bluetooth, notifications, clipboard };
        eprintln!("{} is paired", p.name);
        s.store.devices.insert(id.into(), p);
        s.store.save()
    }

    /// Ask a device to pair. Returns the code to compare.
    pub async fn ask(self: &Arc<Self>, id: &str) -> Result<String> {
        // A device that is still waiting for an answer to its own request would
        // take ours for a yes, before anyone compared a code. Let that run out.
        let wait = {
            let s = self.state();
            let d = s.here.get(id).filter(|d| d.pairing.is_none());
            d.and_then(|d| d.asked).map(|t| PEER_WAITS.saturating_sub(t.elapsed()))
        };
        tokio::time::sleep(wait.unwrap_or_default()).await;
        let mut s = self.state();
        let d = s.here.get(id).context("the device is not connected")?;
        if let Some(p) = &d.pairing {
            return if p.ours { Ok(p.code.clone()) } else { Err(anyhow!("the device is asking already")) };
        }
        let mut links = d.links.iter().filter(|l| !s.trusts(id, &d.cert, &l.route));
        let link = links.next().context("the device is already paired")?;
        let (link, tx) = (link.id, link.tx.clone());
        let time = packet::now().as_secs() as i64;
        let code = check_code(&self.me.cert, &d.cert, time)?;
        tx.try_send(Packet::new(PAIR, json!({ "pair": true, "timestamp": time })).line()).context("the device does not answer")?;
        self.begin(&mut s, id, Pairing { ours: true, link, code: code.clone(), settled: false }, 30);
        drop(s);
        self.touch();
        Ok(code)
    }

    /// Answer a device that asked. The code is the one the person saw, so a
    /// newer request cannot slip in under their yes.
    pub fn answer(&self, id: &str, code: &str, yes: bool) -> Result<()> {
        let mut s = self.state();
        let p = s.here.get(id).and_then(|d| d.pairing.as_ref()).filter(|p| !p.ours && p.code == code).context("the device is not asking any more")?;
        let (link, settled) = (p.link, p.settled);
        if yes {
            // a second yes would read as a new question
            if !settled && !answer(&s, id, link, true) {
                bail!("the device does not answer");
            }
            self.paired(&mut s, id, link)?;
        } else {
            answer(&s, id, link, false);
            self.end_pairing(&mut s, id, "You said no");
            if let Some(d) = s.here.get_mut(id) {
                d.asked = None;
            }
        }
        drop(s);
        self.touch();
        Ok(())
    }

    pub fn unpair(&self, id: &str) -> Result<()> {
        let mut s = self.state();
        if s.store.devices.remove(id).is_none() {
            bail!("the device is not paired");
        }
        s.store.save()?;
        if let Some(d) = s.here.get_mut(id) {
            d.battery = None;
            for l in d.links.iter() {
                let _ = l.tx.try_send(Packet::new(PAIR, json!({ "pair": false })).line());
            }
        }
        drop(s);
        self.touch();
        Ok(())
    }

    /// Send a file. `progress` hears how many bytes are gone.
    pub async fn send_file(&self, id: &str, path: &Path, progress: &watch::Sender<u64>) -> Result<()> {
        let file = tokio::fs::File::open(path).await.with_context(|| format!("cannot open {}", path.display()))?;
        let meta = file.metadata().await?;
        if !meta.is_file() {
            bail!("{} is not a file", path.display());
        }
        if meta.len() == 0 {
            bail!("{} is empty", path.display());
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).context("the file has no name")?;
        let (route, tx, cert) = {
            let s = self.state();
            let l = s.trusted_link(id).context("the device is not connected")?;
            (l.route.clone(), l.tx.clone(), s.here[id].cert.clone())
        };
        let mut p = Packet::new(SHARE, json!({ "filename": name, "numberOfFiles": 1, "totalPayloadSize": meta.len() }));
        if let Some(t) = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
            p.body.insert("lastModified".into(), (t.as_millis() as u64).into());
        }
        p.payload_size = Some(meta.len() as i64);
        let gone = || anyhow!("the device disconnected");
        match route {
            Route::Wifi(ip) => {
                let (listener, port) = lan::listen(self.cfg.bind, crate::PAYLOAD_PORT).await?;
                p.transfer.insert("port".into(), port.into());
                tx.send(p.line()).await.map_err(|_| gone())?;
                let mut s = lan::hand_over(&self.me, listener, ip, &cert).await?;
                copy(file, &mut s, meta.len(), progress).await
            }
            Route::Bluetooth(_, mux) => {
                let (uuid, mut s) = mux.open().await?;
                p.transfer.insert("uuid".into(), crate::mux::uuid_text(uuid).into());
                tx.send(p.line()).await.map_err(|_| gone())?;
                copy(file, &mut s, meta.len(), progress).await
            }
        }
    }

    /// A new QR code. An older one stops working.
    pub fn invite(&self) -> Result<Offer> {
        let (invite, offer) = invite::new(&self.me, &invite::addresses())?;
        self.state().invite = Some(invite);
        Ok(offer)
    }

    pub fn end_invite(&self, secret: &[u8]) {
        let mut s = self.state();
        if s.invite.as_ref().is_some_and(|i| i.secret == secret) {
            s.invite = None;
        }
    }

    fn job(&self, job: Job) {
        // a full queue means the desktop hangs; a notification less is fine
        let _ = self.jobs.try_send(job);
    }

    pub fn say(&self, title: &str, text: &str) {
        self.job(Job::Say { title: title.into(), text: text.into() });
    }

    /// The jobs for the desktop, for the one that does them.
    pub fn take_jobs(&self) -> Option<mpsc::Receiver<Job>> {
        self.todo.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Send a message to a device that is paired and here.
    pub fn send(&self, id: &str, kind: &str, body: Value) -> Result<()> {
        let s = self.state();
        let l = s.trusted_link(id).context("the device is not connected")?;
        l.tx.try_send(Packet::new(kind, body).line()).context("the device does not answer")
    }

    pub fn dismiss(&self, id: &str, key: &str) {
        let _ = self.send(id, packet::NOTE_REQUEST, json!({ "cancel": key }));
    }

    /// Press a button of a phone's notification.
    pub fn press(&self, id: &str, key: &str, button: &str) {
        let _ = self.send(id, packet::NOTE_ACTION, json!({ "key": key, "action": button }));
    }

    /// Switch something on or off for a device.
    pub fn allow(&self, id: &str, what: &str, on: bool) -> Result<()> {
        let mut s = self.state();
        let p = s.store.devices.get_mut(id).context("the device is not paired")?;
        match what {
            "notifications" => p.notifications = on,
            "clipboard" => p.clipboard = on,
            _ => bail!("there is no switch called {what:?}"),
        }
        s.store.save()?;
        drop(s);
        self.touch();
        Ok(())
    }

    fn sharing(s: &State) -> Vec<&Link> {
        s.store.devices.iter().filter(|(_, p)| p.clipboard).filter_map(|(id, _)| s.trusted_link(id)).collect()
    }

    pub fn shares_clipboard(&self) -> bool {
        !Self::sharing(&self.state()).is_empty()
    }

    fn clip(&self) -> MutexGuard<'_, Clip> {
        self.clip.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The watcher first tells what was copied before it started. That is old,
    /// and must not replace what is on the phone.
    pub fn clipboard_watched(&self) {
        self.clip().since = Some(Instant::now());
    }

    /// Something was copied on this computer.
    pub fn copied(&self, text: &str) {
        {
            let mut c = self.clip();
            let old = c.since.is_none_or(|t| t.elapsed() < Duration::from_secs(1));
            // what a phone sent us comes back here; it must not go round
            if std::mem::replace(&mut c.last, text.into()) == text || old {
                return;
            }
        }
        let s = self.state();
        let line = Packet::new(CLIPBOARD, json!({ "content": text })).line();
        for l in Self::sharing(&s) {
            let _ = l.tx.try_send(line.clone());
        }
    }

    fn copy_here(&self, text: &str) {
        self.clip().last = text.into();
        self.job(Job::Copy(text.into()));
    }
}

fn signal(card: &Value) -> Value {
    let text = |k: &str| plain(card[k].as_str().unwrap_or_default(), 30);
    json!({ "name": text("name"), "kind": text("networkType"), "bars": card["signalStrength"].as_i64().unwrap_or(0).clamp(0, 4) })
}

fn phone_note(peer: &Peer, cert: &[u8], route: &Route, key: String, p: Packet) -> Note {
    let app = plain(p.text("appName").unwrap_or(&peer.name), 60);
    let text = |k: &str, max| p.text(k).map(|t| plain(t, max)).filter(|t| !t.is_empty());
    let buttons = p.body.get("actions").and_then(Value::as_array);
    Note {
        id: peer.id.clone(),
        key,
        title: text("title", 200).unwrap_or_else(|| app.clone()),
        text: text("text", 2000).or_else(|| text("ticker", 2000)).unwrap_or_default(),
        app,
        // as the phone wrote them: it looks for the same words when one is pressed
        buttons: buttons.into_iter().flatten().filter_map(Value::as_str).filter(|b| b.len() < 100).take(3).map(String::from).collect(),
        quiet: p.flag("silent"),
        clearable: p.flag("isClearable"),
        icon: p.text("payloadHash").map(String::from),
        fetch: (!p.transfer.is_empty()).then(|| Fetch { cert: cert.to_vec(), route: route.clone(), packet: p }),
    }
}

fn answer(s: &State, id: &str, link: u64, yes: bool) -> bool {
    let Some(l) = s.here.get(id).and_then(|d| d.links.iter().find(|l| l.id == link)) else { return false };
    l.tx.try_send(Packet::new(PAIR, json!({ "pair": yes })).line()).is_ok()
}

async fn copy<S: AsyncRead + AsyncWrite + Unpin>(file: tokio::fs::File, to: &mut S, size: u64, progress: &watch::Sender<u64>) -> Result<()> {
    let mut file = file.take(size);
    let mut buf = vec![0; 64 * 1024];
    let mut sent = 0;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        timeout(Duration::from_secs(30), to.write_all(&buf[..n])).await.context("the device stopped taking the file")?.context("the device stopped the file")?;
        sent += n as u64;
        progress.send_replace(sent);
    }
    if sent != size {
        bail!("the file became shorter while it was sent");
    }
    to.flush().await?;
    to.shutdown().await?;
    // the device hangs up once it has everything
    let _ = timeout(Duration::from_secs(60), to.read(&mut buf)).await;
    Ok(())
}
