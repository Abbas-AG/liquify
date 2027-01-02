//! Discord shows what Liquify is playing: "Listening to <song>" with its cover, artist,
//! album and a progress bar, as it does for Spotify. Discord's local RPC (a Unix socket, a
//! named pipe on Windows) takes it: no account or token, and nothing when Discord isn't
//! running. Phones have no such socket: desktop only.
//!
//! The song comes from the now-playing channel; the setting (Settings → Playback) through
//! [`set_enabled`]. An update is sent only when the song, play/pause or the place in it (a
//! seek) changes, and at most one every 4 s (see [`GAP`]).

use crate::core::model::Art;
use crate::playback::{NowPlaying, Source};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// Liquify's application on Discord (its name and icon show with the status).
const APP_ID: &str = "1583267945973547092";
/// (By its commit, on the branch `discord-icon`, which holds nothing else: Discord keeps a
/// picture by its address, so the one on main stayed the old icon.)
const ICON: &str = "https://raw.githubusercontent.com/Abbas-AG/liquify/01276d15bdb26ab90ccbc8bd2326de481fe315a4/icon.png";
const DOWNLOAD: &str = "https://github.com/Abbas-AG/liquify/releases/latest";
/// Paused this long, the status goes (as Spotify's does).
const PAUSED_FOR: Duration = Duration::from_secs(60);
/// Discord not running: looked for again this often.
const RETRY: Duration = Duration::from_secs(15);
/// Discord takes about one status every 4 s (5 in 20 s) and drops the others without a word:
/// a run of seeks sent one by one left it showing an old place in the song. Changes coming
/// faster wait, and the newest goes once it may.
const GAP: Duration = Duration::from_secs(4);

/// What Discord shows: the song, whether it plays, and where it started on the clock (ms).
type Shown = (String, bool, u64);

/// The same status, give or take 1.5 s of where the song started (the clock's jitter isn't a
/// seek; it used to be counted in 3 s steps, and a step's edge sent updates of its own).
fn same(a: &Option<Shown>, b: &Option<Shown>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.0 == b.0 && a.1 == b.1 && (!a.1 || a.2.abs_diff(b.2) <= 1500),
        (None, None) => true,
        _ => false,
    }
}

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn spawn(rt: tokio::runtime::Handle, np: watch::Receiver<NowPlaying>, on: bool) {
    set_enabled(on);
    let _ = std::thread::Builder::new().name("liquify-discord".into()).spawn(move || run(rt, np));
}

#[cfg(unix)]
type Pipe = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Pipe = std::fs::File;

