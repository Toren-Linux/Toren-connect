//! Finding and connecting devices on the same network.
//!
//! A device that wants to be found sends its introduction to everyone, over
//! UDP. Whoever hears it connects back over TCP and introduces itself in turn.
//! The one that connected is then the TLS server, and both introduce themselves
//! again, encrypted this time: what was said before that is not trusted.

use crate::core::{Core, Route};
use crate::identity::Me;
use crate::packet::{self, Packet, Peer, read_line};
use crate::tls::{Role, secure};
use crate::{PORT, PORT_MAX};
use anyhow::{Context, Result, bail};
use socket2::{SockRef, TcpKeepalive};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use tokio_rustls::TlsStream;

pub struct Lan {
    udp: UdpSocket,
    pub port: u16,
    seen: Mutex<HashMap<String, Instant>>,
    /// Connections that have not finished introducing themselves.
    greeting: Arc<Semaphore>,
}

const GREETING: Duration = Duration::from_secs(10);

/// The first free port of the range, from `from` on.
pub async fn listen(ip: Ipv4Addr, from: u16) -> Result<(TcpListener, u16)> {
    for port in from..=PORT_MAX {
        if let Ok(l) = TcpListener::bind((ip, port)).await {
            return Ok((l, port));
        }
    }
    bail!("ports {from} to {PORT_MAX} are all in use")
}

pub async fn start(core: &Arc<Core>) -> Result<()> {
    let (listener, port) = listen(core.cfg.bind, PORT).await?;
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None)?;
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from((core.cfg.bind, core.cfg.udp_port)).into()).with_context(|| format!("cannot use port {}", core.cfg.udp_port))?;
    let lan = Lan { udp: UdpSocket::from_std(s.into())?, port, seen: Mutex::default(), greeting: Arc::new(Semaphore::new(32)) };
    if core.lan.set(lan).is_err() {
        bail!("already started");
    }
    let c = core.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((tcp, from)) => {
                    let Some(permit) = room(&c, from.ip()) else { continue };
                    let c = c.clone();
                    tokio::spawn(async move { report(accepted(&c, tcp, from.ip(), permit).await) });
                }
                Err(e) => {
                    eprintln!("cannot accept a connection: {e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    let c = core.clone();
    tokio::spawn(async move {
        let lan = c.lan.get().expect("set above");
        let mut buf = vec![0; 16 * 1024];
        loop {
            match lan.udp.recv_from(&mut buf).await {
                Ok((n, from)) => {
                    let Ok(peer) = Packet::parse(&buf[..n]).and_then(|p| Ok((Peer::from(&p)?, p.number("tcpPort")))) else { continue };
                    let (peer, port) = peer;
                    if peer.id == c.me.id {
                        continue;
                    }
                    let Some(port) = port.and_then(|p| u16::try_from(p).ok()).filter(|p| (PORT..=PORT_MAX).contains(p)) else { continue };
                    let Some(permit) = room(&c, from.ip()) else { continue };
                    let c = c.clone();
                    tokio::spawn(async move { report(found(&c, peer, SocketAddr::new(from.ip(), port), permit).await) });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    });
    let c = core.clone();
    tokio::spawn(async move {
        announce(&c).await;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if c.missing_on_wifi() {
                announce(&c).await;
            }
        }
    });
    Ok(())
}

/// Room for one more greeting, for an address on a network of our own.
fn room(core: &Core, from: IpAddr) -> Option<OwnedSemaphorePermit> {
    nearby(from).then(|| core.lan.get()?.greeting.clone().try_acquire_owned().ok()).flatten()
}

fn report(r: Result<()>) {
    if let Err(e) = r {
        eprintln!("wifi: {e:#}");
    }
}

fn nearby(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64),
        IpAddr::V6(_) => false,
    }
}

/// Say "I am here" on every network.
pub async fn announce(core: &Core) {
    let Some(lan) = core.lan.get() else { return };
    let mut p = core.me.introduction();
    p.body.insert("tcpPort".into(), lan.port.into());
    let line = p.line();
    let mut to = core.cfg.announce.clone();
    if core.cfg.broadcast {
        to.push((Ipv4Addr::BROADCAST, PORT).into());
        for i in nix::ifaddrs::getifaddrs().into_iter().flatten() {
            if let Some(a) = i.broadcast.as_ref().and_then(|b| b.as_sockaddr_in()) {
                to.push((a.ip(), PORT).into());
            }
        }
        to.extend(core.last_seen().into_iter().filter(|a| nearby(*a)).map(|a| SocketAddr::from((a, PORT))));
        to.sort();
        to.dedup();
    }
    for a in to {
        // no network, or one that does not allow it: nothing to do about it
        let _ = lan.udp.send_to(&line, a).await;
    }
}

/// Say it to a few addresses only: those in a scanned code.
pub async fn call(core: &Core, addresses: &[Ipv4Addr]) {
    let Some(lan) = core.lan.get().filter(|_| core.cfg.broadcast) else { return };
    let mut p = core.me.introduction();
    p.body.insert("tcpPort".into(), lan.port.into());
    for a in addresses.iter().filter(|a| nearby(IpAddr::V4(**a))) {
        let _ = lan.udp.send_to(&p.line(), (*a, PORT)).await;
    }
}

/// Both sides hear each other's broadcast and connect at the same moment. One
/// connection a second for each device keeps them from replacing each other.
fn too_soon(lan: &Lan, id: &str) -> bool {
    let mut seen = lan.seen.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|_, t| t.elapsed() < Duration::from_secs(1));
    if seen.contains_key(id) || seen.len() > 256 {
        return true;
    }
    seen.insert(id.into(), Instant::now());
    false
}

