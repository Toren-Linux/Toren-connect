//! Music and sound of this computer, for the phones that may control them.
//! Players are reached over the session bus (MPRIS), the volume with pactl.

use crate::core::Core;
use crate::packet::{self, BATTERY, MEDIA, MEDIA_REQUEST, VOLUME, VOLUME_REQUEST};
use anyhow::{Context, Result, bail};
use futures_lite::StreamExt;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::time::timeout;
use zbus::zvariant::OwnedValue;
use zbus::{MatchRule, MessageStream};

pub enum Ask {
    Music { id: String, body: Map<String, Value> },
    Volume { id: String, body: Map<String, Value> },
    /// A call began or ended.
    Call(bool),
}

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const OBJECT: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// 100% for pactl.
const FULL: i64 = 65536;

struct Player {
    bus_name: String,
    state: Value,
}

struct Media {
    core: Arc<Core>,
    bus: Option<zbus::Connection>,
    players: BTreeMap<String, Player>,
    sinks: Vec<Value>,
    /// Players that stopped for a call.
    paused: Vec<String>,
    known: HashSet<String>,
    battery: Option<(i64, bool)>,
}

pub async fn run(core: Arc<Core>, mut asks: mpsc::Receiver<Ask>) {
    let mut m = Media { core: core.clone(), bus: None, players: BTreeMap::new(), sinks: vec![], paused: vec![], known: HashSet::new(), battery: None };
    let mut changes = core.changes();
    let mut signals: Option<MessageStream> = None;
    let mut sound: Option<(Child, Lines<BufReader<ChildStdout>>)> = None;
    loop {
        changes.borrow_and_update();
        let listening = core.anyone("media");
        if listening && signals.is_none() {
            signals = match watch_players().await {
                Ok((bus, s)) => {
                    m.bus = Some(bus);
                    Some(s)
                }
                Err(_) => None,
            };
            m.refresh_players().await;
        } else if !listening {
            (signals, sound) = (None, None);
        }
        if listening && sound.is_none() {
            sound = watch_sound().ok();
            m.refresh_sinks().await;
        }
        m.newcomers();
        tokio::select! {
            a = asks.recv() => match a {
                Some(a) => if let Err(e) = m.answer(a).await { eprintln!("media: {e:#}") },
                None => return,
            },
            r = changes.changed() => if r.is_err() { return },
            s = async { signals.as_mut().unwrap().next().await }, if signals.is_some() => {
                if s.is_none() {
                    signals = None;
                    continue;
                }
                // a new song comes as several changes
                tokio::time::sleep(Duration::from_millis(120)).await;
                while let Some(s) = signals.as_mut() {
                    if !matches!(timeout(Duration::ZERO, s.next()).await, Ok(Some(_))) {
                        break;
                    }
                }
                m.refresh_players().await;
            }
            l = async { sound.as_mut().unwrap().1.next_line().await }, if sound.is_some() => match l {
                Ok(Some(l)) => if l.contains("sink ") || l.contains("server") { m.refresh_sinks().await },
                // no sound server right now; do not start pactl over and over
                _ => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    sound = None;
                }
            },
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
    }
}

impl Media {
    /// Tell a phone that just connected, and all of them when it changed.
    fn newcomers(&mut self) {
        let here = self.core.connected();
        let battery = battery(Path::new("/sys/class/power_supply"));
        for id in &here {
            let new = !self.known.contains(id);
            if new {
                self.core.ask_media(id);
            }
            if let Some((charge, charging)) = battery.filter(|b| new || Some(*b) != self.battery) {
                let _ = self.core.send(id, BATTERY, json!({ "currentCharge": charge, "isCharging": charging, "thresholdEvent": 0 }));
            }
        }
        self.battery = battery;
        self.known = here;
    }

