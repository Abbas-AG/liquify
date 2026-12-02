//! Playback: one controller in front of three engines.
//!
//! * [`local`]: local files (rodio/Symphonia), with [`queue`] for order.
//! * [`spotify_engine`]: Spotify Premium in-process via librespot, or on the
//!   Free plan Spotify's own web player ([`webplayer`]).
//!
//! The controller publishes a [`NowPlaying`] snapshot through a
//! `tokio::sync::watch` channel (UI, MPRIS and notifications subscribe) and
//! side-band [`Notice`]s (errors, engine status, window requests).

pub mod dsp;
pub mod effects;
pub mod local;
pub mod queue;
#[cfg(target_os = "android")]
pub mod android_sink;
pub mod spotify_engine;
pub mod webplayer;
pub mod widevine;

use crate::core::config;
use crate::core::library::Library;
use crate::core::model::{Art, Track};
use anyhow::{Result, anyhow};
use local::{LocalAudio, LocalEvent};
use parking_lot::Mutex;
pub use queue::Repeat;
use queue::Queue;
use serde_json::{Value, json};
use spotify_engine::{Engine, EngineEvent, EngineStatus};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    None,
    Local,
    Spotify,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    pub source: Source,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art: Art,
    /// Local path or Spotify URI of the track.
    pub target: String,
    pub album_uri: String,
    pub artist_uri: String,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub position_at: Instant,
    pub playing: bool,
    pub buffering: bool,
    pub volume: u8,
    pub shuffle: bool,
    /// Smart Shuffle: shuffle with recommended songs mixed in.
    pub smart: bool,
    /// Whether the list playing allows Smart Shuffle (Spotify decides for
    /// its lists; read from its player once shuffle is on), when known.
    pub smart_ok: Option<bool>,
    /// The song playing is one Smart Shuffle added (local music).
    pub pick: bool,
    pub repeat: Repeat,
    pub quality: String,
    /// Shuffle/repeat/queue editing are controlled by Liquify (false on
    /// Spotify Free, whose player doesn't offer them to other apps).
    pub full_control: bool,
    /// Spotify Free: an advertisement is playing.
    pub ad: bool,
    /// Controls Spotify currently allows (Free: none during an ad, and
    /// whatever its skip rules say).
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self {
            source: Source::None,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            art: Art::None,
            target: String::new(),
            album_uri: String::new(),
            artist_uri: String::new(),
            duration_ms: 0,
            position_ms: 0,
            position_at: Instant::now(),
            playing: false,
            buffering: false,
            volume: 70,
            shuffle: false,
            smart: false,
            smart_ok: None,
            pick: false,
            repeat: Repeat::Off,
            quality: String::new(),
            full_control: true,
            ad: false,
            can_next: true,
            can_prev: true,
            can_seek: true,
        }
    }
}

impl NowPlaying {
    pub fn active(&self) -> bool {
        self.source != Source::None && !self.title.is_empty()
    }
    /// Interpolated position.
    pub fn position_now(&self) -> u64 {
        let p = if self.playing && !self.buffering { self.position_ms + self.position_at.elapsed().as_millis() as u64 } else { self.position_ms };
        if self.duration_ms > 0 { p.min(self.duration_ms) } else { p }
    }
}

#[derive(Debug, Clone)]
pub enum Notice {
    Error(String),
    /// Something to tell the listener that isn't an error.
    Info(String),
    /// Spotify's web player took over from librespot (with why, to say):
    /// if it isn't signed in, its sign-in comes next.
    PlayerTakesOver(Option<String>),
    Engine(EngineStatus),
    ShowWindow,
    /// The queue changed (refresh an open queue view).
    QueueChanged,
    /// A new track started (for history, lyrics, notifications), with what
    /// plays now: the notice and the now-playing state travel separately,
    /// and the notification read the UI's copy before it had the new song.
    TrackStarted(Box<NowPlaying>),
}

enum Ev {
    Local(LocalEvent),
    Engine(EngineEvent),
}

struct Inner {
    queue: Queue,
    np: NowPlaying,
    /// Spotify Free: the list playback was started from, for "Up next".
    web_list: Vec<Track>,
    /// The listener switched from Spotify to local music (see [`Superseded`]).
    superseded: Option<Superseded>,
    /// A Spotify start shown before Spotify confirms it (title, until
    /// when): reports still about the previous song don't undo it meanwhile.
    pending_start: Option<(String, Instant)>,
}

/// How long the clicked song is shown on trust before Spotify must confirm it.
const PENDING_START: std::time::Duration = std::time::Duration::from_secs(8);
/// The same for play when Spotify's player first starts again (it was
/// stopped while idle): its page boots before the song goes on.
const PENDING_WAKE: std::time::Duration = std::time::Duration::from_secs(16);

/// How long after a switch from Spotify to local music a Spotify start
/// counts as the late start of the abandoned request. Spotify's web player
/// can take several seconds to start a row (longer while it launches).
const SUPERSEDE_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);

/// A switch from Spotify to local music. Spotify may still start what it
/// was asked to play before the switch (its player starts rows
/// asynchronously); that late start must not take over from the newer
/// choice, while a real Spotify start later on (Spotify Connect from a
/// phone, a media key) still does.
#[derive(Debug, Clone, Copy)]
struct Superseded {
    at: Instant,
    /// Liquify paused the late start again and waits for Spotify to confirm.
    repaused: bool,
}

/// What a "Spotify is playing" report means.
#[derive(Debug, PartialEq, Eq)]
enum SpotifyStart {
    /// Spotify is the current source: follow it.
    Follow,
    /// Spotify started while something else was chosen: Spotify wins.
    TakeOver,
    /// The abandoned request started late: pause it (once) and keep local music.
    PauseLate,
    /// More reports of that late start before Spotify confirms the pause.
    IgnoreLate,
}

fn classify_spotify_start(source: Source, superseded: Option<Superseded>) -> SpotifyStart {
    match (source, superseded) {
        (Source::Spotify, _) => SpotifyStart::Follow,
        (Source::Local, Some(s)) if s.at.elapsed() < SUPERSEDE_WINDOW => {
            if s.repaused {
                SpotifyStart::IgnoreLate
            } else {
                SpotifyStart::PauseLate
            }
        }
        _ => SpotifyStart::TakeOver,
    }
}

