//! Connects a phone to this computer, speaking the KDE Connect protocol
//! (version 8), over Wi-Fi and Bluetooth.

#[cfg(feature = "desktop")]
pub mod bluetooth;
#[cfg(feature = "desktop")]
pub mod control;
pub mod core;
#[cfg(feature = "desktop")]
pub mod desktop;
pub mod files;
pub mod identity;
pub mod invite;
pub mod jobs;
pub mod lan;
pub mod make;
#[cfg(feature = "desktop")]
pub mod media;
pub mod mux;
pub mod packet;
pub mod rfcomm;
#[cfg(feature = "desktop")]
pub mod ring;
#[cfg(feature = "desktop")]
pub mod screen;
#[cfg(feature = "desktop")]
pub mod share;
pub mod tls;
#[cfg(feature = "desktop")]
pub mod touch;
#[cfg(feature = "desktop")]
pub mod whole;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

/// Where things are kept and which ports are used. Tests change these.
#[derive(Clone, Debug)]
pub struct Config {
    pub data: PathBuf,
    pub downloads: PathBuf,
    pub socket: PathBuf,
    pub name: String,
    pub bind: Ipv4Addr,
    pub udp_port: u16,
    /// Where to say "I am here", besides every network's broadcast address.
    pub announce: Vec<SocketAddr>,
    pub broadcast: bool,
    pub bluetooth: bool,
    pub notify: bool,
    /// Also pair by comparing codes, as KDE's app does. Off: only an app that
    /// this computer made, or a phone that scanned its code, gets in.
    pub codes: bool,
    /// This is the phone: it has the other half of every feature.
    pub phone: bool,
}

/// The ports of the KDE Connect protocol.
pub const PORT: u16 = 1716;
pub const PORT_MAX: u16 = 1764;
pub const PAYLOAD_PORT: u16 = 1739;

impl Config {
    pub fn from_env() -> anyhow::Result<Config> {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = var("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
        let runtime = var("XDG_RUNTIME_DIR").ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR is not set"))?;
        let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        Ok(Config {
            data: var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")).join("toren-connect"),
            downloads: files::downloads_from(&dirs, &home),
            socket: runtime.join("toren-connect.sock"),
            name: packet::clean_name(&name).unwrap_or_else(|| "Linux".into()),
            bind: Ipv4Addr::UNSPECIFIED,
            udp_port: PORT,
            announce: Vec::new(),
            broadcast: true,
            bluetooth: true,
            notify: true,
            codes: var("TOREN_CONNECT_CODES").is_some(),
            phone: false,
        })
    }
}
