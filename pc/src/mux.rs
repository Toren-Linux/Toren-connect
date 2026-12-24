//! Several streams over one Bluetooth connection.
//!
//! Every message is a type (1 byte), a length (2), a channel id (16) and data.
//! A side may only send as many bytes on a channel as the other asked for.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf, duplex, split};
use tokio::sync::{Notify, Semaphore, mpsc};

pub type Id = [u8; 16];

/// The channel for messages: a0d0aaf4-1072-4d81-aa35-902a954b1266
const MAIN: Id = [0xa0, 0xd0, 0xaa, 0xf4, 0x10, 0x72, 0x4d, 0x81, 0xaa, 0x35, 0x90, 0x2a, 0x95, 0x4b, 0x12, 0x66];
const BUFFER: usize = 4096;
const MAX_CHANNELS: usize = 32;

const VERSION: u8 = 0;
const OPEN: u8 = 1;
const CLOSE: u8 = 2;
const ASK: u8 = 3;
const DATA: u8 = 4;

struct Channel {
    /// None once the other side closed it.
    data: Option<mpsc::UnboundedSender<Vec<u8>>>,
    /// Bytes the other side may still send.
    asked: usize,
    /// Bytes we may still send.
    allowed: Arc<Semaphore>,
    /// Our end, until someone takes it.
    end: Option<DuplexStream>,
}

pub struct Mux {
    out: mpsc::Sender<Vec<u8>>,
    channels: Mutex<HashMap<Id, Channel>>,
    closed: Notify,
}

impl Mux {
    /// Start on a connection. Returns the stream for messages.
    pub async fn start<S: AsyncRead + AsyncWrite + Send + 'static>(stream: S) -> Result<(Arc<Mux>, DuplexStream)> {
        let (mut r, mut w) = split(stream);
        let (out, mut lines) = mpsc::channel::<Vec<u8>>(16);
        let mux = Arc::new(Mux { out, channels: Mutex::default(), closed: Notify::new() });
        w.write_all(&frame(VERSION, &[0; 16], &[0, 1, 0, 1])).await?;
        let m = mux.clone();
        tokio::spawn(async move {
            let stop = Notify::new();
            let write = async {
                loop {
                    let b = tokio::select! {
                        b = lines.recv() => b,
                        () = stop.notified() => {
                            // what was said before hanging up still goes out
                            lines.close();
                            continue;
                        }
                    };
                    let Some(b) = b else { return Ok::<_, anyhow::Error>(()) };
                    w.write_all(&b).await?;
                    w.flush().await?;
                }
            };
            let hang_up = async {
                m.closed.notified().await;
                stop.notify_one();
                tokio::time::sleep(Duration::from_secs(2)).await;
            };
            tokio::select! {
                r = m.listen(&mut r) => if let Err(e) = r { eprintln!("bluetooth: {e:#}") },
                _ = async {
                    // the other side may have said why before it hung up
                    if write.await.is_err() {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                } => {}
                () = hang_up => {}
            }
            // dropping the senders ends every stream
            lines.close();
            for (_, c) in m.channels().drain() {
                c.allowed.close();
            }
        });
        mux.add(MAIN)?;
        let main = mux.take(MAIN).context("closed")?;
        Ok((mux, main))
    }

    fn channels(&self) -> MutexGuard<'_, HashMap<Id, Channel>> {
        self.channels.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn close(&self) {
        self.closed.notify_one();
    }

    /// Open a channel of our own.
    pub async fn open(self: &Arc<Self>) -> Result<(Id, DuplexStream)> {
        let mut id: Id = crate::identity::random();
        id[6] = id[6] & 0x0f | 0x40;
        id[8] = id[8] & 0x3f | 0x80;
        self.out.send(frame(OPEN, &id, &[])).await.context("the device disconnected")?;
        self.add(id)?;
        Ok((id, self.take(id).context("the device disconnected")?))
    }

    /// Our end of a channel, once.
    pub fn take(&self, id: Id) -> Option<DuplexStream> {
        let mut c = self.channels();
        let end = c.get_mut(&id)?.end.take();
        if c.get(&id).is_some_and(|c| c.data.is_none()) {
            c.remove(&id);
        }
        end
    }

