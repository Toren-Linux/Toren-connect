//! The messages: one JSON object per line.

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const PROTOCOL: i64 = 8;
pub const IDENTITY: &str = "kdeconnect.identity";
pub const PAIR: &str = "kdeconnect.pair";
pub const BATTERY: &str = "kdeconnect.battery";
pub const SHARE: &str = "kdeconnect.share.request";
pub const CLIPBOARD: &str = "kdeconnect.clipboard";
pub const NOTE: &str = "kdeconnect.notification";
pub const NOTE_REQUEST: &str = "kdeconnect.notification.request";
pub const NOTE_ACTION: &str = "kdeconnect.notification.action";
pub const NOTE_REPLY: &str = "kdeconnect.notification.reply";
pub const CALL: &str = "kdeconnect.telephony";
pub const CALL_MUTE: &str = "kdeconnect.telephony.request_mute";
pub const MEDIA: &str = "kdeconnect.mpris";
pub const MEDIA_REQUEST: &str = "kdeconnect.mpris.request";
pub const VOLUME: &str = "kdeconnect.systemvolume";
pub const VOLUME_REQUEST: &str = "kdeconnect.systemvolume.request";
pub const KEY: &str = "kdeconnect.mousepad.request";
pub const RING: &str = "kdeconnect.findmyphone.request";
pub const SIGNAL: &str = "kdeconnect.connectivity_report";
/// Ours: the phone rings this computer or stops it, and hears whether it rings.
pub const FIND: &str = "toren.find";
/// Ours: which app the phone has, that there is a newer one, and that one.
pub const APP: &str = "toren.app";
/// Ours: the phone wants to be a screen of this computer; and the pictures.
pub const SCREEN: &str = "toren.screen";
pub const PING: &str = "kdeconnect.ping";

/// The longest line taken from a device that is not paired, and from one that is.
pub const MAX_UNPAIRED: usize = 64 * 1024;
pub const MAX_PAIRED: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub kind: String,
    pub body: Map<String, Value>,
    /// Bytes that follow on another connection. -1 is "until it ends".
    pub payload_size: Option<i64>,
    pub transfer: Map<String, Value>,
}

impl Packet {
    pub fn new(kind: &str, body: Value) -> Packet {
        let body = if let Value::Object(m) = body { m } else { Map::new() };
        Packet { kind: kind.into(), body, payload_size: None, transfer: Map::new() }
    }

    pub fn parse(line: &[u8]) -> Result<Packet> {
        let v: Value = serde_json::from_slice(line).context("not a message")?;
        let Some(kind) = v["type"].as_str() else { bail!("a message without a type") };
        let map = |k: &str| v[k].as_object().cloned().unwrap_or_default();
        Ok(Packet {
            kind: kind.into(),
            body: map("body"),
            payload_size: v["payloadSize"].as_i64(),
            transfer: map("payloadTransferInfo"),
        })
    }

    pub fn line(&self) -> Vec<u8> {
        let mut v = json!({ "id": now().as_millis() as u64, "type": self.kind, "body": self.body });
        if let Some(size) = self.payload_size {
            v["payloadSize"] = size.into();
            v["payloadTransferInfo"] = Value::Object(self.transfer.clone());
        }
        let mut out = v.to_string().into_bytes();
        out.push(b'\n');
        out
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.body.get(key)?.as_str()
    }

    /// Some versions write numbers as text.
    pub fn number(&self, key: &str) -> Option<i64> {
        let v = self.body.get(key)?;
        v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.parse().ok())
    }

    pub fn flag(&self, key: &str) -> bool {
        self.body.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
}

pub fn now() -> std::time::Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Who a device says it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub protocol: i64,
}

impl Peer {
    pub fn from(p: &Packet) -> Result<Peer> {
        if p.kind != IDENTITY {
            bail!("expected an introduction, got {:?}", clean_name(&p.kind).unwrap_or_default());
        }
        let id = p.text("deviceId").unwrap_or_default();
        if !valid_id(id) {
            bail!("the device id is not valid");
        }
        let Some(name) = p.text("deviceName").and_then(clean_name) else { bail!("the device has no name") };
        let kind = p.text("deviceType").filter(|k| ["phone", "tablet", "laptop", "tv"].contains(k)).unwrap_or("desktop");
        Ok(Peer { id: id.into(), name, kind: kind.into(), protocol: p.number("protocolVersion").unwrap_or(0) })
    }
}

pub fn valid_id(id: &str) -> bool {
    (32..=38).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A name that is safe to print and show: no control or invisible direction
/// characters, 32 letters at most.
pub fn clean_name(s: &str) -> Option<String> {
    let out: String = s.chars().filter(|c| !hidden(*c)).take(32).collect();
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

pub fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Read up to a newline, never keeping more than `max` bytes, and never reading
/// past the newline when `r` has no buffer. None when the other side closed.
pub async fn read_line<R: AsyncRead + Unpin>(r: &mut R, max: usize) -> Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let mut b = [0u8];
        if r.read(&mut b).await? == 0 {
            return if line.is_empty() { Ok(None) } else { bail!("cut off in the middle of a message") };
        }
        if b[0] == b'\n' {
            return Ok(Some(line));
        }
        if line.len() >= max {
            bail!("a message is too long");
        }
        line.push(b[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_survives_the_trip() {
        let mut p = Packet::new(SHARE, json!({ "filename": "a\nb.txt", "n": 3 }));
        p.payload_size = Some(9);
        p.transfer.insert("port".into(), 1739.into());
        let line = p.line();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(Packet::parse(&line).unwrap(), p);
    }

    #[test]
    fn broken_messages_are_refused() {
        for bad in ["", "{", "[]", "3", "{\"body\":{}}", "{\"type\":4}", "\u{0}"] {
            assert!(Packet::parse(bad.as_bytes()).is_err(), "{bad:?}");
        }
        let odd = Packet::parse(br#"{"type":"x","body":7,"payloadSize":"z","payloadTransferInfo":[]}"#).unwrap();
        assert!(odd.body.is_empty() && odd.transfer.is_empty() && odd.payload_size.is_none());
    }

    #[test]
    fn introductions_are_checked() {
        let ok = json!({ "deviceId": "a".repeat(32), "deviceName": "My \u{1b}[31mphone\u{202e}", "deviceType": "phone", "protocolVersion": "8" });
        let p = Peer::from(&Packet::new(IDENTITY, ok.clone())).unwrap();
        assert_eq!((p.name.as_str(), p.protocol), ("My [31mphone", 8));
        assert!(Peer::from(&Packet::new(PAIR, ok.clone())).is_err());
        for (k, v) in [("deviceId", "../../../../../../../../../etc/pass"), ("deviceId", "short"), ("deviceName", " \n ")] {
            let mut bad = ok.clone();
            bad[k] = v.into();
            assert!(Peer::from(&Packet::new(IDENTITY, bad)).is_err());
        }
    }

    #[tokio::test]
    async fn long_lines_stop_early() {
        assert!(read_line(&mut &vec![b'a'; 100][..], 50).await.is_err());
        assert!(read_line(&mut &b"half"[..], 50).await.is_err());
        assert_eq!(read_line(&mut &b""[..], 50).await.unwrap(), None);
        let mut two = &b"one\ntwo\n"[..];
        assert_eq!(read_line(&mut two, 3).await.unwrap().unwrap(), b"one");
        assert_eq!(two, b"two\n");
    }
}