    async fn answer(&mut self, a: Ask) -> Result<()> {
        match a {
            Ask::Music { id, body } => self.music(&id, &body).await,
            Ask::Volume { id, body } => self.volume(&id, &body).await,
            Ask::Call(true) => {
                self.refresh_players().await;
                let playing: Vec<String> = self.players.values().filter(|p| p.state["isPlaying"] == true).map(|p| p.bus_name.clone()).collect();
                for p in playing {
                    self.call(&p, "Pause").await?;
                    self.paused.push(p);
                }
                Ok(())
            }
            Ask::Call(false) => {
                for p in std::mem::take(&mut self.paused) {
                    // it may have been closed meanwhile
                    let _ = self.call(&p, "Play").await;
                }
                Ok(())
            }
        }
    }

    fn list(&self) -> Value {
        json!({ "playerList": self.players.keys().collect::<Vec<_>>(), "supportAlbumArtPayload": false })
    }

    async fn music(&mut self, id: &str, body: &Map<String, Value>) -> Result<()> {
        let on = |k: &str| body.get(k) == Some(&Value::Bool(true));
        if self.bus.is_none() || on("requestPlayerList") || on("requestNowPlaying") {
            self.refresh_players().await;
        }
        if on("requestPlayerList") {
            self.core.send(id, MEDIA, self.list())?;
        }
        let Some(p) = body.get("player").and_then(Value::as_str).and_then(|p| self.players.get(p)) else { return Ok(()) };
        if on("requestNowPlaying") || on("requestVolume") {
            self.core.send(id, MEDIA, p.state.clone())?;
        }
        let bus_name = p.bus_name.clone();
        if let Some(what) = body.get("action").and_then(Value::as_str) {
            if !["Play", "Pause", "PlayPause", "Next", "Previous", "Stop"].contains(&what) {
                bail!("unknown button");
            }
            self.call(&bus_name, what).await?;
        }
        if let Some(v) = body.get("setVolume").and_then(Value::as_i64) {
            let v = v.clamp(0, 100) as f64 / 100.0;
            let bus = self.bus.as_ref().context("no session bus")?;
            zbus::Proxy::new(bus, bus_name, OBJECT, PLAYER).await?.set_property("Volume", v).await?;
        }
        Ok(())
    }

    async fn call(&self, player: &str, what: &str) -> Result<()> {
        let bus = self.bus.as_ref().context("no session bus")?;
        timeout(Duration::from_secs(3), bus.call_method(Some(player), OBJECT, Some(PLAYER), what, &())).await.context("the player does not answer")??;
        Ok(())
    }

    async fn refresh_players(&mut self) {
        if self.bus.as_ref().is_none_or(|b| b.is_closed()) {
            self.bus = zbus::Connection::session().await.ok();
        }
        let Some(bus) = &self.bus else { return };
        let now = timeout(Duration::from_secs(5), players(bus)).await.ok().and_then(Result::ok).unwrap_or_default();
        let same = now.keys().eq(self.players.keys());
        let old = std::mem::replace(&mut self.players, now);
        if !same {
            self.core.tell_all("media", MEDIA, &self.list());
        }
        for (name, p) in &self.players {
            if old.get(name).is_none_or(|o| settled(&o.state) != settled(&p.state)) {
                self.core.tell_all("media", MEDIA, &p.state);
            }
        }
    }

    async fn volume(&mut self, id: &str, body: &Map<String, Value>) -> Result<()> {
        if self.sinks.is_empty() || body.contains_key("requestSinks") {
            self.sinks = sinks().await?;
        }
        if body.contains_key("requestSinks") {
            self.core.send(id, VOLUME, json!({ "sinkList": self.sinks }))?;
        }
        // only something that is really there gets into a command
        let Some(name) = body.get("name").and_then(Value::as_str).filter(|n| !n.starts_with('-') && self.sinks.iter().any(|s| s["name"] == *n)) else { return Ok(()) };
        if let Some(v) = body.get("volume").and_then(Value::as_i64) {
            pactl(&["set-sink-volume", name, &v.clamp(0, FULL).to_string()]).await?;
        }
        if let Some(m) = body.get("muted").and_then(Value::as_bool) {
            pactl(&["set-sink-mute", name, if m { "1" } else { "0" }]).await?;
        }
        Ok(())
    }