    fn add(self: &Arc<Self>, id: Id) -> Result<()> {
        let (ours, theirs) = duplex(BUFFER);
        let (data, rx) = mpsc::unbounded_channel();
        let allowed = Arc::new(Semaphore::new(0));
        {
            let mut c = self.channels();
            if c.len() >= MAX_CHANNELS {
                // closed ones that nobody wanted
                c.retain(|_, c| c.data.is_some());
            }
            if c.len() >= MAX_CHANNELS || c.contains_key(&id) {
                bail!("the device opened too many channels");
            }
            c.insert(id, Channel { data: Some(data), asked: BUFFER, allowed: allowed.clone(), end: Some(ours) });
        }
        let (r, mut w) = split(theirs);
        let m = self.clone();
        tokio::spawn(async move {
            m.incoming(id, rx, &mut w).await;
            // however it ended, whoever reads must hear about it
            let _ = w.shutdown().await;
        });
        let m = self.clone();
        tokio::spawn(async move {
            // an error here means the channel or the connection is gone
            let _ = m.outgoing(id, r, allowed).await;
            let open = {
                let mut c = m.channels();
                let kept = c.get(&id).is_some_and(|c| c.data.is_none() && c.end.is_some());
                !kept && c.remove(&id).is_some()
            };
            if open {
                let _ = m.out.send(frame(CLOSE, &id, &[])).await;
            }
        });
        Ok(())
    }

    async fn incoming(&self, id: Id, mut rx: mpsc::UnboundedReceiver<Vec<u8>>, w: &mut WriteHalf<DuplexStream>) {
        let _ = self.out.send(frame(ASK, &id, &(BUFFER as u16).to_be_bytes())).await;
        while let Some(b) = rx.recv().await {
            if w.write_all(&b).await.is_err() {
                return;
            }
            match self.channels().get_mut(&id) {
                Some(c) if c.data.is_some() => c.asked += b.len(),
                _ => continue, // closed: hand over what had already arrived
            }
            // when the connection is gone, what had arrived is still handed over
            let _ = self.out.send(frame(ASK, &id, &(b.len() as u16).to_be_bytes())).await;
        }
    }

    async fn outgoing(&self, id: Id, mut r: ReadHalf<DuplexStream>, allowed: Arc<Semaphore>) -> Result<()> {
        let mut buf = [0; BUFFER];
        loop {
            let n = r.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            let mut rest = &buf[..n];
            while !rest.is_empty() {
                let first = allowed.acquire().await?;
                let more = allowed.available_permits().min(rest.len() - 1);
                let extra = allowed.try_acquire_many(more as u32).ok();
                let len = 1 + extra.as_ref().map_or(0, |_| more);
                first.forget();
                if let Some(e) = extra {
                    e.forget();
                }
                self.out.send(frame(DATA, &id, &rest[..len])).await?;
                rest = &rest[len..];
            }
        }
    }

    async fn listen<R: AsyncRead + Unpin>(self: &Arc<Self>, r: &mut R) -> Result<()> {
        let mut greeted = false;
        loop {
            let mut head = [0; 19];
            if r.read_exact(&mut head).await.is_err() {
                return Ok(());
            }
            let len = u16::from_be_bytes([head[1], head[2]]) as usize;
            let id: Id = head[3..].try_into()?;
            let mut data = vec![0; len];
            r.read_exact(&mut data).await?;
            if !greeted && head[0] != VERSION {
                bail!("the device did not start as expected");
            }
            match head[0] {
                VERSION => {
                    if len < 4 || u16::from_be_bytes([data[0], data[1]]) > 1 {
                        bail!("the device uses a newer kind of Bluetooth connection");
                    }
                    greeted = true;
                }
                OPEN => self.add(id)?,
                CLOSE => {
                    let mut all = self.channels();
                    if let Some(c) = all.get_mut(&id) {
                        c.allowed.close();
                        c.data = None;
                        // Something small may be complete before anyone looks
                        // at the message about it: keep it until then.
                        if c.end.is_none() {
                            all.remove(&id);
                        }
                    }
                }
                ASK => {
                    let n = data.first_chunk::<2>().map(|b| u16::from_be_bytes(*b) as usize).context("a broken message")?;
                    if let Some(c) = self.channels().get(&id) {
                        if c.allowed.available_permits() + n > 1 << 20 {
                            bail!("a broken message");
                        }
                        c.allowed.add_permits(n);
                    }
                }
                DATA => {
                    if let Some(c) = self.channels().get_mut(&id) {
                        c.asked = c.asked.checked_sub(len).context("the device sent more than was asked for")?;
                        if let Some(d) = &c.data {
                            let _ = d.send(data);
                        }
                    }
                }
                _ => bail!("the device sent an unknown message"),
            }
        }
    }
}

