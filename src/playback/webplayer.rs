//! Spotify **Free** playback: Spotify's official web player, run inside
//! Liquify by the `liquify-player` component (Qt WebEngine + Google Widevine).
//!
//! Spotify only lets third-party players stream Premium accounts. Free
//! accounts are served by Spotify's own players, so Liquify runs Spotify's own
//! web player, signed in through Spotify's own sign-in page, with Spotify's
//! Free rules (ads, skip limits, quality) untouched.
//!
//! The component runs **headless** (Qt's offscreen platform): no window
//! appears; everything is shown in Liquify's own interface. Liquify starts it
//! on the first Spotify play, operates it through the standard Media Session
//! API (what OS media keys use) and the player's own buttons, and stops it
//! when playback has been idle for a while.
//!
//! It is also Liquify's one sign-in ([`Mode::SignIn`]): Spotify's own
//! sign-in page, on screen only when Spotify needs the person. Signing in
//! there signs this profile in (the web player's session) and hands Liquify
//! its account authorisation (OAuth, through the loopback redirect), so a
//! single sign-in covers browsing, the library and Free playback.

use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command};
#[cfg(not(target_os = "android"))]
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;

pub type Emit = Arc<dyn Fn(Value) + Send + Sync>;

/// The error a play gets while Spotify's player is signed out (the UI
/// offers Sign in with it, in Liquify's sign-in window). Spotify Free plays
/// through this player, which keeps its own login.
pub const SIGN_IN_AGAIN: &str = "Spotify's player needs you to sign in before it plays.";

/// Spotify's page says protected content isn't enabled: the Widevine
/// module Liquify gave it didn't load, so nothing can play.
pub const DRM_FAILED: &str = "Spotify's player can't play protected songs here: the Widevine module didn't load. Restart Liquify; if it stays, send a problem report.";

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct WebStatus {
    pub running: bool,
    /// None = page not loaded yet / can't tell.
    pub logged_in: Option<bool>,
    pub visible: bool,
    pub drm_error: bool,
    /// Running without a window (normal playback).
    pub headless: bool,
    /// Spotify's player needs its one-time sign-in (shown on screen).
    pub needs_login: bool,
    /// The account name the web player is signed in as.
    pub account: Option<String>,
}

/// How the component runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Normal playback: no window (Qt's offscreen platform).
    Headless,
    /// Liquify's sign-in at Spotify's authorisation page `url`. The window
    /// comes up when Spotify waits for the person; `show` brings it up at
    /// once (no session in the profile), `hidden` never shows it and
    /// reports `needs_user` instead (a silent check of a saved session).
    SignIn { url: String, show: bool, hidden: bool },
    /// YouTube Music's web player (player/ytm.js), without a window, for songs Spotify
    /// keeps from the listener's country (see playback/ytmusic.rs).
    YtMusic,
}

/// Spotify's and YouTube Music's web players run on this system (not on Windows, where
/// Liquify plays everything itself: no browser engine to ship or to run).
pub const AVAILABLE: bool = !cfg!(windows);

/// Where the player component lives: next to the Liquify binary (dev builds,
/// `LIQUIFY_PLAYER_BIN`), else the packaged location.
#[cfg(not(target_os = "android"))]
pub fn player_binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LIQUIFY_PLAYER_BIN") {
        return Some(PathBuf::from(p));
    }
    let mut c = vec![PathBuf::from("/usr/lib/liquify/liquify-player")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        c.insert(0, dir.join("liquify-player"));
        c.push(dir.join("../lib/liquify/liquify-player")); // <prefix>/bin/liquify (Flatpak: /app)
        c.push(dir.join("../../player/build/liquify-player")); // target/<profile>/liquify
    }
    c.into_iter().find(|p| p.is_file())
}

/// Chromium switches for the web-player process. Besides Widevine, they cap
/// Chromium to a single renderer process and trim background features
/// that only cost memory for a single-site music player nobody sees.
#[cfg(not(target_os = "android"))]
pub fn chromium_flags(widevine: Option<&std::path::Path>) -> String {
    let extra = std::env::var("LIQUIFY_WEB_EXTRA_FLAGS").unwrap_or_default();
    [
        widevine.map(|w| format!("--widevine-path={}", w.display())).unwrap_or_default(),
        "--autoplay-policy=no-user-gesture-required".into(),
        "--renderer-process-limit=1".into(),
        "--process-per-site".into(),
        // Nothing of it is ever on a screen and Spotify's player draws
        // nothing that needs a GPU: without one, Chromium doesn't load the
        // graphics driver (NVIDIA's: ~13 MB measured) or start its GPU
        // work, and paints the hidden page in software, on one thread.
        "--disable-gpu".into(),
        "--num-raster-threads=1".into(),
        // IntensiveWakeUpThrottling: a page hidden for 5 min that has been
        // silent for 30 s (a muted ad) runs its timers only once a minute,
        // so the bridge could notice an ad's end, and unmute the next song,
        // up to a minute late. HardwareMediaKeyHandling: Chromium's own
        // media keys and MPRIS player ("chromium.instance<pid>"), a second
        // copy of Liquify's in the desktop's media controls.
        "--disable-features=BackForwardCache,MediaRouter,DialMediaRouteProvider,OptimizationHints,Translate,SpareRendererForSitePerProcess,AudioServiceOutOfProcess,IntensiveWakeUpThrottling,HardwareMediaKeyHandling".into(),
        // A hidden page's timers otherwise wake once a second: Spotify's
        // player takes a dozen timer steps to start a song, so a start
        // that went on after the page was hidden again took ~9 s instead
        // of ~2 s (measured live, Nov 2026). Cost: +0.4 % of a core while
        // playing (3.5 → 3.9 %), within noise.
        "--disable-background-timer-throttling".into(),
        "--disable-background-networking".into(),
        "--disable-component-update".into(),
        "--disable-domain-reliability".into(),
        "--disable-breakpad".into(),
        "--no-pings".into(),
        // V8 favours a smaller heap over peak JS speed: ~140 MB less for
        // Spotify's web app in tests, with no audible or visible difference.
        "--js-flags=--optimize-for-size".into(),
        extra,
    ]
    .join(" ")
    .trim()
    .to_string()
}

/// A bridge message for the log, without its `type`.
fn compact(v: &Value) -> String {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("type");
    }
    v.to_string()
}

/// `spotify:album:ID` → `/album/ID` (the web player's own URL scheme).
pub fn uri_to_path(uri: &str) -> Option<String> {
    let parts: Vec<&str> = uri.split(':').collect();
    let valid_id = |id: &str| id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric());
    match parts.as_slice() {
        ["spotify", kind @ ("track" | "album" | "playlist" | "artist" | "episode" | "show"), id] if valid_id(id) => Some(format!("/{kind}/{id}")),
        ["spotify", "user", _, "collection"] => Some("/collection/tracks".into()),
        _ => None,
    }
}

/// Where a load request starts in the web player: the context's page (a
/// playlist, album or Liked Songs) and the row to start at with the track
/// expected there; else the picked track's own page.
pub fn load_target(cmd: &Value) -> Option<(String, Option<u64>, Option<String>)> {
    let offset_uri = cmd["offset_uri"].as_str().filter(|s| s.starts_with("spotify:track:")).map(str::to_string);
    let index = cmd["offset_index"].as_u64().or(cmd["row_index"].as_u64());
    if let Some(path) = cmd["context_uri"].as_str().and_then(uri_to_path)
        && (path.starts_with("/playlist/") || path.starts_with("/album/") || path == "/collection/tracks")
    {
        return Some((path, index, offset_uri));
    }
    let uri = uri_for_load(cmd)?;
    Some((uri_to_path(&uri)?, None, None))
}

/// Pick the single item to open for a load request without a usable
/// context (a picked track wins).
pub fn uri_for_load(cmd: &Value) -> Option<String> {
    if let Some(u) = cmd["offset_uri"].as_str().filter(|s| !s.is_empty()) {
        return Some(u.to_string());
    }
    if let (Some(list), Some(i)) = (cmd["uris"].as_array(), cmd["offset_index"].as_u64())
        && let Some(u) = list.get(i as usize).and_then(|u| u.as_str())
    {
        return Some(u.to_string());
    }
    if let Some(u) = cmd["context_uri"].as_str().filter(|s| !s.is_empty()) {
        return Some(u.to_string());
    }
    cmd["uris"].as_array().and_then(|l| l.first()).and_then(|u| u.as_str()).map(str::to_string)
}

