//! Playback: one controller in front of three engines.
//!
//! * [`local`]: local files (rodio/Symphonia), with [`queue`] for order.
//! * [`spotify_engine`]: Spotify Premium in-process via librespot, or on the
//!   Free plan Spotify's own web player ([`webplayer`]).
//!
//! The controller publishes a [`NowPlaying`] snapshot through a
//! `tokio::sync::watch` channel (UI, MPRIS and notifications subscribe) and
//! side-band [`Notice`]s (errors, engine status, window requests).

pub mod ahead;
pub mod dsp;
pub mod effects;
pub mod elsewhere;
pub mod level;
pub mod local;
pub mod louder;
pub mod opusfile;
pub mod output;
pub mod queue;
#[cfg(not(target_os = "linux"))]
pub mod android_sink;
pub mod signin;
pub mod spotify_engine;
pub mod webplayer;
pub mod widevine;
pub mod ytmusic;

mod around;
mod controls;
mod fallbacks;
mod order;
mod own;
mod saved;
mod spotify_reports;
mod start;

use crate::core::config;
use crate::core::library::Library;
use crate::core::model::{Art, Track};
use crate::core::{radio, soundcloud};
use crate::core::youtube::{self, YouTube};
use anyhow::{Result, anyhow};
use local::{LocalAudio, LocalEvent};
use parking_lot::Mutex;
pub use queue::{Mix, Origin, Repeat};
use queue::Queue;
use serde_json::{Value, json};
use spotify_engine::{Engine, EngineEvent, EngineStatus};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};
use fallbacks::*;
use own::*;
use spotify_reports::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    None,
    Local,
    Spotify,
    /// A song Spotify keeps from this country, from YouTube Music (see ytmusic.rs).
    YouTube,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NowPlaying {
    pub source: Source,
    pub title: String,
    pub artist: String,
    /// The first of its artists (`artist` has them all).
    pub main_artist: String,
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
    pub repeat: Repeat,
    pub quality: String,
    /// Spotify Free: an advertisement is playing.
    pub ad: bool,
    /// Controls Spotify currently allows (Free: none during an ad, and
    /// whatever its skip rules say).
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
    /// The song Spotify's player restored when it started (the one last played, paused):
    /// shown so Play goes on with it, but nothing has played yet this run.
    pub restored: bool,
    /// Liquify's own queue goes on after it (see [`Inner::own_order`]).
    pub own_queue: bool,
}

impl Default for NowPlaying {
    fn default() -> Self {
        Self {
            source: Source::None,
            title: String::new(),
            artist: String::new(),
            main_artist: String::new(),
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
            repeat: Repeat::Off,
            quality: String::new(),
            ad: false,
            can_next: true,
            can_prev: true,
            can_seek: true,
            restored: false,
            own_queue: false,
        }
    }
}

