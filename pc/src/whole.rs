//! Makes the desktop hand over a picture only when something changed.
//!
//! `wf-recorder` asks for a part of the screen, also when it wants all of it.
//! On a screen that is drawn bigger, Hyprland does not find that part again: it
//! begins a new recording for every picture, and each of those draws everything
//! once more. So the recorder talks to the desktop through here, and its question
//! for a part becomes the one for the whole screen. All else goes by as it is.

use crate::touch::Names;
use anyhow::{Context, Result, bail};
use nix::sys::socket::{ControlMessage, ControlMessageOwned, MsgFlags, recvmsg, sendmsg};
use std::collections::BTreeSet;
use std::io::{IoSlice, IoSliceMut};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{Connection, delegate_noop};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1 as Frame, zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 as Copier};

/// Gets one more picture out of a screen where nothing changes.
pub struct Nudge(mpsc::Sender<()>);

impl Nudge {
    pub fn on(name: &str) -> Nudge {
        let (tx, rx) = mpsc::channel();
        let name = name.to_string();
        std::thread::spawn(move || {
            if let Err(e) = nudge(&name, &rx) {
                eprintln!("second screen: {e:#}");
            }
        });
        Nudge(tx)
    }

    pub fn go(&self) {
        let _ = self.0.send(());
    }
}

/// Asking for a picture draws the screen anew, and the recorder gets that too.
/// Our own is to go into far too small a place, so it is never made.
fn nudge(name: &str, todo: &mpsc::Receiver<()>) -> Result<()> {
    let c = Connection::from_socket(there()?)?;
    let (globals, mut queue) = registry_queue_init::<Names>(&c)?;
    let h = queue.handle();
    let copier: Copier = globals.bind(&h, 1..=1, ())?;
    let shm: wl_shm::WlShm = globals.bind(&h, 1..=1, ())?;
    let mut names = Names::default();
    names.find(&globals, &mut queue)?;
    let screen = names.get(name)?;
    let memory = nix::sys::memfd::memfd_create("toren-screen", nix::sys::memfd::MFdFlags::MFD_CLOEXEC)?;
    nix::unistd::ftruncate(&memory, 4)?;
    let pool = shm.create_pool(memory.as_fd(), 4, &h, ());
    let place = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Xrgb8888, &h, ());
    while todo.recv().is_ok() {
        let f = copier.capture_output(0, &screen, &h, ());
        f.copy(&place);
        queue.roundtrip(&mut names)?;
        f.destroy();
    }
    Ok(())
}

delegate_noop!(Names: ignore Copier);
delegate_noop!(Names: ignore Frame);
delegate_noop!(Names: ignore wl_shm::WlShm);
delegate_noop!(Names: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Names: ignore wl_buffer::WlBuffer);

const SCREENCOPY: &[u8] = b"zwlr_screencopy_manager_v1";

/// Where the recorder finds the desktop. The name is gone when it did, or
/// after a few seconds.
pub fn desktop(at: PathBuf) -> Result<PathBuf> {
    let there = there()?;
    let door = UnixListener::bind(&at)?;
    door.set_nonblocking(true)?;
    let name = at.clone();
    std::thread::spawn(move || {
        let start = Instant::now();
        let came = loop {
            match door.accept() {
                Ok((s, _)) => break Some(s),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && start.elapsed() < Duration::from_secs(4) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break None,
            }
        };
        let _ = std::fs::remove_file(&name);
        if let Some(here) = came
            && let Err(e) = here.set_nonblocking(false).map_err(Into::into).and_then(|()| between(&here, &there))
        {
            eprintln!("second screen: {e:#}");
        }
    });
    Ok(at)
}

pub(crate) fn there() -> Result<UnixStream> {
    let display = crate::desktop::display().context("there is no desktop")?;
    let folder = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default();
    Ok(UnixStream::connect(Path::new(&folder).join(display))?)
}

/// Until one of them goes.
fn between(recorder: &UnixStream, desktop: &UnixStream) -> Result<()> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = pass(desktop, recorder, |b| Ok(std::mem::take(b)));
        });
        let mut asks = Asks::default();
        pass(recorder, desktop, |b| asks.change(b))
    })
}

fn pass(from: &UnixStream, to: &UnixStream, mut change: impl FnMut(&mut Vec<u8>) -> Result<Vec<u8>>) -> Result<()> {
    let mut part = vec![0; 65536];
    let mut have = vec![];
    let r = loop {
        let mut room = nix::cmsg_space!([RawFd; 32]);
        let mut files = vec![];
        let n = {
            let mut parts = [IoSliceMut::new(&mut part)];
            let m = match recvmsg::<()>(from.as_raw_fd(), &mut parts, Some(&mut room), MsgFlags::MSG_CMSG_CLOEXEC) {
                Err(nix::errno::Errno::EINTR) => continue,
                // the recorder was ended
                Err(_) => break Ok(()),
                Ok(m) => m,
            };
            for c in m.cmsgs()? {
                if let ControlMessageOwned::ScmRights(f) = c {
                    // SAFETY: they were just made for us, and nobody else has them
                    files.extend(f.into_iter().map(|f| unsafe { OwnedFd::from_raw_fd(f) }));
                }
            }
            m.bytes
        };
        if n == 0 {
            break Ok(());
        }
        have.extend_from_slice(&part[..n]);
        let out = match change(&mut have) {
            Ok(o) => o,
            Err(e) => break Err(e),
        };
        // files may come before the message that they belong to, never after
        if let Err(_gone) = send(to, &out, &files) {
            break Ok(());
        }
        if out.is_empty() && !files.is_empty() {
            break Err(anyhow::anyhow!("a file came without its message"));
        }
    };
    // so that the other direction ends too
    let _ = from.shutdown(std::net::Shutdown::Both);
    let _ = to.shutdown(std::net::Shutdown::Both);
    r
}

