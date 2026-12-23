//! Introductions over a Bluetooth connection.
//!
//! There are two kinds. KDE Connect shows its certificate without proving it.
//! Our own app encrypts the connection as over Wi-Fi, which proves the keys of
//! both, so there the phone does not have to be bonded with the computer.

use crate::core::{Core, Route};
use crate::identity::{from_pem, to_pem};
use crate::mux::{GREETING, Mux};
use crate::packet::{self, Packet, Peer, read_line};
use crate::tls::{Role, secure};
use anyhow::{Context, Result, bail};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

/// The service KDE Connect looks for.
pub const SERVICE: &str = "185f3df4-3268-4e3f-9fca-d4d5059915bd";
/// The service our own app looks for.
pub const OUR_SERVICE: &str = "5a6c1b0e-7a1d-4f0e-9d55-7c2f1e8a4b60";

/// The kind of our own app. The phone calls, so it is the TLS client.
pub async fn greet_safe<S>(core: &Arc<Core>, stream: S, address: String, role: Role) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mux, main, peer, cert) = timeout(GREETING, async {
        let (tls, cert) = secure(&core.me, stream, role, None).await.context("no safe Bluetooth connection")?;
        let (mux, mut main) = Mux::start(tls).await?;
        main.write_all(&core.me.introduction().line()).await?;
        let line = read_line(&mut main, packet::MAX_UNPAIRED).await?.context("a device hung up")?;
        let peer = Peer::from(&Packet::parse(&line)?)?;
        if peer.id == core.me.id {
            bail!("that is this device");
        }
        Ok((mux, main, peer, cert))
    })
    .await
    .context("a device took too long to connect")??;
    let result = core.run(peer, cert, Route::Bluetooth { address, mux: mux.clone(), proven: true }, main).await;
    mux.close();
    result
}

/// Introduce each other over a new connection, then look after it.
pub async fn greet<S>(core: &Arc<Core>, stream: S, address: String, ours: bool) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    let (mux, mut main) = Mux::start(stream).await?;
    let mut me = core.me.introduction();
    me.body.insert("certificate".into(), to_pem(&core.me.cert).into());
    let hello = timeout(GREETING, async {
        if !ours {
            main.write_all(&me.line()).await?;
        }
        let (mut r, mut w) = tokio::io::split(&mut main);
        let read = read_line(&mut r, packet::MAX_UNPAIRED);
        tokio::pin!(read);
        // If both called at the same moment, this may be the phone's call and
        // not ours. Then it waits for us, so do not wait for it forever.
        let first = if ours { timeout(Duration::from_secs(5), &mut read).await.ok() } else { None };
        if ours {
            w.write_all(&me.line()).await?;
        }
        let line = match first {
            Some(l) => l,
            None => read.await,
        };
        let line = line?.context("a device hung up")?;
        let p = Packet::parse(&line)?;
        let peer = Peer::from(&p)?;
        if peer.id == core.me.id {
            bail!("that is this computer");
        }
        Ok((peer, from_pem(p.text("certificate").context("a device showed no certificate")?)?))
    })
    .await
    .context("a device took too long to connect")
    .flatten();
    let result = match hello {
        Ok((peer, cert)) => core.run(peer, cert, Route::Bluetooth { address, mux: mux.clone(), proven: false }, main).await,
        Err(e) => Err(e),
    };
    mux.close();
    result
}
