//! How the commands talk to the service: one JSON object per line, over a
//! socket in the user's own runtime folder.

use crate::core::Core;
use crate::jobs::web_link;
use crate::{invite, lan, packet};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

pub async fn serve(core: Arc<Core>) -> Result<()> {
    let path = &core.cfg.socket;
    if UnixStream::connect(path).await.is_ok() {
        bail!("toren-connect is already running");
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("cannot use {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (s, _) = listener.accept().await?;
        let core = core.clone();
        tokio::spawn(async move {
            // the command went away: nobody to tell
            let _ = client(&core, s).await;
        });
    }
}

async fn client(core: &Arc<Core>, s: UnixStream) -> Result<()> {
    let (r, mut w) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        let q: Value = serde_json::from_str(&line)?;
        let answer = match q["do"].as_str() {
            Some("send") => {
                let (tx, mut rx) = watch::channel(0u64);
                let path = q["path"].as_str().unwrap_or_default().to_string();
                let id = q["id"].as_str().unwrap_or_default().to_string();
                let send = core.send_file(&id, Path::new(&path), &tx);
                tokio::pin!(send);
                loop {
                    tokio::select! {
                        r = &mut send => break r.map(|()| json!({})),
                        _ = async { tokio::time::sleep(Duration::from_millis(200)).await; rx.changed().await } => {
                            let n = *rx.borrow_and_update();
                            w.write_all(format!("{}\n", json!({ "sent": n })).as_bytes()).await?;
                        }
                    }
                }
            }
            // a QR code, for as long as the asker stays
            Some("invite") => match core.invite().and_then(|o| Ok((invite::squares(&o.link)?, o))) {
                Ok((rows, offer)) => {
                    w.write_all(format!("{}\n", json!({ "link": offer.link, "rows": rows, "seconds": invite::LASTS.as_secs() })).as_bytes()).await?;
                    let r = tokio::select! {
                        r = tokio::time::timeout(invite::LASTS, offer.used) => r,
                        _ = lines.next_line() => {
                            core.end_invite(&offer.secret);
                            return Ok(());
                        }
                    };
                    core.end_invite(&offer.secret);
                    match r {
                        Ok(Ok(name)) => Ok(json!({ "paired": name })),
                        Ok(Err(_)) => Err(anyhow::anyhow!("a newer code replaced this one")),
                        Err(_) => Err(anyhow::anyhow!("the code has expired")),
                    }
                }
                Err(e) => Err(e),
            },
            // the list now, and again after every change
            Some("watch") => {
                let mut changes = core.changes();
                loop {
                    changes.borrow_and_update();
                    w.write_all(format!("{}\n", json!({ "devices": core.list() })).as_bytes()).await?;
                    tokio::select! {
                        r = changes.changed() => r?,
                        // a watcher says nothing more; this is it leaving
                        _ = lines.next_line() => return Ok(()),
                    }
                }
            }
            _ => handle(core, &q).await,
        };
        let answer = answer.unwrap_or_else(|e| json!({ "error": format!("{e:#}") }));
        w.write_all(format!("{answer}\n").as_bytes()).await?;
    }
    Ok(())
}

async fn handle(core: &Arc<Core>, q: &Value) -> Result<Value> {
    let id = q["id"].as_str().unwrap_or_default();
    match q["do"].as_str().unwrap_or_default() {
        "list" => return Ok(json!({ "devices": core.list() })),
        "radio" => return Ok(json!({ "radio": core.radio() })),
        "look" => {
            core.open_door();
            core.look.notify_one();
            lan::announce(core).await;
        }
        "ask" => return Ok(json!({ "code": core.ask(id).await? })),
        "answer" => core.answer(id, q["code"].as_str().unwrap_or_default(), q["yes"] == true)?,
        "unpair" => core.unpair(id)?,
        "forget" => core.forget_all()?,
        "ring" => core.send(id, packet::RING, json!({}))?,
        "ping" => core.send(id, packet::PING, json!({}))?,
        "link" => match q["text"].as_str().filter(|t| web_link(t)) {
            Some(t) => core.send(id, packet::SHARE, json!({ "url": t }))?,
            None => bail!("that is not a web link"),
        },
        "text" => core.send(id, packet::SHARE, json!({ "text": q["text"].as_str().context("no text")? }))?,
        // a button or the volume of a player on the phone
        "media" => {
            let mut b = json!({ "player": q["player"] });
            for (from, to) in [("action", "action"), ("volume", "setVolume")] {
                if !q[from].is_null() {
                    b[to] = q[from].clone();
                }
            }
            core.send(id, packet::MEDIA_REQUEST, b)?;
        }
        "allow" => core.allow(id, q["what"].as_str().unwrap_or_default(), q["on"] == true)?,
        "copied" => core.copied(q["text"].as_str().unwrap_or_default()),
        other => bail!("unknown request {other:?}"),
    }
    Ok(json!({}))
}

/// The command's side.
pub struct Client {
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    w: tokio::net::unix::OwnedWriteHalf,
}

impl Client {
    pub async fn connect(socket: &Path) -> Result<Client> {
        let s = UnixStream::connect(socket).await.context("toren-connect is not running. Start it with: toren-connect daemon")?;
        let (r, w) = s.into_split();
        Ok(Client { lines: BufReader::new(r).lines(), w })
    }

    /// Ask, and pass any progress to `sent` until the answer comes.
    pub async fn ask(&mut self, q: Value, sent: impl FnMut(u64)) -> Result<Value> {
        self.w.write_all(format!("{q}\n").as_bytes()).await?;
        self.next(sent).await
    }

    /// The next answer to a question that has more than one.
    pub async fn next(&mut self, mut sent: impl FnMut(u64)) -> Result<Value> {
        loop {
            let line = self.lines.next_line().await?.context("toren-connect stopped")?;
            let v: Value = serde_json::from_str(&line)?;
            if let Some(n) = v["sent"].as_u64() {
                sent(n);
                continue;
            }
            if let Some(e) = v["error"].as_str() {
                bail!("{e}");
            }
            return Ok(v);
        }
    }
}
