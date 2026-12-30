//! A phone or tablet as one more screen of this computer. It only looks, until
//! the person here also lets it be touched; then see touch.rs. It never types.
//!
//! Hyprland gets a screen that is not there, `wf-recorder` compresses it, on the
//! graphics card where it can, and the pictures go to the device over an encrypted
//! connection of their own. The device answers each picture it showed. From how
//! late that comes we see what the connection can carry, and send less or more.
//!
//! To the device: the size (4 bytes), the kind (1), the time (8), and the bytes.
//! Back: the time of each picture that it showed (8), or a touch (8, with a last
//! byte that is not zero). All numbers little-endian.

use crate::core::Core;
use crate::desktop::with_display;
use crate::jobs::Job;
use crate::packet::{self, Packet};
use crate::touch::{Hand, Touch};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub const NAME: &str = "toren-screen";
/// How to decode what follows, and a picture.
const HOW: u8 = 0;
const PICTURE: u8 = 1;

/// Pictures a second and how coarse they are, from good connections to bad ones.
/// The same quality all the time, not the same amount of data: a desktop hardly
/// moves, and an encoder that has data to spare spends it on nothing.
const LEVELS: [(u32, u32); 4] = [(60, 24), (60, 30), (30, 32), (30, 38)];
/// Pictures a second while nothing moves. Asking for a picture makes Hyprland
/// draw one, so only a slow screen gives this computer and the device a rest.
const RESTING: u32 = 15;

/// The device that is a screen now, and how to end that.
static SHOWING: Mutex<Option<(String, Arc<Notify>)>> = Mutex::new(None);
static ONE: Semaphore = Semaphore::const_new(1);

/// A device wants to be a screen, and may. Runs until it stops.
pub async fn show(core: Arc<Core>, id: String, name: String, body: Map<String, Value>) {
    let r = async {
        let size = Size::read(&body).context("the device did not say how big it is")?;
        let stop = Arc::new(Notify::new());
        // the same device again, before its old connection was seen to end
        if let Some((_, old)) = showing().as_ref().filter(|(i, _)| *i == id) {
            old.notify_one();
        }
        let _one = timeout(Duration::from_secs(4), ONE.acquire()).await.context("another device is the second screen now")??;
        *showing() = Some((id.clone(), stop.clone()));
        eprintln!("{name} is a screen of {}x{}", size.w, size.h);
        let r = tokio::select! {
            r = session(&core, &id, &name, size) => r,
            () = stop.notified() => Ok(()),
            () = forbidden(&core, &id) => Ok(()),
        };
        *showing() = None;
        eprintln!("{name} is no screen any more");
        r
    };
    if let Err(e) = r.await {
        eprintln!("second screen: {e:#}");
        let _ = core.send(&id, packet::SCREEN, json!({ "problem": format!("{e:#}") }));
    }
}

fn showing() -> std::sync::MutexGuard<'static, Option<(String, Arc<Notify>)>> {
    SHOWING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Until the person switches it off, or forgets the device.
