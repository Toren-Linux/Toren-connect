//! Rings this computer, loudly and also when it is muted, so it can be found.

use crate::media::pactl;
use anyhow::{Context, Result};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};

const LONGEST: Duration = Duration::from_secs(60);
const RATE: u32 = 44100;
/// 100% for pactl.
const FULL: i64 = 65536;

/// How the speaker was before.
#[derive(Debug, PartialEq)]
struct Before {
    sink: String,
    port: Option<String>,
    /// The port of the speaker, if another one is in use.
    speaker: Option<String>,
    muted: bool,
    volume: Vec<i64>,
}

/// The next ring waits until the volume is back, or it would keep the loud one.
static ONE: Mutex<()> = Mutex::const_new(());

/// Until `stop`, but not for ever.
pub async fn ring(stop: &Notify) {
    let _one = ONE.lock().await;
    let before = match look().await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("ring: {e:#}");
            None
        }
    };
    if let Some(b) = &before {
        if let Some(p) = &b.speaker {
            set(&["set-sink-port", &b.sink, p]).await;
        }
        let loud = b.volume.iter().copied().max().unwrap_or(0).max(FULL).to_string();
        set(&["set-sink-volume", &b.sink, &loud]).await;
        set(&["set-sink-mute", &b.sink, "0"]).await;
    }
    let sound = async {
        if let Err(e) = play(before.as_ref().map(|b| b.sink.as_str())).await {
            eprintln!("ring: {e:#}");
        }
        // the message on the screen stays without it
        std::future::pending::<()>().await
    };
    tokio::select! {
        () = stop.notified() => {}
        () = tokio::time::sleep(LONGEST) => {}
        () = sound => {}
    }
    if let Some(b) = before {
        // quiet first: the other way round a headphone would get the loud one
        let mut v = vec!["set-sink-volume".to_string(), b.sink.clone()];
        v.extend(b.volume.iter().map(i64::to_string));
        set(&v.iter().map(String::as_str).collect::<Vec<_>>()).await;
        set(&["set-sink-mute", &b.sink, if b.muted { "1" } else { "0" }]).await;
        if let (Some(_), Some(p)) = (&b.speaker, &b.port) {
            set(&["set-sink-port", &b.sink, p]).await;
        }
    }
}

async fn set(args: &[&str]) {
    if let Err(e) = pactl(args).await {
        eprintln!("ring: {e:#}");
    }
}

async fn look() -> Result<Option<Before>> {
    Ok(speaker(&serde_json::from_slice(&pactl(&["-f", "json", "list", "sinks"]).await?)?))
}

/// The computer's own speaker. Never headphones: somebody may wear them. So
/// where no speaker is known, the sound plays as loud as things are now.
fn speaker(sinks: &Value) -> Option<Before> {
    let find = |s: &Value| {
        let active = s["active_port"].as_str();
        let mut ports: Vec<&Value> = s["ports"].as_array()?.iter().filter(|p| p["type"] == "Speaker" && p["availability"] != "not available").collect();
        ports.sort_by_key(|p| p["name"].as_str() != active);
        let port = ports.first()?["name"].as_str()?;
        let volume = s["channel_map"].as_str()?.split(',').map(|c| s["volume"][c.trim()]["value"].as_i64()).collect::<Option<Vec<_>>>()?;
        Some(Before { sink: s["name"].as_str()?.into(), port: active.map(String::from), speaker: (Some(port) != active).then(|| port.into()), muted: s["mute"] == true, volume })
    };
    sinks.as_array()?.iter().find_map(find)
}

/// Two high tones in turn, and a pause: one second.
fn tone() -> Vec<u8> {
    let at = |i: u32| {
        let t = i as f32 / RATE as f32;
        if t >= 0.6 {
            return 0.0;
        }
        let hz = if ((t / 0.15) as u32).is_multiple_of(2) { 1760.0 } else { 2349.0 };
        // cut at the top, so it carries further than a pure tone
        ((t * hz * std::f32::consts::TAU).sin() * 2.0).clamp(-0.9, 0.9)
    };
    (0..RATE).flat_map(|i| ((at(i) * f32::from(i16::MAX)) as i16).to_le_bytes()).collect()
}

async fn play(sink: Option<&str>) -> Result<()> {
    let mut c = Command::new("paplay");
    c.args(["--raw", "--format=s16le", "--channels=1", "--latency-msec=200"]).arg(format!("--rate={RATE}")).arg(format!("--device={}", sink.unwrap_or("@DEFAULT_SINK@")));
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn().context("cannot run paplay")?;
    let mut to = child.stdin.take().context("no way to play")?;
    let tone = tone();
    loop {
        to.write_all(&tone).await.context("the sound stopped")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn it_rings_the_speaker_and_never_headphones() {
        let port = |name: &str, kind: &str, there: &str| json!({ "name": name, "type": kind, "availability": there });
        let sink = |name: &str, active: &str, ports: Vec<Value>| {
            json!({ "name": name, "mute": true, "channel_map": "front-right,front-left", "active_port": active, "ports": ports,
                "volume": { "front-left": { "value": 10 }, "front-right": { "value": 20 } } })
        };
        let buds = sink("buds", "h", vec![port("h", "Headset", "available")]);
        assert_eq!(speaker(&json!([buds])), None);
        let both = |active| sink("own", active, vec![port("p", "Headphones", "available"), port("s", "Speaker", "availability unknown")]);
        let b = speaker(&json!([buds, both("p")])).unwrap();
        assert_eq!(b, Before { sink: "own".into(), port: Some("p".into()), speaker: Some("s".into()), muted: true, volume: vec![20, 10] });
        assert_eq!(speaker(&json!([both("s")])).unwrap().speaker, None, "it is in use already");
        assert_eq!(speaker(&json!([{ "name": "broken" }, 3])), None);
    }

    #[test]
    fn the_tone_is_one_second() {
        let t = tone();
        assert_eq!(t.len(), RATE as usize * 2);
        assert!(t[t.len() - 1000..].iter().all(|b| *b == 0), "it ends quietly");
    }

    /// Makes a noise, so it only runs when asked for. The volume has to come back.
    #[tokio::test]
    #[ignore]
    async fn the_volume_comes_back() {
        let before = look().await.unwrap();
        let stop = Notify::new();
        tokio::join!(ring(&stop), async {
            tokio::time::sleep(Duration::from_millis(900)).await;
            let now = look().await.unwrap();
            println!("while it rings: {now:?}");
            assert!(now.is_none_or(|n| !n.muted && n.volume.iter().all(|v| *v >= FULL)));
            stop.notify_one();
        });
        assert_eq!(look().await.unwrap(), before);
    }
}