/// The songs around `at` in `context`, and its place among them: what Spotify's player gets as a
/// list where Spotify has none of its own (search results, a playlist in another order).
fn song_list(context: &[(String, String)], at: usize) -> Option<(Vec<&str>, usize)> {
    let songs = |r: &[(String, String)]| r.iter().filter(|(u, _)| u.starts_with("spotify:track:")).count();
    let place = songs(context.get(..at)?);
    // shortcut: 500 of them, the list ends there; hand over the next ones if that's ever noticed.
    let from = place.saturating_sub(50);
    let list: Vec<&str> = context.iter().map(|(u, _)| u.as_str()).filter(|u| u.starts_with("spotify:track:")).skip(from).take(500).collect();
    (list.len() > 1 && context.get(at)?.0.starts_with("spotify:track:")).then_some((list, place - from))
}

/// Whether a command to the page starts something.
fn plays(m: &Value) -> bool {
    (m["cmd"] == "open" && m["play"] == true) || (m["cmd"] == "media" && m["action"] == "play") || m["cmd"] == "resume"
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Bridge `state` message → frontend `playback_state` (same shape as
/// librespot's, plus `ad` and the controls Spotify currently allows).
/// `uri` is the track playing when known (from the page, or worked out from
/// the list Liquify started).
pub fn state_to_playback(st: &Value, volume: u8, uri: &str) -> Value {
    let meta = &st["meta"];
    let playing = st["playback"] == "playing";
    let item = if meta.is_object() && meta["title"].as_str().is_some_and(|t| !t.is_empty()) {
        let art = meta["artwork"]
            .as_array()
            .and_then(|a| {
                a.iter().max_by_key(|x| x["sizes"].as_str().and_then(|s| s.split('x').next()).and_then(|w| w.parse::<u32>().ok()).unwrap_or(0))
            })
            .and_then(|x| x["src"].as_str())
            .map(|s| vec![json!({"url": s, "size": "large"})])
            .unwrap_or_default();
        let dur_ms = (st["pos"]["duration"].as_f64().unwrap_or(0.0) * 1000.0) as u64;
        let ad = st["ad"].as_bool().unwrap_or(false);
        json!({
            "uri": if ad { "" } else { uri },
            "entity_type": if ad { "ad" } else { "track" },
            "decorations": {
                "identity": {"name": meta["title"]},
                "visual_identity": {"cover": art},
                "parent": {"entity": {"uri": st["album_uri"].as_str().unwrap_or(""), "decorations": {"identity": {"name": meta["album"].as_str().unwrap_or("")}}}},
                "creators": [{"entity": {"uri": st["artist_uris"][0].as_str().unwrap_or(""), "decorations": {"identity": {"name": if ad { "Advertisement" } else { meta["artist"].as_str().unwrap_or("") }}}}}],
                "playback": {"duration_ms": dur_ms, "content_ratings": []}
            }
        })
    } else {
        Value::Null
    };
    let (pos_ms, at) = match st["pos"].as_object() {
        Some(p) => {
            let pos = p.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0) * 1000.0;
            (pos as u64, p.get("at").and_then(|v| v.as_u64()).unwrap_or_else(now_ms))
        }
        None => (0, now_ms()),
    };
    let rate = st["pos"]["rate"].as_f64().unwrap_or(1.0);
    json!({
        "type": "playback_state",
        "status": if item.is_null() { "idle" } else if playing { "playing" } else { "paused" },
        "item": item,
        "context": Value::Null,
        "position": {"position_ms": pos_ms, "timestamp_ms": at, "speed": if playing { rate } else { 0.0 }},
        "volume": volume,
        "is_active": true,
        "remote": st["remote"].is_string(),
        "options": {
            "shuffle": st["shuffle"].as_bool().unwrap_or(false),
            "smart_shuffle": st["smart"].as_bool().unwrap_or(false),
            "smart_ok": st["smart_ok"],
            "repeat": match st["repeat"].as_str() { Some("one") => "track", Some("all") => "context", _ => "off" },
            "playback_speed": 1.0,
            "modes": {},
        },
        "available_actions": {},
        "ad": st["ad"].as_bool().unwrap_or(false),
        "controls": {
            "next": st["controls"]["next"].as_bool().unwrap_or(true),
            "prev": st["controls"]["prev"].as_bool().unwrap_or(true),
            "seek": st["controls"]["seek"].as_bool().unwrap_or(true),
        },
    })
}

/// Where playback was when Liquify stopped an idle player: the song (by
/// title, as the page names it) and position, and how to start it again in
/// its list: the page, row and track ID (and its relinked IDs) of the
/// list Liquify started, with Liquify's copy of that list.
#[derive(Debug, Clone, PartialEq)]
pub struct Resume {
    pub title: String,
    /// Seconds into the song.
    pub pos: f64,
    pub path: Option<String>,
    pub index: Option<u64>,
    pub uri: Option<String>,
    pub linked: Vec<String>,
    /// As it was: "on", "off" or "smart".
    shuffle: &'static str,
    context: Vec<(String, String)>,
    relinked: std::collections::HashMap<String, String>,
    ctx_pos: usize,
}

impl Resume {
    /// A seek while the player is stopped: playing on starts there.
    pub fn seek(&mut self, ms: u64) {
        self.pos = ms as f64 / 1000.0;
    }
}

/// The component itself: the desktop's process, or on Android the WebView host
/// (src/android_web.rs), which takes the same commands and sends the same messages.
enum Proc {
    #[cfg(not(target_os = "android"))]
    Child(Child),
    #[cfg(target_os = "android")]
    Android(crate::android_web::Host),
}

impl Proc {
    /// Has it gone?
    fn exited(&mut self) -> bool {
        match self {
            #[cfg(not(target_os = "android"))]
            Proc::Child(c) => matches!(c.try_wait(), Ok(Some(_))),
            #[cfg(target_os = "android")]
            Proc::Android(h) => h.exited(),
        }
    }

    /// End it now (and reap the process).
    fn kill(&mut self) {
        match self {
            #[cfg(not(target_os = "android"))]
            Proc::Child(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
            #[cfg(target_os = "android")]
            Proc::Android(h) => h.kill(),
        }
    }
}

struct Inner {
    proc_: Proc,
    stdin: Box<dyn Write + Send>,
    /// The process (its audio streams are found by it). Android: Liquify's own.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pid: u32,
    last_state: Value,
    /// Liquify's volume for the player's audio (the slider's).
    volume: u8,
    /// Past 100 %: what its page was told (see `louder`).
    louder: (f64, f64),
    /// Was playing at the last report (a new start sets the stream's volume).
    playing: bool,
    /// Audio streams already set to `volume` (PipeWire's sink-input ids).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    volume_set: std::collections::HashSet<u64>,
    /// The page's bridge has reported in (commands that run page script work).
    page_ready: bool,
    /// When its page crashed lately.
    crashes: Vec<Instant>,
    /// Since when its page can't be loaded (no connection).
    away: Option<Instant>,
    /// Spotify's player has set up its media controls (it can play/pause).
    /// Logged when it changes, so a problem report shows when it got ready.
    controls_ready: bool,
    /// Page commands sent before the page was ready; flushed on first state.
    pending: Vec<Value>,
    /// The list Liquify started (uri, title) and where in it playback is,
    /// to name the track playing when the page doesn't show it.
    context: Vec<(String, String)>,
    /// Relinked version's ID → the list's own ID for it.
    relinked: std::collections::HashMap<String, String>,
    ctx_pos: usize,
    /// The last start sent to the page (`open` with play): the list a
    /// resume starts the song in when Spotify restored another one.
    last_start: Option<Value>,
    /// Searches waiting for the page's answers, by id.
    searches: std::collections::HashMap<i64, tokio::sync::mpsc::UnboundedSender<Value>>,
    next_search: i64,
}

impl Inner {
    /// The song in the page's last report, by its ID in the list Liquify started.
    fn playing_uri(&mut self) -> String {
        let page = self.last_state["track_uri"].as_str().map(|u| self.relinked.get(u).cloned().unwrap_or_else(|| u.to_string()));
        resolve_track(&self.context, &mut self.ctx_pos, page.as_deref(), self.last_state["meta"]["title"].as_str())
    }
}

/// Start a child process from one thread that lives as long as Liquify.
///
/// PR_SET_PDEATHSIG fires when the *thread* that started the child exits,
/// not the process. Started from a tokio thread, the web player was killed
/// whenever the runtime retired that thread (an idle blocking-pool thread
/// ends after `thread_keep_alive`): Spotify stopped about 10 s later.
/// A helper process that ends with Liquify (PR_SET_PDEATHSIG), started from
/// the launcher thread (see [`spawn_from_launcher`]).
pub(crate) fn spawn_child(#[cfg_attr(windows, allow(unused_mut))] mut cmd: Command) -> std::io::Result<Child> {
    // SAFETY: prctl is async-signal-safe; it only affects the child.
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    spawn_from_launcher(cmd)
}

fn spawn_from_launcher(cmd: Command) -> std::io::Result<Child> {
    use std::sync::OnceLock;
    use std::sync::mpsc;
    type Job = (Command, mpsc::SyncSender<std::io::Result<Child>>);
    static LAUNCHER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let tx = LAUNCHER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("liquify-launcher".into())
            .spawn(move || {
                for (mut cmd, reply) in rx {
                    let _ = reply.send(cmd.spawn());
                }
            })
            .expect("couldn't start the process launcher thread");
        tx
    });
    let (reply, result) = mpsc::sync_channel(1);
    let gone = || std::io::Error::other("process launcher stopped");
    tx.send((cmd, reply)).map_err(|_| gone())?;
    result.recv().map_err(|_| gone())?
}