async fn forbidden(core: &Core, id: &str) {
    let mut changes = core.changes();
    while core.allows(id, "screen") && changes.changed().await.is_ok() {}
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Size {
    w: u32,
    h: u32,
    scale: u32,
}

impl Size {
    fn read(body: &Map<String, Value>) -> Option<Size> {
        let get = |k: &str| body.get(k)?.as_u64().and_then(|n| u32::try_from(n).ok());
        let (mut w, mut h) = (get("width")?, get("height")?);
        if !(320..=8192).contains(&w) || !(240..=8192).contains(&h) {
            return None;
        }
        // more than this costs time and can hardly be seen
        let most = w.max(h);
        if most > 2560 {
            (w, h) = (w * 2560 / most, h * 2560 / most);
        }
        let scale = get("scale").unwrap_or(1).clamp(1, 3);
        // whole pixels at that scale, and even ones for the video
        let fit = |n: u32| n - n % (2 * scale);
        Some(Size { w: fit(w), h: fit(h), scale })
    }
}

async fn session(core: &Core, id: &str, name: &str, size: Size) -> Result<()> {
    let mut level = 0;
    // before the device is told to come, so that it hears of a problem
    let output = Output::make(size, LEVELS[level].0).await?;
    let mut video = Video::start(size, LEVELS[level]).await?;
    let stream = core.stream_to(id, Packet::new(packet::SCREEN, json!({ "width": size.w, "height": size.h }))).await?;
    let (from, to) = tokio::io::split(stream);
    let queue = Queue::default();
    let (seen, mut shown) = mpsc::unbounded_channel();
    let mut delays = Delays([0; 1000]);
    let touched = Notify::new();
    let work = async {
        let mut pace = Pace::new(LEVELS.len());
        loop {
            match pictures(&mut video, &queue, &mut shown, &mut pace, level, &mut delays, (&output, size, &touched)).await? {
                Some(new) => level = new,
                None => return Ok(()),
            }
            let (rate, coarse) = LEVELS[level];
            eprintln!("second screen: now {rate} pictures a second, quality {coarse}");
            // what still waits belongs to the old recorder
            queue.clear();
            drop(video);
            output.rate(size, rate).await?;
            video = Video::start(size, LEVELS[level]).await?;
        }
    };
    let r = tokio::select! {
        r = work => r,
        r = queue.send(to) => r,
        // the device closed it
        _ = answers(from, seen, Fingers { core, id, name, hand: None, since: None, asked: false, touched: &touched }) => Ok(()),
    };
    delays.tell();
    r
}

/// Pass on pictures until another level is better.
async fn pictures(video: &mut Video, queue: &Queue, shown: &mut mpsc::UnboundedReceiver<u64>, pace: &mut Pace, level: usize, delays: &mut Delays, (output, size, touched): (&Output, Size, &Notify)) -> Result<Option<usize>> {
    let mut still = Still::default();
    let mut waiting = VecDeque::new();
    let mut look = tokio::time::interval(Duration::from_millis(200));
    pace.start(Instant::now());
    loop {
        tokio::select! {
            p = video.next() => {
                let (kind, bytes) = p?;
                let now = clock();
                if kind == PICTURE {
                    waiting.push_back(now);
                }
                queue.put(message(kind, now, &bytes));
                if kind == PICTURE
                    && let Some(rests) = still.picture(Instant::now(), bytes.len())
                {
                    output.rate(size, if rests { RESTING } else { LEVELS[level].0 }).await?;
                }
            }
            t = shown.recv() => {
                let Some(t) = t else { return Ok(None) };
                delays.add(clock().saturating_sub(t));
                while waiting.front().is_some_and(|w| *w <= t) {
                    waiting.pop_front();
                }
            }
            () = touched.notified() => {
                if still.wake() {
                    output.rate(size, LEVELS[level].0).await?;
                }
            }
            _ = look.tick() => {
                let late = waiting.front().map_or(0, |t| clock().saturating_sub(*t));
                if let Some(new) = pace.look(Instant::now(), Duration::from_micros(late), level) {
                    return Ok(Some(new));
                }
            }
        }
    }
}

/// Whether anything moves, from the size of the pictures. In the same quality,
/// those without a change are all small and about the same.
#[derive(Default)]
struct Still {
    /// Since when they are alike, and the smallest and the biggest of them.
    alike: Option<(Instant, usize, usize)>,
    rests: bool,
    last: usize,
    moves: u32,
}

impl Still {
    const ENOUGH: Duration = Duration::from_millis(700);
    /// More than this is never a picture without a change.
    const SMALL: usize = 1200;

    /// Tells when to begin resting, and when to stop.
    fn picture(&mut self, now: Instant, bytes: usize) -> Option<bool> {
        let last = std::mem::replace(&mut self.last, bytes);
        if self.rests {
            let most = self.alike.map_or(0, |(_, _, most)| most);
            if bytes <= most + most / 16 + 4 {
                self.moves = 0;
                return None;
            }
            // a clock is one change, and then less and less to make it sharp
            self.moves = if self.moves > 0 && bytes * 4 > last * 3 { self.moves + 1 } else { 1 };
            if self.moves < 2 {
                return None;
            }
            self.wake();
            return Some(false);
        }
        let (since, least, most) = self.alike.map_or((now, bytes, bytes), |(s, l, m)| (s, l.min(bytes), m.max(bytes)));
        if most > Self::SMALL || most > least + least / 8 + 8 {
            self.alike = (bytes <= Self::SMALL).then_some((now, bytes, bytes));
            return None;
        }
        self.alike = Some((since, least, most));
        self.rests = now - since >= Self::ENOUGH;
        self.rests.then_some(true)
    }

    /// True when it was resting.
    fn wake(&mut self) -> bool {
        self.alike = None;
        self.moves = 0;
        std::mem::take(&mut self.rests)
    }
}

/// How many pictures took so many milliseconds, from when they were compressed
/// until the device had shown them.
struct Delays([u32; 1000]);

impl Delays {
    fn add(&mut self, late: u64) {
        self.0[(late / 1000).min(999) as usize] += 1;
    }

    fn within(&self, part: u64) -> usize {
        let all: u64 = self.0.iter().map(|n| u64::from(*n)).sum();
        let mut sum = 0;
        self.0.iter().position(|n| {
            sum += u64::from(*n);
            sum * 100 >= all * part
        }).unwrap_or(0)
    }

    fn tell(&self) {
        eprintln!("second screen: {} pictures shown, half of them within {} ms, 95 of 100 within {} ms", self.0.iter().sum::<u32>(), self.within(50), self.within(95));
    }
}

/// When to send less, and when to try more again.
struct Pace {
    levels: usize,
    start: Instant,
    /// Since when it is too late, and since when it is well.
    bad: Option<Instant>,
    good: Option<Instant>,
    /// How long all must be well before trying more.
    patience: Duration,
    tried: bool,
}

impl Pace {
    const LATE: Duration = Duration::from_millis(350);
    const WELL: Duration = Duration::from_millis(180);

    fn new(levels: usize) -> Pace {
        Pace { levels, start: Instant::now(), bad: None, good: None, patience: Duration::from_secs(20), tried: false }
    }

    fn start(&mut self, now: Instant) {
        (self.start, self.bad, self.good) = (now, None, None);
    }

    fn look(&mut self, now: Instant, late: Duration, level: usize) -> Option<usize> {
        // the device's decoder needs a moment to begin
        if now - self.start < Duration::from_secs(4) {
            return None;
        }
        if late > Self::LATE {
            self.good = None;
            let since = *self.bad.get_or_insert(now);
            if now - since < Duration::from_secs(1) {
                return None;
            }
            if self.tried && now - self.start < Duration::from_secs(30) {
                // more did not work out: wait longer before the next try
                self.patience = (self.patience * 2).min(Duration::from_secs(600));
            }
            self.tried = false;
            // at the last level a new start still drops what is late
            return (level + 1 < self.levels || late > Duration::from_secs(3)).then_some((level + 1).min(self.levels - 1));
        }
        self.bad = None;
        if late > Self::WELL {
            self.good = None;
            return None;
        }
        let since = *self.good.get_or_insert(now);
        if level > 0 && now - since >= self.patience {
            self.tried = true;
            return Some(level - 1);
        }
        None
    }
}

/// What waits to be sent.
#[derive(Default)]
struct Queue {
    list: Mutex<VecDeque<Vec<u8>>>,
    new: Notify,
}

impl Queue {
    fn put(&self, m: Vec<u8>) {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).push_back(m);
        self.new.notify_one();
    }

    fn clear(&self) {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Whole messages only, also when it is cleared in the middle of one.
    async fn send(&self, mut to: impl AsyncWrite + Unpin) -> Result<()> {
        loop {
            let next = self.list.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            let Some(m) = next else {
                self.new.notified().await;
                continue;
            };
            timeout(Duration::from_secs(10), async {
                to.write_all(&m).await?;
                to.flush().await
            })
            .await
            .context("the device does not take the picture")??;
        }
    }
}

async fn answers(mut from: impl AsyncRead + Unpin, seen: mpsc::UnboundedSender<u64>, mut fingers: Fingers<'_>) -> Result<()> {
    let mut b = [0; 8];
    loop {
        from.read_exact(&mut b).await?;
        if b[7] == 0 {
            seen.send(u64::from_le_bytes(b))?;
        } else if let Some(t) = Touch::read(b) {
            fingers.touch(t);
        }
    }
}

struct Fingers<'a> {
    core: &'a Core,
    id: &'a str,
    name: &'a str,
    hand: Option<Hand>,
    since: Option<Instant>,
    /// Something will move.
    touched: &'a Notify,
    /// The person here is asked once each time it becomes a screen.
    asked: bool,
}

