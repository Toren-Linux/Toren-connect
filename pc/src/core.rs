//! The devices: which are here, which are paired, and what they may do.

use crate::Config;
use crate::identity::{Me, Paired, SWITCHES, Store, check_code};
use crate::make::{self, Ticket};
use crate::mux::Mux;
use crate::jobs::{Fetch, Job, Note, plain, web_link};
use crate::invite::{self, Invite, Offer};
use crate::packet::{self, BATTERY, CLIPBOARD, MAX_PAIRED, MAX_UNPAIRED, PAIR, Packet, Peer, SHARE};
use crate::{files, lan};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Notify, Semaphore, mpsc, oneshot, watch};
use tokio::time::timeout;
use tokio_rustls::TlsStream;

/// How far apart the clocks may be when pairing, as on the phone.
const CLOCK_DIFFERENCE: i64 = 1800;
/// Strangers that may be connected at once, waiting to pair.
const MAX_STRANGERS: usize = 16;
/// How long devices that are not paired may connect after the person looked
/// for some. The rest of the time they are turned away.
const DOOR: Duration = Duration::from_secs(300);
/// How long the person may take to compare the codes after a device said yes.
const COMPARE: u64 = 60;

/// How big a newer app may be.
const MAX_APP: i64 = 100 << 20;

/// How a device is connected.
#[derive(Clone)]
pub enum Route {
    Wifi(IpAddr),
    /// `proven` when the keys were, as our own app does.
    Bluetooth { address: String, mux: Arc<Mux>, proven: bool },
}

impl Route {
    /// The device proved its key while connecting.
    fn proven(&self) -> bool {
        !matches!(self, Route::Bluetooth { proven: false, .. })
    }

    fn name(&self) -> &'static str {
        match self {
            Route::Wifi(_) => "wifi",
            Route::Bluetooth { .. } => "bluetooth",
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
    /// The device said yes, or already acts as if we were paired.
    settled: bool,
    /// It is an app that this computer made.
    app: bool,
    /// Tells this pairing from an earlier one with the same code.
    turn: u64,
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
    /// What plays there, by player, and its sound outputs.
    media: BTreeMap<String, Value>,
    volume: Vec<Value>,
    note: Option<String>,
    /// How new the app on it is, if it is ours and said so.
    app: Option<u64>,
    /// When it last asked to pair, and got no answer.
    asked: Option<Instant>,
}

struct State {
    store: Store,
    here: HashMap<String, Device>,
    next: u64,
    /// A QR code on the screen.
    invite: Option<Invite>,
    /// Until when devices that are not paired may connect.
    door: Option<Instant>,
    /// On a phone: the computer whose code was scanned.
    wanted: Option<String>,
    /// The certificate of who turned us away in its name.
    refused: Option<Vec<u8>>,
}

impl State {
    fn inviting(&self) -> bool {
        self.invite.as_ref().is_some_and(|i| i.until > Instant::now())
    }

