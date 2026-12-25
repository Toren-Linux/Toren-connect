//! Hands the phone app to a phone on the same network, without the internet.
//!
//! The code on the screen is a plain web link to this computer. A phone that
//! does not have the app yet has no key of ours to check, so this part cannot
//! be encrypted: on a network with strangers somebody could answer in our
//! place. What we can do is offer it only while the code is on the screen, only
//! to our own networks, and only at an address that nobody can guess. It gives
//! out one file and takes nothing.

use crate::identity::{hex, random};
use crate::lan::{listen, nearby};
use anyhow::{Context, Result, bail};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// Among the ports the firewall opens for phones, away from those in daily use.
const FIRST_PORT: u16 = 1730;
/// The longest request that is read. Browsers send about 1 KB.
const MAX_REQUEST: usize = 16 * 1024;
const SLOW: Duration = Duration::from_secs(20);
const FILE: &str = "toren-connect.apk";

/// The app as it came with Toren, for nobody in particular yet, or one that was
/// put beside our own data.
pub fn find(data: &Path) -> Result<PathBuf> {
    // the newer one; the system's if they are the same
    let places = [data.join(FILE), Path::new("/usr/share/toren-connect").join(FILE)];
    let version = |p: &PathBuf| std::fs::read(p).map_or(0, |a| crate::make::version(&a));
    places.into_iter().filter(|p| p.is_file()).max_by_key(version).context("the phone app is not on this computer")
}

/// The address phones reach this computer at: the one it uses itself.
pub fn address() -> Result<Ipv4Addr> {
    let used = || -> std::io::Result<IpAddr> {
        // nothing is sent; this only asks which way it would go
        let s = UdpSocket::bind("0.0.0.0:0")?;
        s.connect("192.0.2.1:9")?;
        Ok(s.local_addr()?.ip())
    };
    match used() {
        Ok(IpAddr::V4(ip)) if nearby(IpAddr::V4(ip)) && !ip.is_loopback() => Ok(ip),
        _ => crate::invite::addresses().into_iter().find(|a| nearby(IpAddr::V4(*a))).context("this computer is not on a network"),
    }
}

pub struct Share {
    listener: TcpListener,
    pub link: String,
    secret: String,
    app: PathBuf,
}

impl Share {
    pub async fn at(app: PathBuf, ip: Ipv4Addr) -> Result<Share> {
        let mut start = [0; 2];
        tokio::fs::File::open(&app).await?.read_exact(&mut start).await?;
        if &start != b"PK" {
            bail!("{} is not an Android app", app.display());
        }
        let (listener, port) = listen(ip, FIRST_PORT).await?;
        let secret = hex(&random::<8>());
        Ok(Share { listener, link: format!("http://{ip}:{port}/{secret}"), secret, app })
    }

    /// Answer phones for as long as this is polled. `fetched` runs after each
    /// complete download.
    pub async fn serve(self, fetched: impl Fn() + Send + Sync + 'static) -> Result<()> {
        let room = Arc::new(Semaphore::new(8));
        let (secret, app, fetched) = (Arc::new(self.secret), Arc::new(self.app), Arc::new(fetched));
        // dropping it, when the code is taken off the screen, ends every download
        let mut phones = tokio::task::JoinSet::new();
        loop {
            let (tcp, from) = tokio::select! {
                a = self.listener.accept() => a?,
                Some(_) = phones.join_next() => continue,
            };
            let Some(permit) = room.clone().try_acquire_owned().ok().filter(|_| nearby(from.ip())) else { continue };
            let (secret, app, fetched) = (secret.clone(), app.clone(), fetched.clone());
            phones.spawn(async move {
                // a phone that hangs up asks again by itself
                if let Ok(true) = answer(tcp, &secret, &app).await {
                    fetched();
                }
                drop(permit);
            });
        }
    }
}

/// Answer one request. True when the whole app was handed over.
async fn answer<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, secret: &str, app: &Path) -> Result<bool> {
    let mut head = Vec::new();
    timeout(SLOW, async {
        let mut buf = [0; 2048];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut buf).await?;
            if n == 0 || head.len() + n > MAX_REQUEST {
                bail!("not a request");
            }
            head.extend_from_slice(&buf[..n]);
        }
        Ok(())
    })
    .await??;
    let line = String::from_utf8_lossy(&head);
    let mut words = line.lines().next().unwrap_or_default().split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    // the same answer for a wrong address and a wrong secret
    let rest = path.strip_prefix('/').and_then(|p| p.strip_prefix(secret)).filter(|_| method == "GET" || method == "HEAD");
    let file = format!("/{FILE}");
    match rest {
        Some("" | "/") => {
            let page = PAGE.replace("@APP@", &format!("/{secret}{file}"));
            say(&mut s, "200 OK", "text/html; charset=utf-8", page.len() as u64, "").await?;
            if method == "GET" {
                timeout(SLOW, s.write_all(page.as_bytes())).await??;
            }
        }
        Some(r) if r == file => {
            let mut f = tokio::fs::File::open(app).await?;
            let size = f.metadata().await?.len();
            say(&mut s, "200 OK", "application/vnd.android.package-archive", size, &format!("Content-Disposition: attachment; filename=\"{FILE}\"\r\n")).await?;
            if method == "GET" {
                let (mut buf, mut sent) = (vec![0; 64 * 1024], 0);
                while sent < size {
                    let n = f.read(&mut buf).await?;
                    if n == 0 {
                        bail!("the app changed while it was sent");
                    }
                    timeout(SLOW, s.write_all(&buf[..n])).await??;
                    sent += n as u64;
                }
                timeout(SLOW, s.shutdown()).await??;
                // once the phone hangs up too, it has everything
                let _ = timeout(SLOW, s.read(&mut buf)).await;
                return Ok(true);
            }
        }
        _ => say(&mut s, "404 Not Found", "text/plain", 0, "").await?,
    }
    timeout(SLOW, s.shutdown()).await??;
    Ok(false)
}