fn frame(kind: u8, id: &Id, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(19 + data.len());
    b.push(kind);
    b.extend((data.len() as u16).to_be_bytes());
    b.extend(id);
    b.extend(data);
    b
}

pub fn uuid_text(id: Id) -> String {
    let h = crate::identity::hex(&id);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn parse_uuid(s: &str) -> Option<Id> {
    let h: Vec<u8> = s.bytes().filter(|b| *b != b'-').collect();
    if h.len() != 32 || !h.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut id = [0; 16];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(std::str::from_utf8(&h[i * 2..i * 2 + 2]).ok()?, 16).ok()?;
    }
    Some(id)
}

/// How long a Bluetooth device may take to introduce itself.
pub const GREETING: Duration = Duration::from_secs(20);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_written_as_uuids() {
        assert_eq!(uuid_text(MAIN), "a0d0aaf4-1072-4d81-aa35-902a954b1266");
        assert_eq!(parse_uuid(&uuid_text(MAIN)), Some(MAIN));
        assert_eq!(parse_uuid("a0d0"), None);
        assert_eq!(parse_uuid(&"é".repeat(16)), None);
    }

    #[tokio::test]
    async fn the_last_words_arrive() {
        for _ in 0..50 {
            let (a, b) = duplex(700);
            let ((ma, mut a), (_mb, mut b)) = tokio::try_join!(Mux::start(a), Mux::start(b)).unwrap();
            a.write_all(b"no\n").await.unwrap();
            a.shutdown().await.unwrap();
            let _ = a.read(&mut [0]).await;
            ma.close();
            let mut got = String::new();
            b.read_to_string(&mut got).await.unwrap();
            assert_eq!(got, "no\n");
        }
    }

    #[tokio::test]
    async fn a_file_and_messages_share_one_connection() {
        let (a, b) = duplex(700);
        let ((ma, mut a), (mb, mut b)) = tokio::try_join!(Mux::start(a), Mux::start(b)).unwrap();
        let file: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let (id, mut to) = ma.open().await.unwrap();
        a.write_all(b"file\n").await.unwrap();
        let sent = file.clone();
        let send = tokio::spawn(async move {
            to.write_all(&sent).await.unwrap();
            to.shutdown().await.unwrap();
            to.read(&mut [0]).await.unwrap()
        });
        let mut line = [0; 5];
        b.read_exact(&mut line).await.unwrap();
        let mut from = mb.take(id).expect("opened before the message about it");
        assert!(mb.take(id).is_none());
        // nobody reads the file yet; messages still get through
        b.write_all(b"hi").await.unwrap();
        a.read_exact(&mut line[..2]).await.unwrap();
        let mut got = Vec::new();
        from.read_to_end(&mut got).await.unwrap();
        assert!(got == file);
        drop(from);
        assert_eq!(send.await.unwrap(), 0);
        ma.close();
        assert_eq!(b.read(&mut line).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn small_things_wait_until_they_are_wanted() {
        let (a, b) = duplex(700);
        let ((ma, _a), (mb, _b)) = tokio::try_join!(Mux::start(a), Mux::start(b)).unwrap();
        let mut ids = vec![];
        // more than may be open at once: old ones nobody wants make room
        for _ in 0..MAX_CHANNELS * 2 {
            let (id, mut to) = ma.open().await.unwrap();
            to.write_all(b"icon").await.unwrap();
            to.shutdown().await.unwrap();
            drop(to);
            ids.push(id);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut got = Vec::new();
        mb.take(ids[ids.len() - 1]).expect("kept").read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"icon");
    }

    #[tokio::test]
    async fn a_device_that_breaks_the_rules_is_dropped() {
        let version = frame(VERSION, &[0; 16], &[0, 1, 0, 1]);
        let too_much = [version.clone(), frame(DATA, &MAIN, &[0; 4000]), frame(DATA, &MAIN, &[0; 4000])].concat();
        let too_new = frame(VERSION, &[0; 16], &[0, 2, 0, 9]);
        let odd = [version, frame(9, &MAIN, &[])].concat();
        for bad in [frame(DATA, &MAIN, b"x"), too_much, too_new, odd] {
            let (a, mut b) = duplex(1 << 16);
            let (_mux, mut main) = Mux::start(a).await.unwrap();
            b.write_all(&bad).await.unwrap();
            let end = tokio::time::timeout(Duration::from_secs(5), main.read_to_end(&mut Vec::new())).await;
            assert!(end.is_ok(), "still open");
        }
    }
}
