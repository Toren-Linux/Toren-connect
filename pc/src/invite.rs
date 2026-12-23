//! Pairing by QR code.
//!
//! The code is a web link. What follows the `#` never leaves the phone: the
//! fingerprint of this computer's key, where to find it, and a secret that
//! works once. The app checks our key against the fingerprint, and proves with
//! the secret that it saw the code. So nobody has to compare anything.

use crate::identity::Me;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::rand::SecureRandom;
use ring::{digest, hmac};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub const PAGE: &str = "https://toren-linux.github.io/Toren-connect/";
pub const LASTS: Duration = Duration::from_secs(600);

pub struct Invite {
    pub secret: [u8; 16],
    pub until: Instant,
    /// Told the name of the device that used it.
    pub used: oneshot::Sender<String>,
}

pub struct Offer {
    pub secret: [u8; 16],
    pub link: String,
    pub used: oneshot::Receiver<String>,
}

pub fn new(me: &Me, addresses: &[Ipv4Addr]) -> anyhow::Result<(Invite, Offer)> {
    let mut secret = [0; 16];
    ring::rand::SystemRandom::new().fill(&mut secret).map_err(|_| anyhow::anyhow!("no random numbers"))?;
    let (used, heard) = oneshot::channel();
    let link = link(me, addresses, &secret);
    Ok((Invite { secret, until: Instant::now() + LASTS, used }, Offer { secret, link, used: heard }))
}

fn link(me: &Me, addresses: &[Ipv4Addr], secret: &[u8]) -> String {
    let key = B64.encode(digest::digest(&digest::SHA256, &me.cert));
    let at: Vec<String> = addresses.iter().map(ToString::to_string).collect();
    let mut name = String::new();
    for b in me.name.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => name.push(b as char),
            _ => name.push_str(&format!("%{b:02X}")),
        }
    }
    format!("{PAGE}#v=1&i={}&n={name}&k={key}&s={}&a={}", me.id, B64.encode(secret), at.join(","))
}

fn message(phone: &[u8], computer: &[u8], time: i64) -> Vec<u8> {
    let mut m = b"toren-connect pair 1\n".to_vec();
    m.extend_from_slice(digest::digest(&digest::SHA256, phone).as_ref());
    m.extend_from_slice(digest::digest(&digest::SHA256, computer).as_ref());
    m.extend_from_slice(time.to_string().as_bytes());
    m
}

/// What the phone sends: it covers both certificates, so it is worth nothing
/// to another device.
pub fn proof(secret: &[u8], phone: &[u8], computer: &[u8], time: i64) -> String {
    B64.encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), &message(phone, computer, time)))
}

pub fn proves(proof: &str, secret: &[u8], phone: &[u8], computer: &[u8], time: i64) -> bool {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    B64.decode(proof).is_ok_and(|p| hmac::verify(&key, &message(phone, computer, time), &p).is_ok())
}

/// Where a phone may find this computer: not the networks that only exist
/// inside it.
pub fn addresses() -> Vec<Ipv4Addr> {
    let mut found: Vec<Ipv4Addr> = vec![];
    for i in nix::ifaddrs::getifaddrs().into_iter().flatten() {
        let inside = ["lo", "docker", "br-", "veth", "virbr", "podman", "cni", "lxc"].iter().any(|p| i.interface_name.starts_with(p));
        let Some(ip) = i.address.as_ref().and_then(|a| a.as_sockaddr_in()).map(|a| a.ip()) else { continue };
        if !inside && !ip.is_loopback() && !found.contains(&ip) {
            found.push(ip);
        }
    }
    found.truncate(4);
    found
}

/// The code as rows of dark and light, with no margin.
pub fn squares(link: &str) -> anyhow::Result<Vec<String>> {
    let q = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Low).map_err(|e| anyhow::anyhow!("no code: {e}"))?;
    Ok((0..q.size()).map(|y| (0..q.size()).map(|x| if q.get_module(x, y) { '1' } else { '0' }).collect()).collect())
}

/// For a terminal: two rows in each line, dark on light with a margin.
pub fn draw(rows: &[String]) -> String {
    let n = rows.len() as i32;
    let dark = |x: i32, y: i32| (0..n).contains(&x) && (0..n).contains(&y) && rows[y as usize].as_bytes()[x as usize] == b'1';
    let mut s = String::new();
    for y in (-2..n + 2).step_by(2) {
        s.push_str("\x1b[30;107m");
        for x in -2..n + 2 {
            s.push(match (dark(x, y), dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                _ => ' ',
            });
        }
        s.push_str("\x1b[0m\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Android app has a test with the same values.
    #[test]
    fn proof_is_what_the_app_makes() {
        let secret: Vec<u8> = (0..16).collect();
        let p = proof(&secret, b"phone", b"computer", 1737228658);
        assert_eq!(p, "vSoYcbU_YsJ3p5uO6daN3j8P9ujUOhf142FXPPpOT8A");
        assert!(proves(&p, &secret, b"phone", b"computer", 1737228658));
        assert!(!proves(&p, &secret, b"phone", b"computer", 1737228659));
        assert!(!proves(&p, &secret, b"other", b"computer", 1737228658));
        assert!(!proves(&p, &secret[1..], b"phone", b"computer", 1737228658));
        assert!(!proves("", &secret, b"phone", b"computer", 1737228658));
    }

    #[test]
    fn a_name_cannot_break_the_link() {
        let mut me = Me::create("a").unwrap();
        me.name = "Ana's & PC#1 é".into();
        let l = link(&me, &["10.0.0.2".parse().unwrap()], &[0; 16]);
        assert!(l.contains("&n=Ana%27s%20%26%20PC%231%20%C3%A9&k="), "{l}");
        assert!(l.ends_with("&s=AAAAAAAAAAAAAAAAAAAAAA&a=10.0.0.2"), "{l}");
        let rows = squares(&l).unwrap();
        assert!(rows.len() < 70 && rows.iter().all(|r| r.len() == rows.len()));
        assert!(draw(&rows).lines().count() >= rows.len() / 2);
    }
}
