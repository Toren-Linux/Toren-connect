//! Makes a phone app that belongs to this computer.
//!
//! Toren brings the app unsigned, so nobody can install it as it is. This puts
//! a file into it that says which computer it is for, with a secret that lets
//! one phone in, and signs it with a key that only this computer has. The app
//! then talks to no other computer, and this computer takes no other app.

use crate::identity::{Me, hex, random, write_private};
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use ring::digest::{SHA256, digest};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the app is called, here and on its way to a phone.
pub const FILE: &str = "toren-connect.apk";
/// Where the app finds out whose it is.
pub const NOTE: &str = "assets/computer";
/// How long a new app may take to be opened on a phone.
const LASTS: u64 = 3600;

/// The secret in the app that was made last. It lets in one phone, once.
pub struct Ticket;

impl Ticket {
    pub fn read(data: &Path) -> Option<[u8; 16]> {
        Self::left(data).map(|(s, _)| s)
    }

    fn left(data: &Path) -> Option<([u8; 16], u64)> {
        let v: Value = serde_json::from_slice(&std::fs::read(data.join("ticket.json")).ok()?).ok()?;
        let left = v["until"].as_u64()?.checked_sub(crate::packet::now().as_secs()).filter(|l| *l <= LASTS)?;
        Some((B64.decode(v["secret"].as_str()?).ok()?.try_into().ok()?, left))
    }

    /// The one that is still good, so that closing and opening a window does
    /// not spoil an app that is just being installed; or a new one.
    pub fn issue(data: &Path) -> Result<[u8; 16]> {
        if let Some((s, 900..)) = Self::left(data) {
            return Ok(s);
        }
        let s = random::<16>();
        write_private(&data.join("ticket.json"), json!({ "secret": B64.encode(s), "until": crate::packet::now().as_secs() + LASTS }).to_string().as_bytes())?;
        Ok(s)
    }

    /// It was used, or the phone is not wanted any more.
    pub fn end(data: &Path) {
        let _ = std::fs::remove_file(data.join("ticket.json"));
    }
}

/// The key this computer signs its apps with. It stays the same, so that a new
/// app replaces the old one on the phone.
pub struct Signer {
    cert: Vec<u8>,
    key: Vec<u8>,
}

impl Signer {
    pub fn load(data: &Path) -> Result<Signer> {
        let file = data.join("app-key.json");
        match std::fs::read(&file) {
            Ok(t) => {
                let v: Value = serde_json::from_slice(&t).with_context(|| format!("{} is damaged", file.display()))?;
                let part = |k: &str| B64.decode(v[k].as_str().unwrap_or_default()).ok().filter(|b| !b.is_empty()).with_context(|| format!("{} is damaged", file.display()));
                Ok(Signer { cert: part("cert")?, key: part("key")? })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // a key of its own: the one for connections signs nothing else
                let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
                let mut about = rcgen::CertificateParams::default();
                about.distinguished_name = rcgen::DistinguishedName::new();
                about.distinguished_name.push(rcgen::DnType::CommonName, format!("Toren Connect {}", hex(&random::<8>())));
                (about.not_before, about.not_after) = (rcgen::date_time_ymd(2020, 1, 1), rcgen::date_time_ymd(2060, 1, 1));
                let made = Signer { cert: about.self_signed(&key)?.der().to_vec(), key: key.serialize_der() };
                write_private(&file, json!({ "cert": B64.encode(&made.cert), "key": B64.encode(&made.key) }).to_string().as_bytes())?;
                Ok(made)
            }
            Err(e) => Err(e).with_context(|| format!("cannot read {}", file.display())),
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u16::from_le_bytes(*b.get(at..).and_then(|b| b.first_chunk()).context("the app file is damaged")?).into())
}

fn u32_at(b: &[u8], at: usize) -> Result<usize> {
    Ok(u32::from_le_bytes(*b.get(at..).and_then(|b| b.first_chunk()).context("the app file is damaged")?) as usize)
}

const END: &[u8] = b"PK\x05\x06";
const ENTRY: &[u8] = b"PK\x01\x02";
const MAGIC: &[u8] = b"APK Sig Block 42";

/// A zip file in its three parts: the files, the list of them, and the end.
struct Zip<'a> {
    files: &'a [u8],
    list: &'a [u8],
    count: usize,
}

fn open(apk: &[u8]) -> Result<Zip<'_>> {
    // no comment after the end, as the Android tools write it
    let end = apk.len().checked_sub(22).filter(|e| apk[*e..].starts_with(END)).context("the app file is damaged")?;
    let (count, size, at) = (u16_at(apk, end + 10)?, u32_at(apk, end + 12)?, u32_at(apk, end + 16)?);
    if at.checked_add(size) != Some(end) || count >= 0xffff {
        bail!("the app file is damaged");
    }
    let mut files = &apk[..at];
    // an older signature
    if files.ends_with(MAGIC) {
        let size = u32_at(files, at.checked_sub(24).context("the app file is damaged")?)?;
        files = &files[..at.checked_sub(size + 8).context("the app file is damaged")?];
    }
    Ok(Zip { files, list: &apk[at..end], count })
}