impl NowPlaying {
    pub fn active(&self) -> bool {
        self.source != Source::None && !self.title.is_empty()
    }
    /// Whose queue, shuffle and repeat the song is under: Liquify's own (`Local`, also while
    /// another player has the song), or its player's.
    pub fn queue_source(&self) -> Source {
        if self.own_queue { Source::Local } else { self.source }
    }
    /// Interpolated position.
    pub fn position_now(&self) -> u64 {
        // (Slowed + reverb: a song Liquify plays itself moves slower than the clock.)
        let rate = if self.source == Source::Local { dsp::speed() as f64 } else { 1.0 };
        let p = if self.playing && !self.buffering { self.position_ms + (self.position_at.elapsed().as_millis() as f64 * rate) as u64 } else { self.position_ms };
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
    /// Something to tell the listener, with a link to act on it: (message, action, link).
    Link(String, String, String),
    /// A new track started (for history, lyrics, notifications), with what
    /// plays now: the notice and the now-playing state travel separately,
    /// and the notification read the UI's copy before it had the new song.
    TrackStarted(Box<NowPlaying>),
}

enum Ev {
    Local(LocalEvent),
    Engine(EngineEvent),
    YouTube(Value),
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
    /// A song playing in place of a list's row Spotify keeps from this country (another
    /// release of it), and where that list goes on once it's over.
    stand_in: Option<StandIn>,
    /// The Spotify list playing, all of it (songs Spotify keeps from this country
    /// included: Spotify's player leaves them out, Liquify plays them in their place).
    list: Option<ListPlay>,
    /// What Spotify's web player says comes next (see [`Upcoming`]).
    spotify_next: Upcoming,
    /// When the listener last started something themselves (a row, a list): Spotify's
    /// next song after that isn't the list moving on by itself.
    started_at: Option<Instant>,
    /// The song before the one playing was one Spotify keeps from this country, played from
    /// elsewhere (list, row, context): Previous goes back to it (shuffle or not; Spotify's
    /// own Previous skips it).
    back_to: Option<(Vec<Track>, usize, Option<String>)>,
    /// The Spotify start under way (see [`Player::watch_start`]): its number, the song's
    /// title, and when Spotify was seen playing it.
    start_watch: Option<(u64, String, Option<Instant>)>,
    start_gen: u64,
    /// When the listener last pressed pause (a pause Spotify reports then is theirs).
    paused_at: Option<Instant>,
    /// The song Spotify's player last said it has loaded (playing or not).
    reported_title: String,
    /// Songs Liquify's own engine couldn't open in a row, and since when (a broken file
    /// is skipped; a run of them stops, as when the music folder went away).
    broken: (u32, Option<Instant>),
    /// The Spotify list in Liquify's own queue (everything on YouTube Music), if it's one,
    /// and how many of its rows are in: the rest join as they load ([`Player::list_grew`]).
    own_context: Option<(String, usize)>,
    /// What shuffle mixes in (chosen by the listener, kept in the settings), and which asking
    /// for suggestions is the latest: an older one's songs come too late.
    mix: Mix,
    mix_turn: u64,
    /// A song was given to Liquify's own engine and hasn't started: what the engine still
    /// says about the one before (its end, its position) doesn't count.
    loading: bool,
    /// The song on its way was playing already (its download was cut off, or it's the one
    /// shown since the start): going on with it isn't another play.
    resuming: bool,
    /// Time listened to the song in the history's last entry, not yet written there: so
    /// much, and since when it plays (see [`Player::count_heard`]).
    heard: std::time::Duration,
    playing_since: Option<Instant>,
    /// How often the song playing was cut off without getting on, and where last.
    cuts: (u32, u64),
    /// The report Spotify's player last made while the song asked for wasn't seen playing yet,
    /// and the songs asked of it last (see [`Player::watch_start`]).
    held: Option<Value>,
    asked: Vec<String>,
    /// When a song was last asked for that had to be downloaded.
    last_load: Option<Instant>,
    /// The song shown ([`Player::show_now`]) hasn't been heard yet: once it is, that's a play.
    unheard: bool,
    /// What `say_once` said.
    told: std::collections::HashSet<&'static str>,
    /// The song whose radio is on its way (see [`Player::radio_after`]), and the turn whose
    /// song was the list's last when it ended, or Next was pressed: the radio starts then.
    radio_of: Option<String>,
    at_end: Option<u64>,
}

impl Inner {
    /// Liquify's own queue says what comes next: one of its songs plays, here or in another
    /// player it's lent to ([`StandIn::own`]).
    fn own_queue(&self) -> bool {
        self.np.source == Source::Local || self.stand_in.as_ref().is_some_and(|s| s.own)
    }
    /// Its songs are the ones either side, too: this one isn't in place of one of a Spotify list.
    fn own_order(&self) -> bool {
        self.own_queue() && self.stand_in.as_ref().is_none_or(|s| s.own)
    }
}

/// Spotify's own order around its song `now`: also shuffled, songs queued there, and its own
/// picks after a list. Each song ahead with the name its queue has for it.
#[derive(Default)]
struct Upcoming {
    now: String,
    prev: Option<Track>,
    next: Vec<(Track, String)>,
}

#[derive(Clone)]
struct ListPlay {
    tracks: Vec<Track>,
    context: Option<String>,
}

/// A song Spotify keeps from this country (it shows in lists, and Spotify's player skips it).
fn is_banned(t: &Track) -> bool {
    !t.is_local() && !t.playable && !youtube::is_streamed(&t.uri)
}

/// A song of Spotify's catalogue (not an episode, nor a file from Spotify's own app).
fn is_spotify_song(uri: &str) -> bool {
    uri.starts_with("spotify:track:")
}

fn main_artist(t: &Track) -> String {
    t.artists.first().map(|a| a.0.clone()).unwrap_or_default()
}

/// The page of a song's first artist ("" when it has none).
fn artist_uri(t: &Track) -> String {
    match t.artists.first() {
        Some((_, id)) if youtube::is_streamed(id) => id.clone(),
        Some((_, id)) if !id.is_empty() => format!("spotify:artist:{id}"),
        _ => String::new(),
    }
}

/// Now Playing for `t`, the song Liquify's own engine plays from its queue.
fn show_own(inner: &mut Inner, t: &Track, duration_ms: u64) {
    inner.unheard = false;
    // From YouTube Music: its own song, or a Spotify one it plays (shown as Spotify's).
    let yt = !t.is_local();
    let np = &mut inner.np;
    np.source = Source::Local;
    np.title = t.title.clone();
    np.artist = t.artist_names();
    np.main_artist = main_artist(t);
    np.album = t.album.clone();
    np.art = if yt { t.art.for_px(640) } else { Art::File(t.path.clone()) };
    np.target = t.target().to_string();
    np.album_uri = if yt { t.album_uri.clone() } else { t.album_id.clone() }; // local: album key
    np.artist_uri = if yt { artist_uri(t) } else { String::new() };
    np.duration_ms = if duration_ms > 0 { duration_ms } else { t.duration_ms };
    np.position_ms = 0;
    np.position_at = Instant::now();
    np.can_seek = !radio::is_radio(&t.uri);
    np.quality = if radio::is_radio(&t.uri) { format!("Live · {}", t.quality) } else if yt { service(&t.uri).into() } else { t.quality.clone() };
    np.shuffle = inner.queue.shuffle;
    np.smart = inner.queue.smart;
    np.smart_ok = Some(true);
    np.repeat = inner.queue.repeat;
}

/// The streaming service `uri` is from, by name.
fn service(uri: &str) -> &'static str {
    if soundcloud::is_soundcloud(uri) { "SoundCloud" } else { "YouTube Music" }
}