/// A device introduced itself over UDP: connect to it.
async fn found(core: &Arc<Core>, peer: Peer, to: SocketAddr, permit: OwnedSemaphorePermit) -> Result<()> {
    let Some(lan) = core.lan.get() else { return Ok(()) };
    if too_soon(lan, &peer.id) {
        return Ok(());
    }
    let (tls, cert, peer) = timeout(GREETING, async {
        let mut tcp = TcpStream::connect(to).await.with_context(|| format!("cannot reach {}", peer.name))?;
        let mut me = core.me.introduction();
        me.body.insert("targetDeviceId".into(), peer.id.clone().into());
        me.body.insert("targetProtocolVersion".into(), peer.protocol.into());
        tcp.write_all(&me.line()).await?;
        introduce(core, tcp, peer, Role::Server).await
    })
    .await
    .context("a device took too long to connect")??;
    drop(permit);
    core.run(peer, cert, Route::Wifi(to.ip()), tls).await
}

/// A device heard us and connected.
async fn accepted(core: &Arc<Core>, mut tcp: TcpStream, from: IpAddr, permit: OwnedSemaphorePermit) -> Result<()> {
    let greeted = timeout(GREETING, async {
        // read straight from the socket: what follows the line belongs to TLS
        let line = read_line(&mut tcp, packet::MAX_UNPAIRED).await?.context("a device connected and said nothing")?;
        let p = Packet::parse(&line)?;
        let peer = Peer::from(&p)?;
        if peer.id == core.me.id || p.text("targetDeviceId").is_some_and(|t| t != core.me.id) {
            bail!("a connection meant for another device");
        }
        if core.lan.get().is_some_and(|l| too_soon(l, &peer.id)) {
            return Ok(None);
        }
        introduce(core, tcp, peer, Role::Client).await.map(Some)
    })
    .await
    .context("a device took too long to connect")??;
    drop(permit);
    let Some((tls, cert, peer)) = greeted else { return Ok(()) };
    core.run(peer, cert, Route::Wifi(from), tls).await
}

/// Encrypt, then introduce each other again.
async fn introduce(core: &Core, tcp: TcpStream, claimed: Peer, role: Role) -> Result<(TlsStream<TcpStream>, Vec<u8>, Peer)> {
    if claimed.protocol < packet::PROTOCOL {
        bail!("{} uses an old version of the protocol; update its app", claimed.name);
    }
    keep_alive(&tcp)?;
    let (mut tls, cert) = secure(&core.me, tcp, role, core.expected_cert(&claimed.id)).await.with_context(|| format!("no safe connection to {}", claimed.name))?;
    tls.write_all(&core.me.introduction().line()).await?;
    tls.flush().await?;
    let line = read_line(&mut tls, packet::MAX_UNPAIRED).await?.with_context(|| format!("{} hung up", claimed.name))?;
    let peer = Peer::from(&Packet::parse(&line)?)?;
    if peer.id != claimed.id || peer.protocol != claimed.protocol {
        bail!("{} changed who it is while connecting", claimed.name);
    }
    Ok((tls, cert, peer))
}

/// Notice within a minute or so that a phone walked away.
fn keep_alive(tcp: &TcpStream) -> Result<()> {
    tcp.set_nodelay(true)?;
    let s = SockRef::from(tcp);
    s.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10)).with_retries(3))?;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    s.set_tcp_user_timeout(Some(Duration::from_secs(30)))?;
    Ok(())
}

/// Fetch the bytes that belong to a message.
pub async fn fetch(me: &Me, ip: IpAddr, port: u16, cert: &[u8]) -> Result<TlsStream<TcpStream>> {
    let tcp = timeout(GREETING, TcpStream::connect((ip, port))).await.context("the device does not answer")??;
    keep_alive(&tcp)?;
    Ok(timeout(GREETING, secure(me, tcp, Role::Client, Some(cert.to_vec()))).await.context("the device does not answer")??.0)
}

/// Wait for the device to come and fetch, turning away anyone else.
pub async fn hand_over(me: &Me, listener: TcpListener, ip: IpAddr, cert: &[u8]) -> Result<TlsStream<TcpStream>> {
    timeout(GREETING, async {
        loop {
            let (tcp, from) = listener.accept().await?;
            if from.ip() != ip {
                continue;
            }
            keep_alive(&tcp)?;
            return Ok(secure(me, tcp, Role::Server, Some(cert.to_vec())).await?.0);
        }
    })
    .await
    .context("the device did not fetch the file")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_networks_are_nearby() {
        for ok in ["127.0.0.1", "192.168.1.5", "10.0.0.1", "172.16.24.183", "169.254.3.3", "100.101.0.1"] {
            assert!(nearby(ok.parse().unwrap()), "{ok}");
        }
        for no in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2001:db8::1"] {
            assert!(!nearby(no.parse().unwrap()), "{no}");
        }
    }
}