/// The app says how new it is in the name of an empty file.
const VERSION: &str = "assets/version-";

fn names(list: &[u8]) -> Result<Vec<&[u8]>> {
    let (mut at, mut names) = (0, vec![]);
    while at < list.len() {
        if !list[at..].starts_with(ENTRY) {
            bail!("the app file is damaged");
        }
        let n = u16_at(list, at + 28)?;
        names.push(list.get(at + 46..at + 46 + n).context("the app file is damaged")?);
        at += 46 + n + u16_at(list, at + 30)? + u16_at(list, at + 32)?;
    }
    Ok(names)
}

fn has(list: &[u8], name: &str) -> Result<bool> {
    Ok(names(list)?.contains(&name.as_bytes()))
}

/// Higher is newer. 0 when it does not say.
pub fn version(apk: &[u8]) -> u64 {
    let read = |n: &[u8]| std::str::from_utf8(n).ok()?.strip_prefix(VERSION)?.parse().ok();
    open(apk).and_then(|z| names(z.list)).ok().and_then(|n| n.into_iter().find_map(read)).unwrap_or(0)
}

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())))
}

/// `what` with its length before it.
fn sized(what: &[u8]) -> Vec<u8> {
    [&(what.len() as u32).to_le_bytes(), what].concat()
}

/// Put `note` into the app and sign it (APK Signature Scheme v2).
pub fn make(base: &[u8], note: &[u8], by: &Signer) -> Result<Vec<u8>> {
    let zip = open(base)?;
    if has(zip.list, NOTE)? {
        bail!("this app already belongs to a computer");
    }
    // version 1.0, no flags, stored, 1980-01-01
    let mut about = vec![10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
    about.extend(crc(note).to_le_bytes());
    about.extend((note.len() as u32).to_le_bytes());
    about.extend((note.len() as u32).to_le_bytes());
    about.extend((NOTE.len() as u16).to_le_bytes());
    about.extend([0, 0]);
    let mut out = zip.files.to_vec();
    let at = out.len() as u32;
    out.extend(b"PK\x03\x04");
    out.extend(&about);
    out.extend(NOTE.as_bytes());
    out.extend(note);
    let mut list = zip.list.to_vec();
    list.extend(ENTRY);
    list.extend([10, 0]);
    list.extend(&about);
    list.extend([0; 10]);
    list.extend(at.to_le_bytes());
    list.extend(NOTE.as_bytes());
    let count = (zip.count as u16 + 1).to_le_bytes();
    let end = |at: usize| [END, &[0; 4], &count, &count, &(list.len() as u32).to_le_bytes(), &(at as u32).to_le_bytes(), &[0, 0]].concat();

    // the signature covers the end as if there were no signature
    let mut pieces = vec![];
    for part in [&out[..], &list, &end(out.len())] {
        for c in part.chunks(1 << 20) {
            pieces.extend_from_slice(digest(&SHA256, &[&[0xa5][..], &(c.len() as u32).to_le_bytes(), c].concat()).as_ref());
        }
    }
    let top = digest(&SHA256, &[&[0x5a][..], &((pieces.len() / 32) as u32).to_le_bytes(), &pieces[..]].concat());
    // ECDSA with SHA-256
    let kind = 0x0201u32.to_le_bytes();
    let signed = [sized(&sized(&[&kind, &sized(top.as_ref())[..]].concat())), sized(&sized(&by.cert)), sized(&[])].concat();
    let rng = ring::rand::SystemRandom::new();
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &by.key, &rng).map_err(|_| anyhow::anyhow!("the key for the app is damaged"))?;
    let signature = key.sign(&rng, &signed).map_err(|_| anyhow::anyhow!("the app cannot be signed"))?;
    let public = crate::identity::public_key(&by.cert)?;
    let signer = [sized(&signed), sized(&sized(&[&kind, &sized(signature.as_ref())[..]].concat())), sized(&public)].concat();
    let value = sized(&sized(&signer));
    let pair = [&(value.len() as u64 + 4).to_le_bytes(), &0x7109_871au32.to_le_bytes()[..], &value].concat();
    let size = (pair.len() as u64 + 24).to_le_bytes();
    for b in [&size, &pair[..], &size, MAGIC] {
        out.extend(b);
    }
    let at = out.len();
    out.extend(&list);
    out.extend(end(at));
    Ok(out)
}