/// Where `target` (a song's ID, or one Spotify plays it under) is in `tracks`.
fn row_of(tracks: &[Track], target: &str) -> Option<usize> {
    if target.is_empty() {
        return None;
    }
    tracks.iter().position(|t| t.uri == target || t.linked.iter().any(|l| l == target))
}

#[derive(Clone)]
pub struct Player {
    pub engine: Engine,
    /// Where songs Spotify keeps from this country play (set once Spotify is there).
    elsewhere: Arc<std::sync::OnceLock<elsewhere::Elsewhere>>,
    /// YouTube Music's player, for songs Spotify keeps from this country.
    pub ytm: ytmusic::YtMusic,
    /// YouTube Music's catalogue and audio (its songs play on the local engine).
    pub youtube: YouTube,
    /// Home and Search show YouTube Music: Spotify's player isn't started ahead of play.
    youtube_first: Arc<std::sync::atomic::AtomicBool>,
    /// Everything plays from YouTube Music (see [`Player::set_youtube_all`]).
    youtube_all: Arc<std::sync::atomic::AtomicBool>,
    pub effects: effects::Effects,
    local: LocalAudio,
    level: level::Leveller,
    /// Counts what's asked to play: a song still on its way when something else was picked
    /// finds it moved on, and doesn't start.
    turn: Arc<std::sync::atomic::AtomicU64>,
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
        louder::allow(settings.louder);
        let local_volume = local_volume.min(louder::most());
        louder::set_volume(local_volume);
        let np = NowPlaying { volume: local_volume, ..Default::default() };
        let (np_tx, np_rx) = watch::channel(np.clone());

        let tx = ev_tx.clone();
        // With effects on, local files play into the effects chain.
        let device = if settings.effects.enabled && !dsp::IN_APP_EFFECTS { effects::SINK.to_string() } else { settings.output_device.clone() };
        let level = level::Leveller::new(library.clone(), settings.normalisation);
        let local = LocalAudio::new(Arc::new(move |e| drop(tx.send(Ev::Local(e)))), local_volume, device, settings.match_sample_rate, level.clone());
        local.crossfade(settings.crossfade());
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
        engine.spawn_idle_reaper(|| {
            let s = config::load_settings();
            // (Everything plays from YouTube Music: Spotify's player had one song to play.)
            if s.youtube_all { s.webplayer_idle_minutes.min(1) } else { s.webplayer_idle_minutes }
        });