    /// Wi-Fi and our own app prove the key while connecting. KDE Connect does
    /// not over Bluetooth: a certificate there is only shown, not proven. What Bluetooth
    /// does prove is the address of a phone the computer is bonded with, so
    /// there a device also has to come from the address it was paired from.
    fn trusts(&self, id: &str, cert: &[u8], route: &Route) -> bool {
        self.store.devices.get(id).is_some_and(|p| {
            p.cert == cert
                && match route {
                    Route::Bluetooth { address, proven: false, .. } => p.bluetooth.as_ref() == Some(address),
                    _ => true,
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
    /// One newer app is made at a time.
    making: Semaphore,
    /// On a phone: until when the newer app it asked for may come.
    awaits_app: Mutex<Option<Instant>>,
    /// On a phone: who waits for the pictures of the computer.
    awaits_screen: Mutex<Option<oneshot::Sender<Result<TlsStream<TcpStream>>>>>,
    jobs: mpsc::Sender<Job>,
    todo: Mutex<Option<mpsc::Receiver<Job>>>,
    clip: Mutex<Clip>,
    /// Our own Bluetooth address.
    radio: Mutex<Option<String>>,
}

#[derive(Default)]
struct Clip {
    last: String,
    since: Option<Instant>,
}

impl Core {
    pub fn new(cfg: Config) -> Result<Arc<Core>> {
        let mut me = Me::load(&cfg.data, &cfg.name)?;
        me.phone = cfg.phone;
        let store = Store::load(&cfg.data)?;
        let (jobs, todo) = mpsc::channel(256);
        Ok(Arc::new(Core {
            cfg,
            me,
            lan: OnceLock::new(),
            look: Notify::new(),
            state: Mutex::new(State { store, here: HashMap::new(), next: 0, invite: None, door: None, wanted: None, refused: None }),
            changed: watch::channel(0).0,
            receiving: Arc::new(Semaphore::new(16)),
            making: Semaphore::new(1),
            awaits_app: Mutex::default(),
            awaits_screen: Mutex::default(),
            jobs,
            todo: Mutex::new(Some(todo)),
            clip: Mutex::default(),
            radio: Mutex::default(),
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

    /// The person may be asked by a device that has no code of ours.
    fn hears_questions(&self, s: &State) -> bool {
        self.cfg.codes && !s.inviting() && s.door.is_some_and(|t| t > Instant::now())
    }

    /// Whether to talk to a device that is not paired. A computer does while
    /// the person is adding one, a phone only to the computer it scanned.
    fn welcomes(&self, s: &State, id: &str) -> bool {
        if self.me.phone {
            return s.wanted.as_deref() == Some(id);
        }
        s.inviting() || self.hears_questions(s) || Ticket::read(&self.cfg.data).is_some()
    }

    /// The person looks for devices to pair.
    pub fn open_door(&self) {
        self.state().door = Some(Instant::now() + DOOR);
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

    /// Where the paired devices that are not on Wi-Fi were last.
    pub fn last_seen(&self) -> Vec<IpAddr> {
        let s = self.state();
        let missing = |id: &String| s.here.get(id).is_none_or(|d| !d.links.iter().any(|l| l.route.name() == "wifi"));
        s.store.devices.iter().filter(|(id, _)| missing(id)).filter_map(|(_, p)| p.at).collect()
    }

    pub fn on_bluetooth(&self, address: &str) -> bool {
        let s = self.state();
        s.here.values().flat_map(|d| &d.links).any(|l| matches!(&l.route, Route::Bluetooth { address: a, .. } if a == address))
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
            let mut v = json!({
                "id": id, "name": name, "kind": kind, "paired": paired.is_some(),
                "connected": links(true), "not_paired_over": links(false),
                "pairing": pairing.map(|p| if p.ours { "waiting" } else { "asks" }),
                "code": pairing.map(|p| &p.code),
                "battery": here.and_then(|d| d.battery).map(|(charge, charging)| json!({ "charge": charge, "charging": charging })),
                "signal": here.map(|d| &d.signal),
                "players": here.map(|d| d.media.values().collect::<Vec<_>>()),
                "sound": here.and_then(|d| d.volume.iter().find(|v| v["default"] == true)),
                "radio": paired.and_then(|p| p.radio.as_ref()),
                "note": here.and_then(|d| d.note.as_ref()),
            });
            for (k, _) in SWITCHES {
                v[*k] = paired.map(|p| p.allows(k)).into();
            }
            out.push(v);
        }
        out.into()
    }

    /// Look after one connection until it ends.
    pub async fn run<S: AsyncRead + AsyncWrite + Send + 'static>(self: &Arc<Self>, peer: Peer, cert: Vec<u8>, route: Route, stream: S) -> Result<()> {
        if peer.protocol < packet::PROTOCOL {
            bail!("{} uses an old version of the protocol; update its app", peer.name);
        }
        let id = peer.id.clone();
        let stranger = {
            let s = self.state();
            !s.store.devices.contains_key(&id) && !self.welcomes(&s, &id)
        };
        if stranger {
            // It may think that we are paired. It proved its key, or came over
            // a bonded connection, and learns only that we are not.
            let (mut r, mut w) = tokio::io::split(stream);
            let no = Packet::new(PAIR, json!({ "pair": false })).line();
            let _ = timeout(Duration::from_secs(1), async {
                w.write_all(&no).await?;
                w.shutdown().await?;
                r.read_exact(&mut [0; 4096]).await
            })
            .await;
            return Ok(());
        }
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
        let stop = Arc::new(Notify::new());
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
                // the key was compared above
                if let Route::Wifi(ip) = &route
                    && p.at != Some(*ip)
                {
                    p.at = Some(*ip);
                    s.store.save()?;
                }
            }
            let d = s.here.entry(id.clone()).or_insert_with(|| Device { peer: peer.clone(), cert: cert.clone(), links: vec![], pairing: None, battery: None, warned: false, signal: vec![], media: BTreeMap::new(), volume: vec![], note: None, app: None, asked: None });
            d.peer = peer.clone();
            // a new connection of the same kind takes the place of the old one
            d.links.retain(|l| {
                let keep = l.route.name() != route.name();
                if !keep {
                    l.stop.notify_one();
                    // Phones reconnect in the middle of pairing. Over Wi-Fi the
                    // new connection proved the same key, so go on there.
                    if let (true, Some(p)) = (route.proven() && l.route.proven(), d.pairing.as_mut().filter(|p| p.link == l.id)) {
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
            // hear a last word before noticing that nobody listens any more
            biased;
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
                    d.media.clear();
                    d.volume.clear();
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
            if let Err(e) = self.agreed(&mut s, &peer.id, link) {
                eprintln!("{}: {e:#}", peer.name);
            }
            if !self.me.phone {
                return;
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
                            core.say(&format!("A file from {} did not arrive", peer.name), &format!("{name}: {}", plain(&e.to_string(), 200)));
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
                let allowed = s.store.devices.get(&peer.id).is_some_and(|p| p.allows("clipboard"));
                drop(s);
                if let Some(text) = p.text("content").filter(|t| allowed && !t.is_empty()) {
                    self.copy_here(text);
                }
            }
            packet::APP if !self.me.phone => {
                let (id, core) = (peer.id.clone(), self.clone());
                if let (Some(d), Some(v)) = (s.here.get_mut(&id), p.number("version").and_then(|v| u64::try_from(v).ok())) {
                    d.app = Some(v);
                    tokio::spawn(async move { core.offer_app(&id).await });
                } else if p.flag("get") {
                    tokio::spawn(async move {
                        if let Err(e) = core.give_app(&id).await {
                            eprintln!("the new app was not sent: {e:#}");
                            let _ = core.send(&id, packet::APP, json!({ "problem": "The computer could not send the app" }));
                        }
                    });
                }
            }
            packet::APP if !p.transfer.is_empty() => {
                drop(s);
                // only the one that the person just asked for
                if self.awaits_app.lock().unwrap_or_else(|e| e.into_inner()).take().is_none_or(|t| t < Instant::now()) {
                    return self.discard(route, &p);
                }
                let (core, cert, route) = (self.clone(), cert.to_vec(), route.clone());
                tokio::spawn(async move { core.job(Job::App(core.take_app(&cert, &route, &p).await.map_err(|e| format!("{e:#}")))) });
            }
            packet::SCREEN if self.me.phone && (!p.transfer.is_empty() || p.text("problem").is_some()) => {
                drop(s);
                let waits = self.awaits_screen.lock().unwrap_or_else(|e| e.into_inner()).take();
                match (waits, p.text("problem")) {
                    (Some(w), Some(why)) => drop(w.send(Err(anyhow!("{}", plain(why, 200))))),
                    (Some(w), None) => {
                        let (core, cert, route) = (self.clone(), cert.to_vec(), route.clone());
                        tokio::spawn(async move { w.send(core.stream_from(&cert, &route, &p).await) });
                    }
                    // it said no after we stopped waiting, or stopped by itself
                    (None, Some(_)) => self.job(Job::Message { id: peer.id.clone(), name: peer.name.clone(), kind: p.kind, body: p.body }),
                    (None, None) => {}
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
                let allowed = s.store.devices.get(&peer.id).is_some_and(|p| p.allows("notifications"));
                drop(s);
                let Some(key) = p.text("id").filter(|k| !k.is_empty() && k.len() < 1000).map(String::from) else { return };
                if p.flag("isCancel") {
                    self.job(Job::Drop { id: peer.id.clone(), key });
                } else if !allowed {
                    self.discard(route, &p);
                } else {
                    self.job(Job::Phone(Box::new(phone_note(peer, cert, route, key, p))));
                }
            }
            packet::MEDIA | packet::VOLUME => {
                if !s.store.devices.get(&peer.id).is_some_and(|d| d.allows("media")) {
                    return;
                }
                let Some(d) = s.here.get_mut(&peer.id) else { return };
                if p.kind == packet::VOLUME {
                    volume(&mut d.volume, &p);
                } else {
                    let new = media(&mut d.media, &p);
                    drop(s);
                    for player in new {
                        let _ = self.send(&peer.id, packet::MEDIA_REQUEST, json!({ "player": player, "requestNowPlaying": true, "requestVolume": true }));
                    }
                }
                self.touch();
            }
            kind => {
                let allowed = switch_of(kind).is_none_or(|w| s.store.devices.get(&peer.id).is_some_and(|d| d.allows(w)));
                drop(s);
                if allowed {
                    self.job(Job::Message { id: peer.id.clone(), name: peer.name.clone(), kind: p.kind, body: p.body });
                }
            }
        }
    }

    /// The app that phones get from here, and how new it is.
    async fn newest_app(&self) -> Result<(Vec<u8>, u64)> {
        let data = self.cfg.data.clone();
        tokio::task::spawn_blocking(move || {
            let app = std::fs::read(make::find(&data)?)?;
            let version = make::version(&app);
            Ok((app, version))
        })
        .await?
    }

    /// Tell a phone when there is a newer app than it has.
    async fn offer_app(&self, id: &str) {
        let has = self.state().here.get(id).and_then(|d| d.app);
        if let (Some(has), Ok((_, newest))) = (has, self.newest_app().await)
            && newest > has
        {
            let _ = self.send(id, packet::APP, json!({ "newest": newest }));
        }
    }

    /// An update of this computer may bring a new app while phones are here.
    pub async fn offer_apps(&self) {
        for id in self.connected() {
            self.offer_app(&id).await;
        }
    }

    async fn give_app(&self, id: &str) -> Result<()> {
        let _one = self.making.try_acquire().context("another one is being made")?;
        let has = self.state().here.get(id).and_then(|d| d.app).context("the phone did not say which app it has")?;
        let (base, newest) = self.newest_app().await?;
        if newest <= has {
            bail!("the phone has the newest app");
        }
        let (data, me, radio) = (self.cfg.data.clone(), self.me.clone(), self.radio());
        let app = tokio::task::spawn_blocking(move || make::update(&data, &base, &me, &invite::addresses(), radio.as_deref())).await??;
        let size = app.len() as u64;
        self.send_with(id, Packet::new(packet::APP, json!({ "version": newest })), &app[..], size, &watch::channel(0).0).await?;
        eprintln!("sent the new app, version {newest}");
        Ok(())
    }

    /// On a phone: ask the computer for its newer app.
    pub fn ask_app(&self, id: &str) -> Result<()> {
        let _ = std::fs::remove_file(self.cfg.downloads.join(make::FILE));
        *self.awaits_app.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + Duration::from_secs(60));
        self.send(id, packet::APP, json!({ "get": true }))
    }

    async fn take_app(&self, cert: &[u8], route: &Route, p: &Packet) -> Result<std::path::PathBuf> {
        let size = p.payload_size.filter(|s| (1..=MAX_APP).contains(s)).context("this is not an app")?;
        files::receive(&mut self.payload(cert, route, p).await?, size, &self.cfg.downloads, make::FILE).await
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
            Route::Bluetooth { mux, .. } => {
                let uuid = p.transfer.get("uuid").and_then(Value::as_str).and_then(crate::mux::parse_uuid).context("no channel to fetch it from")?;
                Ok(Box::new(mux.take(uuid).context("the channel is not open")?))
            }
        }
    }

    /// The bytes of a message are not wanted. Over Bluetooth they would
    /// otherwise keep their channel.
    pub fn discard(&self, route: &Route, p: &Packet) {
        if let (Route::Bluetooth { mux, .. }, Some(uuid)) = (route, p.transfer.get("uuid").and_then(Value::as_str).and_then(crate::mux::parse_uuid)) {
            drop(mux.take(uuid));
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
                self.end_pairing(&mut s, &peer.id, if self.me.phone { "The computer said no" } else { "The device said no. If it has Toren Connect, scan the code with it instead" });
            } else if trusted {
                s.store.devices.remove(&peer.id);
                s.store.save()?;
                self.end_pairing(&mut s, &peer.id, "The device ended the pairing");
            }
            if self.me.phone && s.wanted.as_deref() == Some(&peer.id) {
                s.refused = s.here.get(&peer.id).map(|d| d.cert.clone());
            }
            return Ok(());
        }
        let mut app = false;
        // It scanned our QR code and proves it. Only where it has also
        // proven its key.
        if let (Some(proof), Some(time), true) = (p.text("proof"), p.number("timestamp"), l.route.proven()) {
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
            // An app that was made here. It came over the network, so somebody
            // may have copied it on the way: the person says which phone it is.
            app = !self.me.phone && Ticket::read(&self.cfg.data).is_some_and(|t| invite::proves(proof, &t, &d.cert, &self.me.cert, time));
            if !app {
                eprintln!("{} shows an old or wrong code", peer.name);
            }
        }
        // Only a computer whose code was scanned pairs with a phone. And a
        // computer hears questions only while the person expects one: not while
        // a code is on the screen, where one could pass for the phone that scans.
        let expected = !self.me.phone && (trusted || app || self.hears_questions(&s));
        if same.is_none() && !expected {
            eprintln!("{} was turned away", peer.name);
            answer(&s, &peer.id, link, false);
            return Ok(());
        }
        match same {
            // A yes carries no time. With one it is a question of its own, and
            // the device now waits for our yes.
            Some(true) if p.number("timestamp").is_none() => return self.agreed(&mut s, &peer.id, link),
            Some(true) if self.me.phone => return Ok(()),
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
        let seconds = if app { make::ANSWER.as_secs() } else { 25 };
        self.begin(&mut s, &peer.id, Pairing { ours: false, link, code: code.clone(), settled: false, app, turn: 0 }, seconds);
        if let Some(d) = s.here.get_mut(&peer.id) {
            d.asked = Some(Instant::now());
        }
        drop(s);
        self.job(Job::Pair { id: peer.id.clone(), name: peer.name.clone(), code, seconds });
        Ok(())
    }

    /// The device said yes to our question. On a phone that is all: the key was
    /// in the scanned code. On a computer, whoever is there can say yes, also
    /// something that only took the phone's name. So the person now says
    /// whether the phone shows the same code.
    fn agreed(self: &Arc<Self>, s: &mut State, id: &str, link: u64) -> Result<()> {
        if self.me.phone {
            return self.paired(s, id, link);
        }
        let d = s.here.get(id).context("gone")?;
        let (name, code) = (d.peer.name.clone(), d.pairing.as_ref().context("nobody asked")?.code.clone());
        self.begin(s, id, Pairing { ours: false, link, code: code.clone(), settled: true, app: false, turn: 0 }, COMPARE);
        self.job(Job::Pair { id: id.into(), name, code, seconds: 25 });
        Ok(())
    }

    fn begin(self: &Arc<Self>, s: &mut State, id: &str, mut pairing: Pairing, seconds: u64) {
        s.next += 1;
        let turn = s.next;
        pairing.turn = turn;
        let Some(d) = s.here.get_mut(id) else { return };
        d.pairing = Some(pairing);
        d.note = None;
        let (core, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            let mut s = core.state();
            let still = s.here.get(&id).and_then(|d| d.pairing.as_ref()).filter(|p| p.turn == turn).map(|p| (p.link, p.settled));
            if let Some((link, settled)) = still {
                if settled {
                    // it thinks that we are paired
                    answer(&s, &id, link, false);
                }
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
        let bluetooth = if let Route::Bluetooth { address, proven: false, .. } = &l.route { Some(address.clone()) } else { old };
        let at = if let Route::Wifi(ip) = &l.route { Some(*ip) } else { None };
        let (radio, switched) = s.store.devices.get(id).map(|p| (p.radio.clone(), p.switched.clone())).unwrap_or_default();
        let p = Paired { name: d.peer.name.clone(), kind: d.peer.kind.clone(), cert: d.cert.clone(), bluetooth, at, radio, switched };
        eprintln!("{} is paired", p.name);
        s.store.devices.insert(id.into(), p);
        s.store.save()
    }

    /// Ask a device to pair. Returns the code to compare.
    pub async fn ask(self: &Arc<Self>, id: &str) -> Result<String> {
        if !self.cfg.codes {
            bail!("pairing by comparing codes is off. Make an app for the phone instead: toren-connect app");
        }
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
        self.begin(&mut s, id, Pairing { ours: true, link, code: code.clone(), settled: false, app: false, turn: 0 }, 30);
        drop(s);
        self.touch();
        Ok(code)
    }

    /// Pair with the computer whose code was scanned. The caller also tries
    /// to reach it over Bluetooth.
    pub async fn scan(self: &Arc<Self>, code: &invite::Scanned) -> Result<()> {
        {
            let mut s = self.state();
            (s.wanted, s.refused) = (Some(code.id.clone()), None);
        }
        let r = self.scanned(code).await;
        let mut s = self.state();
        s.wanted = None;
        if !s.store.devices.contains_key(&code.id) {
            for l in s.here.get(&code.id).into_iter().flat_map(|d| &d.links) {
                l.stop.notify_one();
            }
        }
        r
    }

    async fn scanned(self: &Arc<Self>, code: &invite::Scanned) -> Result<()> {
        let mut changes = self.changes();
        let start = Instant::now();
        let mut called = None::<Instant>;
        let mut asked = false;
        loop {
            changes.borrow_and_update();
            let found = {
                let s = self.state();
                match &s.refused {
                    Some(cert) if code.matches(cert) => bail!("the computer did not accept the code"),
                    Some(_) => bail!("another device answered with a different key"),
                    None => {}
                }
                s.here.get(&code.id).map(|d| (d.cert.clone(), d.pairing.is_some(), d.links.iter().find(|l| l.route.proven()).map(|l| (l.id, l.tx.clone())), s.trusted_link(&code.id).is_some()))
            };
            match found {
                Some((cert, ..)) if !code.matches(&cert) => bail!("another device answered with a different key"),
                Some((_, _, _, true)) if asked => {
                    let mut s = self.state();
                    if let Some(p) = s.store.devices.get_mut(&code.id) {
                        p.radio = code.radio.clone();
                        s.store.save()?;
                    }
                    return Ok(());
                }
                // even when we still know it: it may have forgotten us
                Some((cert, _, Some((link, tx)), _)) if !asked => {
                    let time = packet::now().as_secs() as i64;
                    let proof = invite::proof(&code.secret, &self.me.cert, &cert, time);
                    let mut s = self.state();
                    if s.store.devices.remove(&code.id).is_some() {
                        s.store.save()?;
                    }
                    // a connection that is just closing: ask again on the next
                    asked = tx.try_send(Packet::new(PAIR, json!({ "pair": true, "timestamp": time, "proof": proof })).line()).is_ok();
                    if asked {
                        let word = check_code(&self.me.cert, &cert, time)?;
                        self.begin(&mut s, &code.id, Pairing { ours: true, link, code: word, settled: false, app: code.app, turn: 0 }, if code.app { make::ANSWER.as_secs() + 5 } else { 30 });
                        drop(s);
                        // the screen shows the code
                        self.touch();
                    }
                }
                Some((_, false, _, false)) if asked => bail!("the computer did not accept the code"),
                // the connection broke before an answer came: ask again on the next
                None if asked && !self.state().store.devices.contains_key(&code.id) => asked = false,
                _ => {}
            }
            let patience = if asked && code.app { make::ANSWER + Duration::from_secs(45) } else { Duration::from_secs(40) };
            if start.elapsed() > patience {
                bail!("{} does not answer", code.name);
            }
            if !asked && called.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                called = Some(Instant::now());
                lan::call(self, &code.addresses).await;
                if code.app {
                    // it may have got another address since the app was made
                    lan::announce(self).await;
                }
            }
            let _ = timeout(Duration::from_millis(500), changes.changed()).await;
        }
    }

    /// Answer a device that asked. The code is the one the person saw, so a
    /// newer request cannot slip in under their yes.
    pub fn answer(&self, id: &str, code: &str, yes: bool) -> Result<()> {
        let mut s = self.state();
        let p = s.here.get(id).and_then(|d| d.pairing.as_ref()).filter(|p| !p.ours && p.code == code).context("the device is not asking any more")?;
        let (link, settled) = (p.link, p.settled);
        if p.app {
            // it lets in one phone; and after a no, the next app gets a new secret
            Ticket::end(&self.cfg.data);
        }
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
        // an app that is still on its way must not bring it back
        Ticket::end(&self.cfg.data);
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

    /// The person switched phones off: every app that was made is worth nothing.
    pub fn forget_all(&self) -> Result<()> {
        let ids: Vec<String> = self.state().store.devices.keys().cloned().collect();
        for id in ids {
            self.unpair(&id)?;
        }
        Ticket::end(&self.cfg.data);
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
        let mut p = Packet::new(SHARE, json!({ "filename": name, "numberOfFiles": 1, "totalPayloadSize": meta.len() }));
        if let Some(t) = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
            p.body.insert("lastModified".into(), (t.as_millis() as u64).into());
        }
        self.send_with(id, p, file, meta.len(), progress).await
    }

    /// Send a message together with the bytes that belong to it.
    pub async fn send_with<R: AsyncRead + Unpin>(&self, id: &str, mut p: Packet, from: R, size: u64, progress: &watch::Sender<u64>) -> Result<()> {
        let (route, tx, cert) = {
            let s = self.state();
            let l = s.trusted_link(id).context("the device is not connected")?;
            (l.route.clone(), l.tx.clone(), s.here[id].cert.clone())
        };
        p.payload_size = Some(size as i64);
        let gone = || anyhow!("the device disconnected");
        match route {
            Route::Wifi(ip) => {
                let (listener, port) = lan::listen(self.cfg.bind, crate::PAYLOAD_PORT).await?;
                p.transfer.insert("port".into(), port.into());
                tx.send(p.line()).await.map_err(|_| gone())?;
                let mut s = lan::hand_over(&self.me, listener, ip, &cert).await?;
                copy(from, &mut s, size, progress).await
            }
            Route::Bluetooth { mux, .. } => {
                let (uuid, mut s) = mux.open().await?;
                p.transfer.insert("uuid".into(), crate::mux::uuid_text(uuid).into());
                tx.send(p.line()).await.map_err(|_| gone())?;
                copy(from, &mut s, size, progress).await
            }
        }
    }

    /// Open a connection to a device that both sides use for as long as they
    /// like. Only over a network: Bluetooth is too slow for what needs this.
    pub async fn stream_to(&self, id: &str, mut p: Packet) -> Result<TlsStream<TcpStream>> {
        let (ip, tx, cert) = {
            let s = self.state();
            let l = s.trusted_link(id).context("the device is not connected")?;
            let Route::Wifi(ip) = l.route else { bail!("this needs the same Wi-Fi, or a cable") };
            (ip, l.tx.clone(), s.here[id].cert.clone())
        };
        let (listener, port) = lan::listen(self.cfg.bind, crate::PAYLOAD_PORT).await?;
        p.payload_size = Some(-1);
        p.transfer.insert("port".into(), port.into());
        tx.send(p.line()).await.map_err(|_| anyhow!("the device disconnected"))?;
        let s = lan::hand_over(&self.me, listener, ip, &cert).await?;
        let tcp = socket2::SockRef::from(s.get_ref().0);
        // more in here would only be shown late
        let _ = tcp.set_send_buffer_size(256 * 1024);
        // Wi-Fi lets video (CS5) go before downloads
        let _ = tcp.set_tos_v4(40 << 2);
        Ok(s)
    }

    async fn stream_from(&self, cert: &[u8], route: &Route, p: &Packet) -> Result<TlsStream<TcpStream>> {
        let Route::Wifi(ip) = route else { bail!("this needs the same Wi-Fi, or a cable") };
        let port = p.transfer.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p >= 1024).context("no port to fetch it from")?;
        lan::fetch(&self.me, *ip, port, cert).await
    }

    /// On a phone: ask to be a screen of the computer. While the person there
    /// is asked that is a problem too; "allowed" then says to ask again.
    pub async fn ask_screen(&self, id: &str, size: Value) -> Result<TlsStream<TcpStream>> {
        let (tx, rx) = oneshot::channel();
        *self.awaits_screen.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        self.send(id, packet::SCREEN, size)?;
        match timeout(Duration::from_secs(25), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => bail!("it was asked again"),
            Err(_) => bail!("the computer does not answer. It may need an update"),
        }
    }

    pub fn allows(&self, id: &str, what: &str) -> bool {
        self.state().store.devices.get(id).is_some_and(|p| p.allows(what))
    }

    /// A new QR code. An older one stops working.
    pub fn invite(&self) -> Result<Offer> {
        let (invite, offer) = invite::new(&self.me, &invite::addresses(), self.radio.lock().ok().and_then(|r| r.clone()).as_deref())?;
        self.state().invite = Some(invite);
        self.open_door();
        Ok(offer)
    }

    pub fn set_radio(&self, address: Option<String>) {
        if let Ok(mut r) = self.radio.lock() {
            *r = address;
        }
    }

    pub fn radio(&self) -> Option<String> {
        self.radio.lock().ok().and_then(|r| r.clone())
    }

    pub fn end_invite(&self, secret: &[u8]) {
        let mut s = self.state();
        if s.invite.as_ref().is_some_and(|i| i.secret == secret) {
            s.invite = None;
        }
    }

    pub(crate) fn job(&self, job: Job) {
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

    /// The paired devices that are here.
    pub fn connected(&self) -> HashSet<String> {
        let s = self.state();
        s.store.devices.keys().filter(|id| s.trusted_link(id).is_some()).cloned().collect()
    }

    /// Whether a device is here that has this switched on.
    pub fn anyone(&self, what: &str) -> bool {
        !Self::sharing(&self.state(), what).is_empty()
    }

    pub fn tell_all(&self, what: &str, kind: &str, body: &Value) {
        let s = self.state();
        let line = Packet::new(kind, body.clone()).line();
        for l in Self::sharing(&s, what) {
            let _ = l.tx.try_send(line.clone());
        }
    }

    /// Ask a device what it plays, and a computer how loud it is.
    pub fn ask_media(&self, id: &str) {
        let _ = self.send(id, packet::MEDIA_REQUEST, json!({ "requestPlayerList": true }));
        if self.me.phone {
            let _ = self.send(id, packet::VOLUME_REQUEST, json!({ "requestSinks": true }));
        }
    }

    pub fn reply(&self, id: &str, reply: &str, text: &str) {
        let _ = self.send(id, packet::NOTE_REPLY, json!({ "requestReplyId": reply, "message": text }));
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
        if !SWITCHES.iter().any(|(k, _)| *k == what) {
            bail!("there is no switch called {what:?}");
        }
        p.switched.insert(what.into(), on);
        s.store.save()?;
        if let Some(d) = s.here.get_mut(id).filter(|_| what == "media" && !on) {
            d.media.clear();
            d.volume.clear();
        }
        drop(s);
        if what == "screen" && on && !self.me.phone {
            // it may be waiting for this
            let _ = self.send(id, packet::SCREEN, json!({ "allowed": true }));
        }
        if what == "media" && on {
            self.ask_media(id);
        }
        self.touch();
        Ok(())
    }

    fn sharing<'a>(s: &'a State, what: &str) -> Vec<&'a Link> {
        s.store.devices.iter().filter(|(_, p)| p.allows(what)).filter_map(|(id, _)| s.trusted_link(id)).collect()
    }

    pub fn shares_clipboard(&self) -> bool {
        self.anyone("clipboard")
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
        for l in Self::sharing(&s, "clipboard") {
            let _ = l.tx.try_send(line.clone());
        }
    }

    fn copy_here(&self, text: &str) {
        self.clip().last = text.into();
        self.job(Job::Copy(text.into()));
    }
}

const MAX_PLAYERS: usize = 16;

/// Keep what a player says. Returns players we know nothing about yet.
fn media(have: &mut BTreeMap<String, Value>, p: &Packet) -> Vec<String> {
    if let Some(list) = p.body.get("playerList").and_then(Value::as_array) {
        let names: Vec<&str> = list.iter().filter_map(Value::as_str).filter(|n| n.len() < 200).take(MAX_PLAYERS).collect();
        have.retain(|n, _| names.contains(&n.as_str()));
        return names.into_iter().filter(|n| !have.contains_key(*n)).map(String::from).collect();
    }
    let Some(name) = p.text("player").filter(|n| n.len() < 200) else { return vec![] };
    if !have.contains_key(name) && have.len() >= MAX_PLAYERS {
        return vec![];
    }
    let v = have.entry(name.into()).or_insert_with(|| json!({ "player": name, "title": "", "artist": "", "playing": false, "volume": null, "next": false, "previous": false }));
    // a message has only what changed
    for (from, to) in [("title", "title"), ("artist", "artist")] {
        if let Some(t) = p.text(from) {
            v[to] = plain(t, 200).into();
        }
    }
    for (from, to) in [("isPlaying", "playing"), ("canGoNext", "next"), ("canGoPrevious", "previous")] {
        if let Some(b) = p.body.get(from).and_then(Value::as_bool) {
            v[to] = b.into();
        }
    }
    if let Some(n) = p.number("volume") {
        v["volume"] = n.clamp(0, 100).into();
    }
    vec![]
}

fn volume(have: &mut Vec<Value>, p: &Packet) {
    let percent = |v: i64, max: i64| (v.clamp(0, max) * 100 + max / 2) / max;
    if let Some(list) = p.body.get("sinkList").and_then(Value::as_array) {
        let one = |s: &Value| {
            let max = s["maxVolume"].as_i64().filter(|m| (1..1 << 32).contains(m))?;
            Some(json!({
                "name": s["name"].as_str()?, "title": plain(s["description"].as_str().unwrap_or_default(), 60), "max": max,
                "percent": percent(s["volume"].as_i64()?, max), "muted": s["muted"] == true, "default": s["enabled"] == true,
            }))
        };
        *have = list.iter().filter_map(one).take(MAX_PLAYERS).collect();
        return;
    }
    if let Some(s) = p.text("name").and_then(|n| have.iter_mut().find(|s| s["name"] == n)) {
        if let (Some(v), Some(max)) = (p.number("volume"), s["max"].as_i64()) {
            s["percent"] = percent(v, max).into();
        }
        if let Some(m) = p.body.get("muted").and_then(Value::as_bool) {
            s["muted"] = m.into();
        }
    }
}

/// The switch that a message falls under.
fn switch_of(kind: &str) -> Option<&'static str> {
    match kind {
        packet::NOTE_REQUEST | packet::NOTE_ACTION | packet::NOTE_REPLY => Some("notifications"),
        packet::MEDIA | packet::MEDIA_REQUEST | packet::VOLUME | packet::VOLUME_REQUEST => Some("media"),
        packet::CALL | packet::CALL_MUTE => Some("calls"),
        packet::KEY => Some("slides"),
        _ => None,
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
        reply: p.text("requestReplyId").filter(|r| !r.is_empty() && r.len() < 200).map(String::from),
        icon: p.text("payloadHash").map(String::from),
        fetch: (!p.transfer.is_empty()).then(|| Fetch { cert: cert.to_vec(), route: route.clone(), packet: p }),
    }
}

fn answer(s: &State, id: &str, link: u64, yes: bool) -> bool {
    let Some(l) = s.here.get(id).and_then(|d| d.links.iter().find(|l| l.id == link)) else { return false };
    l.tx.try_send(Packet::new(PAIR, json!({ "pair": yes })).line()).is_ok()
}

async fn copy<R: AsyncRead + Unpin, S: AsyncRead + AsyncWrite + Unpin>(from: R, to: &mut S, size: u64, progress: &watch::Sender<u64>) -> Result<()> {
    let mut file = from.take(size);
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