#[derive(Clone)]
pub struct Player {
    pub engine: Engine,
    pub effects: effects::Effects,
    local: LocalAudio,
    inner: Arc<Mutex<Inner>>,
    np_tx: Arc<watch::Sender<NowPlaying>>,
    notice_tx: mpsc::UnboundedSender<Notice>,
    library: Arc<Mutex<Library>>,
}

/// librespot/web-player "entity" (see `spotify_engine::item_entity`) → fields.
pub fn entity_fields(item: &Value) -> Option<(String, String, String, Art, String, String, String, u64)> {
    let d = &item["decorations"];
    let title = d["identity"]["name"].as_str()?.to_string();
    if title.is_empty() {
        return None;
    }
    let creators = d["creators"].as_array().cloned().unwrap_or_default();
    let artist = creators
        .iter()
        .filter_map(|c| c["entity"]["decorations"]["identity"]["name"].as_str())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let artist_uri = creators.first().and_then(|c| c["entity"]["uri"].as_str()).unwrap_or("").to_string();
    let album = d["parent"]["entity"]["decorations"]["identity"]["name"].as_str().unwrap_or("").to_string();
    let album_uri = d["parent"]["entity"]["uri"].as_str().unwrap_or("").to_string();
    let art = d["visual_identity"]["cover"][0]["url"].as_str().filter(|u| u.starts_with("https://")).map(|u| Art::Url(u.into())).unwrap_or_default();
    let duration = d["playback"]["duration_ms"].as_u64().unwrap_or(0);
    let uri = item["uri"].as_str().unwrap_or("").to_string();
    Some((title, artist, album, art, uri, album_uri, artist_uri, duration))
}