async fn say<S: AsyncWrite + Unpin>(s: &mut S, status: &str, kind: &str, size: u64, more: &str) -> Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {size}\r\n{more}Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n"
    );
    timeout(SLOW, s.write_all(head.as_bytes())).await??;
    Ok(())
}

const PAGE: &str = r#"<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Toren Connect</title>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin: 0; min-height: 100vh; display: grid; place-items: center; background: #0b0a0e; color: #eceaf2; font: 17px/1.5 system-ui, sans-serif; padding: 32px 24px; }
  main { width: 100%; max-width: 380px; border: 1px solid #34313d; padding: 24px; }
  h1 { font-size: 28px; line-height: 1.2; margin: 0 0 8px; }
  p { margin: 0 0 20px; color: #b5b1c0; }
  a { display: block; text-align: center; padding: 15px; border-radius: 2px; background: #cbb8ff; color: #1d1530; text-decoration: none; font-weight: 700; }
  a:focus-visible { outline: 3px solid #fff; outline-offset: 2px; }
  ol { margin: 22px 0 0; padding: 0 0 0 22px; color: #b5b1c0; }
  li { margin: 8px 0; }
</style>
<main>
  <h1>Toren Connect</h1>
  <p>Made by your computer, for your computer only. It works on one phone.</p>
  <a href="@APP@">Download the app</a>
  <ol>
    <li>If the browser warns about the file, choose Keep.</li>
    <li>Open the file and allow installing it.</li>
    <li>Open Toren Connect, tap Connect, and say yes on the computer.</li>
  </ol>
</main>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpStream;

    async fn ask(at: &str, request: &str) -> Vec<u8> {
        let mut s = TcpStream::connect(at).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut all = vec![];
        let _ = s.read_to_end(&mut all).await;
        all
    }

    #[tokio::test]
    async fn a_phone_gets_the_app_and_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join(FILE);
        let bytes: Vec<u8> = b"PK".iter().copied().chain((0..700_000u32).map(|i| (i % 251) as u8)).collect();
        std::fs::write(&app, &bytes).unwrap();
        std::fs::write(d.path().join("secret.txt"), "private").unwrap();
        let share = Share::at(app, Ipv4Addr::LOCALHOST).await.unwrap();
        let rest = share.link.strip_prefix("http://").unwrap().to_string();
        let (at, secret) = rest.split_once('/').unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let serving = tokio::spawn(share.serve(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));

        let page = String::from_utf8(ask(at, &format!("GET /{secret} HTTP/1.1\r\nHost: x\r\n\r\n")).await).unwrap();
        assert!(page.starts_with("HTTP/1.1 200") && page.contains(&format!("href=\"/{secret}/{FILE}\"")));
        let got = ask(at, &format!("GET /{secret}/{FILE} HTTP/1.1\r\n\r\n")).await;
        let body = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        assert!(got[body..] == bytes, "the app arrived changed");
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);

        for bad in [
            format!("GET /{FILE} HTTP/1.1"),
            "GET / HTTP/1.1".into(),
            "GET /0000000000000000 HTTP/1.1".into(),
            format!("GET /{secret}/../secret.txt HTTP/1.1"),
            format!("GET /{secret}/secret.txt HTTP/1.1"),
            format!("GET /{secret}//etc/passwd HTTP/1.1"),
            format!("POST /{secret}/{FILE} HTTP/1.1"),
            "nonsense".into(),
        ] {
            let r = String::from_utf8(ask(at, &format!("{bad}\r\n\r\n")).await).unwrap();
            assert!(r.starts_with("HTTP/1.1 404") && !r.contains("private"), "{bad}");
        }
        assert!(ask(at, &"x".repeat(MAX_REQUEST + 1)).await.is_empty());
        // taken off the screen: nobody answers any more
        serving.abort();
        let _ = serving.await;
        assert!(TcpStream::connect(at).await.is_err());
    }

    #[tokio::test]
    async fn only_an_app_is_shared() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(FILE);
        assert!(find(d.path()).is_err() || Path::new("/usr/share/toren-connect").exists());
        std::fs::write(&f, "hello").unwrap();
        assert!(Share::at(f, Ipv4Addr::LOCALHOST).await.is_err());
    }
}