#[derive(Clone)]
pub struct WebPlayer {
    inner: Arc<Mutex<Option<Inner>>>,
    status: Arc<Mutex<WebStatus>>,
    emit: Emit,
}

impl WebPlayer {
    /// Start the component (see [`Mode`]). `widevine`: the CDM (playback
    /// needs it, sign-in doesn't). `adblock`: the listener's ad blocker
    /// setting. `no_images`: the page loads no pictures (an account without
    /// ads). `sink`: the PipeWire output to play to (the effects chain
    /// while effects are on).
    #[allow(clippy::too_many_arguments)]
    pub fn start(widevine: Option<&std::path::Path>, data: PathBuf, cache: PathBuf, mode: Mode, adblock: bool, no_images: bool, sink: Option<String>, volume: u8, emit: Emit, on_status: Arc<dyn Fn(WebStatus) + Send + Sync>) -> Result<Self> {
        let headless = matches!(mode, Mode::Headless | Mode::YtMusic);
        let (proc_, stdin, stdout, pid) = launch(widevine, data, cache, &mode, adblock, no_images, sink)?;
        let wp = Self {
            inner: Arc::new(Mutex::new(Some(Inner { proc_, stdin, pid, last_state: Value::Null, volume: volume.min(100), louder: (1.0, 1.0), playing: false, volume_set: Default::default(), page_ready: false, crashes: vec![], away: None, controls_ready: false, pending: vec![], context: vec![], relinked: Default::default(), ctx_pos: 0, last_start: None, searches: Default::default(), next_search: 1 }))),
            status: Arc::new(Mutex::new(WebStatus { running: true, headless, ..Default::default() })),
            emit: emit.clone(),
        };
        on_status(wp.status());
        let me = wp.clone();
        std::thread::Builder::new().name("liquify-webplayer".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                log::debug!("web player → {} {} {} shuffle={} repeat={}", v["type"], v["playback"], v["pos"], v["shuffle"], v["repeat"]);
                me.on_message(&v, &emit, &on_status);
            }
            // Process ended.
            *me.inner.lock() = None;
            {
                let mut s = me.status.lock();
                s.running = false;
                s.visible = false;
            }
            on_status(me.status());
            emit(json!({"type": "playback_changed", "status": "idle"}));
        })?;
        Ok(wp)
    }
}

type Launched = (Proc, Box<dyn Write + Send>, Box<dyn Read + Send>, u32);

/// Start the desktop's component process (see [`WebPlayer::start`]).
#[cfg(not(target_os = "android"))]
fn launch(widevine: Option<&std::path::Path>, data: PathBuf, cache: PathBuf, mode: &Mode, adblock: bool, no_images: bool, sink: Option<String>) -> Result<Launched> {
    let bin = player_binary().ok_or_else(|| anyhow!("Liquify's web-player component (liquify-player) is missing; reinstall Liquify"))?;
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&cache)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700));
    }
    let mut cmd = Command::new(&bin);
    cmd.env("LIQUIFY_WEB_DATA", &data)
        .env("LIQUIFY_WEB_CACHE", &cache)
        .env("QTWEBENGINE_CHROMIUM_FLAGS", chromium_flags(widevine))
        // glibc gives every thread its own heap and keeps what's freed: ~60 MB of the page's
        // memory was that slack (measured: 393 -> 329 MB for the whole engine).
        .envs([("MALLOC_ARENA_MAX", "2"), ("MALLOC_TRIM_THRESHOLD_", "131072"), ("MALLOC_MMAP_THRESHOLD_", "65536")])
        .env_remove("PIPEWIRE_NODE")
        .env_remove("LIQUIFY_WEB_SHOW")
        .env_remove("LIQUIFY_WEB_SIGNIN_URL")
        .env_remove("LIQUIFY_WEB_SIGNIN_SHOW")
        .env_remove("LIQUIFY_WEB_SIGNIN_HIDDEN")
        .env("LIQUIFY_ADBLOCK", if adblock { "1" } else { "0" })
        .env("LIQUIFY_WEB_NO_IMAGES", if no_images { "1" } else { "0" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match &sink {
        Some(s) => cmd.env("PULSE_SINK", s),
        None => cmd.env_remove("PULSE_SINK"),
    };
    match mode {
        Mode::Headless | Mode::YtMusic => {
            if *mode == Mode::YtMusic {
                cmd.env("LIQUIFY_WEB_YTMUSIC", "1");
            }
            // No window anywhere: Qt's offscreen platform, without the
            // OpenGL it would set up through the X server (that loaded
            // the whole graphics driver: ~22 MB, measured with NVIDIA's).
            // The page is painted in software either way.
            cmd.env("QT_QPA_PLATFORM", "offscreen").env("QT_QPA_OFFSCREEN_NO_GLX", "1").env("QT_QUICK_BACKEND", "software");
        }
        Mode::SignIn { url, show, hidden } => {
            cmd.env("LIQUIFY_WEB_SIGNIN_URL", url);
            if *hidden {
                cmd.env("LIQUIFY_WEB_SIGNIN_HIDDEN", "1");
            } else if *show {
                cmd.env("LIQUIFY_WEB_SIGNIN_SHOW", "1");
            }
        }
    }
    let mut child = spawn_child(cmd).map_err(|e| anyhow!("couldn't start the web player ({}): {e}", bin.display()))?;
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let pid = child.id();
    Ok((Proc::Child(child), Box::new(stdin), Box::new(stdout), pid))
}

/// Spotify's sign-in (cookies: name, value, domain, http_only, expires in seconds) into the
/// player's profile, by a run of the component that does nothing else.
#[cfg(not(target_os = "android"))]
pub async fn import(data: &std::path::Path, cache: &std::path::Path, cookies: &Value) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let bin = player_binary().ok_or_else(|| anyhow!("Liquify's web-player component is missing"))?;
    std::fs::create_dir_all(data)?;
    std::fs::create_dir_all(cache)?;
    #[cfg(unix)]
    std::fs::set_permissions(data, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let mut child = tokio::process::Command::new(bin)
        .envs([("LIQUIFY_WEB_IMPORT", "1"), ("QT_QPA_PLATFORM", "offscreen"), ("QT_QPA_OFFSCREEN_NO_GLX", "1"), ("QT_QUICK_BACKEND", "software")])
        .env("LIQUIFY_WEB_DATA", data)
        .env("LIQUIFY_WEB_CACHE", cache)
        .env("QTWEBENGINE_CHROMIUM_FLAGS", chromium_flags(None))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    child.stdin.take().unwrap().write_all(format!("{cookies}\n").as_bytes()).await?;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), child.wait()).await??;
    if !ended.success() {
        bail!("the component didn't take it ({ended})");
    }
    Ok(())
}

/// Android: Spotify's web player in a WebView of Liquify's (src/android_web.rs). Widevine
/// is the system's (MediaDrm); the WebView keeps its own profile (cookies, cache), and
/// its audio is Liquify's.
#[cfg(target_os = "android")]
fn launch(_widevine: Option<&std::path::Path>, _data: PathBuf, _cache: PathBuf, mode: &Mode, adblock: bool, no_images: bool, _sink: Option<String>) -> Result<Launched> {
    let config = match mode {
        Mode::Headless => json!({"mode": "headless", "adblock": adblock, "no_images": no_images}),
        Mode::YtMusic => json!({"mode": "ytmusic", "adblock": adblock, "no_images": no_images}),
        Mode::SignIn { url, show, hidden } => json!({"mode": "signin", "url": url, "show": show, "hidden": hidden}),
    };
    let (host, writer, reader) = crate::android_web::start(&config)?;
    Ok((Proc::Android(host), Box::new(writer), Box::new(reader), std::process::id()))
}

