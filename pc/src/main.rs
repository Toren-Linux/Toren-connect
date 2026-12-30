use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::os::fd::AsRawFd;
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};
use toren_connect::{Config, bluetooth, control, core::Core, desktop, identity, invite, jobs, lan, make, screen, share};

const HELP: &str = "toren-connect: your phone and this computer, together

Usage:
  toren-connect daemon                run the service
  toren-connect list [--json]         the devices, and the phone's battery
  toren-connect app                   make an app for your phone that works with
                                      this computer only, and show where to get it
  toren-connect qr                    pair an iPhone by scanning a code
  toren-connect pair [DEVICE]         say yes to a phone that asks
  toren-connect unpair [DEVICE]       forget a device
  toren-connect forget                forget every device and every app that was made
  toren-connect send [--to DEVICE] FILE|LINK...
  toren-connect text [--to DEVICE] TEXT   put text on the phone's clipboard
  toren-connect ring [DEVICE]         make the phone ring, to find it
  toren-connect ping [DEVICE]         test the connection
  toren-connect allow notifications|clipboard|media|calls|slides|screen|touch on|off [DEVICE]
  toren-connect --version

DEVICE is a name or an id, and can be left out when there is only one.
KDE's app only gets in when the service runs with TOREN_CONNECT_CODES=1.
";

const NOTHING_FOUND: &str = "No device found.
  - Open the KDE Connect app on the phone, and use the same Wi-Fi as this computer.
  - Or turn on Bluetooth in the app's settings, and pair the phone in this computer's Bluetooth settings.
  - A firewall may be in the way. On Toren: sudo toren firewall allow kdeconnect";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build().map_err(Into::into).and_then(|rt| {
        let r = rt.block_on(command(&args));
        // do not wait for a terminal that is still being read
        rt.shutdown_background();
        r
    });
    if let Err(e) = run {
        eprintln!("toren-connect: {e:#}");
        std::process::exit(1);
    }
}

async fn command(args: &[String]) -> Result<()> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["daemon"] => daemon().await,
        ["list"] => list(false).await,
        ["list", "--json"] => list(true).await,
        ["pair"] => pair(None).await,
        ["pair", d] if !d.starts_with('-') => pair(Some(d)).await,
        ["unpair"] => unpair(None).await,
        ["forget"] => forget().await,
        ["unpair", d] if !d.starts_with('-') => unpair(Some(d)).await,
        ["send", "--to", d, files @ ..] if !files.is_empty() => send(Some(d), files).await,
        ["send", files @ ..] if !files.is_empty() && !files[0].starts_with('-') => send(None, files).await,
        ["text", "--to", d, t] => tell(Some(d), json!({ "do": "text", "text": t }), "Sent to").await,
        ["text", t] if !t.starts_with("--") => tell(None, json!({ "do": "text", "text": t }), "Sent to").await,
        ["qr"] => qr().await,
        ["app"] => app(false).await,
        ["app", "--json"] => app(true).await,
        ["ring"] => tell(None, json!({ "do": "ring" }), "Ringing").await,
        ["ring", d] if !d.starts_with('-') => tell(Some(d), json!({ "do": "ring" }), "Ringing").await,
        ["ping"] => tell(None, json!({ "do": "ping" }), "Ping sent to").await,
        ["ping", d] if !d.starts_with('-') => tell(Some(d), json!({ "do": "ping" }), "Ping sent to").await,
        ["allow", what, on @ ("on" | "off"), d @ ..] if d.len() < 2 => allow(what, *on == "on", d.first().copied()).await,
        // for wl-paste, which runs it after every copy
        ["clipboard-changed"] => match desktop::changed_text() {
            Some(t) => connect().await?.ask(json!({ "do": "copied", "text": t }), |_| {}).await.map(|_| ()),
            None => Ok(()),
        },
        ["--version"] => {
            println!("toren-connect {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["--help" | "-h" | "help"] | [] => {
            print!("{HELP}");
            Ok(())
        }
        _ => bail!("I don't know that command. Try: toren-connect --help"),
    }
}

