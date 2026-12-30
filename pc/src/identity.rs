//! This computer's own key, and the devices it is paired with.

use crate::packet::{self, Packet, hidden};
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// What only the phone sends, what only the computer sends, and what both do.
const FROM_PHONE: &[&str] = &[packet::NOTE, packet::SIGNAL, packet::CALL, packet::VOLUME_REQUEST, packet::KEY];
const FROM_COMPUTER: &[&str] = &[packet::NOTE_REQUEST, packet::NOTE_ACTION, packet::NOTE_REPLY, packet::RING, packet::CALL_MUTE, packet::VOLUME];
const FROM_BOTH: &[&str] = &[packet::BATTERY, packet::SHARE, packet::CLIPBOARD, packet::PING, packet::MEDIA, packet::MEDIA_REQUEST];

/// What can be switched for each device, and how it starts.
pub const SWITCHES: &[(&str, bool)] = &[("notifications", true), ("clipboard", false), ("media", true), ("calls", true), ("slides", false), ("screen", false), ("touch", false)];

#[derive(Clone)]
pub struct Me {
    pub id: String,
    pub name: String,
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
    pub phone: bool,
}

impl Me {
    /// Read the key, or make one the first time.
    pub fn load(dir: &Path, name: &str) -> Result<Me> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| format!("cannot make {}", dir.display()))?;
        let file = dir.join("identity.json");
        match fs::read(&file) {
            Ok(text) => {
                let v: Value = serde_json::from_slice(&text).with_context(|| format!("{} is damaged", file.display()))?;
                let id = v["id"].as_str().unwrap_or_default().to_string();
                let cert = B64.decode(v["cert"].as_str().unwrap_or_default())?;
                let key = B64.decode(v["key"].as_str().unwrap_or_default())?;
                if !packet::valid_id(&id) || cert.is_empty() || key.is_empty() {
                    bail!("{} is damaged", file.display());
                }
                Ok(Me { id, name: name.into(), cert, key, phone: false })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let me = Me::create(name)?;
                let v = json!({ "id": me.id, "cert": B64.encode(&me.cert), "key": B64.encode(&me.key) });
                write_private(&file, v.to_string().as_bytes())?;
                Ok(me)
            }
            Err(e) => Err(e).with_context(|| format!("cannot read {}", file.display())),
        }
    }

    pub fn create(name: &str) -> Result<Me> {
        let id = hex(&random::<16>());
        let key = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::default();
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, id.clone());
        dn.push(rcgen::DnType::OrganizationalUnitName, "KDE Connect");
        dn.push(rcgen::DnType::OrganizationName, "KDE");
        params.distinguished_name = dn;
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2060, 1, 1);
        let cert = params.self_signed(&key)?;
        Ok(Me { id, name: name.into(), cert: cert.der().to_vec(), key: key.serialize_der(), phone: false })
    }

    /// What is said before the connection is encrypted, for everyone on the
    /// network to hear: not the name, which is often a person's.
    pub fn hello(&self) -> Packet {
        let mut p = self.introduction();
        p.body.insert("deviceName".into(), "Toren Connect".into());
        p
    }

    pub fn introduction(&self) -> Packet {
        let (mine, theirs) = if self.phone { (FROM_PHONE, FROM_COMPUTER) } else { (FROM_COMPUTER, FROM_PHONE) };
        Packet::new(
            packet::IDENTITY,
            json!({
                "deviceId": self.id, "deviceName": self.name, "deviceType": if self.phone { "phone" } else { "laptop" },
                "protocolVersion": packet::PROTOCOL,
                "incomingCapabilities": ([theirs, FROM_BOTH].concat()), "outgoingCapabilities": ([mine, FROM_BOTH].concat()),
            }),
        )
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    SystemRandom::new().fill(&mut b).expect("the system has no random numbers");
    b
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The code both screens show while pairing. It covers both keys and the time
/// of the request, so a computer in the middle cannot show the same one.
pub fn check_code(cert_a: &[u8], cert_b: &[u8], timestamp: i64) -> Result<String> {
    let (a, b) = (public_key(cert_a)?, public_key(cert_b)?);
    let (first, second) = if a < b { (b, a) } else { (a, b) };
    let mut h = digest::Context::new(&digest::SHA256);
    h.update(&first);
    h.update(&second);
    h.update(timestamp.to_string().as_bytes());
    Ok(hex(&h.finish().as_ref()[..4]).to_uppercase())
}

pub fn public_key(cert: &[u8]) -> Result<Vec<u8>> {
    let der = rustls::pki_types::CertificateDer::from(cert);
    let cert = webpki::EndEntityCert::try_from(&der).map_err(|e| anyhow::anyhow!("a certificate cannot be read: {e:?}"))?;
    Ok(cert.subject_public_key_info().to_vec())
}

pub fn to_pem(cert: &[u8]) -> String {
    let b = B64.encode(cert);
    let lines: Vec<&str> = b.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}

pub fn from_pem(text: &str) -> Result<Vec<u8>> {
    let inner: String = text.lines().filter(|l| !l.starts_with("-----")).flat_map(str::chars).filter(|c| !c.is_whitespace()).collect();
    let der = B64.decode(inner).context("a certificate cannot be read")?;
    public_key(&der)?;
    Ok(der)
}

/// A device the person said yes to.
#[derive(Clone, Debug, PartialEq)]
pub struct Paired {
    pub name: String,
    pub kind: String,
    pub cert: Vec<u8>,
    /// Its Bluetooth address, once it was paired over Bluetooth too.
    pub bluetooth: Option<String>,
    /// Its last address on a network, for networks that do not pass on
    /// what is sent to everyone.
    pub at: Option<IpAddr>,
    /// Where our own app finds the computer over Bluetooth.
    pub radio: Option<String>,
    /// What the person switched, by name.
    pub switched: BTreeMap<String, bool>,
}

impl Paired {
    pub fn allows(&self, what: &str) -> bool {
        self.switched.get(what).copied().unwrap_or_else(|| SWITCHES.iter().any(|(k, on)| *k == what && *on))
    }
}

pub struct Store {
    file: PathBuf,
    pub devices: BTreeMap<String, Paired>,
}

impl Store {
    pub fn load(dir: &Path) -> Result<Store> {
        let file = dir.join("devices.json");
        let mut devices = BTreeMap::new();
        match fs::read(&file) {
            Ok(text) => {
                let v: Value = serde_json::from_slice(&text).with_context(|| format!("{} is damaged", file.display()))?;
                for (id, d) in v.as_object().into_iter().flatten() {
                    let cert = B64.decode(d["cert"].as_str().unwrap_or_default()).unwrap_or_default();
                    if !packet::valid_id(id) || cert.is_empty() {
                        continue;
                    }
                    let text = |k: &str| d[k].as_str().unwrap_or_default().replace(hidden, "");
                    let bluetooth = d["bluetooth"].as_str().map(String::from);
                    let at = d["at"].as_str().and_then(|a| a.parse().ok());
                    let radio = d["radio"].as_str().map(String::from);
                    let switched = SWITCHES.iter().filter_map(|(k, _)| Some((k.to_string(), d[*k].as_bool()?))).collect();
                    devices.insert(id.clone(), Paired { name: text("name"), kind: text("kind"), cert, bluetooth, at, radio, switched });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
        }
        Ok(Store { file, devices })
    }

    pub fn save(&self) -> Result<()> {
        let v: serde_json::Map<String, Value> = self
            .devices
            .iter()
            .map(|(id, d)| {
                let mut v = json!({ "name": d.name, "kind": d.kind, "cert": B64.encode(&d.cert), "bluetooth": d.bluetooth, "at": d.at, "radio": d.radio });
                for (k, on) in &d.switched {
                    v[k] = (*on).into();
                }
                (id.clone(), v)
            })
            .collect();
        write_private(&self.file, serde_json::to_string_pretty(&v)?.as_bytes())
    }
}

/// Write a file only this user can read, all of it or nothing.
pub fn write_private(file: &Path, data: &[u8]) -> Result<()> {
    let tmp = file.with_extension("new");
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).with_context(|| format!("cannot write {}", tmp.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, file).with_context(|| format!("cannot write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_key_is_kept_and_private() {
        let d = tempfile::tempdir().unwrap();
        let a = Me::load(d.path(), "pc").unwrap();
        let b = Me::load(d.path(), "pc").unwrap();
        assert!(a.id == b.id && a.cert == b.cert && packet::valid_id(&a.id));
        let mode = fs::metadata(d.path().join("identity.json")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::write(d.path().join("identity.json"), "{").unwrap();
        assert!(Me::load(d.path(), "pc").is_err(), "a damaged key is never replaced without saying so");
    }

    #[test]
    fn both_sides_get_the_same_code() {
        let (a, b, c) = (Me::create("a").unwrap(), Me::create("b").unwrap(), Me::create("c").unwrap());
        let code = check_code(&a.cert, &b.cert, 1700000000).unwrap();
        assert_eq!(code, check_code(&b.cert, &a.cert, 1700000000).unwrap());
        assert_eq!(code.len(), 8);
        assert_ne!(code, check_code(&a.cert, &b.cert, 1700000001).unwrap());
        assert_ne!(code, check_code(&a.cert, &c.cert, 1700000000).unwrap());
        assert!(check_code(&a.cert, b"junk", 1).is_err());
    }

    #[test]
    fn certificates_and_devices_survive() {
        let a = Me::create("a").unwrap();
        assert_eq!(from_pem(&to_pem(&a.cert)).unwrap(), a.cert);
        assert!(from_pem("hello").is_err());
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::load(d.path()).unwrap();
        let p = Paired { name: "Phone".into(), kind: "phone".into(), cert: a.cert.clone(), bluetooth: Some("AA:BB".into()), at: "10.0.0.2".parse().ok(), radio: Some("CC".into()), switched: [("clipboard".to_string(), true)].into() };
        assert!(p.allows("clipboard") && p.allows("notifications") && !p.allows("slides") && !p.allows("other"));
        s.devices.insert(a.id.clone(), p);
        s.save().unwrap();
        assert_eq!(Store::load(d.path()).unwrap().devices, s.devices);
    }
}