    async fn refresh_sinks(&mut self) {
        let now = sinks().await.unwrap_or_default();
        if now != self.sinks {
            self.sinks = now;
            self.core.tell_all("media", VOLUME, &json!({ "sinkList": self.sinks }));
        }
    }
}

/// The position moves all the time; that alone is no news.
fn settled(state: &Value) -> Value {
    let mut s = state.clone();
    s["pos"] = Value::Null;
    s
}

async fn watch_players() -> Result<(zbus::Connection, MessageStream)> {
    let bus = zbus::Connection::session().await?;
    // the bus tells of players that come and go; both kinds arrive in one stream
    let owners = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface("org.freedesktop.DBus")?.member("NameOwnerChanged")?.arg0ns("org.mpris.MediaPlayer2")?.build();
    zbus::fdo::DBusProxy::new(&bus).await?.add_match_rule(owners).await?;
    let props = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface("org.freedesktop.DBus.Properties")?.path(OBJECT)?.build();
    zbus::fdo::DBusProxy::new(&bus).await?.add_match_rule(props).await?;
    // a connection of its own for listening, so our own calls do not wake us
    let calls = zbus::Connection::session().await?;
    Ok((calls, MessageStream::from(bus)))
}

async fn players(bus: &zbus::Connection) -> Result<BTreeMap<String, Player>> {
    let mut out = BTreeMap::new();
    let mut names: Vec<String> = zbus::fdo::DBusProxy::new(bus).await?.list_names().await?.iter().map(ToString::to_string).filter(|n| n.starts_with(PREFIX) && !n.ends_with(".playerctld")).collect();
    names.sort();
    for bus_name in names.into_iter().take(16) {
        // one that hangs must not hide the others
        let Ok(Ok(state)) = timeout(Duration::from_secs(1), player(bus, &bus_name)).await else { continue };
        let name = state["player"].as_str().unwrap_or_default().to_string();
        let mut unique = name.clone();
        let mut n = 2;
        while out.contains_key(&unique) {
            unique = format!("{name} {n}");
            n += 1;
        }
        let mut state = state;
        state["player"] = unique.clone().into();
        out.insert(unique, Player { bus_name, state });
    }
    Ok(out)
}

async fn player(bus: &zbus::Connection, name: &str) -> Result<Value> {
    let props = zbus::fdo::PropertiesProxy::builder(bus).destination(name)?.path(OBJECT)?.build().await?;
    let identity = props.get("org.mpris.MediaPlayer2".try_into()?, "Identity").await.ok().and_then(|v| String::try_from(v).ok());
    let all = props.get_all(PLAYER.try_into()?).await?;
    let flag = |k: &str| all.get(k).and_then(|v| v.downcast_ref::<bool>().ok()).unwrap_or(false);
    let meta: HashMap<String, OwnedValue> = all.get("Metadata").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
    let text = |k: &str| meta.get(k).and_then(|v| v.downcast_ref::<String>().ok()).unwrap_or_default();
    let artist: Vec<String> = meta.get("xesam:artist").and_then(|v| v.try_clone().ok()).and_then(|v| v.try_into().ok()).unwrap_or_default();
    let micro = |v: Option<&OwnedValue>| v.and_then(|v| v.downcast_ref::<i64>().ok().or_else(|| v.downcast_ref::<u64>().ok().map(|n| n as i64))).unwrap_or(0) / 1000;
    let volume = all.get("Volume").and_then(|v| v.downcast_ref::<f64>().ok()).unwrap_or(1.0);
    Ok(json!({
        "player": identity.as_deref().and_then(packet::clean_name).unwrap_or_else(|| name[PREFIX.len()..].to_string()),
        "title": text("xesam:title"), "artist": artist.join(", "), "album": text("xesam:album"),
        "isPlaying": all.get("PlaybackStatus").and_then(|v| v.downcast_ref::<String>().ok()).as_deref() == Some("Playing"),
        "pos": micro(all.get("Position")), "length": micro(meta.get("mpris:length")),
        "volume": (volume * 100.0).round().clamp(0.0, 100.0) as i64,
        "canPlay": flag("CanPlay"), "canPause": flag("CanPause"), "canGoNext": flag("CanGoNext"), "canGoPrevious": flag("CanGoPrevious"), "canSeek": false,
    }))
}