async fn daemon() -> Result<()> {
    let core = Core::new(Config::from_env()?)?;
    let serving = tokio::spawn(control::serve(core.clone()));
    // a second service stops here, before it takes any port
    tokio::time::sleep(Duration::from_millis(100)).await;
    if serving.is_finished() {
        return serving.await?;
    }
    // left behind when the last one was killed
    tokio::task::spawn_blocking(screen::remove);
    lan::start(&core).await?;
    if let Some(jobs) = core.take_jobs().filter(|_| core.cfg.notify) {
        tokio::spawn(desktop::run(core.clone(), jobs));
    }
    if core.cfg.bluetooth {
        tokio::spawn(bluetooth::run(core.clone()));
    }
    let c = core.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(600)).await;
            c.offer_apps().await;
        }
    });
    eprintln!("ready as {}", core.me.name);
    // ending here, and not on the spot, takes a second screen away
    let mut end = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        r = serving => r?,
        _ = end.recv() => Ok(()),
    }
}

async fn connect() -> Result<control::Client> {
    control::Client::connect(&Config::from_env()?.socket).await
}

async fn devices(c: &mut control::Client) -> Result<Vec<Value>> {
    let mut v = c.ask(json!({ "do": "list" }), |_| {}).await?;
    Ok(v["devices"].as_array_mut().map(std::mem::take).unwrap_or_default())
}

fn word(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn has(v: &Value) -> bool {
    v.as_array().is_some_and(|a| !a.is_empty())
}

/// The one device meant, out of those that fit.
fn choose<'a>(all: &'a [Value], name: Option<&str>, fits: impl Fn(&Value) -> bool, none: &str) -> Result<&'a Value> {
    let named = |d: &&Value| name.is_none_or(|n| word(&d["id"]) == n || word(&d["name"]).eq_ignore_ascii_case(n));
    let found: Vec<&Value> = all.iter().filter(|d| fits(d)).filter(named).collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => bail!("{none}"),
        many => {
            let names: Vec<String> = many.iter().map(|d| format!("  {}  {}", word(&d["id"]), word(&d["name"]))).collect();
            bail!("which one? Give its name or id:\n{}", names.join("\n"))
        }
    }
}

async fn list(as_json: bool) -> Result<()> {
    let mut c = connect().await?;
    let all = devices(&mut c).await?;
    if as_json {
        println!("{}", Value::from(all));
        return Ok(());
    }
    if all.is_empty() {
        println!("No devices yet. To add your phone: toren-connect app");
    }
    for d in &all {
        let over = |k: &str| d[k].as_array().into_iter().flatten().map(|r| if r == "wifi" { "Wi-Fi" } else { "Bluetooth" }).collect::<Vec<_>>().join(" and ");
        let state = match (d["paired"] == true, has(&d["connected"])) {
            _ if d["pairing"] == "asks" => format!("wants to pair, code {}", word(&d["code"])),
            (true, true) => format!("connected over {}", over("connected")),
            (true, false) if has(&d["not_paired_over"]) => "paired, but not over Bluetooth yet".into(),
            (true, false) => "paired, not here".into(),
            (false, _) => "not paired".into(),
        };
        let battery = d["battery"]["charge"].as_i64().map(|b| format!(", battery {b}%{}", if d["battery"]["charging"] == true { ", charging" } else { "" }));
        let signal: String = d["signal"].as_array().into_iter().flatten().map(|c| format!(", {} {} {}/4", word(&c["name"]), word(&c["kind"]), c["bars"])).collect();
        println!("{}: {state}{}{signal}", word(&d["name"]), battery.unwrap_or_default());
    }
    Ok(())
}