impl Player {
    /// Must be called inside the tokio runtime.
    pub fn new(library: Arc<Mutex<Library>>) -> (Self, watch::Receiver<NowPlaying>, mpsc::UnboundedReceiver<Notice>) {
        let settings = config::load_settings();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Ev>();
        let (notice_tx, notice_rx) = mpsc::unbounded_channel();
        // Android: the slider is the phone's media volume, and local files play at full
        // level under it (else the two would multiply).
        let local_volume = if cfg!(target_os = "android") { 100 } else { settings.local_volume };
        let np = NowPlaying { volume: local_volume, ..Default::default() };
        let (np_tx, np_rx) = watch::channel(np.clone());

        let tx = ev_tx.clone();
        // With effects on, local files play into the effects chain.
        let device = if settings.effects.enabled && !dsp::IN_APP_EFFECTS { effects::SINK.to_string() } else { settings.output_device.clone() };
        let local = LocalAudio::new(Arc::new(move |e| drop(tx.send(Ev::Local(e)))), local_volume, device, settings.match_sample_rate);
        let fx = effects::Effects::new();
        dsp::set_effects(&settings.effects);
        if settings.effects.enabled && !dsp::IN_APP_EFFECTS {
            let (fx, s, out) = (fx.clone(), settings.effects.clone(), settings.output_device.clone());
            tokio::task::spawn_blocking(move || {
                if let Err(e) = fx.apply(&s, &out) {
                    log::warn!("effects: {e:#}");
                }
            });
        }
        let tx = ev_tx.clone();
        let engine = Engine::new(Arc::new(move |e| drop(tx.send(Ev::Engine(e)))));
        engine.spawn_idle_reaper(|| config::load_settings().webplayer_idle_minutes);

        let p = Self {
            engine,
            effects: fx,
            local,
            inner: Arc::new(Mutex::new(Inner { queue: Queue::default(), np, web_list: vec![], superseded: None, pending_start: None })),
            np_tx: Arc::new(np_tx),
            notice_tx,
            library,
        };
        let me = p.clone();
        tokio::spawn(async move {
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    Ev::Local(e) => me.on_local(e),
                    Ev::Engine(e) => me.on_engine(e),
                }
            }
        });
        (p, np_rx, notice_rx)
    }

    pub fn now(&self) -> NowPlaying {
        self.inner.lock().np.clone()
    }

    fn publish(&self) {
        let np = self.inner.lock().np.clone();
        self.np_tx.send_if_modified(|cur| {
            if *cur != np {
                *cur = np;
                true
            } else {
                false
            }
        });
    }

    fn notice(&self, n: Notice) {
        let _ = self.notice_tx.send(n);
    }

    fn record_history(&self, source: &str, np: &NowPlaying) {
        let lib = self.library.clone();
        let (s, t, a, al, tg) = (source.to_string(), np.title.clone(), np.artist.clone(), np.album.clone(), np.target.clone());
        tokio::task::spawn_blocking(move || {
            if let Err(e) = lib.lock().history_add(&s, &t, &a, &al, &tg) {
                log::warn!("history: {e}");
            }
        });
    }

    // ------------------------------------------------------------ events

    fn on_local(&self, e: LocalEvent) {
        let mut started = false;
        {
            let mut g = self.inner.lock();
            let inner = &mut *g;
            // Local audio reports in order on its own thread, so a track
            // loaded just before a switch to Spotify still reports Started
            // after the switch: anything from local audio while Spotify is
            // the source is stale (nothing loads local music without making
            // it the source first).
            let current = match inner.np.source {
                Source::Local => true,
                Source::None => matches!(e, LocalEvent::Started { .. }),
                Source::Spotify => false,
            };
            if !current {
                return;
            }
            match e {
                LocalEvent::Started { path, duration_ms, gapless } => {
                    if gapless {
                        inner.queue.next(true);
                    }
                    let t = inner.queue.current().cloned().filter(|t| *&t.path == path).unwrap_or_else(|| Track {
                        title: path.file_stem().unwrap_or_default().to_string_lossy().into(),
                        path: path.to_string_lossy().into(),
                        ..Default::default()
                    });
                    let np = &mut inner.np;
                    np.source = Source::Local;
                    np.title = t.title.clone();
                    np.artist = t.artist_names();
                    np.album = t.album.clone();
                    np.art = Art::File(t.path.clone());
                    np.target = t.path.clone();
                    np.album_uri = t.album_id.clone(); // local album key
                    np.artist_uri = String::new();
                    np.duration_ms = if duration_ms > 0 { duration_ms } else { t.duration_ms };
                    np.position_ms = 0;
                    np.position_at = Instant::now();
                    np.quality = t.quality.clone();
                    np.full_control = true;
                    np.shuffle = inner.queue.shuffle;
                    np.smart = inner.queue.smart;
                    np.smart_ok = Some(true);
                    np.pick = inner.queue.is_pick(&t);
                    np.repeat = inner.queue.repeat;
                    let next = inner.queue.peek_next().map(|t| PathBuf::from(&t.path));
                    self.local.set_next(next);
                    started = true;
                }
                LocalEvent::Playing(p) => {
                    let np = &mut inner.np;
                    np.position_ms = np.position_now();
                    np.position_at = Instant::now();
                    np.playing = p;
                    np.buffering = false;
                }
                LocalEvent::Position(ms) => {
                    inner.np.position_ms = ms;
                    inner.np.position_at = Instant::now();
                }
                LocalEvent::Ended => {
                    let next = inner.queue.next(true).cloned();
                    match next {
                        Some(t) => self.local.load(PathBuf::from(&t.path), 0, true),
                        None => {
                            inner.np.playing = false;
                            inner.np.position_ms = inner.np.duration_ms;
                        }
                    }
                }
                LocalEvent::Error(msg) => {
                    drop(g);
                    self.notice(Notice::Error(msg));
                    return;
                }
            }
        }
        if started {
            let np = self.now();
            self.record_history("local", &np);
            self.publish();
            self.notice(Notice::TrackStarted(Box::new(np)));
            self.notice(Notice::QueueChanged);
            return;
        }
        self.publish();
    }

    fn on_engine(&self, e: EngineEvent) {
        match e {
            EngineEvent::Status(st) => {
                let web = st.backend == "webplayer";
                {
                    let mut g = self.inner.lock();
                    if g.np.source == Source::Spotify {
                        g.np.full_control = !web;
                    }
                }
                self.notice(Notice::Engine(st));
                self.publish();
            }
            EngineEvent::ShowLiquify => self.notice(Notice::ShowWindow),
            EngineEvent::Json(v) => self.on_engine_json(&v),
        }
    }

    fn on_engine_json(&self, v: &Value) {
        let kind = v["type"].as_str().unwrap_or("");
        log::debug!("engine event {kind} status={} source={:?}", v["status"], self.inner.lock().np.source);
        if kind == "takeover" {
            self.notice(Notice::PlayerTakesOver(v["message"].as_str().map(str::to_string)));
            return;
        }
        if kind == "notice" {
            if let Some(m) = v["message"].as_str() {
                self.notice(Notice::Info(m.to_string()));
            }
            return;
        }
        if kind == "error" {
            if let Some(m) = v["message"].as_str() {
                let mut g = self.inner.lock();
                // A start that failed doesn't stay shown as playing.
                if g.pending_start.take().is_some() && g.np.source == Source::Spotify {
                    g.np.playing = false;
                    g.np.buffering = false;
                    drop(g);
                    self.publish();
                    g = self.inner.lock();
                }
                if g.np.source == Source::Local && g.superseded.is_some_and(|s| s.at.elapsed() < SUPERSEDE_WINDOW) {
                    // About the Spotify request the listener left for local music.
                    log::debug!("ignoring Spotify error after the switch to local music: {m}");
                } else {
                    drop(g);
                    self.notice(Notice::Error(m.to_string()));
                }
            }
            return;
        }
        let mut started = false;
        {
            let mut g = self.inner.lock();
            let status = match kind {
                "playback_state" | "playback_changed" => v["status"].as_str(),
                _ => None,
            };
            if matches!(status, Some("playing") | Some("buffering")) {
                match classify_spotify_start(g.np.source, g.superseded) {
                    SpotifyStart::Follow => {}
                    // Spotify started playing while something else was
                    // active, e.g. from a phone via Spotify Connect.
                    SpotifyStart::TakeOver => {
                        if g.np.source == Source::Local {
                            self.local.stop();
                        }
                        g.np.source = Source::Spotify;
                        g.superseded = None;
                    }
                    SpotifyStart::PauseLate => {
                        if let Some(s) = g.superseded.as_mut() {
                            s.repaused = true;
                        }
                        drop(g);
                        log::info!("Spotify started what it was asked for before the switch to local music; pausing it");
                        let engine = self.engine.clone();
                        tokio::spawn(async move {
                            if let Err(e) = engine.send(json!({"command": "pause"})).await {
                                log::warn!("pausing the late Spotify start: {e:#}");
                            }
                        });
                        return;
                    }
                    SpotifyStart::IgnoreLate => return,
                }
            }
            if g.np.source != Source::Spotify {
                // Spotify confirmed the pause of a late start: a start from
                // now on is a new one.
                if matches!(status, Some("paused") | Some("idle")) && g.superseded.is_some_and(|s| s.repaused) {
                    g.superseded = None;
                }
                return;
            }
            let web = self.engine.is_webplayer();
            // The clicked song is already shown: a report still about the
            // previous one (Spotify hasn't switched yet) is skipped.
            if kind == "playback_state"
                && let Some((want, until)) = g.pending_start.as_ref()
            {
                let title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
                // The clicked song shown paused is still the state before
                // the start when it was the song loaded (Spotify resumes it
                // a few seconds later, seen live after a session restore).
                let same = !title.is_empty() && normalize_title(title) == normalize_title(want);
                if Instant::now() > *until || v["ad"] == true || (same && v["status"] == "playing") {
                    g.pending_start = None;
                } else {
                    return;
                }
            }
            let np = &mut g.np;
            np.full_control = !web;
            let apply_item = |item: &Value, np: &mut NowPlaying| {
                if let Some((title, artist, album, art, uri, album_uri, artist_uri, dur)) = entity_fields(item) {
                    let changed = np.title != title || np.target != uri;
                    np.title = title;
                    np.artist = artist;
                    np.album = album;
                    if !art.is_none() {
                        np.art = art;
                    }
                    // Spotify Free names the track when it can; an unknown one
                    // must not keep the previous track's identity.
                    if !uri.is_empty() || web {
                        np.target = uri;
                    }
                    if !album_uri.is_empty() {
                        np.album_uri = album_uri;
                    }
                    np.artist_uri = artist_uri;
                    np.duration_ms = dur;
                    np.quality = if web {
                        if config::load_settings().last_tier == "premium" { "Spotify Premium".into() } else { "Spotify Free".into() }
                    } else {
                        format!("Spotify · {} kbps Ogg Vorbis", config::load_settings().bitrate)
                    };
                    changed
                } else {
                    false
                }
            };
            let set_status = |s: &str, np: &mut NowPlaying| {
                np.position_ms = np.position_now();
                np.position_at = Instant::now();
                np.playing = matches!(s, "playing" | "buffering");
                np.buffering = s == "buffering";
            };
            let set_pos = |p: &Value, np: &mut NowPlaying| {
                if let Some(ms) = p["position_ms"].as_u64() {
                    let ts = p["timestamp_ms"].as_u64().unwrap_or(0);
                    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
                    let age = now_ms.saturating_sub(ts).min(5_000);
                    np.position_ms = ms;
                    np.position_at = Instant::now() - std::time::Duration::from_millis(if p["speed"].as_f64().unwrap_or(0.0) > 0.0 { age } else { 0 });
                }
            };
            match kind {
                "playback_state" => {
                    if v["item"].is_null() {
                        if v["status"] == "idle" {
                            np.playing = false;
                        }
                    } else {
                        started |= apply_item(&v["item"], np);
                    }
                    set_status(v["status"].as_str().unwrap_or("idle"), np);
                    set_pos(&v["position"], np);
                    // Android: the slider is the phone's media volume (volume_from_system);
                    // the player's own figure (Liquify's old level, 100) isn't. It used to
                    // put the slider at full every few seconds, at each report.
                    if let Some(vol) = v["volume"].as_u64().filter(|_| !cfg!(target_os = "android")) {
                        np.volume = vol.min(100) as u8;
                    }
                    // Free: read from the player's own buttons by the bridge.
                    np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(np.shuffle);
                    np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                    if !web {
                        np.smart_ok = Some(false); // librespot has no Smart Shuffle
                    } else if let Some(ok) = v["options"]["smart_ok"].as_bool() {
                        np.smart_ok = Some(ok);
                    }
                    np.pick = false;
                    np.repeat = repeat_of(v["options"]["repeat"].as_str());
                    // Spotify Free: ads, and the controls Spotify allows right now.
                    np.ad = web && v["ad"].as_bool().unwrap_or(false);
                    let allowed = |k: &str| !web || v["controls"][k].as_bool().unwrap_or(true);
                    np.can_next = allowed("next");
                    np.can_prev = allowed("prev");
                    np.can_seek = allowed("seek");
                }
                "track_changed" => started |= apply_item(&v["item"], np),
                "playback_changed" => set_status(v["status"].as_str().unwrap_or("idle"), np),
                "position_sync" => set_pos(&v["position"], np),
                "volume_changed" => {
                    if let Some(vol) = v["volume"].as_u64().filter(|_| !cfg!(target_os = "android")) {
                        np.volume = vol.min(100) as u8;
                    }
                }
                "options_changed" => {
                    np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(false);
                    np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                    np.repeat = repeat_of(v["options"]["repeat"].as_str());
                }
                _ => {}
            }
        }
        if started {
            let np = self.now();
            // Ads aren't plays: they stay out of Recently played.
            if !np.ad {
                self.record_history("spotify", &np);
            }
            self.publish();
            self.notice(Notice::TrackStarted(Box::new(np)));
            self.notice(Notice::QueueChanged);
            return;
        }
        self.publish();
    }

    // ------------------------------------------------------------ commands

    fn source(&self) -> Source {
        self.inner.lock().np.source
    }

    async fn engine_cmd(&self, cmd: Value) -> Result<()> {
        self.engine.send(cmd).await
    }

    /// A command that starts something: when it's refused (Spotify's player
    /// signed out, say), the song shown at once as starting goes back to
    /// paused, instead of looking like it plays while nothing does.
    async fn start_cmd(&self, cmd: Value) -> Result<()> {
        let r = self.engine.send(cmd).await;
        if r.is_err() {
            {
                let mut g = self.inner.lock();
                g.pending_start = None;
                if g.np.source == Source::Spotify {
                    g.np.playing = false;
                    g.np.buffering = false;
                }
            }
            self.publish();
        }
        r
    }

    /// Play `tracks` starting at `index`. Local tracks use Liquify's queue;
    /// Spotify tracks play in `context_uri` (album/playlist) when given.
    pub async fn play_list(&self, tracks: Vec<Track>, index: usize, context_uri: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("nothing to play"))?;
        if t.is_local() {
            let from_spotify = self.source() == Source::Spotify;
            if from_spotify {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
            }
            {
                let mut g = self.inner.lock();
                if from_spotify {
                    g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
                }
                let shuffle = g.queue.shuffle;
                let repeat = g.queue.repeat;
                g.queue.set(tracks, index);
                g.queue.shuffle = false;
                g.queue.set_shuffle(shuffle);
                g.queue.repeat = repeat;
                g.np.source = Source::Local;
                g.np.playing = true;
                g.np.buffering = true;
            }
            self.local.volume(self.inner.lock().np.volume);
            self.local.load(PathBuf::from(&t.path), 0, true);
            self.notice(Notice::QueueChanged);
            self.publish();
            // Smart Shuffle stays on for the new list, with picks for it.
            if self.inner.lock().queue.smart {
                let me = self.clone();
                tokio::spawn(async move {
                    let picks = me.local_picks().await;
                    me.apply_local_smart(true, picks);
                });
            }
            return Ok(());
        }
        if !t.playable {
            return Err(anyhow!("“{}” isn't available in your country", t.title));
        }
        self.begin_spotify();
        let web = self.engine.is_webplayer();
        // What Spotify will play from here on (either engine): it skips local files and
        // songs that aren't available here. The queue shows it (no Web API call).
        self.inner.lock().web_list = tracks.iter().filter(|t| !t.is_local() && t.playable).cloned().collect();
        // Show the clicked song at once (Spotify takes a moment to start it).
        // A player that boots first: Spotify's page needs seconds before it starts anything.
        let wait = if self.engine.web_cold() { PENDING_WAKE } else { PENDING_START };
        self.show_now(&t, wait);
        let mut cmd = match context_uri.filter(|c| !c.is_empty()) {
            // In a playlist the row's position identifies it exactly (the
            // same song can appear twice); the URI stays for players that
            // can only open a song.
            Some(ctx) => match t.position.filter(|_| ctx.starts_with("spotify:playlist:")) {
                Some(pos) => json!({"command": "load", "context_uri": ctx, "offset_uri": t.uri, "offset_index": pos}),
                None => json!({"command": "load", "context_uri": ctx, "offset_uri": t.uri}),
            },
            None => {
                let uris: Vec<&str> = tracks.iter().filter(|t| !t.is_local() && t.playable).map(|t| t.uri.as_str()).take(200).collect();
                let idx = uris.iter().position(|u| *u == t.uri).unwrap_or(0);
                json!({"command": "load", "uris": uris, "offset_index": idx})
            }
        };
        if web {
            // Spotify's player starts the list at the clicked row and names
            // each track as it plays from this list. A song Spotify relinks
            // (not available here; another version is) shows and plays under
            // the other version's ID: those count as the same song.
            cmd["row_index"] = json!(index);
            if !t.linked.is_empty() {
                cmd["offset_linked"] = json!(t.linked);
            }
            // Where the clicked song is in that list (rows before it that
            // Spotify skips don't count).
            cmd["context_pos"] = json!(tracks[..index].iter().filter(|t| !t.is_local() && t.playable).count());
            cmd["context_tracks"] = Value::Array(
                tracks
                    .iter()
                    .filter(|t| !t.is_local() && t.playable)
                    .take(5000)
                    .map(|t| if t.linked.is_empty() { json!({"uri": t.uri, "title": t.title}) } else { json!({"uri": t.uri, "title": t.title, "linked": t.linked}) })
                    .collect(),
            );
        }
        self.start_cmd(cmd).await
    }

    /// The songs either side of the one playing, as a swipe reaches them: (previous,
    /// next). Local files: the queue's own order. Spotify: the list playback was started
    /// from, while Spotify doesn't shuffle (its shuffled order isn't known here).
    pub fn neighbors(&self) -> (Option<Track>, Option<Track>) {
        let g = self.inner.lock();
        match g.np.source {
            Source::Local => (g.queue.peek_prev().cloned(), g.queue.peek_next().cloned()),
            Source::Spotify if !g.np.shuffle && !g.np.ad => {
                let Some(i) = g.web_list.iter().position(|t| !g.np.target.is_empty() && t.uri == g.np.target) else { return (None, None) };
                (i.checked_sub(1).and_then(|p| g.web_list.get(p)).cloned(), g.web_list.get(i + 1).cloned())
            }
            _ => (None, None),
        }
    }

    /// Shows `t` as playing at once (Spotify takes a moment to start it); the player's
    /// reports are held back until it says `t` plays, or `wait` passes.
    fn show_now(&self, t: &Track, wait: std::time::Duration) {
        {
            let mut g = self.inner.lock();
            let np = &mut g.np;
            np.title = t.title.clone();
            np.artist = t.artist_names();
            np.album = t.album.clone();
            // The list's thumbnail, as the sharp rendition Now Playing needs.
            match &t.art {
                Art::Url(u) => np.art = Art::Url(crate::core::model::sharper_url(u, 640)),
                Art::None => {}
                a => np.art = a.clone(),
            }
            np.target = t.uri.clone();
            np.album_uri = t.album_uri.clone();
            np.artist_uri = t.artists.first().map(|(_, id)| format!("spotify:artist:{id}")).filter(|u| u.len() > 15).unwrap_or_default();
            np.duration_ms = t.duration_ms;
            np.position_ms = 0;
            np.position_at = Instant::now();
            np.playing = true;
            np.buffering = true;
            np.ad = false;
            g.pending_start = Some((t.title.clone(), Instant::now() + wait));
        }
        self.publish();
    }

    /// A swipe on the playing song: on to the next (`dir` > 0) or the previous one. The
    /// song the swipe showed plays (shown at once), and back always goes to the previous
    /// song: a swipe never just restarts the current one, as the Previous button does.
    pub async fn swipe(&self, dir: i32) -> Result<()> {
        if self.source() == Source::Local {
            if dir > 0 {
                return self.next().await;
            }
            let prev = self.inner.lock().queue.prev().cloned();
            if let Some(t) = prev {
                self.local.load(PathBuf::from(&t.path), 0, true);
            }
            return Ok(());
        }
        if self.source() != Source::Spotify {
            return Ok(());
        }
        // Spotify's Previous restarts a song past its first seconds (a second press
        // goes back), like the button everywhere: read where it is before anything moves.
        let past_start = self.now().position_now() > 2500;
        let (prev, next) = self.neighbors();
        if let Some(t) = if dir > 0 { next } else { prev } {
            self.show_now(&t, PENDING_START);
        }
        if dir > 0 {
            return self.engine_cmd(json!({"command": "skip_next"})).await;
        }
        if past_start {
            self.engine_cmd(json!({"command": "skip_prev"})).await?;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        self.engine_cmd(json!({"command": "skip_prev"})).await
    }

    /// Spotify Free: the tracks after the one playing, from the list
    /// playback was started from (what Spotify's player plays next unless
    /// Spotify inserts something, like an ad).
    pub fn web_upcoming(&self, n: usize) -> Vec<Track> {
        let g = self.inner.lock();
        let at = g.web_list.iter().position(|t| !g.np.target.is_empty() && t.uri == g.np.target);
        match at {
            Some(i) => g.web_list.iter().skip(i + 1).take(n).cloned().collect(),
            None => vec![],
        }
    }

    /// Someone is at Liquify (window focused, pointer over it): Spotify's
    /// player starts ahead of the first song, and one stopped while idle
    /// gets ready to play on (see [`Engine::prewarm`]). Not while local
    /// music plays.
    pub async fn prewarm(&self) {
        let local_playing = {
            let g = self.inner.lock();
            g.np.source == Source::Local && g.np.playing
        };
        if !local_playing && self.engine.web_cold() {
            self.engine.prewarm().await;
        }
    }

    /// Spotify Free: have the (already running) web player open a list in
    /// the background, so a song picked from it starts sooner. Never starts
    /// the web player, never interrupts a start or a search.
    pub async fn web_prefetch(&self, uri: String) {
        if !self.engine.is_webplayer() {
            return;
        }
        if let Err(e) = self.engine.send(json!({"command": "prefetch", "uri": uri})).await {
            log::debug!("prefetch: {e:#}");
        }
    }

    fn begin_spotify(&self) {
        let was_local = {
            let mut g = self.inner.lock();
            let w = g.np.source == Source::Local;
            g.np.source = Source::Spotify;
            g.np.buffering = true;
            g.superseded = None;
            w
        };
        if was_local {
            self.local.stop();
        }
        self.publish();
    }

    /// Play a whole Spotify album/playlist/artist: in order from the start,
    /// or shuffled (`shuffle` is set either way, so Play never shuffles
    /// because shuffle was left on).
    pub async fn play_context(&self, uri: &str, shuffle: bool) -> Result<()> {
        self.begin_spotify();
        if self.engine.is_webplayer() {
            // Spotify's web player keeps shuffle per list: it's set once the
            // new list is in (the page bridge waits for the start), else it
            // would change the list playing before.
            self.start_cmd(json!({"command": "load", "context_uri": uri})).await?;
            return self.engine_cmd(json!({"command": "set_shuffle", "enabled": shuffle})).await;
        }
        // Shuffle first: Spotify then starts the list at a random song.
        let _ = self.engine_cmd(json!({"command": "set_shuffle", "enabled": shuffle})).await;
        self.start_cmd(json!({"command": "load", "context_uri": uri})).await
    }

    /// Play a single Spotify URI (track/episode, or a context).
    pub async fn play_uri(&self, uri: &str) -> Result<()> {
        if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
            self.begin_spotify();
            return self.start_cmd(json!({"command": "load", "uris": [uri], "offset_index": 0})).await;
        }
        self.play_context(uri, false).await
    }

    pub async fn toggle(&self) -> Result<()> {
        let np = self.now();
        if np.playing { self.pause().await } else { self.play().await }
    }

    pub async fn play(&self) -> Result<()> {
        match self.source() {
            Source::Local => {
                self.local.play();
                Ok(())
            }
            // Spotify's page is still setting up its player (right after
            // it starts, e.g. after sign-in): the play waits for it there,
            // shown as starting rather than as nothing happening.
            Source::Spotify if self.engine.web_play_waits() && !self.now().title.is_empty() => {
                {
                    let mut g = self.inner.lock();
                    g.np.playing = true;
                    g.np.buffering = true;
                    g.pending_start = Some((g.np.title.clone(), Instant::now() + PENDING_WAKE));
                }
                self.publish();
                self.start_cmd(json!({"command": "play"})).await
            }
            Source::Spotify if self.engine.resume_wakes() => {
                // Spotify's player was stopped while idle: it starts again
                // and plays on from there (a few seconds), shown as starting.
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = true;
                    g.np.buffering = true;
                    g.pending_start = Some((g.np.title.clone(), Instant::now() + PENDING_WAKE));
                }
                self.publish();
                self.start_cmd(json!({"command": "play"})).await
            }
            Source::Spotify => self.engine_cmd(json!({"command": "play"})).await,
            Source::None => Err(anyhow!("Pick something to play")),
        }
    }

    pub async fn pause(&self) -> Result<()> {
        match self.source() {
            Source::Local => {
                self.local.pause();
                Ok(())
            }
            Source::Spotify => {
                // A start still being confirmed (or a player starting
                // again) is shown paused at once: its reports would be
                // skipped until it played.
                let shown = {
                    let mut g = self.inner.lock();
                    let had = g.pending_start.take().is_some();
                    if had {
                        g.np.playing = false;
                        g.np.buffering = false;
                    }
                    had
                };
                if shown {
                    self.publish();
                }
                self.engine_cmd(json!({"command": "pause"})).await
            }
            Source::None => Ok(()),
        }
    }

    pub async fn next(&self) -> Result<()> {
        match self.source() {
            Source::Local => {
                let next = self.inner.lock().queue.next(false).cloned();
                match next {
                    Some(t) => self.local.load(PathBuf::from(&t.path), 0, true),
                    None => self.local.pause(),
                }
                Ok(())
            }
            Source::Spotify => self.engine_cmd(json!({"command": "skip_next"})).await,
            Source::None => Ok(()),
        }
    }

    pub async fn prev(&self) -> Result<()> {
        match self.source() {
            Source::Local => {
                // Like every player: restart the track unless we're at its start.
                if self.now().position_now() > 3000 {
                    self.local.seek(0);
                    return Ok(());
                }
                let prev = self.inner.lock().queue.prev().cloned();
                if let Some(t) = prev {
                    self.local.load(PathBuf::from(&t.path), 0, true);
                }
                Ok(())
            }
            Source::Spotify => self.engine_cmd(json!({"command": "skip_prev"})).await,
            Source::None => Ok(()),
        }
    }

    pub async fn seek(&self, ms: u64) -> Result<()> {
        {
            let mut g = self.inner.lock();
            g.np.position_ms = ms.min(g.np.duration_ms.max(ms));
            g.np.position_at = Instant::now();
        }
        self.publish();
        match self.source() {
            Source::Local => {
                self.local.seek(ms);
                Ok(())
            }
            Source::Spotify => self.engine_cmd(json!({"command": "seek", "position_ms": ms})).await,
            Source::None => Ok(()),
        }
    }

    pub async fn seek_by(&self, delta_ms: i64) -> Result<()> {
        let np = self.now();
        let target = (np.position_now() as i64 + delta_ms).clamp(0, np.duration_ms as i64) as u64;
        self.seek(target).await
    }

    pub async fn set_volume(&self, v: u8) -> Result<()> {
        self.set_volume_persist(v, true).await
    }

    /// Sets the volume; `persist` saves it as the local engine's default.
    /// A drag sends many of these: the UI coalesces them and saves once.
    pub async fn set_volume_persist(&self, v: u8, persist: bool) -> Result<()> {
        let v = v.min(100);
        self.inner.lock().np.volume = v;
        self.publish();
        // Android: the phone's media volume, for every source (Spotify's page included).
        #[cfg(target_os = "android")]
        {
            let _ = persist;
            crate::android::set_media_volume(v);
            return Ok(());
        }
        self.local.volume(v);
        self.engine.set_volume_hint(v);
        if persist {
            let mut s = config::load_settings();
            if s.local_volume != v {
                s.local_volume = v;
                let _ = config::save_settings(&s);
            }
        }
        if self.source() == Source::Spotify {
            self.engine_cmd(json!({"command": "set_volume", "volume": v})).await?;
        }
        Ok(())
    }

    pub async fn set_shuffle(&self, on: bool) -> Result<()> {
        match self.source() {
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": on})).await,
            _ => {
                let next = {
                    let mut g = self.inner.lock();
                    g.queue.set_shuffle(on);
                    g.np.shuffle = on;
                    g.np.smart = g.queue.smart;
                    g.queue.peek_next().map(|t| PathBuf::from(&t.path))
                };
                self.local.set_next(next);
                self.notice(Notice::QueueChanged);
                self.publish();
                Ok(())
            }
        }
    }

    /// Smart Shuffle on or off (off leaves plain shuffle on). Spotify: its
    /// own Smart Shuffle, for the lists it allows it on (its player says
    /// when one doesn't; shuffle stays on then). Local music: songs from
    /// the library that suit the list, one after every three of its own.
    pub async fn set_smart_shuffle(&self, on: bool) -> Result<()> {
        match self.source() {
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": true, "smart": on})).await,
            _ => {
                let picks = if on { self.local_picks().await } else { vec![] };
                if on && picks.is_empty() {
                    self.apply_local_smart(false, vec![]);
                    return Err(anyhow!("Smart Shuffle needs more songs in your library that suit this list"));
                }
                self.apply_local_smart(on, picks);
                Ok(())
            }
        }
    }

    /// Songs from the library for the local list playing (Smart Shuffle).
    async fn local_picks(&self) -> Vec<Track> {
        let list: Vec<Track> = self.inner.lock().queue.list().to_vec();
        let lib = self.library.clone();
        tokio::task::spawn_blocking(move || {
            let (all, plays) = {
                let l = lib.lock();
                (l.tracks(None).unwrap_or_default(), l.play_counts().unwrap_or_default())
            };
            let paths: std::collections::HashSet<&str> = list.iter().map(|t| t.path.as_str()).collect();
            let seeds: Vec<_> = all.iter().filter(|t| paths.contains(t.path.as_str())).cloned().collect();
            let n = (list.len() / queue::SMART_EVERY).clamp(4, 40);
            crate::core::recommend::local_picks(&all, &seeds, &Default::default(), &plays, n, rand::random()).iter().map(|t| t.to_track()).collect()
        })
        .await
        .unwrap_or_default()
    }

    fn apply_local_smart(&self, on: bool, picks: Vec<Track>) {
        let next = {
            let mut g = self.inner.lock();
            if g.np.source == Source::Spotify {
                return;
            }
            g.queue.set_smart(on, picks);
            g.np.smart = g.queue.smart;
            g.np.shuffle = g.queue.shuffle;
            g.queue.peek_next().map(|t| PathBuf::from(&t.path))
        };
        self.local.set_next(next);
        self.notice(Notice::QueueChanged);
        self.publish();
    }

    /// Up next (local music), each with whether Smart Shuffle added it.
    pub fn local_upcoming_marked(&self, max: usize) -> Vec<(Track, bool)> {
        let g = self.inner.lock();
        g.queue.upcoming(max).into_iter().map(|t| (t.clone(), g.queue.is_pick(t))).collect()
    }

    pub async fn cycle_repeat(&self) -> Result<()> {
        let next = self.now().repeat.cycle();
        self.set_repeat(next).await
    }

    /// Sets repeat to `next` (the UI asks for the mode after the one it
    /// shows, not after whatever the engine last reported).
    pub async fn set_repeat(&self, next: Repeat) -> Result<()> {
        match self.source() {
            Source::Spotify if self.engine.is_webplayer() => {
                let mode = match next {
                    Repeat::Off => "off",
                    Repeat::All => "all",
                    Repeat::One => "one",
                };
                self.engine_cmd(json!({"command": "set_repeat", "mode": mode})).await
            }
            Source::Spotify => {
                self.engine_cmd(json!({"command": "set_repeat_context", "enabled": next != Repeat::Off})).await?;
                self.engine_cmd(json!({"command": "set_repeat_track", "enabled": next == Repeat::One})).await
            }
            _ => {
                let n = {
                    let mut g = self.inner.lock();
                    g.queue.repeat = next;
                    g.np.repeat = next;
                    g.queue.peek_next().map(|t| PathBuf::from(&t.path))
                };
                self.local.set_next(n);
                self.publish();
                Ok(())
            }
        }
    }

    pub async fn add_to_queue(&self, t: Track) -> Result<()> {
        if t.is_local() {
            if self.source() != Source::Local {
                return Err(anyhow!("Local files can be queued while local music is playing"));
            }
            let next = {
                let mut g = self.inner.lock();
                g.queue.add_next(t);
                g.queue.peek_next().map(|t| PathBuf::from(&t.path))
            };
            self.local.set_next(next);
            self.notice(Notice::QueueChanged);
            return Ok(());
        }
        self.engine_cmd(json!({"command": "add_to_queue", "uri": t.uri})).await?;
        self.notice(Notice::QueueChanged);
        Ok(())
    }

    /// Upcoming local tracks (Spotify's queue comes from the Web API).

    pub fn local_jump(&self, idx: usize) {
        let t = self.inner.lock().queue.jump(idx).cloned();
        if let Some(t) = t {
            self.local.load(PathBuf::from(&t.path), 0, true);
        }
    }

    pub fn local_remove(&self, idx: usize) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.remove_upcoming(idx);
            g.queue.peek_next().map(|t| PathBuf::from(&t.path))
        };
        self.local.set_next(next);
        self.notice(Notice::QueueChanged);
    }

    pub fn local_clear(&self) {
        let mut g = self.inner.lock();
        g.queue.clear_upcoming();
        drop(g);
        self.local.set_next(None);
        self.notice(Notice::QueueChanged);
    }

    pub fn set_output_device(&self, node: String) {
        let fx = config::load_settings().effects;
        if fx.enabled && !dsp::IN_APP_EFFECTS {
            // Local audio stays on the effects chain; the chain moves (it is
            // rebuilt, so Liquify's streams are routed into the new one).
            let me = self.clone();
            tokio::task::spawn_blocking(move || match me.effects.apply(&fx, &node) {
                Ok(true) => {
                    me.local.device(effects::SINK.to_string());
                    if let Some(web) = me.engine.web() {
                        web.route(Some(effects::SINK));
                    }
                }
                Ok(false) => {}
                Err(e) => log::warn!("effects: {e:#}"),
            });
        } else {
            self.local.device(node);
        }
    }

    /// Apply sound-effect settings and send Liquify's audio through the
    /// effects chain (or back to the output device when they're off).
    pub async fn set_effects(&self, fx: effects::EffectsSettings) -> Result<()> {
        // Android: the effects run in Liquify (local files) and in Spotify's page.
        if dsp::IN_APP_EFFECTS {
            dsp::set_effects(&fx);
            if let Some(web) = self.engine.web() {
                tokio::task::spawn_blocking(move || web.set_fx(&fx)).await??;
            }
            return Ok(());
        }
        let output = config::load_settings().output_device;
        let was = self.effects.is_running();
        let me = self.effects.clone();
        let (fx2, out2) = (fx.clone(), output.clone());
        let rebuilt = tokio::task::spawn_blocking(move || me.apply(&fx2, &out2)).await??;
        let now = self.effects.is_running();
        if was != now || rebuilt {
            self.local.device(if now { effects::SINK.to_string() } else { output });
            if let Some(web) = self.engine.web() {
                let sink = now.then_some(effects::SINK);
                tokio::task::spawn_blocking(move || web.route(sink)).await?;
            }
        }
        Ok(())
    }

    /// The phone's media volume changed (its keys, a headset, the system panel): the
    /// slider shows it. Nothing is sent back.
    #[cfg(target_os = "android")]
    pub fn volume_from_system(&self, v: u8) {
        let v = v.min(100);
        if self.inner.lock().np.volume != v {
            self.inner.lock().np.volume = v;
            self.publish();
        }
    }

    /// The bass visualizer is on and showing (`on`): Spotify's page measures its bass.
    /// Local playback is always measured (it costs next to nothing).
    pub fn set_viz(&self, on: bool) {
        if dsp::viz_wanted() == on {
            return;
        }
        dsp::set_viz_wanted(on);
        if let Some(web) = self.engine.web() {
            let _ = web.set_viz(on);
        }
    }

    /// Free route: switch the web player's ad blocker.
    pub async fn set_adblock(&self, on: bool) -> Result<()> {
        if let Some(web) = self.engine.web() {
            tokio::task::spawn_blocking(move || web.send(&json!({"command": "set_adblock", "enabled": on}))).await??;
        }
        Ok(())
    }

    /// Search Spotify's own search page (Free route), see `Engine::web_search`.
    pub async fn web_search(&self, q: &str) -> Result<tokio::sync::mpsc::UnboundedReceiver<Value>> {
        self.engine.web_search(q).await
    }
    pub fn set_match_rate(&self, on: bool) {
        self.local.match_rate(on);
    }

    pub fn shutdown(&self) {
        self.local.stop();
        self.engine.shutdown();
    }
}