impl Fingers<'_> {
    fn touch(&mut self, t: Touch) {
        // looked at each time: switching it off counts at once
        if !self.core.allows(self.id, "touch") {
            self.hand = None;
            if !self.asked {
                self.asked = true;
                self.core.job(Job::Touch { id: self.id.into(), name: self.name.into() });
                let _ = self.core.send(self.id, packet::SCREEN, json!({ "touch": "asks" }));
            }
            return;
        }
        self.touched.notify_one();
        if !self.hand.as_ref().is_some_and(|h| h.touch(t)) && self.since.is_none_or(|s| s.elapsed() > Duration::from_secs(2)) {
            self.since = Some(Instant::now());
            // the first touch, or the desktop was started again
            let h = Hand::on(NAME);
            h.touch(t);
            self.hand = Some(h);
        }
    }
}

fn clock() -> u64 {
    packet::now().as_micros() as u64
}

fn message(kind: u8, time: u64, bytes: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(bytes.len() + 13);
    m.extend((bytes.len() as u32).to_le_bytes());
    m.push(kind);
    m.extend(time.to_le_bytes());
    m.extend(bytes);
    m
}

/// The screen that is not there. It goes away with this.
struct Output;

impl Output {
    async fn make(size: Size, rate: u32) -> Result<Output> {
        // one that was left behind
        let _ = hyprctl(&["output", "remove", NAME]).await;
        let made = Output;
        // the rule first, so that it never appears in another size
        made.rate(size, rate).await?;
        hyprctl(&["output", "create", "headless", NAME]).await?;
        for _ in 0..40 {
            if hyprctl(&["monitors"]).await?.contains(&format!("Monitor {NAME} ")) {
                return Ok(made);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        bail!("the desktop did not make the screen")
    }

    async fn rate(&self, s: Size, rate: u32) -> Result<()> {
        let rule = format!("hl.monitor({{ output = \"{NAME}\", mode = \"{}x{}@{rate}\", position = \"auto-right\", scale = \"{}\" }})", s.w, s.h, s.scale);
        hyprctl(&["eval", &rule]).await.map(|_| ())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        remove();
    }
}

/// Also for a service that starts after an earlier one was killed.
pub fn remove() {
    let _ = std::process::Command::new("hyprctl").args(["-i", "0", "output", "remove", NAME]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

async fn hyprctl(args: &[&str]) -> Result<String> {
    // the service may have started before the desktop, and not know which it is
    let o = Command::new("hyprctl").args(["-i", "0"]).args(args).stdin(Stdio::null()).output().await.context("a second screen needs Toren's desktop, Hyprland")?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    if !o.status.success() || text.starts_with("error") {
        bail!("the desktop says: {}", crate::jobs::plain(&text, 200));
    }
    Ok(text)
}

/// The ways to compress, best first. Which one works is remembered.
fn encoders() -> Vec<Option<PathBuf>> {
    let mut cards: Vec<PathBuf> = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("/renderD")).collect();
    cards.sort();
    // NVIDIA's has no such encoder, and asking would wake it up
    let vendor = |p: &Path| std::fs::read_to_string(Path::new("/sys/class/drm").join(p.file_name().unwrap_or_default()).join("device/vendor")).unwrap_or_default();
    cards.retain(|p| vendor(p).trim() != "0x10de");
    cards.into_iter().map(Some).chain([None]).collect()
}

static WORKS: AtomicUsize = AtomicUsize::new(0);

/// The compressed pictures of the screen. The recorder ends with this.
struct Video {
    _recorder: Child,
    /// Reads on its own, so that waiting for a picture can be broken off.
    _reader: JoinSet<()>,
    pictures: mpsc::Receiver<Result<(u8, Vec<u8>)>>,
    first: Option<(u8, Vec<u8>)>,
}

/// The name of the pipe goes away as soon as it is not needed.
struct Name(PathBuf);

impl Drop for Name {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Video {
    async fn start(size: Size, (_, coarse): (u32, u32)) -> Result<Video> {
        let all = encoders();
        let mut last = None;
        let known = WORKS.load(Ordering::Relaxed).min(all.len() - 1);
        for (i, card) in all.iter().enumerate().skip(known) {
            match Video::with(card.as_deref(), size, coarse).await {
                Ok(v) => {
                    WORKS.store(i, Ordering::Relaxed);
                    return Ok(v);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("the recorder does not start")))
    }

    async fn with(card: Option<&Path>, size: Size, coarse: u32) -> Result<Video> {
        let folder = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
        let path = PathBuf::from(folder).join(format!("toren-screen-{}", crate::identity::hex(&crate::identity::random::<8>())));
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::from_bits_truncate(0o600))?;
        let path = Name(path);
        // also for writing, so that it does not wait for the recorder
        let pipe = pipe::OpenOptions::new().read_write(true).open_receiver(&path.0)?;
        let mut c = Command::new("wf-recorder");
        c.args(["-o", NAME, "-y", "-m", "flv", "-b", "0", "-p", "g=3600"]);
        match card {
            Some(card) => c.args(["-c", "h264_vaapi", "-p", "async_depth=1", "-p", "rc_mode=CQP", "-p", &format!("global_quality={coarse}"), "-F", "scale_vaapi=format=nv12", "-d"]).arg(card),
            None => c.args(["-c", "libx264", "-x", "yuv420p", "-p", "preset=ultrafast", "-p", "tune=zerolatency", "-p", &format!("crf={coarse}")]),
        };
        c.arg("-f").arg(&path.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let recorder = with_display(&mut c).spawn().context("the program wf-recorder is not installed on the computer")?;
        let (tx, pictures) = mpsc::channel(4);
        let mut reader = JoinSet::new();
        reader.spawn(async move {
            if let Err(e) = read(pipe, size, &tx).await {
                let _ = tx.send(Err(e)).await;
            }
        });
        let mut v = Video { _recorder: recorder, _reader: reader, pictures, first: None };
        v.first = Some(timeout(Duration::from_secs(4), v.next()).await.context("the recorder does not start")??);
        Ok(v)
    }

    /// May be dropped while it waits; nothing gets lost.
    async fn next(&mut self) -> Result<(u8, Vec<u8>)> {
        match self.first.take() {
            Some(f) => Ok(f),
            None => self.pictures.recv().await.context("the recorder stopped")?,
        }
    }
}

async fn read(mut pipe: impl AsyncRead + Unpin, size: Size, to: &mpsc::Sender<Result<(u8, Vec<u8>)>>) -> Result<()> {
    let mut head = [0; 13];
    pipe.read_exact(&mut head).await?;
    if &head[..3] != b"FLV" {
        bail!("the recorder sent something else");
    }
    loop {
        let mut head = [0; 11];
        // The pipe does not end with the recorder. Pictures come all the time,
        // also when nothing moves.
        timeout(Duration::from_secs(10), pipe.read_exact(&mut head)).await.context("the recorder stopped")??;
        let n = u32::from_be_bytes([0, head[1], head[2], head[3]]) as usize;
        // each part is followed by its size
        let mut body = vec![0; n + 4];
        pipe.read_exact(&mut body).await?;
        body.truncate(n);
        if head[0] == 9
            && let Some(p) = picture(body, size)?
        {
            to.send(Ok(p)).await?;
        }
    }
}

/// One part of the recording, as decoders want it.
fn picture(mut body: Vec<u8>, size: Size) -> Result<Option<(u8, Vec<u8>)>> {
    match body.get(1) {
        Some(0) => {
            let mut out = vec![];
            out.extend((size.w as u16).to_le_bytes());
            out.extend((size.h as u16).to_le_bytes());
            out.extend(how(body.get(5..).unwrap_or_default()).context("the recorder's description is damaged")?);
            Ok(Some((HOW, out)))
        }
        Some(1) if body.len() > 5 => {
            body.drain(..5);
            // the length before each part becomes a mark
            let mut at = 0;
            while at < body.len() {
                let n = body.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize).filter(|n| *n <= body.len() - at - 4).context("a picture is damaged")?;
                body[at..at + 4].copy_from_slice(&[0, 0, 0, 1]);
                at += 4 + n;
            }
            Ok(Some((PICTURE, body)))
        }
        _ => Ok(None),
    }
}

/// The two parameter sets out of the description in front of the pictures.
fn how(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    let mut at = 5;
    for mask in [0x1f, 0xff] {
        let count = d.get(at)? & mask;
        at += 1;
        for _ in 0..count {
            let n = u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize;
            out.extend([0, 0, 0, 1]);
            out.extend(d.get(at + 2..at + 2 + n)?);
            at += 2 + n;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(v: Value) -> Option<Size> {
        Size::read(v.as_object().unwrap())
    }

    #[test]
    fn sizes_are_checked() {
        assert_eq!(size(json!({ "width": 2001, "height": 1201, "scale": 2 })), Some(Size { w: 2000, h: 1200, scale: 2 }));
        assert_eq!(size(json!({ "width": 5120, "height": 3200, "scale": 9 })), Some(Size { w: 2556, h: 1596, scale: 3 }));
        for bad in [json!({}), json!({ "width": 1920 }), json!({ "width": -1, "height": 1080 }), json!({ "width": "1920", "height": 1080 }), json!({ "width": 99999, "height": 1080 }), json!({ "width": 10, "height": 10 })] {
            assert_eq!(size(bad.clone()), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn the_recording_is_taken_apart() {
        let part = |kind: u8, body: &[u8]| [&[kind, 0, 0, body.len() as u8, 0, 0, 0, 0, 0, 0, 0], body, &[0; 4]].concat();
        let mut rec = b"FLV\x01\x01\0\0\0\x09\0\0\0\0".to_vec();
        rec.extend(part(18, b"about"));
        rec.extend(part(9, &[0x17, 0, 0, 0, 0, 1, 100, 0, 50, 0xff, 0xe1, 0, 2, 0x67, 7, 1, 0, 1, 0x68]));
        rec.extend(part(9, &[0x17, 1, 0, 0, 0, 0, 0, 0, 2, 0x65, 5, 0, 0, 0, 1, 9]));
        rec.extend(part(9, &[0x27, 1, 0, 0, 0, 0, 0, 0, 9, 1]));
        let (tx, mut rx) = mpsc::channel(9);
        assert!(read(&rec[..], Size { w: 2000, h: 1200, scale: 2 }, &tx).await.is_err(), "the last one claims to be longer than it is");
        assert_eq!(rx.recv().await.unwrap().unwrap(), (HOW, vec![0xd0, 7, 0xb0, 4, 0, 0, 0, 1, 0x67, 7, 0, 0, 0, 1, 0x68]));
        assert_eq!(rx.recv().await.unwrap().unwrap(), (PICTURE, vec![0, 0, 0, 1, 0x65, 5, 0, 0, 0, 1, 9]));
        assert!(rx.try_recv().is_err());
        for bad in [&[][..], &[1; 5], &[1, 1, 1, 1, 1, 0xe1, 9], &[1, 1, 1, 1, 1, 0, 0]] {
            assert_eq!(how(bad), None);
        }
    }

    #[test]
    fn it_sends_less_when_late_and_more_when_well() {
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut p = Pace::new(4);
        // `late` for so many seconds, five looks in each
        let run = |p: &mut Pace, from: u64, seconds: u64, late: u64, level: usize| (from * 5..(from + seconds) * 5).find_map(|i| p.look(t + ms(i * 200), ms(late), level).map(|l| (l, i / 5)));
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 90, 0), None, "nothing is better than the best");
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 900, 0), Some((1, 5)), "not while the decoder starts");
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 250, 1), None, "neither good nor bad");
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 90, 1), Some((0, 24)));
        // that was too much; the next try comes later
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 900, 0), Some((1, 5)));
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 90, 1), Some((0, 44)));
        p.start(t);
        assert_eq!(run(&mut p, 0, 60, 900, 3), None, "there is nothing less");
        assert_eq!(run(&mut p, 60, 1, 5000, 3), Some((3, 60)), "but what is very late is dropped");
    }

    #[test]
    fn it_rests_while_nothing_moves() {
        let mut s = Still::default();
        let t = Instant::now();
        let mut n = 0;
        let mut go = |s: &mut Still, bytes: &[usize]| {
            bytes.iter().filter_map(|b| { n += 1; s.picture(t + Duration::from_millis(n * 20), *b) }).collect::<Vec<_>>()
        };
        // sizes from a real desktop; the first ones are smaller than any later
        assert_eq!(go(&mut s, &[42, 1666, 541, 114, 90, 28_415, 8_071, 390, 237]), [false; 0]);
        assert_eq!(go(&mut s, &[176, 181, 174].repeat(10)), [false; 0], "not at once");
        assert_eq!(go(&mut s, &[176, 181, 174].repeat(10)), [true], "after a moment, once");
        assert_eq!(go(&mut s, &[176, 5_132, 390, 237, 193, 183, 176, 584, 251, 176]), [false; 0], "a clock does not wake it");
        assert_eq!(go(&mut s, &[238, 255]), [false], "a pointer does");
        assert_eq!(go(&mut s, &[238, 255, 335, 262, 290].repeat(20)), [false; 0], "and it stays awake");
        assert_eq!(go(&mut s, &[40_000; 60]), [false; 0], "a film too");
        assert_eq!(go(&mut s, &[226, 213, 233].repeat(20)), [true]);
        assert!(s.wake() && !s.wake());
    }

    #[test]
    fn delays_are_counted() {
        let mut d = Delays([0; 1000]);
        assert_eq!(d.within(50), 0);
        for ms in (0..100).chain([5_000_000]) {
            d.add(ms * 1000);
        }
        assert_eq!((d.within(50), d.within(95), d.within(100)), (50, 95, 999));
    }

    #[tokio::test]
    async fn messages_are_never_cut() {
        let q = Queue::default();
        let (to, mut from) = tokio::io::duplex(16);
        q.put(message(PICTURE, 7, &[1; 100]));
        q.put(message(PICTURE, 8, &[2; 100]));
        let get = async {
            let mut b = vec![0; 113];
            from.read_exact(&mut b[..50]).await.unwrap();
            q.clear();
            q.put(message(HOW, 9, b"new"));
            from.read_exact(&mut b[50..]).await.unwrap();
            assert_eq!(b, message(PICTURE, 7, &[1; 100]));
            let mut b = vec![0; 16];
            from.read_exact(&mut b).await.unwrap();
            assert_eq!(b, message(HOW, 9, b"new"));
        };
        tokio::select! {
            _ = q.send(to) => panic!(),
            () = get => {}
        }
    }
}
