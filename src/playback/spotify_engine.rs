//! Spotify playback engine: librespot running in-process as a Spotify
//! Connect device ("Liquify (hostname)").
//!
//! The engine emits events on `engine://event` using the same small JSON
//! vocabulary the frontend player understands (playback_state,
//! track_changed, playback_changed, position_sync, volume_changed,
//! options_changed, auth_state, error), and accepts commands of the form
//! `{"command": "...", ...}` through [`Engine::send`].

use super::webplayer::{Mode, Resume, WebPlayer, WebStatus};
use super::widevine;
use crate::core::config::{self, Settings};
use anyhow::{Context, Result, anyhow, bail};
use librespot_connect::{ConnectConfig, LoadRequest, LoadRequestOptions, PlayingTrack, Spirc};
use librespot_core::{
    SpotifyUri, authentication::Credentials, cache::Cache, config::DeviceType, session::Session,
};
use librespot_metadata::audio::{AudioItem, UniqueFields};
#[cfg(target_os = "linux")]
use librespot_playback::config::AudioFormat;
use librespot_playback::{
    audio_backend,
    config::{Bitrate, PlayerConfig},
    mixer::{self, MixerConfig},
    player::{Player, PlayerEvent},
};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the engine reports to the playback controller.
#[derive(Debug, Clone)]
pub enum EngineEvent {
    /// Playback vocabulary shared by librespot and the web player
    /// (playback_state, track_changed, playback_changed, position_sync,
    /// volume_changed, options_changed, error).
    Json(Value),
    Status(EngineStatus),
    /// The Spotify window asked to bring Liquify's window forward.
    ShowLiquify,
}

pub type EngineListener = Arc<dyn Fn(EngineEvent) + Send + Sync>;