impl WebPlayer {
    fn on_message(&self, v: &Value, emit: &Emit, on_status: &Arc<dyn Fn(WebStatus) + Send + Sync>) {
        match v["type"].as_str() {
            Some("state") => {
                // A start: its audio stream gets Liquify's volume. (PipeWire
                // gives a new stream the level it last remembered for the
                // app, so the slider could say 100 % over a quiet stream
                // until it was moved.)
                let now_playing = v["playback"] == "playing";
                let started = self.inner.lock().as_mut().is_some_and(|i| !std::mem::replace(&mut i.playing, now_playing) && now_playing);
                if started {
                    let me = self.clone();
                    std::thread::spawn(move || me.volume_to_new_streams());
                }
                // First report from the page: run what was waiting for it.
                {
                    let mut g = self.inner.lock();
                    if let Some(i) = g.as_mut()
                        && !i.page_ready
                    {
                        i.page_ready = true;
                        for m in std::mem::take(&mut i.pending) {
                            let _ = writeln!(i.stdin, "{m}");
                        }
                    }
                }
                let (changed, drm_new) = {
                    let mut s = self.status.lock();
                    let li = v["logged_in"].as_bool();
                    let drm = v["drm_error"].as_bool().unwrap_or(false);
                    let account = v["account"].as_str().filter(|a| !a.is_empty()).map(str::to_string);
                    let needs = s.headless && li == Some(false);
                    let ch = (li.is_some() && s.logged_in != li) || s.drm_error != drm || (account.is_some() && s.account != account) || (needs && !s.needs_login);
                    if li.is_some() && s.logged_in != li {
                        log::info!("Spotify's player: {}", if li == Some(true) { "signed in" } else { "signed out" });
                    }
                    let drm_new = drm && !s.drm_error;
                    if li.is_some() {
                        s.logged_in = li;
                    }
                    if account.is_some() {
                        s.account = account;
                    }
                    s.needs_login |= needs;
                    s.drm_error = drm;
                    (ch, drm_new)
                };
                if changed {
                    on_status(self.status());
                }
                if drm_new {
                    log::warn!("Spotify's player shows its protected-content notice (Widevine didn't load)");
                    emit(json!({"type": "error", "message": DRM_FAILED}));
                }
                let (vol, uri) = {
                    let mut g = self.inner.lock();
                    let Some(i) = g.as_mut() else { return };
                    i.last_state = v.clone();
                    let ready = v["actions"].as_array().is_some_and(|a| a.iter().any(|x| x == "play" || x == "pause"));
                    if ready != i.controls_ready {
                        i.controls_ready = ready;
                        log::info!("Spotify's player controls {}", if ready { "ready" } else { "gone (nothing loaded in it)" });
                    }
                    (i.volume, i.playing_uri())
                };
                emit(state_to_playback(v, vol, &uri));
            }
            Some("needs_window") => {
                self.status.lock().needs_login = true;
                on_status(self.status());
            }
            Some("primed") => emit(v.clone()),
            // (By the IDs Liquify's list knows the songs under.)
            Some("upnext") => {
                let mut v = v.clone();
                if let Some(i) = self.inner.lock().as_ref()
                    && let Some(own) = v["now"].as_str().and_then(|u| i.relinked.get(u))
                {
                    v["now"] = json!(own);
                }
                emit(v)
            }
            Some("step_failed") => log::warn!("Spotify's player didn't move on: {}", compact(v)),
            Some("near") => log::info!("Spotify's servers answer its player in {} ms: {} first", v["took"], v["at"].as_str().filter(|a| !a.is_empty()).unwrap_or("its own choice")),
            Some("started") => log::debug!("web player started {}{}", compact(v), if v["already"] == true { " (already playing)" } else { "" }),
            Some("search") => {
                let id = v["id"].as_i64().unwrap_or(0);
                if let Some(tx) = self.inner.lock().as_ref().and_then(|i| i.searches.get(&id).cloned()) {
                    let _ = tx.send(v.clone());
                }
            }
            // Dropping the sender ends the search's stream of answers.
            Some("search_done") => {
                let id = v["id"].as_i64().unwrap_or(0);
                if let Some(i) = self.inner.lock().as_mut() {
                    i.searches.remove(&id);
                }
            }
            // The ad blocker's steps (bridge.js), for diagnosing ads that misbehave.
            Some("ad_start") => log::info!("ad started (blocker {}): {}", if v["blocker"] == true { "on, muting it" } else { "off" }, compact(v)),
            Some("ad_end") => log::info!("ad break over after {} s ({} ads, {} swapped for silence, {} run to their end, {} play presses, {} replays, {} pause/play kicks)", v["secs"], v["ads"], v["swapped"], v["skipped"], v["presses"], v["replays"], v["kicks"]),
            Some("ad_replay") => log::info!("an ad's silence ended but the player stayed on the ad; playing it again"),
            Some("ad_kick") => log::warn!("an ad stayed after its silence ended; pressing pause and play"),
            Some("ad_swapped") => log::debug!("ad audio from {} swapped for silence", v["host"].as_str().unwrap_or("?")),
            Some("stall") => log::warn!("the song stopped moving for {} s; nudged it: {}", v["secs"], compact(v)),
            Some("stall_reload") => log::warn!("the song stayed stuck for 30 s; reloading the Spotify page: {}", compact(v)),
            Some("ad_stuck") => log::warn!("an ad isn't moving on; leaving it to play: {}", compact(v)),
            Some("ad_press_play") => log::warn!("Spotify left an ad paused; pressed play"),
            Some("ad_reload") => log::warn!("an ad stayed stuck for 30 s; reloading the Spotify page: {}", compact(v)),
            Some("ad_resumed") => log::info!("playing on after reloading the Spotify page"),
            Some("blocked") => log::info!("ad blocker: blocked requests to {}", v["host"].as_str().unwrap_or("?")),
            Some("adblock") => log::info!("ad blocker {} ({} requests blocked so far)", if v["on"] == true { "on" } else { "off" }, v["blocked"]),
            Some("resumed") => log::info!("Spotify's player undid a start; the bridge pressed play again"),
            Some("remote") => match v["device"].as_str() {
                Some(d) => log::info!("Spotify is playing on another device ({d}); a play in Liquify brings it here"),
                None => log::info!("Spotify plays on this player again"),
            },
            Some("took_over") => log::info!("brought the playback here from {} ({} ms)", v["from"].as_str().unwrap_or("?"), v["ms"]),
            Some("take_over_failed") => log::warn!("couldn't bring the playback here from {}: {}", v["from"].as_str().unwrap_or("?"), v["why"].as_str().unwrap_or("?")),
            Some("control") => log::debug!("asked Spotify's player for {}: {}", v["what"].as_str().unwrap_or("?"), compact(v)),
            Some("window") => {
                self.status.lock().visible = v["visible"].as_bool().unwrap_or(false);
                on_status(self.status());
            }
            // The page's process is gone (on a phone Android ends it when memory is short) and
            // it loads again: the song goes on from where it was, once it's back.
            Some("crashed") => {
                let on = {
                    let mut g = self.inner.lock();
                    let Some(i) = g.as_mut() else { return };
                    (i.page_ready, i.controls_ready) = (false, false);
                    let now = Instant::now();
                    i.crashes.retain(|at| now - *at < std::time::Duration::from_secs(300));
                    i.crashes.push(now);
                    std::mem::take(&mut i.playing) && i.crashes.len() < 4
                };
                log::warn!("{}{}", v["message"].as_str().unwrap_or("?"), if on { " The song goes on after it" } else { "" });
                match self.resume_point().filter(|_| on) {
                    Some(mut r) => {
                        let at = self.inner.lock().as_ref().and_then(|i| i.last_state["pos"]["at"].as_u64()).unwrap_or_else(now_ms);
                        r.pos += now_ms().saturating_sub(at).min(10_000) as f64 / 1000.0;
                        let _ = self.resume(&r);
                        emit(json!({"type": "reloading"}));
                    }
                    None if on => emit(json!({"type": "error", "message": v["message"]})),
                    None => {}
                }
            }
            Some("error") => {
                log::warn!("Spotify's player: {}{}", v["message"].as_str().unwrap_or("?"), v["code"].as_str().map(|c| format!(" ({c}, {})", compact(v))).unwrap_or_default());
                emit(json!({"type": "error", "message": v["message"]}))
            }
            // The page's bass meter (~30 a second while it plays): only kept, never logged.
            Some("bass") => super::dsp::publish(v["v"].as_f64().unwrap_or(0.0) as f32),
            // Spotify's audio now goes through the page's Web Audio graph: on the desktop
            // that is a new audio stream, which gets Liquify's volume and joins the effects.
            Some("fx_graph") => {
                log::info!("Spotify's audio goes through Liquify's sound graph in the page ({})", v["why"].as_str().unwrap_or("?"));
                #[cfg(not(target_os = "android"))]
                {
                    let me = self.clone();
                    std::thread::spawn(move || {
                        me.volume_to_new_streams();
                        if crate::core::config::load_settings().effects.enabled {
                            me.route(Some(super::effects::SINK));
                        }
                    });
                }
            }
            // (A new page: it starts at 100 %.)
            Some("louder") => {
                if let Some(i) = self.inner.lock().as_mut() {
                    i.louder = (1.0, 1.0);
                }
                self.louder();
            }
            Some("fx_failed") => log::warn!("Liquify's sound graph in Spotify's page didn't start: {}", v["why"].as_str().unwrap_or("?")),
            Some("play_again") => log::info!("Spotify ignored a play; pressed it again"),
            Some("play_waiting") => log::info!("play pressed before Spotify's player was ready; waiting for it (up to 15 s)"),
            Some("play_ready") => log::info!("Spotify's player got ready after {} ms; playing (via its {})", v["waited_ms"], v["via"].as_str().unwrap_or("?")),
            // Something the listener should know that isn't a failure: a start on its way goes on.
            Some("notice") => emit(v.clone()),
            // Asked for that song in its list and on its own, Spotify said no each time.
            Some("unavailable") => {
                log::warn!("Spotify's player wouldn't start {}", v["uri"]);
                emit(v.clone())
            }
            // Its page couldn't load: it tries again until there's a connection, and a start waits
            // as long as one in the page does.
            Some("load") => {
                let mut g = self.inner.lock();
                let Some(i) = g.as_mut() else { return };
                if v["ok"] != false {
                    i.away = None;
                    return;
                }
                let long = i.away.get_or_insert_with(Instant::now).elapsed() > std::time::Duration::from_secs(90);
                let waits = i.pending.iter().any(plays);
                if long {
                    i.pending.retain(|m| !plays(m));
                }
                drop(g);
                match (waits, long) {
                    (true, true) => emit(json!({"type": "error", "message": "Spotify can't be reached. Check the connection and try again."})),
                    (true, false) => emit(json!({"type": "waiting"})),
                    _ => {}
                }
            }
            Some("waiting") => {
                log::info!("Spotify can't be reached; the start waits for the connection");
                emit(v.clone())
            }
            Some("start_lost") => log::warn!("Spotify's player didn't act on a start"),
            Some("refused") => log::info!("Spotify said no to a start; asking another way: {}", compact(v)),
            Some("other_song") => log::info!("another song is in that row now (the list changed); asking for the one picked"),
            Some("put_back") => log::info!("Spotify's page put its last song back over a start; asked again"),
            Some("show_liquify") | Some("signin") | Some("yt_session") => emit(v.clone()),
            // YouTube Music's player (ytm.js): its audio goes where Spotify's does once it
            // plays (the effects chain, Liquify's volume), and its reports go on to Liquify.
            Some(t) if t.starts_with("ytm_") => {
                let now_playing = v["playing"] == true;
                let started = self.inner.lock().as_mut().is_some_and(|i| !std::mem::replace(&mut i.playing, now_playing) && now_playing);
                #[cfg(not(target_os = "android"))]
                if started {
                    let me = self.clone();
                    std::thread::spawn(move || {
                        me.volume_to_new_streams();
                        if crate::core::config::load_settings().effects.enabled {
                            me.route(Some(super::effects::SINK));
                        }
                    });
                }
                #[cfg(target_os = "android")]
                let _ = started;
                emit(v.clone());
            }
            Some("open_external") => {
                if let Some(u) = v["url"].as_str().filter(|u| u.starts_with("https://")) {
                    crate::open_url(u);
                }
            }
            _ => {}
        }
    }