/// Titles as Spotify's player and its lists may spell them differently.
fn normalize_title(t: &str) -> String {
    t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

fn repeat_of(s: Option<&str>) -> Repeat {
    match s {
        Some("track") => Repeat::One,
        Some("context") => Repeat::All,
        _ => Repeat::Off,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_mapping() {
        let item = json!({"uri": "spotify:track:t", "decorations": {
            "identity": {"name": "Song"},
            "visual_identity": {"cover": [{"url": "https://i.scdn.co/x"}]},
            "parent": {"entity": {"uri": "spotify:album:a", "decorations": {"identity": {"name": "Alb"}}}},
            "creators": [{"entity": {"uri": "spotify:artist:r", "decorations": {"identity": {"name": "R"}}}},
                         {"entity": {"decorations": {"identity": {"name": "S"}}}}],
            "playback": {"duration_ms": 1234}}});
        let (t, a, al, art, uri, alu, aru, d) = entity_fields(&item).unwrap();
        assert_eq!((t.as_str(), a.as_str(), al.as_str()), ("Song", "R, S", "Alb"));
        assert_eq!(art, Art::Url("https://i.scdn.co/x".into()));
        assert_eq!((uri.as_str(), alu.as_str(), aru.as_str(), d), ("spotify:track:t", "spotify:album:a", "spotify:artist:r", 1234));
        assert!(entity_fields(&json!(null)).is_none());
    }

    #[test]
    fn interpolated_position() {
        let mut np = NowPlaying { duration_ms: 10_000, position_ms: 1000, playing: true, ..Default::default() };
        np.position_at = Instant::now() - std::time::Duration::from_millis(500);
        let p = np.position_now();
        assert!((1500..1600).contains(&p), "{p}");
        np.playing = false;
        assert_eq!(np.position_now(), 1000);
        np.playing = true;
        np.position_at = Instant::now() - std::time::Duration::from_secs(60);
        assert_eq!(np.position_now(), 10_000, "clamped to duration");
        assert_eq!(repeat_of(Some("track")), Repeat::One);
    }

    /// Live bug (5.1 testing): a Spotify row was still starting when the
    /// listener switched to a local song; Spotify's late start then stopped
    /// the local song and took over.
    #[test]
    fn late_spotify_start_does_not_take_over_local_music() {
        let fresh = Some(Superseded { at: Instant::now(), repaused: false });
        assert_eq!(classify_spotify_start(Source::Local, fresh), SpotifyStart::PauseLate);
        let repaused = Some(Superseded { at: Instant::now(), repaused: true });
        assert_eq!(classify_spotify_start(Source::Local, repaused), SpotifyStart::IgnoreLate);
        // Long after the switch, or with no switch at all, a Spotify start is
        // a real one (Spotify Connect, media keys) and wins as before.
        let old = Some(Superseded { at: Instant::now() - SUPERSEDE_WINDOW - std::time::Duration::from_secs(1), repaused: false });
        assert_eq!(classify_spotify_start(Source::Local, old), SpotifyStart::TakeOver);
        assert_eq!(classify_spotify_start(Source::Local, None), SpotifyStart::TakeOver);
        assert_eq!(classify_spotify_start(Source::None, None), SpotifyStart::TakeOver);
        assert_eq!(classify_spotify_start(Source::Spotify, fresh), SpotifyStart::Follow);
    }
}
