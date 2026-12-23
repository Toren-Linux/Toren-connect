//! Bluetooth, through BlueZ on the system bus.
//!
//! One profile takes both the connections phones make and the ones we make.
//! They differ in who introduces itself first: the side that was connected to.

use crate::core::Core;
use crate::rfcomm::{OUR_SERVICE, SERVICE, greet, greet_safe};
use crate::tls::Role;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::time::timeout;
use zbus::zvariant::{self, ObjectPath, OwnedObjectPath, OwnedValue, Value};

const CHANNEL: u16 = 24;
const OUR_CHANNEL: u16 = 25;

const PROFILE: &str = "/org/toren/connect";
const OUR_PROFILE: &str = "/org/toren/connect/app";

struct Profile {
    core: Arc<Core>,
    /// The device we are connecting to right now.
    calling: Arc<Mutex<Option<OwnedObjectPath>>>,
    /// For our own app, which proves its key.
    own: bool,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl Profile {
    async fn release(&self) {}

    async fn request_disconnection(&self, _device: OwnedObjectPath) {}

    async fn new_connection(&self, #[zbus(connection)] bus: &zbus::Connection, device: OwnedObjectPath, fd: zvariant::OwnedFd, _properties: HashMap<String, OwnedValue>) {
        let ours = self.calling.lock().is_ok_and(|c| c.as_ref() == Some(&device));
        let (core, bus, own) = (self.core.clone(), bus.clone(), self.own);
        tokio::spawn(async move {
            if let Err(e) = connected(&core, &bus, device, fd.into(), ours, own).await {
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
    bus.object_server().at(PROFILE, Profile { core: core.clone(), calling: calling.clone(), own: false }).await?;
    bus.object_server().at(OUR_PROFILE, Profile { core: core.clone(), calling: Arc::default(), own: true }).await?;
    let mut o: HashMap<&str, Value> = HashMap::new();
    o.insert("Name", "Toren Connect".into());
    // only phones the computer is bonded with, and always encrypted
    o.insert("RequireAuthentication", true.into());
    o.insert("RequireAuthorization", false.into());
    o.insert("AutoConnect", false.into());
    o.insert("Channel", CHANNEL.into());
    o.insert("ServiceRecord", record(SERVICE, CHANNEL).into());
    manager.call_method("RegisterProfile", &(ObjectPath::try_from(PROFILE)?, SERVICE, o)).await.context("cannot offer the connection")?;
    let mut o: HashMap<&str, Value> = HashMap::new();
    o.insert("Name", "Toren Connect app".into());
    // the app and the computer prove their keys to each other instead
    o.insert("RequireAuthentication", false.into());
    o.insert("RequireAuthorization", false.into());
    o.insert("Role", "server".into());
    o.insert("Channel", OUR_CHANNEL.into());
    o.insert("ServiceRecord", record(OUR_SERVICE, OUR_CHANNEL).into());
    manager.call_method("RegisterProfile", &(ObjectPath::try_from(OUR_PROFILE)?, OUR_SERVICE, o)).await.context("cannot offer the connection for the app")?;
    eprintln!("bluetooth: ready");
    loop {
        core.set_radio(radio(&bus).await);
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

async fn connected(core: &Arc<Core>, bus: &zbus::Connection, device: OwnedObjectPath, fd: OwnedFd, ours: bool, own: bool) -> Result<()> {
    let d = zbus::Proxy::new(bus, "org.bluez", device, "org.bluez.Device1").await?;
    if !own && !d.get_property::<bool>("Paired").await? {
        bail!("a device that is not paired in the Bluetooth settings tried to connect");
    }
    let address: String = d.get_property("Address").await?;
    if core.on_bluetooth(&address) {
        return Ok(());
    }
    // an RFCOMM socket is read and written like any other stream socket
    let s = std::os::unix::net::UnixStream::from(fd);
    s.set_nonblocking(true)?;
    let s = UnixStream::from_std(s)?;
    if own { greet_safe(core, s, address, Role::Server).await } else { greet(core, s, address, ours).await }
}

/// The Bluetooth address of this computer, if it is switched on.
async fn radio(bus: &zbus::Connection) -> Option<String> {
    let m = zbus::fdo::ObjectManagerProxy::builder(bus).destination("org.bluez").ok()?.path("/").ok()?.build().await.ok()?;
    m.get_managed_objects().await.ok()?.into_values().find_map(|interfaces| {
        let a = interfaces.iter().find(|(k, _)| k.as_str() == "org.bluez.Adapter1")?.1;
        let on = a.get("Powered")?.downcast_ref::<bool>().ok()?;
        a.get("Address")?.downcast_ref::<String>().ok().filter(|_| on)
    })
}

/// What other devices see when they ask what this computer offers.
fn record(service: &str, channel: u16) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><record>
<attribute id="0x0001"><sequence><uuid value="{service}"/></sequence></attribute>
<attribute id="0x0004"><sequence><sequence><uuid value="0x0100"/></sequence><sequence><uuid value="0x0003"/><uint8 value="{channel:#04x}"/></sequence></sequence></attribute>
<attribute id="0x0005"><sequence><uuid value="0x1002"/></sequence></attribute>
<attribute id="0x0100"><text value="Toren Connect"/></attribute>
</record>"#
    )
}