async fn pair(name: Option<&str>) -> Result<()> {
    let mut c = connect().await?;
    c.ask(json!({ "do": "look" }), |_| {}).await?;
    let start = Instant::now();
    let wants = |d: &Value| d["pairing"] == "asks" || has(&d["not_paired_over"]);
    println!("Looking for devices...");
    let device = loop {
        let all = devices(&mut c).await?;
        let asks: Vec<Value> = all.iter().filter(|d| d["pairing"] == "asks").cloned().collect();
        if let Ok(d) = choose(&asks, name, |_| true, "") {
            break d.clone();
        }
        // a moment for every device to appear, so the first is not taken for the only one
        if start.elapsed() > Duration::from_secs(4) && all.iter().any(wants) {
            match choose(&all, name, wants, "") {
                Ok(d) => break d.clone(),
                Err(e) if name.is_none() => return Err(e),
                Err(_) => {}
            }
        }
        if start.elapsed() > Duration::from_secs(40) {
            bail!("{NOTHING_FOUND}");
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    };
    let (id, name) = (word(&device["id"]).to_string(), word(&device["name"]).to_string());
    if device["pairing"] == "asks" {
        let code = word(&device["code"]);
        println!("{name} wants to pair. Its code is {code}");
        let yes = yes_or_no("Does the phone show the same code? [y/N] ").await?;
        c.ask(json!({ "do": "answer", "id": id, "code": code, "yes": yes }), |_| {}).await?;
        println!("{}", if yes { "Paired." } else { "Not paired." });
        return Ok(());
    }
    let v = c.ask(json!({ "do": "ask", "id": id }), |_| {}).await?;
    println!("Code {}\nIf {name} shows the same code, accept there.", word(&v["code"]));
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let all = devices(&mut c).await?;
        let d = all.iter().find(|d| word(&d["id"]) == id).context("the device disconnected")?;
        if d["pairing"] == "asks" {
            let code = word(&d["code"]);
            let yes = yes_or_no(&format!("{name} said yes. Does it show {code}? [y/N] ")).await?;
            c.ask(json!({ "do": "answer", "id": id, "code": code, "yes": yes }), |_| {}).await?;
            println!("{}", if yes { "Paired." } else { "Not paired." });
            return Ok(());
        }
        if d["pairing"].is_null() {
            if d["note"].is_string() {
                bail!("not paired: {}", word(&d["note"]));
            }
            println!("Paired.");
            return Ok(());
        }
    }
}

/// Make an app for this computer and hand it to a phone for as long as this
/// runs. The service lets the phone in.
async fn app(as_json: bool) -> Result<()> {
    // Settings and the welcome tour start this; it must not outlive them
    if as_json {
        nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM)?;
    }
    let cfg = Config::from_env()?;
    // where Bluetooth is, if the service runs and knows
    let radio = match connect().await {
        Ok(mut c) => c.ask(json!({ "do": "radio" }), |_| {}).await.ok().and_then(|v| v["radio"].as_str().map(String::from)),
        Err(_) => None,
    };
    let at = match std::env::var("TOREN_CONNECT_ADDRESS") {
        Ok(a) => vec![a.parse()?], // the test with an emulator reaches us elsewhere
        Err(_) => invite::addresses(),
    };
    let ticket = make::Ticket::issue(&cfg.data)?;
    let made = make::app(&cfg.data, &make::find(&cfg.data)?, &cfg.name, &at, radio.as_deref())?;
    // in memory and without a name, so it is gone with us however we end
    let name = cfg.socket.with_file_name(format!("toren-connect-app-{}.apk", std::process::id()));
    identity::write_private(&name, &made)?;
    let file = std::fs::File::open(&name)?;
    std::fs::remove_file(&name)?;
    drop(made);
    let share = share::Share::at(format!("/proc/self/fd/{}", file.as_raw_fd()).into(), share::address()?).await?;
    let rows = invite::squares(&share.link)?;
    if as_json {
        println!("{}", json!({ "link": share.link, "rows": rows }));
    } else {
        println!("{}\nScan this with the phone's camera, on the same network as this computer.\nOr open {}\nOnly on your home Wi-Fi or your phone's hotspot, never on public or shared Wi-Fi: somebody there could swap the app for a fake one.\nCtrl+C stops it.", invite::draw(&rows), share.link);
    }
    let told = move || if as_json { println!("{}", json!({ "fetched": true })) } else { println!("A phone has the app.") };
    use tokio::signal::unix::{SignalKind, signal};
    let (mut stop, mut ctrl_c) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    // shorter than the secret in the app is good
    tokio::select! {
        r = share.serve(told) => r,
        _ = stop.recv() => Ok(()),
        _ = ctrl_c.recv() => Ok(()),
        () = tokio::time::sleep(Duration::from_secs(2400)) => Ok(()),
        // a phone uses it, or the person said no: that app is worth nothing now
        () = async {
            while make::Ticket::read(&cfg.data) == Some(ticket) {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        } => {
            println!("{}", if as_json { json!({ "used": true }).to_string() } else { "That app has been used. Run this again for another phone.".into() });
            Ok(())
        }
    }
}

