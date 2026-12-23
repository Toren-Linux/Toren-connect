//! Bluetooth, through BlueZ on the system bus.
//!
//! One profile takes both the connections phones make and the ones we make.
//! They differ in who introduces itself first: the side that was connected to.

use crate::core::{Core, Route};
use crate::identity::{from_pem, to_pem};
use crate::mux::{GREETING, Mux};
use crate::packet::{self, Packet, Peer, read_line};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::time::timeout;
use zbus::zvariant::{self, ObjectPath, OwnedObjectPath, OwnedValue, Value};

const SERVICE: &str = "185f3df4-3268-4e3f-9fca-d4d5059915bd";
const CHANNEL: u16 = 24;

const PROFILE: &str = "/org/toren/connect";

struct Profile {
    core: Arc<Core>,
    /// The device we are connecting to right now.
    calling: Arc<Mutex<Option<OwnedObjectPath>>>,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl Profile {
    async fn release(&self) {}

    async fn request_disconnection(&self, _device: OwnedObjectPath) {}

    async fn new_connection(&self, #[zbus(connection)] bus: &zbus::Connection, device: OwnedObjectPath, fd: zvariant::OwnedFd, _properties: HashMap<String, OwnedValue>) {
        let ours = self.calling.lock().is_ok_and(|c| c.as_ref() == Some(&device));
        let (core, bus) = (self.core.clone(), bus.clone());
        tokio::spawn(async move {
            if let Err(e) = connected(&core, &bus, device, fd.into(), ours).await {
                eprintln!("bluetooth: {e:#}");
            }
        });
    }
}

/// Keep Bluetooth going. A computer without it just waits here.
pub async fn run(core: Arc<Core>) {
    let mut said = String::new();
    loop {
        if let Err(e) = session(&core).await {
            let e = format!("bluetooth: {e:#}");
            if e != said {
                eprintln!("{e}");
                said = e;
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

async fn session(core: &Arc<Core>) -> Result<()> {
    let bus = zbus::Connection::system().await.context("no system bus")?;
    let names = zbus::fdo::DBusProxy::new(&bus).await?;
    let bluez = zbus::names::BusName::try_from("org.bluez")?;
    let owner = names.get_name_owner(bluez.clone()).await.context("Bluetooth is not running")?;
    let manager = zbus::Proxy::new(&bus, "org.bluez", "/org/bluez", "org.bluez.ProfileManager1").await?;
    let calling = Arc::new(Mutex::new(None));
    bus.object_server().at(PROFILE, Profile { core: core.clone(), calling: calling.clone() }).await?;
    let mut o: HashMap<&str, Value> = HashMap::new();
    o.insert("Name", "Toren Connect".into());
    // only phones the computer is bonded with, and always encrypted
    o.insert("RequireAuthentication", true.into());
    o.insert("RequireAuthorization", false.into());
    o.insert("AutoConnect", false.into());
    o.insert("Channel", CHANNEL.into());
    o.insert("ServiceRecord", record().into());
    manager.call_method("RegisterProfile", &(ObjectPath::try_from(PROFILE)?, SERVICE, o)).await.context("cannot offer the connection")?;
    eprintln!("bluetooth: ready");
    loop {
        for (path, address) in phones(&bus).await.unwrap_or_default() {
            if !core.on_bluetooth(&address) {
                let set = |to| if let Ok(mut c) = calling.lock() { *c = to };
                set(Some(path.clone()));
                let device = zbus::Proxy::new(&bus, "org.bluez", path, "org.bluez.Device1").await?;
                // out of range, switched off, or without the app: try again later
                let _ = timeout(Duration::from_secs(30), device.call_method("ConnectProfile", &(SERVICE,))).await;
                set(None);
            }
        }
        let _ = timeout(Duration::from_secs(60), core.look.notified()).await;
        if names.get_name_owner(bluez.clone()).await.ok().as_ref() != Some(&owner) {
            bail!("Bluetooth restarted");
        }
    }
}

/// The phones this computer is bonded with.
async fn phones(bus: &zbus::Connection) -> Result<Vec<(OwnedObjectPath, String)>> {
    let m = zbus::fdo::ObjectManagerProxy::builder(bus).destination("org.bluez")?.path("/")?.build().await?;
    let mut out = Vec::new();
    for (path, interfaces) in m.get_managed_objects().await? {
        let Some(d) = interfaces.iter().find(|(k, _)| k.as_str() == "org.bluez.Device1").map(|(_, v)| v) else { continue };
        let text = |k: &str| d.get(k).and_then(|v| v.downcast_ref::<String>().ok());
        let bonded = d.get("Paired").and_then(|v| v.downcast_ref::<bool>().ok()) == Some(true);
        if let (true, Some("phone"), Some(address)) = (bonded, text("Icon").as_deref(), text("Address")) {
            out.push((path, address));
        }
    }
    Ok(out)
}

async fn connected(core: &Arc<Core>, bus: &zbus::Connection, device: OwnedObjectPath, fd: OwnedFd, ours: bool) -> Result<()> {
    let d = zbus::Proxy::new(bus, "org.bluez", device, "org.bluez.Device1").await?;
    if !d.get_property::<bool>("Paired").await? {
        bail!("a device that is not paired in the Bluetooth settings tried to connect");
    }
    let address: String = d.get_property("Address").await?;
    if core.on_bluetooth(&address) {
        return Ok(());
    }
    // an RFCOMM socket is read and written like any other stream socket
    let s = std::os::unix::net::UnixStream::from(fd);
    s.set_nonblocking(true)?;
    greet(core, UnixStream::from_std(s)?, address, ours).await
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
        Ok((peer, cert)) => core.run(peer, cert, Route::Bluetooth(address, mux.clone()), main).await,
        Err(e) => Err(e),
    };
    mux.close();
    result
}

/// What other devices see when they ask what this computer offers.
fn record() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><record>
<attribute id="0x0001"><sequence><uuid value="{SERVICE}"/></sequence></attribute>
<attribute id="0x0004"><sequence><sequence><uuid value="0x0100"/></sequence><sequence><uuid value="0x0003"/><uint8 value="{CHANNEL:#04x}"/></sequence></sequence></attribute>
<attribute id="0x0005"><sequence><uuid value="0x1002"/></sequence></attribute>
<attribute id="0x0100"><text value="Toren Connect"/></attribute>
</record>"#
    )
}