    pub fn status(&self) -> WebStatus {
        self.status.lock().clone()
    }

    fn write(&self, msg: Value) -> Result<()> {
        let mut g = self.inner.lock();
        let i = g.as_mut().ok_or_else(|| anyhow!("The Spotify web player isn't running"))?;
        // A pause before the page has loaded: nothing plays yet, and the
        // start still waiting (if any) is cancelled rather than run later.
        if !i.page_ready && msg["cmd"] == "media" && msg["action"] == "pause" {
            i.pending.retain(|m| !plays(m));
            return Ok(());
        }
        if (msg["cmd"] == "open" && msg["play"] == true) || (msg["cmd"] == "resume" && msg["prime"] != true) {
            i.last_start = Some(msg.clone());
        }
        // Page-script commands are queued until the web player's page has loaded.
        if !i.page_ready && matches!(msg["cmd"].as_str(), Some("open") | Some("media") | Some("shuffle") | Some("repeat") | Some("search") | Some("adblock") | Some("resume") | Some("fx") | Some("viz")) {
            i.pending.retain(|m| m["cmd"] != msg["cmd"]);
            i.pending.push(msg);
            return Ok(());
        }
        log::debug!("web player ← {} {}", msg["cmd"], msg["action"]);
        writeln!(i.stdin, "{msg}").map_err(|_| anyhow!("The Spotify web player stopped"))?;
        Ok(())
    }

    pub fn show(&self) -> Result<()> {
        self.write(json!({"cmd": "show"}))
    }

    /// A command for YouTube Music's player (`load`, `ytm`), as it is.
    pub fn command(&self, msg: Value) -> Result<()> {
        self.write(msg)
    }

    /// Liquify's volume for this player's audio (desktop: its own streams).
    /// What the volume is past 100 %, for the page to do (louder.js).
    pub fn louder(&self) {
        let now = super::louder::now();
        if let Some(i) = self.inner.lock().as_mut()
            && i.louder != now
        {
            i.louder = now;
            let _ = writeln!(i.stdin, "{}", json!({"cmd": "louder", "gain": now.0, "ceiling": now.1}));
        }
    }

    pub fn volume(&self, pct: u8) -> Result<()> {
        self.set_volume(pct.min(100))
    }

    pub fn send(&self, cmd: &Value) -> Result<()> {
        let name = cmd["command"].as_str().unwrap_or("");
        let media = |a: &str| self.write(json!({"cmd": "media", "action": a}));
        let open = |uri: &str| -> Result<()> {
            let path = uri_to_path(uri).ok_or_else(|| anyhow!("can't open {uri} in the web player"))?;
            if self.status.lock().logged_in == Some(false) {
                bail!("{SIGN_IN_AGAIN}");
            }
            self.write(json!({"cmd": "open", "path": path, "play": true}))
        };
        match name {
            "play" => match cmd["uri"].as_str() {
                Some(u) => open(u),
                None => media("play"),
            },
            "load" => {
                let (path, index, uri) = load_target(cmd).ok_or_else(|| anyhow!("nothing to play"))?;
                if self.status.lock().logged_in == Some(false) {
                    bail!("{SIGN_IN_AGAIN}");
                }
                // The list Liquify started, to name each track as it plays.
                if let Some(list) = cmd["context_tracks"].as_array()
                    && let Some(i) = self.inner.lock().as_mut()
                {
                    i.context = list.iter().map(|t| (t["uri"].as_str().unwrap_or("").to_string(), normalize(t["title"].as_str().unwrap_or("")))).collect();
                    i.relinked = list
                        .iter()
                        .flat_map(|t| {
                            let own = t["uri"].as_str().unwrap_or("").to_string();
                            t["linked"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).map(move |l| (l.to_string(), own.clone()))
                        })
                        .collect();
                    i.ctx_pos = cmd["context_pos"].as_u64().or(index).unwrap_or(0) as usize;
                }
                let mut msg = json!({"cmd": "open", "path": path, "play": true});
                if let Some(i) = index {
                    msg["index"] = json!(i);
                }
                if path.starts_with("/track/")
                    && cmd["alone"] != true
                    && cmd["context_tracks"].is_array()
                    && let Some(i) = self.inner.lock().as_ref()
                    && let Some((list, at)) = song_list(&i.context, i.ctx_pos)
                {
                    msg["list"] = json!(list);
                    msg["index"] = json!(at);
                }
                if let Some(u) = uri {
                    msg["uri"] = json!(u);
                }
                if let Some(l) = cmd["offset_linked"].as_array() {
                    msg["linked"] = json!(l.iter().filter_map(|u| u.as_str()).filter(|u| u.starts_with("spotify:track:")).take(8).collect::<Vec<_>>());
                }
                if cmd["alone"] == true {
                    msg["alone"] = json!(true);
                }
                if let Some(s) = cmd["shuffle"].as_str() {
                    msg["shuffle"] = json!(s);
                }
                self.write(msg)
            }
            "pause" => media("pause"),
            "skip_next" => media("nexttrack"),
            "skip_prev" => media("previoustrack"),
            "seek" => self.write(json!({"cmd": "media", "action": "seekto", "seekTime": cmd["position_ms"].as_f64().unwrap_or(0.0) / 1000.0})),
            "set_volume" => self.set_volume(cmd["volume"].as_u64().unwrap_or(100).min(100) as u8),
            "get_state" => {
                let (st, vol, uri) = self.inner.lock().as_mut().map(|i| (i.last_state.clone(), i.volume, i.playing_uri())).unwrap_or((Value::Null, 100, String::new()));
                if !st.is_null() {
                    (self.emit)(state_to_playback(&st, vol, &uri));
                }
                Ok(())
            }
            "open_page" => {
                let path = match cmd["uri"].as_str() {
                    Some(u) => uri_to_path(u).ok_or_else(|| anyhow!("can't open {u} in the web player"))?,
                    None => page_path(cmd["page"].as_str().unwrap_or("")).ok_or_else(|| anyhow!("unknown page"))?.to_string(),
                };
                self.write(json!({"cmd": "open", "path": path, "play": false, "show": true}))
            }
            // A list the listener is looking at, opened in the background
            // (no start): only once the page is up and signed in.
            "prefetch" => {
                let Some(path) = cmd["uri"].as_str().and_then(uri_to_path) else { return Ok(()) };
                let ready = self.inner.lock().as_ref().is_some_and(|i| i.page_ready);
                if !ready || self.status.lock().logged_in != Some(true) || !(path.starts_with("/playlist/") || path.starts_with("/album/") || path == "/collection/tracks") {
                    return Ok(());
                }
                self.write(json!({"cmd": "open", "path": path, "play": false}))
            }
            "activate" | "get_queue" | "get_auth_state" => Ok(()),
            "set_shuffle" => self.write(json!({"cmd": "shuffle", "on": cmd["enabled"].as_bool().unwrap_or(false), "smart": cmd["smart"].as_bool().unwrap_or(false)})),
            "set_repeat" => {
                let mode = match cmd["mode"].as_str() {
                    Some("one") => "one",
                    Some("all") => "all",
                    _ => "off",
                };
                self.write(json!({"cmd": "repeat", "mode": mode}))
            }
            "set_repeat_context" => self.write(json!({"cmd": "repeat", "mode": if cmd["enabled"].as_bool().unwrap_or(false) { "all" } else { "off" }})),
            "set_repeat_track" => self.write(json!({"cmd": "repeat", "mode": if cmd["enabled"].as_bool().unwrap_or(false) { "one" } else { "all" }})),
            "set_adblock" => self.write(json!({"cmd": "adblock", "on": cmd["enabled"].as_bool().unwrap_or(false)})),
            "add_to_queue" | "queue_jump" => self.write(json!({"cmd": "queue", "uri": cmd["uri"], "uid": cmd["uid"].as_str().unwrap_or("")})),
            other => bail!("unknown command: {other}"),
        }
    }