/// The app as it came with Toren, for nobody in particular yet, or one that was
/// put beside our own data.
pub fn find(data: &Path) -> Result<PathBuf> {
    // the newer one; the system's if they are the same
    let places = [data.join(FILE), Path::new("/usr/share/toren-connect").join(FILE)];
    let age = |p: &PathBuf| std::fs::read(p).map_or(0, |a| version(&a));
    places.into_iter().filter(|p| p.is_file()).max_by_key(age).context("the phone app is not on this computer")
}

/// The app for this computer, with a secret for the next phone.
pub fn app(data: &Path, base: &Path, name: &str, addresses: &[std::net::Ipv4Addr], radio: Option<&str>) -> Result<Vec<u8>> {
    let me = Me::load(data, name)?;
    let link = crate::invite::link(&me, addresses, radio, &Ticket::issue(data)?) + "&t=app";
    make(&std::fs::read(base).with_context(|| format!("cannot read {}", base.display()))?, link.as_bytes(), &Signer::load(data)?)
}

/// A newer app for a phone that is paired already. The secret in it was never
/// good for anything, so it is no way in for anybody who gets hold of it.
pub fn update(data: &Path, base: &[u8], me: &Me, addresses: &[std::net::Ipv4Addr], radio: Option<&str>) -> Result<Vec<u8>> {
    let link = crate::invite::link(me, addresses, radio, &random::<16>()) + "&t=app";
    make(base, link.as_bytes(), &Signer::load(data)?)
}

/// How long the person may take to answer after opening a new app.
pub const ANSWER: Duration = Duration::from_secs(120);

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip with one stored file, as small as it gets.
    fn base() -> Vec<u8> {
        zip(b"a.txt")
    }

    fn zip(name: &[u8]) -> Vec<u8> {
        let data = b"hello";
        let mut about = vec![10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
        about.extend(crc(data).to_le_bytes());
        about.extend([5, 0, 0, 0, 5, 0, 0, 0, name.len() as u8, 0, 0, 0]);
        let files = [&b"PK\x03\x04"[..], &about, name, data].concat();
        let list = [ENTRY, &[10, 0], &about, &[0; 14], name].concat();
        let end = [END, &[0; 4], &[1, 0, 1, 0], &(list.len() as u32).to_le_bytes(), &(files.len() as u32).to_le_bytes(), &[0, 0]].concat();
        [files, list, end].concat()
    }

    #[test]
    fn an_app_is_made_for_one_computer() {
        assert_eq!(crc(b"123456789"), 0xcbf4_3926);
        let d = tempfile::tempdir().unwrap();
        let key = Signer::load(d.path()).unwrap();
        assert_eq!(Signer::load(d.path()).unwrap().key, key.key, "the key is kept");
        let made = make(&base(), b"mine", &key).unwrap();
        let z = open(&made).unwrap();
        assert!(z.count == 2 && has(z.list, "a.txt").unwrap() && has(z.list, NOTE).unwrap());
        assert!(z.files.ends_with(b"assets/computermine"), "the signature is not part of the files");
        assert!(make(&made, b"theirs", &key).is_err(), "it cannot be given to another");
        for bad in [&b""[..], b"PK", &base()[1..], &[&base()[..], b"x"].concat()] {
            assert!(make(bad, b"x", &key).is_err());
        }
    }

    #[test]
    fn an_app_says_how_new_it_is() {
        let d = tempfile::tempdir().unwrap();
        let new = zip(b"assets/version-12");
        assert_eq!((version(&new), version(&base()), version(b"no app")), (12, 0, 0));
        assert_eq!(version(&zip(b"assets/version-12x")), 0);
        let me = Me::load(d.path(), "Desk").unwrap();
        assert_eq!(version(&update(d.path(), &new, &me, &[], None).unwrap()), 12);
        assert!(Ticket::read(d.path()).is_none(), "an update lets nobody in");
    }

    #[test]
    fn a_ticket_lasts_until_it_is_used() {
        let d = tempfile::tempdir().unwrap();
        assert!(Ticket::read(d.path()).is_none());
        let a = Ticket::issue(d.path()).unwrap();
        assert_eq!(Ticket::issue(d.path()).unwrap(), a, "a window that opens again keeps it");
        assert_eq!(Ticket::read(d.path()), Some(a));
        Ticket::end(d.path());
        assert!(Ticket::read(d.path()).is_none());
        assert_ne!(Ticket::issue(d.path()).unwrap(), a);
        let old = json!({ "secret": B64.encode(a), "until": crate::packet::now().as_secs() - 1 });
        std::fs::write(d.path().join("ticket.json"), old.to_string()).unwrap();
        assert!(Ticket::read(d.path()).is_none(), "too late");
    }
}