        let tx = ev_tx.clone();
        let ytm = ytmusic::YtMusic::new(Arc::new(move |v| drop(tx.send(Ev::YouTube(v)))));
        let p = Self {
            engine,
            elsewhere: Arc::new(std::sync::OnceLock::new()),
            ytm,
            youtube: YouTube::new(),
            youtube_first: Default::default(),
            youtube_all: Arc::new(settings.youtube_all.into()),
            effects: fx,
            local,
            level,
            inner: Arc::new(Mutex::new(Inner { queue: Queue::default(), np, web_list: vec![], superseded: None, pending_start: None, spotify_next: Upcoming::default(), stand_in: None, list: None, started_at: None, back_to: None, start_watch: None, start_gen: 0, paused_at: None, reported_title: String::new(), broken: (0, None), own_context: None, mix: Mix::parse(&settings.shuffle_mix), mix_turn: 0, loading: false, resuming: false, heard: Default::default(), playing_since: None, cuts: (0, 0), held: None, asked: vec![], last_load: None, unheard: false, told: Default::default(), radio_of: None, at_end: None })),
            turn: Default::default(),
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
                    Ev::YouTube(v) => me.on_youtube(&v),
                }
            }
        });
        (p, np_rx, notice_rx)
    }

    pub fn now(&self) -> NowPlaying {
        let g = self.inner.lock();
        NowPlaying { own_queue: g.own_order(), ..g.np.clone() }
    }

    /// Time listened so far to the song playing, taken out to be written to the history.
    fn count_heard(g: &mut Inner) -> std::time::Duration {
        if let Some(at) = g.playing_since.take() {
            g.heard += at.elapsed();
        }
        // (The history's last entry is a song: time with a station isn't its.)
        if g.np.playing && !g.np.buffering && !g.np.ad && !radio::is_radio(&g.np.target) {
            g.playing_since = Some(Instant::now());
        }
        g.heard
    }

    /// Writes the time listened to the history's last entry (it's the song playing).
    fn save_heard(&self) {
        let ms = std::mem::take(&mut self.inner.lock().heard).as_millis() as u64;
        if ms > 0 {
            let lib = self.library.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = lib.lock().history_heard(ms) {
                    log::warn!("history: {e}");
                }
            });
        }
    }

    fn publish(&self) {
        let (np, heard) = {
            let mut g = self.inner.lock();
            let heard = Self::count_heard(&mut g);
            (NowPlaying { own_queue: g.own_order(), ..g.np.clone() }, heard)
        };
        // (Every half minute, and at a pause: little is lost if Liquify is killed.)
        if heard >= std::time::Duration::from_secs(30) || (!np.playing && heard >= std::time::Duration::from_secs(1)) {
            self.save_heard();
            self.save_position();
        }
        self.np_tx.send_if_modified(|cur| {
            if *cur != np {
                *cur = np;
                true
            } else {
                false
            }
        });
    }

    /// Where a song plays from instead: said for the first one, later ones just play (every
    /// fourteenth song had something to say).
    fn say_once(&self, about: &'static str, text: String) {
        if self.inner.lock().told.insert(about) {
            self.notice(Notice::Info(text));
        }
    }

    fn notice(&self, n: Notice) {
        if matches!(n, Notice::QueueChanged) {
            self.save_queue();
        }
        let _ = self.notice_tx.send(n);
    }

    /// A song started: the history's next entry (the time listened up to now is the last
    /// one's).
    fn record_history(&self, source: &str, np: &NowPlaying) {
        let before = {
            let mut g = self.inner.lock();
            Self::count_heard(&mut g);
            std::mem::take(&mut g.heard).as_millis() as u64
        };
        let lib = self.library.clone();
        let p = crate::core::library::Play {
            source: source.to_string(),
            title: np.title.clone(),
            artist: np.artist.clone(),
            album: np.album.clone(),
            target: np.target.clone(),
            main_artist: np.main_artist.clone(),
            artist_uri: np.artist_uri.clone(),
            album_uri: np.album_uri.clone(),
            art: match &np.art {
                Art::Url(u) => u.clone(),
                _ => String::new(),
            },
            duration_ms: np.duration_ms,
        };
        tokio::spawn(async move {
            let (l, play) = (lib.clone(), p.clone());
            let wrote = tokio::task::spawn_blocking(move || {
                let lib = l.lock();
                lib.history_heard(before).and_then(|_| lib.history_add(&play))
            });
            match wrote.await {
                Ok(Ok(())) => crate::core::listens::tell(lib, Some(p)).await,
                Ok(Err(e)) => log::warn!("history: {e}"),
                Err(_) => {}
            }
        });
    }

    /// [`Player::prewarm`]; `sure`: the person is certainly at Liquify (see
    /// `Engine::prewarm_if`).
    /// Home and Search show YouTube Music (`on`) or Spotify. Switching to YouTube Music lets
    /// Spotify's player go when nothing plays through it (a few hundred MB, and its page
    /// keeps working in the background); it starts again for the next Spotify song.
    pub fn set_youtube_first(&self, on: bool) {
        let was = self.youtube_first.swap(on, std::sync::atomic::Ordering::Relaxed);
        if on && !was && self.source() != Source::Spotify && self.engine.status().web.running {
            log::info!("YouTube Music chosen: Spotify's player goes until a Spotify song plays");
            self.engine.stop_webplayer();
        }
    }

    /// Everything plays from YouTube Music (the setting).
    pub fn youtube_all(&self) -> bool {
        // (Where Spotify's player can't run and librespot gets no keys, nothing else plays.)
        self.youtube_all.load(std::sync::atomic::Ordering::Relaxed) || !self.engine.can_play()
    }

    /// Everything plays from YouTube Music from here on (`on`), Spotify's songs and lists
    /// too: on Liquify's own engine and queue, each song by its match there. What Spotify
    /// plays right now moves over, at the same place, and Spotify's player goes (a few
    /// hundred MB). Off: the next song picked plays on Spotify again.
    pub async fn set_youtube_all(&self, on: bool) -> Result<()> {
        if self.youtube_all.swap(on, std::sync::atomic::Ordering::Relaxed) == on || !on {
            return Ok(());
        }
        let np = self.now();
        let r = if np.source == Source::Spotify && np.playing { self.move_to_youtube().await } else { Ok(()) };
        if r.is_ok() && self.engine.status().web.running {
            log::info!("everything plays from YouTube Music: Spotify's player goes");
            self.engine.stop_webplayer();
        }
        r
    }

    /// The song Spotify's player has goes on from YouTube Music, at the same place in it,
    /// with its list after it when Liquify knows that.
    async fn move_to_youtube(&self) -> Result<()> {
        let (np, list) = {
            let g = self.inner.lock();
            (g.np.clone(), g.list.clone())
        };
        let (tracks, row, context) = match list.and_then(|l| row_of(&l.tracks, &np.target).map(|i| (l.tracks, i, l.context))) {
            Some(l) => l,
            None => (self.songs_of(&np.target).await?, 0, None),
        };
        if !np.playing {
            // (Play was pressed: shown as starting meanwhile.)
            {
                let mut g = self.inner.lock();
                g.np.playing = true;
                g.np.buffering = true;
            }
            self.publish();
        }
        // Its audio first, all of it: Spotify's player plays on until then, and the place
        // in the song can be found at once. (Without it, the song starts over below, or
        // Spotify plays it after all.)
        if let Ok(Some(id)) = self.youtube.match_song(&tracks[row]).await {
            let _ = self.youtube.audio_file(&id).await;
        }
        let now = self.now();
        if now.target != np.target || now.source != Source::Spotify {
            return Ok(()); // another song meanwhile
        }
        self.inner.lock().queue.shuffle = np.shuffle;
        let at = now.position_now();
        self.play_list(tracks, row, context).await?;
        if at > 3000 {
            self.seek(at).await?;
        }
        Ok(())
    }

    /// A sound of its own beside the queue (First Notes): it's no play, and nothing shows it.
    /// Made once: its thread stays.
    pub fn clip(&self) -> LocalAudio {
        let s = config::load_settings();
        let device = if s.effects.enabled && !dsp::IN_APP_EFFECTS { effects::SINK.to_string() } else { s.output_device };
        LocalAudio::new(Arc::new(|_| {}), 0, device, false, self.level.clone())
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
        self.tell_louder(); // (the room the chain needs)
        Ok(())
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
    /// Every song Liquify plays itself at the same loudness (see level.rs).
    pub fn set_even_loudness(&self, on: bool) {
        self.level.set_on(on);
    }
    pub fn set_match_rate(&self, on: bool) {
        self.local.match_rate(on);
    }
    /// Songs Liquify plays itself blend into each other over this long (None: they don't).
    pub fn set_crossfade(&self, over: Option<std::time::Duration>) {
        self.local.crossfade(over);
    }

    pub fn shutdown(&self) {
        // Where the song was, for the next start.
        let np = self.now();
        let heard = {
            let mut g = self.inner.lock();
            Self::count_heard(&mut g);
            std::mem::take(&mut g.heard).as_millis() as u64
        };
        // (Quitting doesn't wait for whoever holds the library.)
        if let Some(l) = self.library.try_lock_for(std::time::Duration::from_secs(1)) {
            let _ = l.history_heard(heard);
        }
        if !np.restored {
            self.save_queue_now();
        }
        self.ytm.shutdown();
        self.local.stop();
        self.engine.shutdown();
    }
}

#[cfg(test)]
mod tests;