    /// Spotify's player has its controls up: a play goes through at once
    /// (else the page waits for them, up to 15 s).
    /// The equaliser, bass boost and width inside Spotify's page (Android, where they
    /// don't run in PipeWire). Off: the page's chain goes flat.
    pub fn set_fx(&self, fx: &super::effects::EffectsSettings) -> Result<()> {
        if !super::dsp::IN_APP_EFFECTS {
            return Ok(());
        }
        let fx = fx.clone().sanitized();
        let v = if fx.enabled {
            json!({"pre": fx.preamp_db(), "bass": fx.bass, "eq": fx.eq, "bands": super::effects::BANDS, "width": fx.width})
        } else {
            Value::Null
        };
        self.write(json!({"cmd": "fx", "fx": v}))
    }

    /// The bass meter in Spotify's page, for the visualizer: it reports only while on
    /// and playing.
    pub fn set_viz(&self, on: bool) -> Result<()> {
        self.write(json!({"cmd": "viz", "on": on}))
    }

    pub fn controls_ready(&self) -> bool {
        self.inner.lock().as_ref().is_some_and(|i| i.controls_ready)
    }

    /// Where playback is, to play on from there in a later player (see
    /// [`Resume`]): None when nothing is loaded (or an ad is).
    pub fn resume_point(&self) -> Option<Resume> {
        let g = self.inner.lock();
        let i = g.as_ref()?;
        resume_from(&i.last_state, i.last_start.as_ref(), &i.context, i.ctx_pos, &i.relinked)
    }

    /// Play on from `r` (a player Liquify stopped while idle): the song
    /// Spotify's page restores, sought to where it was, or that song
    /// started in its list (bridge.js `resume`). Liquify's copy of the
    /// list comes back too, to name the songs that follow.
    pub fn resume(&self, r: &Resume) -> Result<()> {
        self.resume_cmd(r, false)
    }

    /// Get `r`'s song ready without playing it (someone is at Liquify):
    /// Spotify's page loads it, so play then starts at once. Answers with
    /// a `primed` message (whether Spotify restored that song).
    pub fn prime(&self, r: &Resume) -> Result<()> {
        self.resume_cmd(r, true)
    }

    fn resume_cmd(&self, r: &Resume, prime: bool) -> Result<()> {
        if self.status.lock().logged_in == Some(false) {
            bail!("{SIGN_IN_AGAIN}");
        }
        if let Some(i) = self.inner.lock().as_mut() {
            i.context = r.context.clone();
            i.relinked = r.relinked.clone();
            i.ctx_pos = r.ctx_pos;
        }
        let mut msg = json!({"cmd": "resume", "title": r.title, "pos": r.pos, "linked": r.linked, "shuffle": r.shuffle, "prime": prime});
        if let Some(p) = &r.path {
            msg["path"] = json!(p);
        }
        if let Some(x) = r.index {
            msg["index"] = json!(x);
        }
        if let Some(u) = &r.uri {
            msg["uri"] = json!(u);
        }
        if r.index.is_some()
            && r.path.as_ref().is_some_and(|p| p.starts_with("/track/"))
            && let Some((list, at)) = song_list(&r.context, r.ctx_pos)
        {
            msg["list"] = json!(list);
            msg["index"] = json!(at);
        }
        self.write(msg)
    }