async fn yes_or_no(question: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("run this in a terminal, to compare the codes");
    }
    print!("{question}");
    std::io::stdout().flush()?;
    let answer = tokio::task::spawn_blocking(|| {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).map(|_| s)
    });
    Ok(matches!(answer.await??.trim(), "y" | "Y" | "yes"))
}

async fn unpair(name: Option<&str>) -> Result<()> {
    let mut c = connect().await?;
    let all = devices(&mut c).await?;
    let d = choose(&all, name, |d| d["paired"] == true, "no such paired device")?;
    c.ask(json!({ "do": "unpair", "id": d["id"] }), |_| {}).await?;
    println!("{} is no longer paired.", word(&d["name"]));
    Ok(())
}

/// Works without the service too: a phone that is not here learns it later.
async fn forget() -> Result<()> {
    match connect().await {
        Ok(mut c) => {
            c.ask(json!({ "do": "forget" }), |_| {}).await?;
            // the phones that are here hear it before the service is stopped
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Err(_) => {
            let data = Config::from_env()?.data;
            let mut store = identity::Store::load(&data)?;
            if !store.devices.is_empty() {
                store.devices.clear();
                store.save()?;
            }
            make::Ticket::end(&data);
        }
    }
    println!("Every phone is forgotten.");
    Ok(())
}

async fn qr() -> Result<()> {
    let mut c = connect().await?;
    let v = c.ask(json!({ "do": "invite" }), |_| {}).await?;
    let rows: Vec<String> = v["rows"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    println!("{}\nScan this with the phone's camera. It works once, for {} minutes.\nDo not share it: it lets a phone pair with this computer.", invite::draw(&rows), v["seconds"].as_u64().unwrap_or(0) / 60);
    let v = c.next(|_| {}).await?;
    println!("Paired with {}.", word(&v["paired"]));
    Ok(())
}

async fn tell(name: Option<&str>, mut q: Value, done: &str) -> Result<()> {
    let mut c = connect().await?;
    let all = devices(&mut c).await?;
    let d = choose(&all, name, |d| has(&d["connected"]), "no paired device is connected")?;
    q["id"] = d["id"].clone();
    c.ask(q, |_| {}).await?;
    println!("{done} {}", word(&d["name"]));
    Ok(())
}

async fn allow(what: &str, on: bool, name: Option<&str>) -> Result<()> {
    let mut c = connect().await?;
    let all = devices(&mut c).await?;
    let d = choose(&all, name, |d| d["paired"] == true, "no such paired device")?;
    c.ask(json!({ "do": "allow", "id": d["id"], "what": what, "on": on }), |_| {}).await?;
    println!("{}: {what} {}", word(&d["name"]), if on { "on" } else { "off" });
    Ok(())
}

async fn send(name: Option<&str>, files: &[&str]) -> Result<()> {
    let mut c = connect().await?;
    let all = devices(&mut c).await?;
    let d = choose(&all, name, |d| has(&d["connected"]), "no paired device is connected")?;
    for f in files {
        if jobs::web_link(f) {
            c.ask(json!({ "do": "link", "id": d["id"], "text": f }), |_| {}).await?;
            println!("Sent {f} to {}", word(&d["name"]));
            continue;
        }
        let path = std::fs::canonicalize(f).with_context(|| format!("cannot open {f}"))?;
        let size = path.metadata()?.len().max(1);
        let shows = std::io::stderr().is_terminal();
        let q = json!({ "do": "send", "id": d["id"], "path": path.to_str().context("the file's name is not text")? });
        c.ask(q, |n| {
            if shows {
                eprint!("\r{f}: {}%", n * 100 / size);
            }
        })
        .await
        .with_context(|| format!("cannot send {f}"))?;
        println!("{}Sent {f} to {}", if shows { "\r" } else { "" }, word(&d["name"]));
    }
    Ok(())
}