fn watch_sound() -> Result<(Child, Lines<BufReader<ChildStdout>>)> {
    let mut c = Command::new("pactl");
    c.arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut child = c.spawn()?;
    let out = child.stdout.take().context("no output")?;
    Ok((child, BufReader::new(out).lines()))
}

pub async fn pactl(args: &[&str]) -> Result<Vec<u8>> {
    let mut c = Command::new("pactl");
    c.args(args).env("LC_ALL", "C").stdin(Stdio::null()).kill_on_drop(true);
    let out = timeout(Duration::from_secs(5), c.output()).await.context("the sound server does not answer")??;
    if !out.status.success() {
        bail!("pactl {} failed", args[0]);
    }
    Ok(out.stdout)
}

async fn sinks() -> Result<Vec<Value>> {
    let (list, default) = tokio::try_join!(pactl(&["-f", "json", "list", "sinks"]), pactl(&["get-default-sink"]))?;
    Ok(read_sinks(&serde_json::from_slice(&list)?, String::from_utf8_lossy(&default).trim()))
}

fn read_sinks(list: &Value, default: &str) -> Vec<Value> {
    let one = |s: &Value| {
        let volume = s["volume"].as_object()?.values().filter_map(|c| c["value"].as_i64()).max()?;
        Some(json!({ "name": s["name"].as_str()?, "description": s["description"], "muted": s["mute"] == true, "volume": volume, "maxVolume": FULL, "enabled": s["name"] == default }))
    };
    list.as_array().into_iter().flatten().filter_map(one).take(16).collect()
}

/// Charge and whether it is plugged in. None on a computer without a battery.
fn battery(dir: &Path) -> Option<(i64, bool)> {
    let read = |d: &Path, f: &str| std::fs::read_to_string(d.join(f)).ok().map(|s| s.trim().to_string());
    let bats = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    // a mouse has a battery too, with the scope "Device"
    let bat = bats.filter(|b| read(b, "type").as_deref() == Some("Battery") && read(b, "scope").as_deref() != Some("Device")).min()?;
    let charge = read(&bat, "capacity")?.parse::<i64>().ok()?.clamp(0, 100);
    Some((charge, read(&bat, "status").is_some_and(|s| s != "Discharging")))
}

/// Which message a phone's request is.
pub fn ask(id: String, kind: &str, body: Map<String, Value>) -> Option<Ask> {
    match kind {
        MEDIA_REQUEST => Some(Ask::Music { id, body }),
        VOLUME_REQUEST => Some(Ask::Volume { id, body }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sinks_are_read() {
        let list = json!([{ "name": "a", "description": "Speaker", "mute": false, "volume": { "l": { "value": 100 }, "r": { "value": 200 } } }, { "name": "broken" }]);
        let s = read_sinks(&list, "a");
        assert_eq!(s, [json!({ "name": "a", "description": "Speaker", "muted": false, "volume": 200, "maxVolume": FULL, "enabled": true })]);
    }

    #[test]
    fn the_battery_is_the_computers_own() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(battery(d.path()), None);
        for (name, files) in [("AC", vec![("type", "Mains")]), ("A-mouse", vec![("type", "Battery"), ("scope", "Device"), ("capacity", "3")]), ("BAT1", vec![("type", "Battery"), ("capacity", "80\n"), ("status", "Discharging")])] {
            std::fs::create_dir(d.path().join(name)).unwrap();
            for (f, v) in files {
                std::fs::write(d.path().join(name).join(f), v).unwrap();
            }
        }
        assert_eq!(battery(d.path()), Some((80, false)));
    }
}