    /// Search Spotify the way its own search page shows it. The receiver
    /// gets the page's answers (overview first, then the full songs tab)
    /// and closes when the page is done.
    pub fn search(&self, q: &str) -> Result<tokio::sync::mpsc::UnboundedReceiver<Value>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let id = {
            let mut g = self.inner.lock();
            let i = g.as_mut().ok_or_else(|| anyhow!("The Spotify web player isn't running"))?;
            // A newer search replaces the older one (the page stops it too).
            i.searches.clear();
            let id = i.next_search;
            i.next_search += 1;
            i.searches.insert(id, tx);
            id
        };
        self.write(json!({"cmd": "search", "q": q, "id": id}))?;
        Ok(rx)
    }

    /// Android: the WebView's audio is Liquify's own; there's no stream to move or
    /// set apart (the phone's volume is the volume).
    #[cfg(target_os = "android")]
    pub fn route(&self, _sink: Option<&str>) {}

    #[cfg(target_os = "android")]
    fn volume_to_new_streams(&self) {}

    #[cfg(target_os = "android")]
    fn set_volume(&self, pct: u8) -> Result<()> {
        self.inner.lock().as_mut().ok_or_else(|| anyhow!("The Spotify web player isn't running"))?.volume = pct;
        Ok(())
    }

    /// Move the player's audio to `sink` (None: the system default), e.g.
    /// into the effects chain and back.
    #[cfg(not(target_os = "android"))]
    pub fn route(&self, sink: Option<&str>) {
        let Some(root) = self.inner.lock().as_ref().map(|i| i.pid) else { return };
        let Ok(out) = crate::system::sandbox::command("pactl").args(["-f", "json", "list", "sink-inputs"]).output() else { return };
        let list: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        for si in list.as_array().into_iter().flatten() {
            let pid = si["properties"]["application.process.id"].as_str().and_then(|p| p.parse::<u32>().ok());
            if pid.is_some_and(|p| descends_from(p, root)) {
                let idx = si["index"].as_u64().unwrap_or(0).to_string();
                let _ = crate::system::sandbox::command("pactl").args(["move-sink-input", &idx, sink.unwrap_or("@DEFAULT_SINK@")]).status();
            }
        }
    }

    /// The player's audio streams that aren't at Liquify's volume yet get it
    /// (checked a few times as the stream appears just after a start).
    #[cfg(not(target_os = "android"))]
    fn volume_to_new_streams(&self) {
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let Some((root, pct, done)) = self.inner.lock().as_ref().map(|i| (i.pid, i.volume, i.volume_set.clone())) else { return };
            let fresh: Vec<u64> = self.streams(root).into_iter().filter(|s| !done.contains(s)).collect();
            for idx in &fresh {
                let _ = crate::system::sandbox::command("pactl").args(["set-sink-input-volume", &idx.to_string(), &format!("{pct}%")]).status();
            }
            if !fresh.is_empty() {
                log::debug!("web player audio set to {pct} % ({} new stream(s))", fresh.len());
                if let Some(i) = self.inner.lock().as_mut() {
                    i.volume_set.extend(fresh);
                }
                return;
            }
        }
    }

    /// PipeWire's sink inputs (audio streams) of the player's process tree.
    #[cfg(not(target_os = "android"))]
    fn streams(&self, root: u32) -> Vec<u64> {
        let Ok(out) = crate::system::sandbox::command("pactl").args(["-f", "json", "list", "sink-inputs"]).output() else { return vec![] };
        let list: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|si| si["properties"]["application.process.id"].as_str().and_then(|p| p.parse::<u32>().ok()).is_some_and(|p| descends_from(p, root)))
            .filter_map(|si| si["index"].as_u64())
            .collect()
    }

    /// Per-stream volume through PipeWire/PulseAudio, for the player's audio only.
    #[cfg(not(target_os = "android"))]
    fn set_volume(&self, pct: u8) -> Result<()> {
        let root = self.inner.lock().as_ref().map(|i| i.pid).ok_or_else(|| anyhow!("The Spotify web player isn't running"))?;
        if let Some(i) = self.inner.lock().as_mut() {
            i.volume = pct;
        }
        let streams = self.streams(root);
        for idx in &streams {
            let _ = crate::system::sandbox::command("pactl").args(["set-sink-input-volume", &idx.to_string(), &format!("{pct}%")]).status();
        }
        if let Some(i) = self.inner.lock().as_mut() {
            i.volume_set.extend(streams.iter().copied());
        }
        if streams.is_empty() {
            log::debug!("no web player audio stream yet; volume applies when playback starts");
        }
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(mut i) = self.inner.lock().take() {
            let _ = writeln!(i.stdin, "{}", json!({"cmd": "quit"}));
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(3));
                i.proc_.kill();
            });
        }
    }

    /// Quit it and block until it has exited (Liquify quitting: its window
    /// is already gone). Then it's killed.
    pub fn stop_blocking(&self, timeout: std::time::Duration) {
        let Some(mut i) = self.inner.lock().take() else { return };
        let _ = writeln!(i.stdin, "{}", json!({"cmd": "quit"}));
        let until = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < until {
            if i.proc_.exited() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        i.proc_.kill();
    }

    /// Quit it and wait until it has exited (3 s at most, then it's
    /// killed). A quit lets Chromium write the profile's cookies out, and
    /// the next process on the same profile mustn't start before that.
    pub async fn stop_and_wait(&self) {
        let Some(mut i) = self.inner.lock().take() else { return };
        let _ = writeln!(i.stdin, "{}", json!({"cmd": "quit"}));
        for _ in 0..60 {
            if i.proc_.exited() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        log::warn!("the Spotify component didn't quit in 3 s; stopping it");
        let _ = tokio::task::spawn_blocking(move || i.proc_.kill()).await;
    }
}

fn normalize(t: &str) -> String {
    t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The URI of the track playing: the page's own answer when the started list has it, else the
/// next entry of that list with the same title (the web player plays the list in order unless
/// Spotify inserts something; it can name a song by an ID the list doesn't know), else the
/// page's answer (its own picks after the list). Keeps `pos` at the matched entry; "" when
/// nothing matches.
fn resolve_track(context: &[(String, String)], pos: &mut usize, page_uri: Option<&str>, title: Option<&str>) -> String {
    let page_uri = page_uri.filter(|u| u.starts_with("spotify:track:"));
    // (The nearest copy to where playback was, when it's in the list twice.)
    if let Some(j) = page_uri.and_then(|u| (0..context.len()).filter(|&j| context[j].0 == u).min_by_key(|j| j.abs_diff(*pos))) {
        *pos = j;
        return context[j].0.clone();
    }
    let unlisted = || page_uri.unwrap_or("").to_string();
    let Some(t) = title.map(normalize).filter(|t| !t.is_empty()) else { return unlisted() };
    if context.get(*pos).is_some_and(|(_, ct)| *ct == t) {
        return context[*pos].0.clone();
    }
    // Forward first (next / auto-advance), then backward (previous).
    let found = (*pos + 1..context.len().min(*pos + 30)).chain((pos.saturating_sub(10)..*pos).rev()).find(|&j| context[j].1 == t);
    match found {
        Some(j) => {
            *pos = j;
            context[j].0.clone()
        }
        None => unlisted(),
    }
}

/// [`WebPlayer::resume_point`] from the page's last report (`st`), the last
/// start sent to it, and Liquify's copy of the list it started.
fn resume_from(st: &Value, last_start: Option<&Value>, context: &[(String, String)], ctx_pos: usize, relinked: &std::collections::HashMap<String, String>) -> Option<Resume> {
    let title = st["meta"]["title"].as_str().filter(|t| !t.is_empty())?;
    if st["ad"] == true {
        return None;
    }
    let pos = st["pos"]["position"].as_f64().unwrap_or(0.0);
    // The song's place in the list Liquify last started, while the song
    // playing is one of that list's (by its ID, or its name).
    let own = |u: &str| relinked.get(u).cloned().unwrap_or_else(|| u.to_string());
    let page = st["track_uri"].as_str().map(own);
    let in_list = context.get(ctx_pos).filter(|(u, t)| *t == normalize(title) || page.as_ref() == Some(u)).map(|(u, _)| u.clone());
    let (path, index, uri) = match (last_start, in_list) {
        (Some(s), Some(u)) if s["index"].is_u64() => {
            let path = if s["list"].is_array() { uri_to_path(&u) } else { s["path"].as_str().map(str::to_string) };
            (path, Some(ctx_pos as u64), Some(u))
        }
        // Resumed before and not moved on since: the same place.
        (Some(s), _) if s["cmd"] == "resume" && s["title"].as_str().is_some_and(|t| normalize(t) == normalize(title)) => {
            (s["path"].as_str().map(str::to_string), s["index"].as_u64(), s["uri"].as_str().map(str::to_string))
        }
        _ => {
            let uri = st["track_uri"].as_str().filter(|u| u.starts_with("spotify:track:")).map(str::to_string);
            (uri.as_deref().and_then(uri_to_path), None, uri)
        }
    };
    let linked = uri.as_ref().map(|u| relinked.iter().filter(|(_, own)| *own == u).map(|(l, _)| l.clone()).take(8).collect()).unwrap_or_default();
    let shuffle = if st["smart"] == true { "smart" } else if st["shuffle"] == true { "on" } else { "off" };
    Some(Resume { title: title.to_string(), pos, path, index, uri, linked, shuffle, context: context.to_vec(), relinked: relinked.clone(), ctx_pos })
}

/// Liquify section → web player page.
pub fn page_path(page: &str) -> Option<&'static str> {
    Some(match page {
        "home" => "/",
        "search" => "/search",
        "liked" => "/collection/tracks",
        "albums" => "/collection/albums",
        "artists" => "/collection/artists",
        "playlists" => "/collection/playlists",
        _ => return None,
    })
}

#[cfg(not(target_os = "android"))]
fn descends_from(mut pid: u32, root: u32) -> bool {
    for _ in 0..16 {
        if pid == root {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
        // ppid is the 2nd field after the parenthesised comm.
        let Some(after) = stat.rfind(')').map(|i| &stat[i + 2..]) else { return false };
        let Some(ppid) = after.split_whitespace().nth(1).and_then(|p| p.parse().ok()) else { return false };
        if ppid <= 1 {
            return false;
        }
        pid = ppid;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_paths() {
        assert_eq!(uri_to_path("spotify:album:4aawyAB9vmqN3uQ7FjRGTy").as_deref(), Some("/album/4aawyAB9vmqN3uQ7FjRGTy"));
        assert_eq!(uri_to_path("spotify:track:4uLU6hMCjMI75M1A2tKUQC").as_deref(), Some("/track/4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(uri_to_path("spotify:user:abc:collection").as_deref(), Some("/collection/tracks"));
        assert_eq!(uri_to_path("spotify:album:../../etc"), None);
        assert_eq!(uri_to_path("spotify:ad:4uLU6hMCjMI75M1A2tKUQC"), None);
        assert_eq!(uri_to_path("https://evil"), None);
    }

    #[test]
    fn pages() {
        assert_eq!(page_path("liked"), Some("/collection/tracks"));
        assert_eq!(page_path("home"), Some("/"));
        assert_eq!(page_path("../x"), None);
    }

    #[test]
    fn load_choice() {
        assert_eq!(uri_for_load(&json!({"context_uri": "spotify:album:A", "offset_uri": "spotify:track:T"})).as_deref(), Some("spotify:track:T"));
        assert_eq!(uri_for_load(&json!({"uris": ["a", "b"], "offset_index": 1})).as_deref(), Some("b"));
        assert_eq!(uri_for_load(&json!({"context_uri": "spotify:playlist:P"})).as_deref(), Some("spotify:playlist:P"));
    }

    #[test]
    fn a_resume_point_names_the_song_its_list_row_and_where_it_was() {
        let t = |n: &str| format!("spotify:track:{n:x<22}");
        let ctx = vec![(t("A"), normalize("One")), (t("B"), normalize("Two")), (t("C"), normalize("Three"))];
        let relinked: std::collections::HashMap<String, String> = [(t("L"), t("B"))].into_iter().collect();
        let st = |title: &str, pos: f64| json!({"type": "state", "playback": "paused", "meta": {"title": title}, "pos": {"position": pos, "duration": 200.0}, "ad": false, "track_uri": null});
        let open = json!({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": true, "index": 0});
        // Moved on to the second song of the list started at its first.
        let r = resume_from(&st("Two", 83.5), Some(&open), &ctx, 1, &relinked).unwrap();
        assert_eq!((r.title.as_str(), r.pos, r.path.as_deref(), r.index, r.uri.clone()), ("Two", 83.5, Some("/playlist/PPPPPPPPPPPPPPPPPPPPPP"), Some(1), Some(t("B"))));
        assert_eq!(r.linked, vec![t("L")]);
        // A song that isn't the list's (Spotify's autoplay after its end): no row.
        let r = resume_from(&st("Elsewhere", 10.0), Some(&open), &ctx, 1, &relinked).unwrap();
        assert_eq!((r.path, r.index, r.uri), (None, None, None));
        // Resumed once and still on that song: the same place again.
        let res = json!({"cmd": "resume", "title": "Two", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "index": 1, "uri": t("B")});
        let r = resume_from(&st("Two", 90.0), Some(&res), &[], 0, &Default::default()).unwrap();
        assert_eq!((r.index, r.uri.clone(), r.pos), (Some(1), Some(t("B")), 90.0));
        // Nothing loaded, or an ad: nothing to resume.
        assert!(resume_from(&json!({"type": "state", "meta": null}), Some(&open), &ctx, 0, &relinked).is_none());
        let mut ad = st("Brand X", 3.0);
        ad["ad"] = json!(true);
        assert!(resume_from(&ad, Some(&open), &ctx, 0, &relinked).is_none());
        // A seek while stopped moves the place.
        let mut r = resume_from(&st("One", 5.0), Some(&open), &ctx, 0, &relinked).unwrap();
        r.seek(42_000);
        assert_eq!(r.pos, 42.0);
    }

    #[test]
    fn maps_media_session_state() {
        let st = json!({"type": "state", "playback": "playing",
            "meta": {"title": "Song", "artist": "Artist", "album": "Album",
                     "artwork": [{"src": "https://i.scdn.co/s", "sizes": "64x64"}, {"src": "https://i.scdn.co/l", "sizes": "640x640"}]},
            "pos": {"duration": 200.5, "position": 12.25, "rate": 1, "at": 1000}});
        let p = state_to_playback(&st, 40, "spotify:track:T");
        assert_eq!(p["status"], "playing");
        assert_eq!(p["item"]["decorations"]["identity"]["name"], "Song");
        assert_eq!(p["item"]["decorations"]["visual_identity"]["cover"][0]["url"], "https://i.scdn.co/l");
        assert_eq!(p["item"]["decorations"]["playback"]["duration_ms"], 200500);
        assert_eq!(p["position"]["position_ms"], 12250);
        assert_eq!(p["position"]["timestamp_ms"], 1000);
        assert_eq!(p["volume"], 40);
        assert_eq!(p["item"]["uri"], "spotify:track:T");
        assert_eq!(p["controls"], json!({"next": true, "prev": true, "seek": true}));
        let idle = state_to_playback(&json!({"type": "state", "playback": "none", "meta": null}), 100, "");
        assert_eq!(idle["status"], "idle");
        // An ad: no track URI, labelled, and Spotify's disabled controls pass through.
        let ad = json!({"type": "state", "playback": "playing", "ad": true, "meta": {"title": "Brand", "artist": "", "album": ""},
            "controls": {"next": false, "prev": false, "seek": false}, "pos": {"duration": 30, "position": 3}});
        let a = state_to_playback(&ad, 50, "spotify:track:T");
        assert_eq!(a["ad"], true);
        assert_eq!(a["item"]["uri"], "");
        assert_eq!(a["item"]["decorations"]["creators"][0]["entity"]["decorations"]["identity"]["name"], "Advertisement");
        assert_eq!(a["controls"]["next"], false);
        // Shuffle and repeat as the bridge reads them from the player's buttons.
        let sr = state_to_playback(&json!({"type": "state", "playback": "paused", "shuffle": true, "repeat": "one"}), 50, "");
        assert_eq!(sr["options"]["shuffle"], true);
        assert_eq!(sr["options"]["repeat"], "track");
        let all = state_to_playback(&json!({"type": "state", "repeat": "all"}), 50, "");
        assert_eq!((all["options"]["shuffle"].clone(), all["options"]["repeat"].clone()), (json!(false), json!("context")));
    }

    #[test]
    fn loads_start_inside_their_list() {
        let t = "spotify:track:4uLU6hMCjMI75M1A2tKUQC";
        let pl = "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M";
        assert_eq!(load_target(&json!({"context_uri": pl, "offset_uri": t, "offset_index": 7})), Some(("/playlist/37i9dQZF1DXcBWIGoYBM5M".into(), Some(7), Some(t.into()))));
        // Albums: the clicked row (no playlist position).
        assert_eq!(load_target(&json!({"context_uri": "spotify:album:4aawyAB9vmqN3uQ7FjRGTy", "offset_uri": t, "row_index": 3})).unwrap().1, Some(3));
        assert_eq!(load_target(&json!({"context_uri": "spotify:user:me:collection", "offset_uri": t, "row_index": 0})).unwrap().0, "/collection/tracks");
        // No usable context: the track's own page.
        assert_eq!(load_target(&json!({"uris": [t], "offset_index": 0})), Some(("/track/4uLU6hMCjMI75M1A2tKUQC".into(), None, None)));
        assert_eq!(load_target(&json!({"context_uri": "spotify:artist:0OdUWJ0sBjDrqHygGUXeCF", "offset_uri": t})).unwrap().0, "/track/4uLU6hMCjMI75M1A2tKUQC");
    }

    #[test]
    fn a_list_without_a_name_goes_along_as_its_songs() {
        let t = |i: usize| (format!("spotify:track:{i}"), String::new());
        let mut l: Vec<_> = (0..900).map(t).collect();
        let (songs, at) = song_list(&l, 700).unwrap();
        assert_eq!((songs[at], at, songs.len()), ("spotify:track:700", 50, 250));
        l[1].0 = "spotify:episode:e".into();
        let (songs, at) = song_list(&l, 5).unwrap();
        assert_eq!((songs[at], songs.len()), ("spotify:track:5", 500), "an episode before it isn't one of them");
        assert!(song_list(&l, 1).is_none() && song_list(&l[..1], 0).is_none() && song_list(&l, 900).is_none());
    }

    #[test]
    fn names_the_track_playing() {
        let mut ctx: Vec<(String, String)> = [("a", "Song A"), ("b", "Song B"), ("c", "Song C"), ("b2", "Song B")].iter().map(|(u, t)| (format!("spotify:track:{u}"), normalize(t))).collect();
        let mut pos = 0;
        assert_eq!(resolve_track(&ctx, &mut pos, None, Some("Song A")), "spotify:track:a");
        // next → B (forward search), then C
        assert_eq!(resolve_track(&ctx, &mut pos, None, Some("song b")), "spotify:track:b");
        assert_eq!(pos, 1);
        assert_eq!(resolve_track(&ctx, &mut pos, None, Some("Song C")), "spotify:track:c");
        // a repeated title later in the list is the next one, not the first
        assert_eq!(resolve_track(&ctx, &mut pos, None, Some("Song B")), "spotify:track:b2");
        // the page's own answer wins; unknown titles give nothing
        assert_eq!(resolve_track(&ctx, &mut pos, Some("spotify:track:a"), Some("x")), "spotify:track:a");
        assert_eq!(pos, 0);
        assert_eq!(resolve_track(&ctx, &mut pos, None, Some("Something else")), "");
        // Its own pick after the list has an ID too; a song of the list under an ID the list
        // doesn't know is found by its name.
        assert_eq!(resolve_track(&ctx, &mut pos, Some("spotify:track:other"), Some("Something else")), "spotify:track:other");
        assert_eq!((resolve_track(&ctx, &mut pos, Some("spotify:track:relinked"), Some("Song B")), pos), ("spotify:track:b".into(), 1));
    }

    #[test]
    fn process_ancestry() {
        let me = std::process::id();
        assert!(descends_from(me, me));
        assert!(!descends_from(me, 999_999));
    }
}