fn send(to: &UnixStream, mut bytes: &[u8], files: &[OwnedFd]) -> nix::Result<()> {
    let raw: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
    let mut with = &raw[..];
    while !bytes.is_empty() {
        let rights = [ControlMessage::ScmRights(with)];
        let extra = if with.is_empty() { &[][..] } else { &rights[..] };
        match sendmsg::<()>(to.as_raw_fd(), &[IoSlice::new(bytes)], extra, MsgFlags::MSG_NOSIGNAL, None) {
            Ok(n) => {
                bytes = &bytes[n..];
                with = &[];
            }
            Err(nix::errno::Errno::EINTR) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// What the recorder says, one message after the other.
#[derive(Default)]
struct Asks {
    registries: BTreeSet<u32>,
    copiers: BTreeSet<u32>,
}

impl Asks {
    /// Takes the whole messages out of `have`.
    fn change(&mut self, have: &mut Vec<u8>) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(have.len());
        let mut at = 0;
        while have.len() - at >= 8 {
            let word = |i: usize| have.get(at + i..at + i + 4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]));
            let (Some(who), Some(what)) = (word(0), word(4)) else { break };
            let (size, op) = ((what >> 16) as usize, what & 0xffff);
            if size < 8 {
                bail!("the recorder does not speak to the desktop as it should");
            }
            if have.len() - at < size {
                break;
            }
            let m = &have[at..at + size];
            let mut same = true;
            if who == 1 && op == 1 {
                self.registries.extend(word(8));
            } else if self.registries.contains(&who) && op == 0 {
                // which one, the length of its name and the name, version, id
                let n = word(12).unwrap_or(0) as usize;
                if m.get(16..).and_then(|b| b.get(..SCREENCOPY.len())) == Some(SCREENCOPY) && n == SCREENCOPY.len() + 1 {
                    self.copiers.extend(word(size - 4));
                }
            } else if self.copiers.contains(&who) && op == 1 && size == 36 {
                // the same without where the part is: id, pointer, screen
                out.extend(who.to_ne_bytes());
                out.extend((20u32 << 16).to_ne_bytes());
                out.extend(&m[8..20]);
                same = false;
            }
            if same {
                out.extend(m);
            }
            at += size;
        }
        have.drain(..at);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn say(who: u32, op: u32, words: &[u32]) -> Vec<u8> {
        let size = 8 + 4 * words.len() as u32;
        [who, size << 16 | op].iter().chain(words).flat_map(|w| w.to_ne_bytes()).collect()
    }

    fn bind(name: &[u8], id: u32) -> Vec<u8> {
        let mut text = name.to_vec();
        text.resize((name.len() + 1).next_multiple_of(4), 0);
        let words: Vec<u32> = text.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
        say(2, 0, &[&[7, name.len() as u32 + 1], &words[..], &[3, id]].concat())
    }

    #[test]
    fn a_part_becomes_the_whole() {
        let first = [say(1, 1, &[2]), bind(b"wl_shm", 3), bind(SCREENCOPY, 4)].concat();
        // the same numbers to something else stay as they are
        let other = say(3, 1, &[9, 1, 5, 0, 0, 1000, 600]);
        let all = [first.clone(), other.clone(), say(4, 1, &[9, 1, 5, 0, 0, 1000, 600]), say(9, 2, &[8])].concat();
        let want = [first, other, say(4, 0, &[9, 1, 5]), say(9, 2, &[8])].concat();
        for step in [1, 7, 64, all.len()] {
            let (mut a, mut have, mut out) = (Asks::default(), vec![], vec![]);
            for part in all.chunks(step) {
                have.extend_from_slice(part);
                out.extend(a.change(&mut have).unwrap());
            }
            assert_eq!((out, have.len()), (want.clone(), 0), "in parts of {step}");
        }
        assert!(Asks::default().change(&mut say(1, 0, &[])[..4].iter().copied().chain([0; 4]).collect()).is_err());
    }

    #[test]
    fn files_go_through_and_the_end_too() {
        let (mut recorder, a) = UnixStream::pair().unwrap();
        let (b, mut desktop) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || between(&a, &b));
        let (r, w) = nix::unistd::pipe().unwrap();
        send(&recorder, &say(5, 0, &[1]), &[w]).unwrap();
        let mut got = [0; 12];
        let mut room = nix::cmsg_space!([RawFd; 4]);
        let f = {
            let mut parts = [IoSliceMut::new(&mut got)];
            let m = recvmsg::<()>(desktop.as_raw_fd(), &mut parts, Some(&mut room), MsgFlags::empty()).unwrap();
            let Some(ControlMessageOwned::ScmRights(f)) = m.cmsgs().unwrap().next() else { panic!("no file") };
            f[0]
        };
        assert_eq!(got[..], say(5, 0, &[1]));
        // SAFETY: it was made for this test just now
        std::fs::File::from(unsafe { OwnedFd::from_raw_fd(f) }).write_all(b"hello").unwrap();
        let mut text = String::new();
        std::fs::File::from(r).read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello", "and nobody else keeps it open");
        desktop.write_all(b"anything").unwrap();
        recorder.read_exact(&mut got[..8]).unwrap();
        assert_eq!(&got[..8], b"anything");
        drop(recorder);
        assert_eq!(desktop.read(&mut got).unwrap(), 0);
        t.join().unwrap().unwrap();
    }
}
