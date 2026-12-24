//! A pretend phone and a service to test it with.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsStream;
use toren_connect::core::Core;
use toren_connect::jobs::Job;
use toren_connect::identity::{Me, check_code};
use toren_connect::packet::{Packet, now, read_line};
use toren_connect::tls::{Role, secure};
use toren_connect::{Config, lan};

pub struct Pc {
    pub core: Arc<Core>,
    pub dir: tempfile::TempDir,
}

pub fn free_udp() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn config(dir: &std::path::Path, name: &str, udp_port: u16, announce: Vec<SocketAddr>) -> Config {
    Config {
        data: dir.join("data"),
        downloads: dir.join("Downloads"),
        socket: dir.join("socket"),
        name: name.into(),
        bind: Ipv4Addr::LOCALHOST,
        udp_port,
        announce,
        broadcast: false,
        bluetooth: false,
        notify: false,
        codes: true,
        phone: false,
    }
}

pub async fn pc(name: &str, announce: Vec<SocketAddr>) -> Pc {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(config(dir.path(), name, free_udp(), announce)).unwrap();
    lan::start(&core).await.unwrap();
    core.open_door();
    Pc { core, dir }
}

impl Pc {
    pub fn device(&self, id: &str) -> Value {
        self.core.list().as_array().unwrap().iter().find(|d| d["id"] == id).cloned().unwrap_or_default()
    }

    pub async fn until(&self, id: &str, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let mut changes = self.core.changes();
        for _ in 0..200 {
            let d = self.device(id);
            if ok(&d) {
                return d;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), changes.changed()).await;
        }
        panic!("never {what}: {}", self.core.list());
    }

    pub async fn file(&self, name: &str) -> Vec<u8> {
        for _ in 0..200 {
            if let Ok(b) = std::fs::read(self.dir.path().join("Downloads").join(name))
                && !b.is_empty()
            {
                return b;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{name} never arrived");
    }

    pub fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("Downloads")).map_or(0, Iterator::count)
    }
}

/// A phone that connects by itself, step by step.
pub struct Phone {
    pub me: Me,
    pub tls: TlsStream<TcpStream>,
}

impl Phone {
    pub async fn connect(me: &Me, pc: &Pc) -> anyhow::Result<Phone> {
        let mut tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, pc.core.lan.get().unwrap().port)).await?;
        tcp.write_all(&me.introduction().line()).await?;
        let (mut tls, _) = secure(me, tcp, Role::Server, None).await?;
        tls.write_all(&me.introduction().line()).await?;
        anyhow::ensure!(read_line(&mut tls, 1 << 16).await?.is_some(), "hung up");
        Ok(Phone { me: me.clone(), tls })
    }

    pub async fn say(&mut self, kind: &str, body: Value) {
        self.tls.write_all(&Packet::new(kind, body).line()).await.unwrap();
        self.tls.flush().await.unwrap();
    }

    pub async fn hear(&mut self) -> Packet {
        let l = tokio::time::timeout(Duration::from_secs(5), read_line(&mut self.tls, 1 << 20)).await.expect("silence");
        Packet::parse(&l.unwrap().expect("hung up")).unwrap()
    }

    pub async fn pair(&mut self, pc: &Pc) {
        let time = now().as_secs() as i64;
        self.say("kdeconnect.pair", json!({ "pair": true, "timestamp": time })).await;
        let d = pc.until(&self.me.id, "asked", |d| d["pairing"] == "asks").await;
        assert_eq!(d["code"], check_code(&self.me.cert, &pc.core.me.cert, time).unwrap());
        assert!(pc.core.answer(&self.me.id, "WRONG", true).is_err());
        pc.core.answer(&self.me.id, d["code"].as_str().unwrap(), true).unwrap();
        assert!(self.hear().await.flag("pair"));
        pc.until(&self.me.id, "paired", |d| d["paired"] == true).await;
    }

    /// Offer a file, and hand it to whoever fetches it.
    pub async fn offer(&mut self, name: &str, content: &[u8], size: usize) -> bool {
        let (listener, port) = lan::listen(Ipv4Addr::LOCALHOST, toren_connect::PAYLOAD_PORT).await.unwrap();
        let mut p = Packet::new("kdeconnect.share.request", json!({ "filename": name }));
        p.payload_size = Some(size as i64);
        p.transfer.insert("port".into(), port.into());
        self.tls.write_all(&p.line()).await.unwrap();
        let Ok(Ok((tcp, _))) = tokio::time::timeout(Duration::from_secs(1), listener.accept()).await else { return false };
        let (mut s, _) = secure(&self.me, tcp, Role::Server, None).await.unwrap();
        s.write_all(content).await.unwrap();
        s.shutdown().await.unwrap();
        true
    }
}

pub async fn job(jobs: &mut tokio::sync::mpsc::Receiver<Job>) -> Job {
    tokio::time::timeout(Duration::from_secs(5), jobs.recv()).await.expect("nothing to do").unwrap()
}