pub fn creds_dir() -> PathBuf {
    config::librespot_dir()
}
pub fn audio_cache_dir() -> PathBuf {
    config::cache_dir().join("audio")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn bitrate_of(kbps: u16) -> Bitrate {
    match kbps {
        0..=96 => Bitrate::Bitrate96,
        97..=160 => Bitrate::Bitrate160,
        _ => Bitrate::Bitrate320,
    }
}

/// librespot volume (0..=65535) <-> percent.
pub fn vol_to_pct(v: u16) -> u8 {
    ((v as f64 / u16::MAX as f64) * 100.0).round() as u8
}
pub fn pct_to_vol(p: u8) -> u16 {
    ((p.min(100) as f64 / 100.0) * u16::MAX as f64).round() as u16
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct EngineStatus {
    /// librespot has stored credentials (no browser needed to reconnect).
    pub has_credentials: bool,
    pub connecting: bool,
    /// Ready to play (librespot connected, or the Spotify-app backend active).
    pub connected: bool,
    /// Account plan as reported by Spotify: "premium", "free", … (None = unknown yet).
    pub tier: Option<String>,
    /// "librespot" (in-process, Premium), "webplayer" (Spotify's web player inside Liquify, Free) or "none".
    pub backend: String,
    /// Built-in Spotify web player (Free route) state.
    pub web: WebStatus,
    /// Installed Widevine module version (needed by the web player).
    pub widevine: Option<String>,
    /// Widevine is being downloaded right now.
    pub widevine_installing: bool,
    pub username: Option<String>,
    pub device_name: String,
    pub bitrate: u16,
    pub error: Option<String>,
}

#[derive(Default, Clone)]
struct PlayState {
    item: Option<Value>,
    status: &'static str,
    position_ms: u32,
    ts: u64,
    volume: u8,
    shuffle: bool,
    repeat_context: bool,
    repeat_track: bool,
}

impl PlayState {
    fn repeat(&self) -> &'static str {
        if self.repeat_track {
            "track"
        } else if self.repeat_context {
            "context"
        } else {
            "off"
        }
    }
    fn position(&self) -> Value {
        json!({"position_ms": self.position_ms, "timestamp_ms": self.ts, "speed": if self.status == "playing" { 1.0 } else { 0.0 }})
    }
    fn options(&self) -> Value {
        json!({"shuffle": self.shuffle, "repeat": self.repeat(), "playback_speed": 1.0, "modes": {}})
    }
    fn snapshot(&self) -> Value {
        json!({
            "type": "playback_state",
            "status": if self.item.is_some() { self.status } else { "idle" },
            "item": self.item.clone().unwrap_or(Value::Null),
            "context": Value::Null,
            "position": self.position(),
            "volume": self.volume,
            "is_active": self.item.is_some(),
            "options": self.options(),
            "available_actions": {}
        })
    }
}

#[derive(Default)]
struct Inner {
    status: EngineStatus,
    spirc: Option<Arc<Spirc>>,
    session: Option<Session>,
    state: PlayState,
    generation: u64,
    web: Option<WebPlayer>,
    /// Last time the web player was playing (idle shutdown).
    web_last_active: Option<Instant>,
    /// Where playback was when the idle web player was stopped: play
    /// starts a new one there (see [`Engine::spawn_idle_reaper`]).
    web_resume: Option<Resume>,
    /// The web player running now was started ahead of play (see
    /// [`Engine::prewarm`]) and nothing has played since.
    web_prewarmed: bool,
    /// One a pre-warm wasn't used, the next waits until then.
    prewarm_quiet_until: Option<Instant>,
    /// A pre-warm is starting the web player.
    warming: bool,
    /// Liquify's sign-in (the component in sign-in mode), while it runs.
    signin: Option<WebPlayer>,
    /// The last start librespot was asked for ("play" with a song, or
    /// "load"), to start again on the web player if librespot can't play.
    last_start: Option<Value>,
    /// Songs librespot couldn't load, recently (see [`UnavailableStreak`]).
    unavailable: UnavailableStreak,
}

/// Songs librespot couldn't load in a row. One is a song (not available in
/// the country, say); two within 90 s means librespot can't play for this
/// account at all, and every song would fail the same way (reported: "not
/// available" on all tracks).
#[derive(Default)]
struct UnavailableStreak(Vec<(Instant, String)>);

impl UnavailableStreak {
    const WINDOW: Duration = Duration::from_secs(90);
    /// Counts a song (one that failed twice, preloaded and then loaded,
    /// is one); true when librespot should be given up on.
    fn hit(&mut self, now: Instant, song: &str) -> bool {
        self.0.retain(|(t, s)| now.duration_since(*t) < Self::WINDOW && s != song);
        self.0.push((now, song.to_string()));
        self.0.len() >= 2
    }
    fn clear(&mut self) {
        self.0.clear();
    }
}

/// How long Premium plays through Spotify's web player after librespot
/// failed for it, before librespot is tried again. Spotify stopped giving
/// decryption keys to third-party players (librespot included) for newer
/// accounts in 2025–26, for good ("audio key error 0 1"); accounts that
/// still get them keep librespot.
const LIBRESPOT_RETRY_SECS: u64 = 30 * 24 * 3600;

/// After a pre-warm that nothing played, how long the next one waits (see
/// [`Engine::prewarm`]): someone using Liquify for other things doesn't
/// keep Spotify's player running.
const PREWARM_QUIET: Duration = Duration::from_secs(15 * 60);

/// Songs to ask one decryption key for, as playback would (the first one
/// Spotify has a file of).
const KEY_PROBE: [&str; 3] = ["spotify:track:4cOdK2wGLETKBW3PvgPWqT", "spotify:track:3qhlB30KknSejmIvZZLjOD", "spotify:track:4Dvkj6JhhA12EX05fT7y2e"];

/// Whether Spotify gives this session decryption keys: Some(false) when it
/// refuses (see [`LIBRESPOT_RETRY_SECS`]), None when it can't tell.
async fn keys_given(session: &Session) -> Option<bool> {
    use librespot_metadata::{Metadata, Track};
    for uri in KEY_PROBE {
        let Ok(su) = SpotifyUri::from_uri(uri) else { continue };
        let Ok(id) = librespot_core::SpotifyId::try_from(&su) else { continue };
        let Ok(t) = Track::get(session, &su).await else { continue };
        let Some(file) = t.files.0.values().next().copied() else { continue };
        return match session.audio_key().request(id, file).await {
            Ok(_) => Some(true),
            Err(e) if e.to_string().contains("audio key error") => Some(false),
            Err(e) => {
                log::info!("decryption key check inconclusive: {e}");
                None
            }
        };
    }
    None
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether librespot plays for this account: Premium, unless it failed
/// recently (`failed_at`, unix seconds).
fn librespot_usable(tier: &str, failed_at: u64) -> bool {
    tier_uses_librespot(Some(tier)) && unix_now().saturating_sub(failed_at) >= LIBRESPOT_RETRY_SECS
}

/// Where Liquify's sign-in is (see [`Engine::open_signin`]).
#[derive(Debug, Clone, PartialEq)]
pub enum SignIn {
    /// Spotify's page is loading; no window yet.
    Loading,
    /// The window is up, waiting for the person.
    Shown,
    /// A silent check found no live session: the person is needed.
    NeedsUser,
    /// Spotify sent the authorisation on to Liquify's loopback listener.
    Redirected,
    /// The window was closed (or the component ended) before that.
    Closed,
    Failed(String),
}

/// Spotify's sign-in has saved a session in the component's profile.
/// See `Engine::export_session`. Never logged.
fn profile_session() -> Result<Value> {
    let src = config::data_dir().join("webplayer").join("Cookies");
    if !src.is_file() {
        bail!("Spotify's player on this computer isn't signed in");
    }
    let copy = config::cache_dir().join("pair-session.tmp");
    std::fs::copy(&src, &copy).context("reading the player's sign-in")?;
    let read = || -> Result<Vec<Value>> {
        let db = rusqlite::Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut q = db.prepare("SELECT host_key, name, value, path, is_secure, is_httponly, has_expires, expires_utc FROM cookies WHERE host_key LIKE '%spotify.com' AND value != ''")?;
        let rows = q.query_map([], |r| {
            let host: String = r.get(0)?;
            let expires = if r.get::<_, i64>(6)? != 0 {
                // Chromium's time: microseconds since 1601.
                (r.get::<_, i64>(7)? / 1_000_000 - 11_644_473_600).max(0)
            } else {
                0
            };
            Ok(json!({
                "domain": host, "name": r.get::<_, String>(1)?, "value": r.get::<_, String>(2)?, "path": r.get::<_, String>(3)?,
                "secure": r.get::<_, i64>(4)? != 0, "http_only": r.get::<_, i64>(5)? != 0, "expires": expires,
            }))
        })?;
        Ok(rows.filter_map(|r| r.ok()).filter(|c| c["domain"].as_str().is_some_and(|d| d == "spotify.com" || d.ends_with(".spotify.com"))).collect())
    };
    let cookies = read();
    let _ = std::fs::remove_file(&copy);
    let cookies = cookies?;
    if !cookies.iter().any(|c| c["name"] == "sp_dc") {
        bail!("Spotify's player on this computer isn't signed in");
    }
    Ok(Value::Array(cookies))
}

pub fn web_profile_has_session() -> bool {
    #[cfg(target_os = "android")]
    return crate::android_web::has_cookies();
    #[cfg(not(target_os = "android"))]
    config::data_dir().join("webplayer").join("Cookies").is_file()
}

pub fn tier_uses_librespot(tier: Option<&str>) -> bool {
    matches!(tier, None | Some("") | Some("premium"))
}

#[derive(Clone)]
pub struct Engine {
    listener: EngineListener,
    inner: Arc<Mutex<Inner>>,
    /// Lost-session notifications (carry the generation that died). A separate
    /// worker reconnects, which keeps `start` from recursing into itself.
    reconnect_tx: tokio::sync::mpsc::UnboundedSender<u64>,
    /// One process at a time on the component's profile: sign-in, the web
    /// player and logout's cleanup take turns.
    profile: Arc<tokio::sync::Mutex<()>>,
}

fn cache(settings: &Settings) -> Result<Cache> {
    let limit = (settings.cache_size_mb > 0).then(|| settings.cache_size_mb as u64 * 1024 * 1024);
    let audio = (settings.cache_size_mb > 0).then(audio_cache_dir);
    Ok(Cache::new(Some(creds_dir()), Some(creds_dir()), audio, limit)?)
}

/// Map a librespot AudioItem to the entity shape used by the frontend.
pub fn item_entity(a: &AudioItem, album_uri: Option<&str>) -> Value {
    let size_rank = |w: i32| -(w - 300).abs();
    let mut covers: Vec<_> = a.covers.iter().collect();
    covers.sort_by_key(|c| std::cmp::Reverse(size_rank(c.width)));
    let cover: Vec<Value> = covers.first().map(|c| json!({"url": c.url, "size": "large"})).into_iter().collect();
    let (creators, album) = match &a.unique_fields {
        UniqueFields::Track { artists, album, .. } => (
            artists
                .iter()
                .map(|ar| json!({"entity": {"uri": ar.id.to_uri(), "entity_type": "artist", "decorations": {"identity": {"name": ar.name}}}}))
                .collect::<Vec<_>>(),
            album.clone(),
        ),
        UniqueFields::Local { artists, album, .. } => (
            artists.iter().map(|n| json!({"entity": {"decorations": {"identity": {"name": n}}}})).collect(),
            album.clone().unwrap_or_default(),
        ),
        UniqueFields::Episode { show_name, .. } => (vec![json!({"entity": {"decorations": {"identity": {"name": show_name}}}})], show_name.clone()),
    };
    json!({
        "uri": a.uri,
        "entity_type": if matches!(a.unique_fields, UniqueFields::Episode { .. }) { "episode" } else { "track" },
        "decorations": {
            "identity": {"name": a.name},
            "visual_identity": {"cover": cover},
            "parent": {"entity": {"uri": album_uri.unwrap_or(""), "entity_type": "album", "decorations": {"identity": {"name": album}}}},
            "creators": creators,
            "playback": {"duration_ms": a.duration_ms, "content_ratings": if a.is_explicit { vec!["explicit"] } else { vec![] }}
        }
    })
}

impl Engine {
    /// Must be called inside the tokio runtime.
    pub fn new(listener: EngineListener) -> Self {
        let (reconnect_tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let e = Self { listener, inner: Arc::new(Mutex::new(Inner::default())), reconnect_tx, profile: Arc::new(tokio::sync::Mutex::new(())) };
        let me = e.clone();
        tokio::spawn(async move {
            while let Some(mut dead) = rx.recv().await {
                for delay in [2u64, 5, 10, 30].into_iter().chain(std::iter::repeat(60)) {
                    tokio::time::sleep(Duration::from_secs(delay)).await;
                    // Someone (user, settings change) restarted meanwhile.
                    if me.inner.lock().generation != dead {
                        break;
                    }
                    match me.start(None, None).await {
                        Ok(()) => break,
                        Err(e) if config::credentials_refused(&format!("{e:#}")) => break,
                        Err(_) => {}
                    }
                    // A failed start() bumped the generation; keep retrying from there.
                    dead = me.inner.lock().generation;
                }
            }
        });
        {
            let s = config::load_settings();
            let has = cache(&s).ok().and_then(|c| c.credentials()).is_some();
            let mut i = e.inner.lock();
            i.status.device_name = s.device_name;
            i.status.bitrate = s.bitrate;
            i.status.has_credentials = has;
            i.status.tier = Some(s.last_tier.clone()).filter(|t| !t.is_empty());
            i.status.backend = "none".into();
            i.status.widevine = widevine::installed().map(|(v, _)| v);
            i.state.volume = s.local_volume.clamp(1, 100);
        }
        e
    }

    /// The listener's volume (the slider), so whichever player starts next
    /// starts at it rather than at a default.
    pub fn set_volume_hint(&self, pct: u8) {
        self.inner.lock().state.volume = pct.min(100);
    }

    fn emit(&self, v: Value) {
        if v["type"] == "playback_state" || v["type"] == "playback_changed" {
            let mut i = self.inner.lock();
            if i.status.backend == "webplayer" && v["status"] == "playing" {
                i.web_last_active = Some(Instant::now());
                i.web_prewarmed = false;
            }
        }
        (self.listener)(EngineEvent::Json(v));
    }
    /// Re-send the current status (also after a settings change it depends on).
    pub fn emit_status(&self) {
        let st = self.inner.lock().status.clone();
        (self.listener)(EngineEvent::Status(st));
    }

    /// Close Spotify's web player after `minutes` without playback: its
    /// ~400-600 MB go back to the system while nothing plays. Where it was
    /// is kept: play starts a new player that plays on from there (the
    /// same song, at the same place), so the song shown stays playable.
    pub fn spawn_idle_reaper(&self, minutes: impl Fn() -> u32 + Send + 'static) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                let m = minutes();
                if m == 0 {
                    continue;
                }
                let idle = {
                    let i = me.inner.lock();
                    i.web.as_ref().is_some_and(|w| w.status().running)
                        && i.state.status != "playing"
                        && i.web_last_active.is_none_or(|t| t.elapsed() >= Duration::from_secs(m as u64 * 60))
                };
                if idle {
                    let (resume, unused) = {
                        let i = me.inner.lock();
                        // A player started ahead of play and never played: the
                        // song to resume is still the one from before it.
                        let r = if i.web_prewarmed { i.web_resume.clone() } else { None };
                        (r.or_else(|| i.web.as_ref().and_then(|w| w.resume_point())), i.web_prewarmed)
                    };
                    log::info!("closing the idle Spotify web player after {m} min{}", if resume.is_some() { " (play resumes where it was)" } else { "" });
                    me.stop_webplayer();
                    let mut i = me.inner.lock();
                    i.web_resume = resume;
                    i.web_prewarmed = false;
                    if unused {
                        i.prewarm_quiet_until = Some(Instant::now() + PREWARM_QUIET);
                    }
                }
            }
        });
    }

    /// Close the web player and wait until it has exited (its profile is
    /// free for the next process then).
    pub async fn stop_webplayer_wait(&self) {
        let web = self.inner.lock().web.take();
        if let Some(w) = web {
            w.stop_and_wait().await;
            self.inner.lock().status.web = WebStatus::default();
            self.emit_status();
            self.emit(json!({"type": "playback_changed", "status": "idle"}));
        }
    }

    /// Liquify's one sign-in: Spotify's own sign-in page at `url` (the
    /// account authorisation Liquify asks for), in the Spotify component's
    /// profile. Signing in there also signs the web player in, so Free
    /// playback needs nothing more. The window appears only if Spotify
    /// needs the person; a saved session goes straight through. `silent`:
    /// never show a window (it reports [`SignIn::NeedsUser`] instead).
    pub async fn open_signin(&self, url: &str, silent: bool) -> Result<tokio::sync::watch::Receiver<SignIn>> {
        let _profile = self.profile.clone().lock_owned().await;
        self.close_signin_now().await;
        self.stop_webplayer_wait().await;
        let (tx, rx) = tokio::sync::watch::channel(SignIn::Loading);
        let tx = Arc::new(tx);
        let (t1, t2) = (tx.clone(), tx.clone());
        let show = !web_profile_has_session();
        let me = self.clone();
        let wp = WebPlayer::start(
            None,
            config::data_dir().join("webplayer"),
            config::cache_dir().join("webplayer"),
            Mode::SignIn { url: url.to_string(), show, hidden: silent },
            false,
            false,
            None,
            100,
            Arc::new(move |v| {
                if v["type"] != "signin" {
                    return;
                }
                let next = match v["state"].as_str() {
                    Some("shown") => SignIn::Shown,
                    Some("needs_user") => SignIn::NeedsUser,
                    Some("redirect") => SignIn::Redirected,
                    Some("closed") => SignIn::Closed,
                    _ => SignIn::Failed(v["message"].as_str().unwrap_or("Spotify's sign-in page failed").to_string()),
                };
                log::info!("sign-in: {next:?}");
                // (Android: the page can't open the loopback address itself.)
                if let Some(answer) = v["answer"].as_str().map(str::to_string) {
                    std::thread::spawn(move || {
                        if let Err(e) = crate::core::spotify_api::hand_in(&answer) {
                            log::warn!("sign-in: Spotify's answer couldn't be handed in: {e}");
                        }
                    });
                }
                t1.send_modify(|s| {
                    // Nothing undoes the redirect (the authorisation is sent).
                    if *s != SignIn::Redirected {
                        *s = next;
                    }
                });
            }),
            Arc::new(move |ws: WebStatus| {
                if !ws.running {
                    t2.send_modify(|s| {
                        if !matches!(s, SignIn::Redirected | SignIn::Failed(_)) {
                            *s = SignIn::Closed;
                        }
                    });
                }
            }),
        )?;
        me.inner.lock().signin = Some(wp);
        Ok(rx)
    }

    /// Someone just signed in to Spotify in their browser: Spotify's own player gets that
    /// sign-in from there too, as soon as the browser has written it. Whether it's signed in.
    #[cfg(not(target_os = "android"))]
    pub async fn share_browser(self) -> bool {
        if web_profile_has_session() {
            return true;
        }
        if !super::webplayer::AVAILABLE {
            return false;
        }
        let Some(cookies) = super::signin::spotify_session().await else { return false };
        let _profile = self.profile.clone().lock_owned().await;
        match super::webplayer::import(&config::data_dir().join("webplayer"), &config::cache_dir().join("webplayer"), &cookies).await {
            Ok(()) => {
                log::info!("Spotify's player is signed in as the browser is");
                true
            }
            Err(e) => {
                log::warn!("Spotify's player didn't get the browser's sign-in: {e:#}");
                false
            }
        }
    }

    /// Bring the sign-in window forward (a second click on Sign in).
    pub fn show_signin(&self) -> bool {
        let w = self.inner.lock().signin.clone();
        match w {
            Some(w) if w.status().running => {
                let _ = w.show();
                true
            }
            _ => false,
        }
    }

    /// End the sign-in component (done or cancelled), waiting for it to
    /// exit so the profile it signed in is written out.
    pub async fn close_signin(&self) {
        let _profile = self.profile.clone().lock_owned().await;
        self.close_signin_now().await;
    }

    async fn close_signin_now(&self) {
        let w = self.inner.lock().signin.take();
        if let Some(w) = w {
            w.stop_and_wait().await;
        }
    }

    /// Close the web player (Free route stays selected; it restarts on the next play).
    pub fn stop_webplayer(&self) {
        let web = self.inner.lock().web.take();
        if let Some(w) = web {
            w.stop();
        }
        self.inner.lock().status.web = WebStatus::default();
        self.emit_status();
        self.emit(json!({"type": "playback_changed", "status": "idle"}));
    }

    /// The same, for a new one that plays on from there.
    pub fn stop_webplayer_to_resume(&self) {
        let resume = self.inner.lock().web.as_ref().and_then(|w| w.resume_point());
        self.stop_webplayer();
        self.inner.lock().web_resume = resume;
    }

    pub fn status(&self) -> EngineStatus {
        self.inner.lock().status.clone()
    }

    fn remember_tier(&self, tier: &str) {
        if config::load_settings().last_tier != tier {
            let _ = config::change_settings(|s| s.last_tier = tier.to_string());
        }
        self.inner.lock().status.tier = Some(tier.to_string());
    }

    /// Free plans: select the web-player route without starting it yet.
    /// The player process starts on the first Spotify playback request.
    fn select_webplayer(&self) {
        self.stop_librespot();
        {
            let mut i = self.inner.lock();
            i.status.backend = "webplayer".into();
            i.status.connected = true;
            i.status.connecting = false;
            i.status.error = None;
        }
        self.emit_status();
    }

    /// librespot can't play for this account (`plan`: not Premium; None: it
    /// failed song after song): Spotify's own web player takes over, which
    /// plays every plan, and starts again what librespot was asked for.
    /// For Premium, librespot is tried again after a few days.
    async fn switch_to_webplayer(&self, plan: Option<String>) {
        if self.inner.lock().status.backend == "webplayer" {
            return;
        }
        // The web player may still need its own sign-in (Premium never
        // needed it before): "takeover" lets the UI open it at once.
        match plan.as_deref() {
            Some(t) if !tier_uses_librespot(Some(t)) => {
                self.remember_tier(t);
                self.emit(json!({"type": "takeover"}));
            }
            _ => {
                log::warn!("librespot can't play for this account; using Spotify's web player");
                let _ = config::change_settings(|s| s.librespot_failed_at = unix_now());
                let message = if super::webplayer::AVAILABLE {
                    "Spotify only lets this account play through its own player, so Liquify uses Spotify's web player (still Premium, no ads)."
                } else {
                    "Spotify only lets this account play through its own apps, so its songs play from YouTube Music here."
                };
                self.emit(json!({"type": "takeover", "message": message}));
            }
        }
        let again = {
            let mut i = self.inner.lock();
            i.unavailable.clear();
            i.last_start.take()
        };
        self.select_webplayer();
        if !super::webplayer::AVAILABLE {
            // (The next play goes to YouTube Music: see `Player::youtube_all`.)
            self.emit(json!({"type": "playback_changed", "status": "idle"}));
            return;
        }
        if let Some(cmd) = again
            && let Err(e) = self.send(cmd).await
        {
            self.emit(json!({"type": "error", "message": e.to_string()}));
        }
    }

    /// Free plans: run Spotify's own web player inside Liquify, headless.
    pub async fn use_webplayer(&self) -> Result<()> {
        self.stop_librespot();
        if !super::webplayer::AVAILABLE {
            // (Spotify's songs then play from YouTube Music: see `Player::youtube_all`.)
            let mut i = self.inner.lock();
            i.status.backend = "webplayer".into();
            (i.status.connecting, i.status.connected, i.status.error) = (false, true, None);
            drop(i);
            self.emit_status();
            return Ok(());
        }
        if self.inner.lock().web.as_ref().is_some_and(|w| w.status().running) {
            self.inner.lock().status.backend = "webplayer".into();
            self.emit_status();
            return Ok(());
        }
        // Not while the sign-in (or logout's cleanup) has the profile.
        let _profile = self.profile.clone().lock_owned().await;
        if self.inner.lock().web.as_ref().is_some_and(|w| w.status().running) {
            return Ok(());
        }
        {
            let mut i = self.inner.lock();
            i.status.backend = "webplayer".into();
            i.status.connecting = true;
            i.status.error = None;
            i.status.widevine_installing = widevine::installed().is_none();
        }
        self.emit_status();
        let res = async {
            let http = crate::http_client_builder().user_agent(concat!("Liquify/", env!("CARGO_PKG_VERSION"))).build()?;
            let cdm = widevine::ensure(&http).await?;
            self.inner.lock().status.widevine = widevine::version_of(&cdm).or_else(|| widevine::installed().map(|(v, _)| v));
            let me = self.clone();
            let me2 = self.clone();
            let st = config::load_settings();
            // (Read before the call: a lock held across it would deadlock with
            // the status the player reports while it starts.)
            let volume = self.inner.lock().state.volume;
            WebPlayer::start(
                Some(&cdm),
                config::data_dir().join("webplayer"),
                config::cache_dir().join("webplayer"),
                Mode::Headless,
                st.block_ads,
                // An account without ads: the hidden page needs no pictures.
                st.last_tier == "premium",
                st.effects.enabled.then(|| super::effects::SINK.to_string()),
                volume,
                Arc::new(move |v| {
                    if v["type"] == "show_liquify" {
                        (me.listener)(EngineEvent::ShowLiquify);
                    } else if v["type"] == "primed" {
                        // Spotify restored another song (played elsewhere
                        // since): what it shows now is what play plays.
                        if v["same"] == false {
                            log::info!("Spotify's player came back on another song; play continues that one");
                            me.inner.lock().web_resume = None;
                        }
                    } else {
                        if v["type"] == "playback_state" {
                            me.inner.lock().state.status = match v["status"].as_str() {
                                Some("playing") => "playing",
                                Some("paused") => "paused",
                                _ => "idle",
                            };
                        }
                        me.emit(v)
                    }
                }),
                Arc::new(move |ws: WebStatus| {
                    me2.inner.lock().status.web = ws;
                    me2.emit_status();
                }),
            )
        }
        .await;
        let mut i = self.inner.lock();
        i.status.widevine_installing = false;
        i.status.connecting = false;
        match res {
            Ok(w) => {
                // The page's own sound: the phone's effects and the visualizer's meter.
                let _ = w.set_fx(&super::dsp::effects());
                let _ = w.set_viz(super::dsp::viz_wanted());
                i.web = Some(w);
                i.web_last_active = Some(Instant::now());
                i.status.connected = true;
                drop(i);
                self.emit_status();
                Ok(())
            }
            Err(e) => {
                i.status.connected = false;
                i.status.error = Some(format!("Couldn't start the Spotify web player: {e}"));
                drop(i);
                self.emit_status();
                Err(e)
            }
        }
    }

    /// The running web player (Free route), if any.
    pub fn web(&self) -> Option<WebPlayer> {
        self.inner.lock().web.clone().filter(|w| w.status().running)
    }

    /// The player's signed-in Spotify session: its profile's spotify.com cookies (name,
    /// value, domain, path, secure, http_only, expires in Unix seconds), to sign Liquify in
    /// on the person's other device. Read from the profile's own cookie file (a copy, so it
    /// works while the player runs): Qt's cookie store doesn't report cookies it loaded
    /// from disk (seen: only the page's new ones came back, never the sign-in).
    pub async fn export_session(&self) -> Result<Value> {
        tokio::task::spawn_blocking(profile_session).await?
    }

    /// Search through Spotify's own search page in the web player (Free
    /// route; started headless if it isn't running). Answers arrive on the
    /// receiver: the overview, then the full songs tab.
    pub async fn web_search(&self, q: &str) -> Result<tokio::sync::mpsc::UnboundedReceiver<Value>> {
        if !self.is_webplayer() {
            bail!("Spotify's web search runs only on the Free route");
        }
        let web = match self.web() {
            Some(w) => w,
            None => {
                self.use_webplayer().await?;
                self.web().ok_or_else(|| anyhow!("The Spotify web player didn't start"))?
            }
        };
        let rx = web.search(q)?;
        self.inner.lock().web_last_active = Some(Instant::now());
        Ok(rx)
    }

    /// Play goes on from where Spotify's player was when it was stopped
    /// for being idle: started again first (seconds), unless a pre-warm
    /// already did.
    pub fn resume_wakes(&self) -> bool {
        let i = self.inner.lock();
        i.status.backend == "webplayer" && i.web_resume.is_some()
    }

    /// Spotify plays through its web player, which runs, but its page
    /// hasn't set up its controls yet (seconds after it loads): a play
    /// waits for them.
    pub fn web_play_waits(&self) -> bool {
        let i = self.inner.lock();
        i.status.backend == "webplayer" && i.web.as_ref().is_some_and(|w| w.status().running && !w.controls_ready())
    }

    /// Spotify plays through its web player and that isn't running: the
    /// next start boots it first (seconds).
    pub fn web_cold(&self) -> bool {
        let i = self.inner.lock();
        i.status.backend == "webplayer" && !i.web.as_ref().is_some_and(|w| w.status().running)
    }

    /// Someone is at Liquify (its window got the focus or the pointer)
    /// while Spotify's player isn't running: it starts in the background,
    /// so the first song doesn't wait for it. Measured live: a cold first
    /// play took ~11 s, ~7.6 s of it Spotify's page booting and restoring
    /// its session; on a running player a song starts in ~3.5 s. With a
    /// song to play on (stopped for being idle), that song is also made
    /// ready, and play then starts at once (~0.6 s). (Readying the restored
    /// song doesn't speed up another one: 4.8 s against 3.5 s, measured.)
    /// Unused, it stops again after the idle time like any other, and the
    /// next pre-warm waits [`PREWARM_QUIET`].
    pub async fn prewarm(&self) {
        self.prewarm_if(false).await
    }

    /// [`Engine::prewarm`]; `sure`: the person is certainly at Liquify (came back to it,
    /// touched it), so an earlier pre-warm that went unused doesn't hold this one back.
    /// (The quiet time is for a pointer that only passes over the window.)
    pub async fn prewarm_if(&self, sure: bool) {
        let resume = {
            let mut i = self.inner.lock();
            let asleep = i.status.backend == "webplayer" && !i.web.as_ref().is_some_and(|w| w.status().running);
            let quiet = !sure && i.prewarm_quiet_until.is_some_and(|t| Instant::now() < t);
            if !asleep || quiet || i.warming || i.signin.is_some() || i.status.web.logged_in == Some(false) {
                return;
            }
            i.warming = true;
            i.web_resume.clone()
        };
        let started = async {
            if widevine::installed().is_none() || !web_profile_has_session() {
                return Ok(None);
            }
            log::info!("starting Spotify's web player ahead of play (someone is at Liquify{})", if resume.is_some() { "; readying the song to play on" } else { "" });
            self.use_webplayer().await?;
            anyhow::Ok(self.inner.lock().web.clone())
        }
        .await;
        let web = {
            let mut i = self.inner.lock();
            i.warming = false;
            match started {
                // (Still the same song to play on: nothing else started meanwhile.)
                Ok(Some(web)) => {
                    i.web_prewarmed = true;
                    resume.filter(|r| i.web_resume.as_ref() == Some(r)).map(|r| (web, r))
                }
                Ok(None) => None,
                Err(e) => {
                    log::debug!("pre-warm: {e:#}");
                    None
                }
            }
        };
        if let Some((web, resume)) = web
            && let Err(e) = tokio::task::spawn_blocking(move || web.prime(&resume)).await.map_err(anyhow::Error::from).and_then(|r| r)
        {
            log::debug!("pre-warm: {e:#}");
        }
    }

    /// Spotify's songs can play here: its web player runs on this system, or librespot is
    /// connected.
    pub fn can_play(&self) -> bool {
        super::webplayer::AVAILABLE || (self.status().connected && !self.is_webplayer())
    }

    /// The Free route (Spotify's web player) is the one selected.
    pub fn is_webplayer(&self) -> bool {
        self.inner.lock().status.backend == "webplayer"
    }

    #[cfg(test)]
    pub fn pretend_webplayer(&self) {
        self.inner.lock().status.backend = "webplayer".into();
    }

    /// Connect using a fresh OAuth access token (after login) or the stored
    /// reusable credentials (normal startup). `tier_hint` comes from the Web API
    /// when Spotify reports it; otherwise the last known plan is used, and
    /// librespot reports the real plan right after it logs in.
    pub async fn start(&self, access_token: Option<String>, tier_hint: Option<String>) -> Result<()> {
        if let Some(t) = tier_hint.as_deref().filter(|t| !t.is_empty()) {
            self.remember_tier(t);
        }
        let settings = config::load_settings();
        if !librespot_usable(&settings.last_tier, settings.librespot_failed_at) {
            self.select_webplayer();
            return Ok(());
        }
        self.stop();
        let cache = cache(&settings)?;
        let creds = match access_token {
            Some(t) => Credentials::with_access_token(t),
            None => cache.credentials().ok_or_else(|| anyhow!("Not logged in to Spotify"))?,
        };
        let generation = {
            let mut i = self.inner.lock();
            i.generation += 1;
            i.status.connecting = true;
            i.status.error = None;
            i.status.device_name = settings.device_name.clone();
            i.status.bitrate = settings.bitrate;
            i.generation
        };
        self.emit_status();

        let res = self.connect(&settings, cache, creds, generation).await;
        if let Err(e) = &res {
            let mut i = self.inner.lock();
            i.status.connecting = false;
            i.status.connected = false;
            i.status.error = Some(e.to_string());
            drop(i);
            self.emit_status();
        }
        res
    }

    async fn connect(&self, settings: &Settings, cache: Cache, creds: Credentials, generation: u64) -> Result<()> {
        let session = Session::new(crate::core::spotify_api::session_config(false), Some(cache));
        let player_config = PlayerConfig {
            bitrate: bitrate_of(settings.bitrate),
            normalisation: settings.normalisation,
            gapless: true,
            ..PlayerConfig::default()
        };
        let mixer_fn = mixer::find(Some("softvol")).ok_or_else(|| anyhow!("software mixer unavailable"))?;
        let mixer = mixer_fn(MixerConfig::default()).map_err(|e| anyhow!("mixer: {e}"))?;
        #[cfg(target_os = "linux")]
        let make_sink = {
            let backend = audio_backend::find(Some("pulseaudio".into())).ok_or_else(|| anyhow!("PulseAudio/PipeWire backend unavailable"))?;
            // With effects on, librespot plays into the effects chain, which goes on to the device.
            let device = if settings.effects.enabled { Some(super::effects::SINK.to_string()) } else { Some(settings.output_device.trim().to_string()).filter(|d| !d.is_empty()) };
            move || backend(device, AudioFormat::default())
        };
        #[cfg(target_os = "linux")]
        let make_sink = move || -> Box<dyn audio_backend::Sink> { Box::new(super::louder::Louder::new(make_sink())) };
        // Android, Windows: Liquify's own output (rodio: AAudio, WASAPI), see android_sink.rs.
        #[cfg(not(target_os = "linux"))]
        let make_sink = || -> Box<dyn audio_backend::Sink> { Box::new(super::louder::Louder::new(Box::new(super::android_sink::AndroidSink::new()))) };
        let player = Player::new(player_config, session.clone(), mixer.get_soft_volume(), make_sink);
        let mut events = player.get_player_event_channel();
        let initial = pct_to_vol(self.inner.lock().state.volume.max(1));
        let connect_config = ConnectConfig {
            name: settings.device_name.clone(),
            device_type: if cfg!(target_os = "android") { DeviceType::Smartphone } else { DeviceType::Computer },
            initial_volume: initial,
            ..ConnectConfig::default()
        };
        let (spirc, task) = match Spirc::new(connect_config, session.clone(), creds, player, mixer).await {
            Ok(x) => x,
            Err(e) => {
                // A non-Premium login ends the session; that's a plan, not an error.
                if let Some(t) = session.get_user_attribute("type").filter(|t| t != "premium") {
                    self.remember_tier(&t);
                    self.select_webplayer();
                    return Ok(());
                }
                return Err(anyhow!("Spotify connection failed: {e}"));
            }
        };
        let spirc = Arc::new(spirc);
        {
            let mut i = self.inner.lock();
            if i.generation != generation {
                let _ = spirc.shutdown();
                return Ok(());
            }
            i.spirc = Some(spirc.clone());
            i.session = Some(session.clone());
            i.status.connecting = false;
            i.status.connected = true;
            i.status.has_credentials = true;
            i.status.username = Some(session.username()).filter(|u| !u.is_empty());
        }
        self.inner.lock().status.backend = "librespot".into();
        self.emit_status();
        self.emit(json!({"type": "auth_state", "logged_in": true, "is_active": false, "device_name": settings.device_name}));

        // Plan detection: Spotify sends the account attributes right after login.
        let me = self.clone();
        let sess = session.clone();
        tokio::spawn(async move {
            for _ in 0..50 {
                if let Some(t) = sess.get_user_attribute("type") {
                    me.remember_tier(&t);
                    me.emit_status();
                    // Not Premium (the plan wasn't known at sign-in, e.g.
                    // Spotify was busy): librespot can't play for it, so
                    // Spotify's player takes over now, not after a restart.
                    if !tier_uses_librespot(Some(&t)) && me.inner.lock().generation == generation {
                        me.switch_to_webplayer(Some(t)).await;
                    }
                    return;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });

        // Premium: does Spotify give this account's librespot decryption keys?
        // Asked once, before anything plays, so a refusal never shows as
        // songs failing: Spotify's own web player plays instead.
        let me = self.clone();
        let sess = session.clone();
        tokio::spawn(async move {
            for _ in 0..50 {
                if sess.get_user_attribute("type").is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if sess.get_user_attribute("type").as_deref() != Some("premium") {
                return;
            }
            match keys_given(&sess).await {
                Some(false) if me.inner.lock().generation == generation => {
                    log::warn!("Spotify refuses decryption keys to librespot for this account");
                    me.switch_to_webplayer(None).await;
                }
                Some(true) => log::info!("librespot gets decryption keys for this account"),
                _ => {}
            }
        });

        // Connect task: when it ends the session is gone; reconnect unless we stopped it.
        let me = self.clone();
        tokio::spawn(async move {
            task.await;
            if me.inner.lock().generation != generation {
                return;
            }
            if let Some(t) = session.get_user_attribute("type").filter(|t| t != "premium") {
                // Free/other plan: librespot ended the session by design. Switch routes.
                me.remember_tier(&t);
                me.select_webplayer();
                return;
            }
            {
                let mut i = me.inner.lock();
                i.spirc = None;
                i.session = None;
                i.status.connected = false;
                i.status.error = Some("Disconnected from Spotify; reconnecting…".into());
            }
            me.emit_status();
            me.emit(json!({"type": "playback_changed", "status": "idle"}));
            let _ = me.reconnect_tx.send(generation);
        });

        // Player events -> frontend vocabulary.
        let me = self.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if me.inner.lock().generation != generation {
                    break;
                }
                me.on_player_event(ev);
            }
        });
        Ok(())
    }

    fn set_status(&self, status: &'static str, position_ms: u32) {
        let pos = {
            let mut i = self.inner.lock();
            i.state.status = status;
            i.state.position_ms = position_ms;
            i.state.ts = now_ms();
            i.state.position()
        };
        self.emit(json!({"type": "playback_changed", "status": status}));
        self.emit(json!({"type": "position_sync", "position": pos}));
    }

    fn on_player_event(&self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::TrackChanged { audio_item } => {
                let entity = item_entity(&audio_item, None);
                self.inner.lock().state.item = Some(entity.clone());
                self.emit(json!({"type": "track_changed", "item": entity}));
                // Album URI isn't part of AudioItem; look it up for "go to album".
                let session = self.inner.lock().session.clone();
                if let (Some(session), SpotifyUri::Track { .. }) = (session, &audio_item.track_id) {
                    let me = self.clone();
                    tokio::spawn(async move {
                        use librespot_metadata::Metadata;
                        if let Ok(t) = librespot_metadata::Track::get(&session, &audio_item.track_id).await
                        {
                            let album_uri = t.album.id.to_uri();
                            let entity = item_entity(&audio_item, Some(&album_uri));
                            let mut i = me.inner.lock();
                            if i.state.item.as_ref().map(|x| x["uri"] == entity["uri"]).unwrap_or(false) {
                                i.state.item = Some(entity.clone());
                                drop(i);
                                me.emit(json!({"type": "track_changed", "item": entity}));
                            }
                        }
                    });
                }
            }
            PlayerEvent::Loading { position_ms, .. } => self.set_status("buffering", position_ms),
            PlayerEvent::Playing { position_ms, .. } => {
                self.inner.lock().unavailable.clear();
                self.set_status("playing", position_ms)
            }
            PlayerEvent::Paused { position_ms, .. } => self.set_status("paused", position_ms),
            PlayerEvent::Stopped { .. } => self.set_status("idle", 0),
            PlayerEvent::Seeked { position_ms, .. } | PlayerEvent::PositionCorrection { position_ms, .. } | PlayerEvent::PositionChanged { position_ms, .. } => {
                let pos = {
                    let mut i = self.inner.lock();
                    i.state.position_ms = position_ms;
                    i.state.ts = now_ms();
                    i.state.position()
                };
                self.emit(json!({"type": "position_sync", "position": pos}));
            }
            PlayerEvent::VolumeChanged { volume } => {
                let pct = vol_to_pct(volume);
                self.inner.lock().state.volume = pct;
                self.emit(json!({"type": "volume_changed", "volume": pct}));
            }
            PlayerEvent::ShuffleChanged { shuffle } => {
                let o = {
                    let mut i = self.inner.lock();
                    i.state.shuffle = shuffle;
                    i.state.options()
                };
                self.emit(json!({"type": "options_changed", "options": o}));
            }
            PlayerEvent::RepeatChanged { context, track } => {
                let o = {
                    let mut i = self.inner.lock();
                    i.state.repeat_context = context;
                    i.state.repeat_track = track;
                    i.state.options()
                };
                self.emit(json!({"type": "options_changed", "options": o}));
            }
            PlayerEvent::Unavailable { track_id, .. } => {
                let (give_up, plan) = {
                    let mut i = self.inner.lock();
                    let plan = i.session.as_ref().and_then(|s| s.get_user_attribute("type"));
                    let streak = i.unavailable.hit(Instant::now(), &track_id.to_uri());
                    (streak || plan.as_deref().is_some_and(|t| !tier_uses_librespot(Some(t))), plan)
                };
                log::warn!("librespot couldn't load {} (plan {plan:?})", track_id.to_uri());
                if give_up {
                    let me = self.clone();
                    tokio::spawn(async move { me.switch_to_webplayer(plan).await });
                } else {
                    // (The player plays it from YouTube Music instead, or says it's skipped.)
                    self.emit(json!({"type": "unavailable", "uri": track_id.to_uri()}));
                }
            }
            _ => {}
        }
    }

    fn spirc(&self) -> Result<Arc<Spirc>> {
        self.inner.lock().spirc.clone().ok_or_else(|| anyhow!("Not connected to Spotify"))
    }

    pub async fn send(&self, cmd: Value) -> Result<()> {
        let name = cmd["command"].as_str().ok_or_else(|| anyhow!("missing command name"))?;
        let (is_web, web) = {
            let i = self.inner.lock();
            (i.status.backend == "webplayer", i.web.clone().filter(|w| w.status().running))
        };
        if is_web {
            let ahead = name == "prefetch";
            // The player was stopped while idle (and may have been started
            // again ahead of play): play goes on from where it was, and a
            // seek meanwhile moves that place. A new start replaces it.
            let wake = {
                let mut i = self.inner.lock();
                match name {
                    "seek" if i.web_resume.is_some() => {
                        if let Some(r) = i.web_resume.as_mut() {
                            r.seek(cmd["position_ms"].as_u64().unwrap_or(0));
                        }
                        if web.is_none() {
                            return Ok(());
                        }
                        None
                    }
                    "play" if cmd["uri"].is_null() => i.web_resume.take(),
                    "play" | "load" => {
                        i.web_resume = None;
                        None
                    }
                    _ => None,
                }
            };
            if let Some(r) = wake {
                let web = match web {
                    Some(w) => w,
                    None => {
                        log::info!("starting Spotify's web player again to play on from {:.0} s", r.pos);
                        if let Err(e) = self.use_webplayer().await {
                            self.inner.lock().web_resume = Some(r);
                            return Err(e);
                        }
                        self.inner.lock().web.clone().ok_or_else(|| anyhow!("The Spotify web player didn't start"))?
                    }
                };
                let res = tokio::task::spawn_blocking(move || web.resume(&r)).await?;
                self.inner.lock().web_last_active = Some(Instant::now());
                return res;
            }
            let web = match web {
                Some(w) => w,
                // A list being looked at: the web player starts now, with it
                // (Spotify's web app takes ~5 s to boot, so the first song
                // picked from it then starts in ~2 s instead of ~7 s). Only
                // when it can start without asking anything: Widevine is
                // there and the web player has been signed in before.
                None if ahead => {
                    let can = {
                        let i = self.inner.lock();
                        i.signin.is_none() && i.status.web.logged_in != Some(false)
                    } && widevine::installed().is_some()
                        && web_profile_has_session();
                    if !can {
                        return Ok(());
                    }
                    log::info!("starting Spotify's web player for the list being looked at");
                    self.use_webplayer().await?;
                    self.inner.lock().web.clone().ok_or_else(|| anyhow!("The Spotify web player didn't start"))?
                }
                // Nothing to pause/seek in a player that isn't running.
                None if !matches!(name, "play" | "load" | "open_page") => return Ok(()),
                None => {
                    self.use_webplayer().await?;
                    self.inner.lock().web.clone().ok_or_else(|| anyhow!("The Spotify web player didn't start"))?
                }
            };
            let r = tokio::task::spawn_blocking(move || web.send(&cmd)).await?;
            // (Opening a list ahead of time isn't listening: it doesn't keep
            // an idle web player running.)
            if !ahead {
                self.inner.lock().web_last_active = Some(Instant::now());
            }
            return r;
        }
        if name == "get_state" || name == "get_auth_state" {
            let (snap, connected, dev) = {
                let i = self.inner.lock();
                (i.state.snapshot(), i.status.connected, i.status.device_name.clone())
            };
            if name == "get_state" {
                self.emit(snap);
            } else {
                self.emit(json!({"type": "auth_state", "logged_in": connected, "is_active": false, "device_name": dev}));
            }
            return Ok(());
        }
        let spirc = self.spirc()?;
        if (name == "play" && cmd["uri"].is_string()) || name == "load" {
            self.inner.lock().last_start = Some(cmd.clone());
        }
        let enabled = || cmd["enabled"].as_bool().unwrap_or(false);
        let r = match name {
            "play" => match cmd["uri"].as_str() {
                Some(uri) => return self.load(&spirc, Some(uri.to_string()), None, None, None),
                None => {
                    if self.inner.lock().state.item.is_none() {
                        bail!("Nothing to resume — pick something to play");
                    }
                    spirc.play()
                }
            },
            "load" => {
                let uris = cmd["uris"].as_array().map(|a| a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect::<Vec<_>>());
                return self.load(
                    &spirc,
                    cmd["context_uri"].as_str().map(str::to_string),
                    uris,
                    cmd["offset_uri"].as_str().map(str::to_string),
                    cmd["offset_index"].as_u64().map(|x| x as u32),
                );
            }
            "pause" => spirc.pause(),
            "skip_next" => spirc.next(),
            "skip_prev" => spirc.prev(),
            "seek" => spirc.set_position_ms(cmd["position_ms"].as_u64().unwrap_or(0) as u32),
            "set_volume" => {
                let pct = cmd["volume"].as_u64().unwrap_or(0).min(100) as u8;
                self.inner.lock().state.volume = pct;
                spirc.set_volume(pct_to_vol(pct))
            }
            "set_shuffle" => spirc.shuffle(enabled()),
            "set_repeat_context" => spirc.repeat(enabled()),
            "set_repeat_track" => spirc.repeat_track(enabled()),
            "add_to_queue" => {
                let uri = cmd["uri"].as_str().unwrap_or("");
                let parsed = SpotifyUri::from_uri(uri).map_err(|e| anyhow!("bad URI {uri}: {e}"))?;
                spirc.add_to_queue(parsed)
            }
            "clear_queue" => spirc.clear_queue(),
            "activate" => spirc.activate(),
            "get_queue" => Ok(()),
            other => bail!("unknown command: {other}"),
        };
        r.map_err(|e| anyhow!("{name}: {e}"))
    }

    fn load(&self, spirc: &Spirc, context_uri: Option<String>, uris: Option<Vec<String>>, offset_uri: Option<String>, offset_index: Option<u32>) -> Result<()> {
        let options = LoadRequestOptions {
            start_playing: true,
            seek_to: 0,
            context_options: None,
            // An index is exact (duplicates); a URI picks the first copy.
            playing_track: offset_index.map(PlayingTrack::Index).or(offset_uri.map(PlayingTrack::Uri)),
        };
        let req = match (context_uri, uris) {
            (Some(c), _) => LoadRequest::from_context_uri(c, options),
            (None, Some(u)) if !u.is_empty() => LoadRequest::from_tracks(u, options),
            _ => bail!("nothing to play"),
        };
        spirc.activate()?;
        spirc.load(req)?;
        Ok(())
    }

    /// Stop everything (librespot and the Spotify-app controller; the app itself keeps running).
    /// Liquify is quitting: the Spotify component (and a sign-in) end
    /// cleanly, so the session they saved is written out, before Liquify
    /// exits (its exit would otherwise kill them at once).
    pub fn shutdown(&self) {
        let (web, signin) = {
            let mut i = self.inner.lock();
            (i.web.take(), i.signin.take())
        };
        for w in [web, signin].into_iter().flatten() {
            w.stop_blocking(Duration::from_millis(2500));
        }
        self.stop();
    }

    pub fn stop(&self) {
        if let Some(web) = self.inner.lock().web.take() {
            web.stop();
        }
        {
            let mut i = self.inner.lock();
            i.web_resume = None;
            i.web_prewarmed = false;
            i.status.backend = "none".into();
        }
        self.stop_librespot();
    }

    fn stop_librespot(&self) {
        let spirc = {
            let mut i = self.inner.lock();
            i.generation += 1;
            i.session = None;
            i.status.connected = false;
            i.status.connecting = false;
            i.state.item = None;
            i.state.status = "idle";
            i.spirc.take()
        };
        if let Some(s) = spirc {
            let _ = s.shutdown();
        }
        self.emit_status();
    }

    /// Forget stored playback credentials.
    pub async fn logout(&self) {
        self.stop();
        {
            // Sign Spotify's web player out too: the next account signs in
            // fresh. Removed once the component has exited, and before any
            // new sign-in can start on it.
            let _profile = self.profile.clone().lock_owned().await;
            self.close_signin_now().await;
            self.stop_webplayer_wait().await;
            let _ = std::fs::remove_dir_all(config::data_dir().join("webplayer"));
            #[cfg(target_os = "android")]
            crate::android_web::forget();
        }
        let _ = std::fs::remove_file(creds_dir().join("credentials.json"));
        let _ = config::change_settings(|s| s.last_tier.clear());
        {
            let mut i = self.inner.lock();
            i.status.has_credentials = false;
            i.status.username = None;
            i.status.error = None;
            i.status.tier = None;
        }
        self.emit_status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_roundtrip() {
        for p in 0..=100u8 {
            assert_eq!(vol_to_pct(pct_to_vol(p)), p);
        }
        assert_eq!(pct_to_vol(100), u16::MAX);
        assert_eq!(pct_to_vol(250), u16::MAX);
    }

    #[test]
    fn plan_routing() {
        assert!(librespot_usable("premium", 0));
        assert!(!librespot_usable("premium", unix_now() - 3600), "failed an hour ago: web player");
        assert!(librespot_usable("premium", unix_now() - LIBRESPOT_RETRY_SECS - 1), "tried again after a month");
        assert!(!librespot_usable("free", 0));
        let mut s = UnavailableStreak::default();
        let t0 = Instant::now();
        assert!(!s.hit(t0, "a"), "one song: just that song");
        assert!(!s.hit(t0 + Duration::from_secs(3), "a"), "the same song preloaded then loaded: still one");
        assert!(s.hit(t0 + Duration::from_secs(5), "b"), "two songs in a row: librespot can't play");
        s.clear();
        assert!(!s.hit(t0 + Duration::from_secs(10), "c"));
        assert!(!s.hit(t0 + Duration::from_secs(200), "d"), "far apart: two songs");
        assert!(tier_uses_librespot(None));
        assert!(tier_uses_librespot(Some("")));
        assert!(tier_uses_librespot(Some("premium")));
        assert!(!tier_uses_librespot(Some("free")));
        assert!(!tier_uses_librespot(Some("open")));
        assert!(!tier_uses_librespot(Some("family_member_free")));
    }

    #[test]
    fn bitrate_mapping() {
        assert!(matches!(bitrate_of(96), Bitrate::Bitrate96));
        assert!(matches!(bitrate_of(160), Bitrate::Bitrate160));
        assert!(matches!(bitrate_of(320), Bitrate::Bitrate320));
        assert!(matches!(bitrate_of(1000), Bitrate::Bitrate320));
    }

    #[test]
    fn snapshot_shape() {
        let mut s = PlayState { volume: 40, repeat_track: true, ..Default::default() };
        let v = s.snapshot();
        assert_eq!(v["status"], "idle");
        assert_eq!(v["options"]["repeat"], "track");
        s.item = Some(json!({"uri": "spotify:track:x"}));
        s.status = "playing";
        let v = s.snapshot();
        assert_eq!(v["status"], "playing");
        assert_eq!(v["position"]["speed"], 1.0);
    }
}
