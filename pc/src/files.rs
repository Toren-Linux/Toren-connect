//! Files that arrive.

use crate::packet::hidden;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// The Downloads folder named in `user-dirs.dirs`.
pub fn downloads_from(dirs: &str, home: &Path) -> PathBuf {
    let set = dirs.lines().find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR=")).map(|v| v.trim().trim_matches('"'));
    match set {
        Some(v) if v.starts_with("$HOME/") && v.len() > 6 => home.join(&v[6..]),
        Some(v) if v.starts_with('/') => v.into(),
        _ => home.join("Downloads"),
    }
}

/// A plain file name out of whatever the device sent: no folders, no hidden
/// files, nothing that cannot be seen.
pub fn clean_file_name(sent: &str) -> String {
    let last = sent.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = last.chars().filter(|c| !hidden(*c)).collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() {
        return "file".into();
    }
    let (stem, ext) = split(name);
    let ext = cut(ext, 32);
    format!("{}{ext}", cut(stem, 200 - ext.len()))
}

fn split(name: &str) -> (&str, &str) {
    name.rfind('.').filter(|i| *i > 0).map_or((name, ""), |i| name.split_at(i))
}

fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Take the name in `dir`, or "name (1)" and so on if it is used. The empty
/// file is what keeps the name ours until the real one replaces it.
fn reserve(dir: &Path, name: &str) -> Result<PathBuf> {
    let (stem, ext) = split(name);
    for n in 0..1000 {
        let path = dir.join(if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("cannot write in {}", dir.display())),
        }
    }
    bail!("there are too many files called {name}")
}

