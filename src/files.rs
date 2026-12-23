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

/// Save what `from` sends. A file that stops early is removed.
pub async fn receive<R: AsyncRead + Unpin>(from: &mut R, size: i64, dir: &Path, sent_name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let part = dir.join(format!(".toren-connect-{}.part", crate::identity::hex(&crate::identity::random::<8>())));
    let mut out = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await.with_context(|| format!("cannot write in {}", dir.display()))?;
    let mut cleanup = Unfinished(vec![part.clone()]);
    let mut got = 0u64;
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
        out.write_all(&buf[..n]).await.context("cannot save the file")?;
        got += n as u64;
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
}