/// Discord's socket, if it's running (also the Flatpak and Snap builds of Discord).
fn connect() -> Option<Pipe> {
    #[cfg(unix)]
    {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dirs = [base.clone(), base.join("app/com.discordapp.Discord"), base.join("app/dev.vencord.Vesktop"), base.join("snap.discord")];
        dirs.iter().flat_map(|d| (0..10).map(move |i| d.join(format!("discord-ipc-{i}")))).find_map(|p| {
            let s = Pipe::connect(p).ok()?;
            s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
            Some(s)
        })
    }
    #[cfg(windows)]
    (0..10).find_map(|i| std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")).ok())
}

/// One frame of Discord's IPC: opcode and length (little endian), then JSON.
fn send(pipe: &mut Pipe, op: u32, body: &Value) -> std::io::Result<Value> {
    let data = serde_json::to_vec(body)?;
    let mut frame = Vec::with_capacity(8 + data.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
    frame.extend_from_slice(&data);
    pipe.write_all(&frame)?;
    // Its answer (read, or it piles up in the socket).
    let mut head = [0u8; 8];
    pipe.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > 1 << 20 {
        return Err(std::io::Error::other("Discord sent too much"));
    }
    let mut reply = vec![0u8; len];
    pipe.read_exact(&mut reply)?;
    if u32::from_le_bytes([head[0], head[1], head[2], head[3]]) == 2 {
        return Err(std::io::Error::other("Discord closed the connection"));
    }
    Ok(serde_json::from_slice(&reply).unwrap_or(Value::Null))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// The status for what's playing, or None (nothing, paused a while, turned off).
fn activity(np: &NowPlaying, speed: f32) -> Option<Value> {
    if !np.active() {
        return None;
    }
    let cover = match &np.art {
        Art::Url(u) if u.starts_with("https://") => u.as_str(),
        _ => ICON,
    };
    // Discord wants 2–128 characters.
    let fit = |s: &str| {
        let s: String = s.trim().chars().take(128).collect();
        if s.chars().count() < 2 { format!("{s}  ") } else { s }
    };
    let mut a = json!({
        "type": 2,                 // Listening to
        "status_display_type": 2,  // the song's name in the member list, as Spotify's
        "details": fit(&np.title),
        "state": fit(if np.artist.is_empty() { "Liquify" } else { &np.artist }),
        "assets": {
            "large_image": cover,
            "large_text": fit(if np.album.is_empty() { &np.title } else { &np.album }),
            "small_image": ICON,
            "small_text": "Liquify",
        },
        "buttons": [{ "label": "Download Liquify", "url": DOWNLOAD }],
    });
    if np.playing && np.duration_ms > 0 {
        // The bar runs in real time: slowed, the song takes longer.
        let speed = speed.max(0.1) as f64;
        let start = now_ms().saturating_sub((np.position_now() as f64 / speed).round() as u64);
        a["timestamps"] = json!({ "start": start, "end": start + (np.duration_ms as f64 / speed).round() as u64 });
    } else if !np.playing {
        a["assets"]["small_text"] = json!("Paused");
    }
    Some(a)
}

fn run(rt: tokio::runtime::Handle, mut np: watch::Receiver<NowPlaying>) {
    let mut pipe: Option<Pipe> = None;
    let mut tried: Option<Instant> = None;
    let mut shown: Option<Shown> = None;
    let mut sent: Option<Instant> = None;
    let mut paused_at: Option<Instant> = None;
    let mut nonce = 0u64;
    let mut idle = true;
    loop {
        // Nothing playing and nothing shown: asleep until the song changes (no wake-ups);
        // else a look every second (a pause's minute, a seek), or at once on a change.
        // (A task of the runtime's: at quit it's cancelled. A timer used here, on this thread,
        // panicked when the runtime was closing.)
        let look = rt.spawn(async move {
            let open = if idle {
                np.changed().await.is_ok()
            } else {
                !matches!(tokio::time::timeout(Duration::from_secs(1), np.changed()).await, Ok(Err(_)))
            };
            open.then_some(np)
        });
        let Ok(Some(back)) = rt.block_on(look) else {
            return; // (Liquify is closing.)
        };
        np = back;
        let cur = np.borrow_and_update().clone();
        let on = ENABLED.load(Ordering::Relaxed);
        paused_at = if cur.playing { None } else { paused_at.or(Some(Instant::now())) };
        let speed = if cur.source == Source::Local { crate::playback::dsp::speed() } else { 1.0 };
        let wanted = (on && paused_at.is_none_or(|t| t.elapsed() < PAUSED_FOR)).then(|| activity(&cur, speed)).flatten();
        let key = wanted.as_ref().map(|_| (format!("{}\u{1f}{}\u{1f}{}", cur.title, cur.artist, cur.duration_ms), cur.playing, now_ms().saturating_sub(cur.position_now())));
        idle = key.is_none() && shown.is_none() && !cur.playing;
        if same(&key, &shown) {
            continue;
        }
        // (Too soon after the last: the next look, a second on, sends what's newest then.)
        if pipe.is_some() && sent.is_some_and(|t| t.elapsed() < GAP) {
            continue;
        }
        if pipe.is_none() {
            // Nothing to clear without a connection (Discord clears it when Liquify goes).
            if wanted.is_none() {
                shown = None;
                continue;
            }
            // (Not running: not looked for every second.)
            if tried.is_some_and(|t| t.elapsed() < RETRY) {
                continue;
            }
            tried = Some(Instant::now());
            pipe = connect().and_then(|mut p| match send(&mut p, 0, &json!({ "v": 1, "client_id": APP_ID })) {
                Ok(_) => {
                    log::info!("Discord: connected, showing what's playing");
                    Some(p)
                }
                Err(e) => {
                    log::debug!("Discord: {e}");
                    None
                }
            });
        }
        let Some(p) = pipe.as_mut() else { continue };
        nonce += 1;
        let cmd = json!({ "cmd": "SET_ACTIVITY", "args": { "pid": std::process::id(), "activity": wanted }, "nonce": nonce.to_string() });
        sent = Some(Instant::now());
        match send(p, 1, &cmd) {
            Ok(reply) if reply["evt"] == "ERROR" => {
                log::warn!("Discord didn't take the status: {}", reply["data"]["message"]);
                shown = key;
            }
            Ok(_) => shown = key,
            Err(e) => {
                log::info!("Discord: {e} (looking for it again later)");
                (pipe, shown) = (None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seek_is_a_change_and_the_clocks_jitter_isnt() {
        let s = |playing: bool, start: u64| Some(("Song".to_string(), playing, start));
        assert!(same(&s(true, 10_000), &s(true, 11_400)), "jitter");
        assert!(!same(&s(true, 10_000), &s(true, 14_000)), "a seek");
        assert!(same(&s(false, 10_000), &s(false, 90_000)), "paused: no bar, nothing to move");
        assert!(!same(&s(true, 10_000), &s(false, 10_000)));
        assert!(!same(&s(true, 10_000), &None) && same(&None, &None));
    }

    #[test]
    fn the_status_thread_ends_quietly_when_liquify_quits_mid_song() {
        // (Not connected to a real Discord: turned off.)
        ENABLED.store(false, Ordering::Relaxed);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let np = NowPlaying { source: Source::Local, title: "Song".into(), playing: true, ..Default::default() };
        let (tx, rx) = watch::channel(NowPlaying::default());
        tx.send(np).unwrap();
        let h = rt.handle().clone();
        let t = std::thread::spawn(move || run(h, rx));
        std::thread::sleep(Duration::from_millis(300));
        rt.shutdown_timeout(Duration::from_secs(2));
        assert!(t.join().is_ok(), "it panicked");
    }

    #[test]
    fn the_status_says_what_plays_and_runs_its_bar_in_real_time() {
        let mut np = NowPlaying { source: Source::Local, title: "Song".into(), artist: "Singer".into(), album: "A".into(), duration_ms: 200_000, position_ms: 50_000, position_at: Instant::now(), playing: true, ..Default::default() };
        let a = activity(&np, 1.0).unwrap();
        assert_eq!((a["type"].as_u64(), a["details"].as_str(), a["state"].as_str()), (Some(2), Some("Song"), Some("Singer")));
        assert_eq!(a["assets"]["large_text"], "A  ", "padded past Discord's 2 characters");
        let (s, e) = (a["timestamps"]["start"].as_u64().unwrap(), a["timestamps"]["end"].as_u64().unwrap());
        assert!((e - s) as i64 - 200_000 == 0 && (now_ms() as i64 - s as i64 - 50_000).abs() < 50);
        // Slowed to 0.8: the song lasts 250 s on the clock, 62.5 s of it gone.
        let a = activity(&np, 0.8).unwrap();
        let (s, e) = (a["timestamps"]["start"].as_u64().unwrap(), a["timestamps"]["end"].as_u64().unwrap());
        assert!((e - s) as i64 - 250_000 == 0 && (now_ms() as i64 - s as i64 - 62_500).abs() < 50);
        np.playing = false;
        assert!(activity(&np, 1.0).unwrap().get("timestamps").is_none());
        np.title.clear();
        assert!(activity(&np, 1.0).is_none());
    }
}