/// Removes its files unless told to keep them, also when a transfer is dropped.
struct Unfinished(Vec<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        for f in &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Reserve left free so the disk does not fill up: the smaller of 1 GiB and 5%.
const MAX_RESERVE: u64 = 1 << 30;
/// How often to check free space again while receiving (several files may arrive at once).
const CHECK_EVERY: u64 = 16 << 20;

/// Free bytes available to this user and total size of the file system holding `dir`.
// the counts are 32 bits wide on some phones
#[allow(clippy::useless_conversion)]
pub fn disk_space(dir: &Path) -> Option<(u64, u64)> {
    let s = nix::sys::statvfs::statvfs(dir).ok()?;
    let unit = u64::from(s.fragment_size());
    let free = u64::from(s.blocks_available()).saturating_mul(unit);
    let total = u64::from(s.blocks()).saturating_mul(unit);
    if unit == 0 || total == 0 {
        return None;
    }
    Some((free, total))
}

fn keep_free(total: u64) -> u64 {
    MAX_RESERVE.min(total / 20)
}

fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1000.0 && u + 1 < UNITS.len() {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

fn check_room(dir: &Path, size: i64, space: &impl Fn(&Path) -> Option<(u64, u64)>) -> Result<()> {
    let Some((free, total)) = space(dir) else { return Ok(()) };
    let reserve = keep_free(total);
    let room = free.saturating_sub(reserve);
    if size < 0 {
        if free <= reserve {
            bail!("not enough space");
        }
        return Ok(());
    }
    // Subtract instead of adding size + reserve so huge announced sizes cannot overflow.
    let need = size as u64;
    if need > room {
        bail!("not enough space: it needs {} and there is room for {}", bytes(need), bytes(room));
    }
    Ok(())
}

/// Save what `from` sends. A file that stops early is removed.
pub async fn receive<R: AsyncRead + Unpin>(from: &mut R, size: i64, dir: &Path, sent_name: &str) -> Result<PathBuf> {
    receive_with(from, size, dir, sent_name, disk_space).await
}

async fn receive_with<R: AsyncRead + Unpin>(from: &mut R, size: i64, dir: &Path, sent_name: &str, space: impl Fn(&Path) -> Option<(u64, u64)>) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    check_room(dir, size, &space)?;
    let part = dir.join(format!(".toren-connect-{}.part", crate::identity::hex(&crate::identity::random::<8>())));
    let mut out = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await.with_context(|| format!("cannot write in {}", dir.display()))?;
    let mut cleanup = Unfinished(vec![part.clone()]);
    let mut got = 0u64;
    let mut next_check = CHECK_EVERY;
    let mut buf = vec![0; 64 * 1024];
    while size < 0 || got < size as u64 {
        let want = if size < 0 { buf.len() } else { buf.len().min((size as u64 - got) as usize) };
        let n = tokio::time::timeout(Duration::from_secs(30), from.read(&mut buf[..want])).await.context("the device stopped sending")??;
        if n == 0 {
            if size < 0 {
                break;
            }
            bail!("only {got} of {size} bytes arrived");
        }
        let next = got.saturating_add(n as u64);
        if next >= next_check {
            if let Some((free, total)) = space(dir)
                && free <= keep_free(total)
            {
                bail!("not enough space");
            }
            next_check = next.saturating_add(CHECK_EVERY);
        }
        out.write_all(&buf[..n]).await.context("cannot save the file")?;
        got = next;
    }
    out.flush().await.context("cannot save the file")?;
    drop(out);
    let path = reserve(dir, &clean_file_name(sent_name))?;
    cleanup.0.push(path.clone());
    std::fs::rename(&part, &path)?;
    cleanup.0.clear();
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_in_the_folder() {
        for (sent, want) in [
            ("photo.jpg", "photo.jpg"),
            ("../../.bashrc", "bashrc"),
            ("/etc/passwd", "passwd"),
            ("..\\..\\x.exe", "x.exe"),
            ("..", "file"),
            ("a/", "file"),
            ("", "file"),
            ("gpj.\u{202e}exe\n", "gpj.exe"),
        ] {
            assert_eq!(clean_file_name(sent), want, "{sent:?}");
        }
        let long = clean_file_name(&format!("{}.jpg", "é".repeat(400)));
        assert!(long.len() <= 200 && long.ends_with(".jpg"));
        assert!(clean_file_name(&format!("a.{}", "é".repeat(400))).len() <= 200);
    }

    #[test]
    fn the_downloads_folder_is_found() {
        let h = Path::new("/home/a");
        assert_eq!(downloads_from("# x\nXDG_DOWNLOAD_DIR=\"$HOME/Stuff\"\n", h), Path::new("/home/a/Stuff"));
        assert_eq!(downloads_from("XDG_DOWNLOAD_DIR=\"/data/dl\"", h), Path::new("/data/dl"));
        assert_eq!(downloads_from("XDG_DOWNLOAD_DIR=\"$HOME/\"", h), Path::new("/home/a/Downloads"));
        assert_eq!(downloads_from("", h), Path::new("/home/a/Downloads"));
    }

    #[tokio::test]
    async fn files_are_whole_or_gone() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "mine").unwrap();
        let p = receive(&mut &b"hello, more"[..], 5, d.path(), "../a.txt").await.unwrap();
        assert_eq!(p, d.path().join("a (1).txt"));
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
        assert_eq!(std::fs::read(d.path().join("a.txt")).unwrap(), b"mine");
        assert!(receive(&mut &b"hel"[..], 5, d.path(), "b.txt").await.is_err());
        receive(&mut &b"open end"[..], -1, d.path(), "c.txt").await.unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 3);
    }

    #[test]
    fn reserve_is_the_smaller_of_a_gib_and_five_percent() {
        assert_eq!(keep_free(100 << 30), 1 << 30);
        assert_eq!(keep_free(20 << 30), 1 << 30);
        assert_eq!(keep_free(10 << 30), 512 << 20);
        assert_eq!(keep_free(0), 0);
    }

    #[tokio::test]
    async fn disk_space_checks_before_and_during() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let d = tempfile::tempdir().unwrap();

        // Refused before writing (normal size and i64::MAX for overflow).
        let err = receive_with(&mut &b"hello"[..], 4_200_000_000, d.path(), "big.txt", |_| Some((2_173_741_824, 100_000_000_000))).await.unwrap_err();
        assert_eq!(err.to_string(), "not enough space: it needs 4.2 GB and there is room for 1.1 GB");
        let err = receive_with(&mut &b"hello"[..], i64::MAX, d.path(), "huge.txt", |_| Some((100 << 30, 200 << 30))).await.unwrap_err();
        assert!(err.to_string().contains("not enough space"), "{err}");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);

        // Stops in the middle when free space drops to the reserve.
        let calls = AtomicUsize::new(0);
        let drops = |_: &Path| {
            let free = if calls.fetch_add(1, Ordering::SeqCst) == 0 { 2 << 30 } else { 1 << 30 };
            Some((free, 100 << 30))
        };
        let mut big = tokio::io::repeat(0u8).take(20u64 << 20);
        let err = receive_with(&mut big, 20 << 20, d.path(), "mid.bin", &drops).await.unwrap_err();
        assert!(err.to_string().contains("not enough space"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);

        // Unknown size is stopped too (both mid-way and before writing).
        calls.store(0, Ordering::SeqCst);
        let mut open = tokio::io::repeat(0u8).take(20u64 << 20);
        let err = receive_with(&mut open, -1, d.path(), "open.bin", &drops).await.unwrap_err();
        assert!(err.to_string().contains("not enough space"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let err = receive_with(&mut &b"tiny"[..], -1, d.path(), "full.bin", |_| Some((1 << 30, 100 << 30))).await.unwrap_err();
        assert!(err.to_string().contains("not enough space"), "{err}");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);

        // Normal file still arrives when there is room or when statvfs fails.
        let p = receive_with(&mut &b"ok"[..], 2, d.path(), "ok.txt", |_| Some((2 << 30, 100 << 30))).await.unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"ok");
        let q = receive_with(&mut &b"unknown"[..], 7, d.path(), "none.txt", |_| None).await.unwrap();
        assert_eq!(std::fs::read(&q).unwrap(), b"unknown");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);

        // Real statvfs works on a normal folder.
        let (free, total) = disk_space(d.path()).unwrap();
        assert!(total > 0 && free <= total);
    }
}
