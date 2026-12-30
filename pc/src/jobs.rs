//! What the engine asks of whoever shows things: the desktop, or the app.

use crate::core::Route;
use crate::packet::{Packet, hidden};
use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub enum Job {
    /// A device asks to pair.
    Pair { id: String, name: String, code: String, seconds: u64 },
    /// A finger on a device that is a second screen, which may not touch yet.
    Touch { id: String, name: String },
    Say { title: String, text: String },
    /// A file arrived.
    File { from: String, path: PathBuf },
    /// On a phone: the newer app it asked for, or why there is none.
    App(Result<PathBuf, String>),
    /// A notification of the phone.
    Phone(Box<Note>),
    /// The phone took a notification back.
    Drop { id: String, key: String },
    Copy(String),
    Open(String),
    /// Any other message of a paired device.
    Message { id: String, name: String, kind: String, body: Map<String, Value> },
}

#[derive(Debug, PartialEq)]
pub struct Note {
    pub id: String,
    pub key: String,
    pub app: String,
    pub title: String,
    pub text: String,
    pub buttons: Vec<String>,
    pub quiet: bool,
    pub clearable: bool,
    /// Set when the phone can answer it with text.
    pub reply: Option<String>,
    /// The hash that names the icon, and where to fetch it if it is new.
    pub icon: Option<String>,
    pub fetch: Option<Fetch>,
}

pub struct Fetch {
    pub cert: Vec<u8>,
    pub route: Route,
    pub packet: Packet,
}

impl std::fmt::Debug for Fetch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Fetch({:?})", self.packet)
    }
}

impl PartialEq for Fetch {
    fn eq(&self, o: &Fetch) -> bool {
        self.packet == o.packet
    }
}

/// Text of a device, cut to a size that fits a notification, on one or more
/// lines but without characters that cannot be seen.
pub fn plain(s: &str, max: usize) -> String {
    s.chars().filter(|c| *c == '\n' || !hidden(*c)).take(max).collect::<String>().trim().to_string()
}

pub fn web_link(s: &str) -> bool {
    let s = s.trim();
    let low = s.to_ascii_lowercase();
    (low.starts_with("https://") || low.starts_with("http://")) && s.len() > 8 && !s.chars().any(|c| c.is_whitespace() || hidden(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_links_open() {
        for ok in ["https://toren.org/a?b=c", "HTTP://x.org"] {
            assert!(web_link(ok), "{ok}");
        }
        for no in ["file:///etc/passwd", "javascript:alert(1)", "/bin/sh", "-h", "https://", "https://a b", "https://a\n--x", ""] {
            assert!(!web_link(no), "{no}");
        }
    }
}
