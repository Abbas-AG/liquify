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
pub mod opusfile;
pub mod output;
pub mod queue;
#[cfg(not(target_os = "linux"))]
pub mod android_sink;
pub mod spotify_engine;
pub mod webplayer;
pub mod widevine;
pub mod ytlogin;
pub mod ytmusic;

use crate::core::config;
use crate::core::library::Library;
use crate::core::model::{Art, Track};
use crate::core::soundcloud;
use crate::core::youtube::{self, YouTube};
use anyhow::{Result, anyhow};
use local::{LocalAudio, LocalEvent};
use parking_lot::Mutex;
pub use queue::Repeat;
use queue::Queue;
use serde_json::{Value, json};
use spotify_engine::{Engine, EngineEvent, EngineStatus};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};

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
    /// The song playing is one Smart Shuffle added (local music).
    pub pick: bool,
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
            pick: false,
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
    np.quality = if yt { "YouTube Music".into() } else { t.quality.clone() };
    np.shuffle = inner.queue.shuffle;
    np.smart = inner.queue.smart;
    np.smart_ok = Some(true);
    np.pick = inner.queue.is_pick(t);
    np.repeat = inner.queue.repeat;
}

static WRITING_QUEUE: Mutex<()> = Mutex::new(());

/// Where the song goes on at the next start (one that's over: from its start).
fn resume_at(np: &NowPlaying) -> u64 {
    Some(np.position_now()).filter(|p| np.duration_ms == 0 || p + 1000 < np.duration_ms).unwrap_or(0)
}

/// Liquify's own queue as it was (shown again, paused, at the next start).
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedQueue {
    list: Vec<Track>,
    current: String,
    /// Where `current` is in `list` (a queued song can be in it twice).
    #[serde(default)]
    at: usize,
    position_ms: u64,
    shuffle: bool,
    /// The shuffled order and where in it (see [`Queue::shuffled`]).
    #[serde(default)]
    order: Option<(Vec<usize>, usize)>,
    repeat: u8,
}

fn saved_queue_path() -> PathBuf {
    config::data_dir().join("queue.json")
}

/// Where in the queue's song, apart from it: noted every half minute while music plays, the
/// queue itself (up to 250 KB) only when it changes. Counts when it's the newer of the two.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedPosition {
    current: String,
    position_ms: u64,
}

fn saved_position_path() -> PathBuf {
    saved_queue_path().with_file_name("queue-position.json")
}

fn write_whole(path: PathBuf, v: &impl serde::Serialize) {
    if let Ok(b) = serde_json::to_vec(v) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// The queue as last saved, at the last place noted in its song.
fn read_queue(queue: &Path, position: &Path) -> Option<SavedQueue> {
    let mut q: SavedQueue = serde_json::from_slice(&std::fs::read(queue).ok()?).ok()?;
    let saved = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if saved(position) >= saved(queue)
        && let Some(at) = std::fs::read(position).ok().and_then(|b| serde_json::from_slice::<SavedPosition>(&b).ok())
        && at.current == q.current
    {
        q.position_ms = at.position_ms;
    }
    Some(q)
}

/// A YouTube Music download that wouldn't decode: dropped from the cache so it's fetched
/// again (true), once per song and run.
fn inner_retry(t: &Track) -> bool {
    static TRIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let Some(id) = youtube::id_of(t) else { return false };
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    if tried.contains(&id) {
        return false;
    }
    let _ = std::fs::remove_file(youtube::audio_path(&id));
    tried.push(id);
    true
}

/// The streaming service `uri` is from, by name.
fn service(uri: &str) -> &'static str {
    if soundcloud::is_soundcloud(uri) { "SoundCloud" } else { "YouTube Music" }
}

/// The file `t` plays from on Liquify's own engine.
fn media_path(t: &Track) -> PathBuf {
    if t.is_local() { PathBuf::from(&t.path) } else { youtube::id_of(t).map(|id| youtube::audio_path(&id)).unwrap_or_default() }
}

/// `path` is `t`'s file: a YouTube Music song's by its video, wherever it is (a download made
/// or removed meanwhile moves it, and the song playing was taken for another one).
fn plays_from(t: &Track, path: &Path) -> bool {
    media_path(t) == path || (!t.is_local() && youtube::is_audio_file(path) && youtube::id_of(t).is_some_and(|id| youtube::song_in(path) == Some(&id)))
}

/// Where `target` (a song's ID, or one Spotify plays it under) is in `tracks`.
fn row_of(tracks: &[Track], target: &str) -> Option<usize> {
    if target.is_empty() {
        return None;
    }
    tracks.iter().position(|t| t.uri == target || t.linked.iter().any(|l| l == target))
}

struct StandIn {
    uri: String,
    title: String,
    /// Spotify has been seen playing it (only then does another song mean it's over).
    seen: bool,
    tracks: Vec<Track>,
    next: usize,
    context: Option<String>,
    /// A song of Liquify's own queue, lent to a player that has it: the queue stays as it is,
    /// and takes the song back before anything else plays ([`Player::take_back`]).
    own: bool,
}

/// How long the clicked song is shown on trust before Spotify must confirm it.
const PENDING_START: std::time::Duration = std::time::Duration::from_secs(8);
/// The same for play when Spotify's player first starts again (it was
/// stopped while idle): its page boots before the song goes on.
const PENDING_WAKE: std::time::Duration = std::time::Duration::from_secs(16);

/// How long a song waits for the network to come back.
const OFFLINE_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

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
        (Source::Local | Source::YouTube, Some(s)) if s.at.elapsed() < SUPERSEDE_WINDOW => {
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
            inner: Arc::new(Mutex::new(Inner { queue: Queue::default(), np, web_list: vec![], superseded: None, pending_start: None, stand_in: None, list: None, started_at: None, back_to: None, start_watch: None, start_gen: 0, paused_at: None, reported_title: String::new(), broken: (0, None), own_context: None, loading: false, resuming: false, heard: Default::default(), playing_since: None, cuts: (0, 0), held: None, asked: vec![], last_load: None, unheard: false, told: Default::default(), radio_of: None, at_end: None })),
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
        if g.np.playing && !g.np.buffering && !g.np.ad {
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
        tokio::task::spawn_blocking(move || {
            let lib = lib.lock();
            if let Err(e) = lib.history_heard(before).and_then(|_| lib.history_add(&p)) {
                log::warn!("history: {e}");
            }
        });
    }

    /// Whether `t` plays on Liquify's own engine and queue: local files, YouTube Music's
    /// songs (their audio is downloaded first, see core/youtube.rs), and Spotify's when
    /// everything plays from YouTube Music.
    fn own(&self, t: &Track) -> bool {
        t.is_local() || youtube::is_streamed(&t.uri) || (self.youtube_all() && is_spotify_song(&t.uri))
    }

    /// A song Spotify keeps from this country that plays all the same: from YouTube Music,
    /// as everything does.
    pub fn plays_elsewhere(&self, t: &Track) -> bool {
        is_banned(t) && self.own(t)
    }

    /// Downloads played as such (the Downloads page, no album or playlist around them) play
    /// from their files, with or without a connection, whoever plays Spotify's songs otherwise.
    fn from_downloads(&self, tracks: &[Track], context: Option<&str>) -> bool {
        context.is_none_or(str::is_empty) && youtube::all_downloaded(tracks)
    }

    /// Starts `t`, the queue's current song, on Liquify's own engine. A song from YouTube
    /// Music not in the cache shows at once and starts once its audio is downloaded; when
    /// YouTube Music won't hand out its audio, its own web player plays it (see ytmusic.rs).
    fn load_own(&self, t: &Track) {
        self.load_own_from(t, 0)
    }

    /// [`Player::load_own`] from `from` ms in: the same song going on.
    ///
    /// Whatever goes wrong, the music goes on when it can: without a network the next song
    /// on this device plays, or this one waits for the network; a video that's gone is
    /// looked for again; a song that won't play at all is skipped.
    fn load_own_from(&self, t: &Track, from: u64) {
        self.take_back();
        let turn = self.next_turn();
        let ending = {
            let mut g = self.inner.lock();
            g.loading = true;
            g.resuming = from > 0;
            self.level.set_albums(g.queue.albums());
            g.queue.ending().cloned()
        };
        // (Asked now, not once the song plays: a quick Next finds its song.)
        if let Some(last) = ending {
            self.radio_after(last, false);
        }
        if t.is_local() {
            return self.local.load(PathBuf::from(&t.path), from, true);
        }
        let path = media_path(t);
        if path.exists() {
            youtube::touch(&path);
            return self.local.load(path, from, true);
        }
        // (The song before stops now: it used to play on, and one that ended meanwhile
        // moved the queue on a second time.)
        self.local.hold();
        self.show_now(t, PENDING_WAKE);
        if from > 0 {
            self.inner.lock().np.position_ms = from;
            self.publish();
        }
        // Skipping quickly: only the song stopped at is downloaded.
        let quick = self.inner.lock().last_load.replace(Instant::now()).is_some_and(|a| a.elapsed() < std::time::Duration::from_millis(400));
        let (me, t) = (self.clone(), t.clone());
        tokio::spawn(async move {
            if quick {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if !me.wanted(turn, &t) {
                    return;
                }
            }
            let at = Instant::now();
            let (mut tries, mut again) = (0u32, 0);
            loop {
                let r = me.youtube.song_audio(&t, Some(from)).await;
                // Still the song wanted.
                if !me.wanted(turn, &t) {
                    return;
                }
                let e = match r {
                    Ok(Some(p)) => {
                        log::info!("“{}” ready to start in {} ms", t.title, at.elapsed().as_millis());
                        // (And still wanted playing: a pause meanwhile holds.)
                        let playing = me.inner.lock().np.playing;
                        return me.local.load(p, from, playing);
                    }
                    Ok(None) => return me.not_on_youtube(t, turn).await,
                    Err(e) => e,
                };
                if youtube::overtaken(&e) && again < 5 {
                    // (Left a moment ago, wanted again by now.)
                    again += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
                if youtube::offline(&e) {
                    tries += 1;
                    log::info!("YouTube Music audio for “{}”: {e:#} (try {tries})", t.title);
                    // On to the next song on this device, when there is one.
                    if tries >= 2 && from == 0 {
                        let next = {
                            let mut g = me.inner.lock();
                            let i = g.queue.upcoming(500).into_iter().position(|x| media_path(x).exists());
                            i.and_then(|i| g.queue.jump(i).cloned())
                        };
                        if let Some(n) = next {
                            me.notice(Notice::Info(format!("You're offline: “{}” isn't on this device yet, so “{}” plays", t.title, n.title)));
                            me.load_own(&n);
                            return me.notice(Notice::QueueChanged);
                        }
                    }
                    if tries == 2 {
                        me.notice(Notice::Info(format!("You're offline: “{}” plays as soon as the connection is back", t.title)));
                    }
                    if at.elapsed() > OFFLINE_WAIT {
                        return me.stop_here(format!("You're offline, and “{}” isn't on this device yet", t.title));
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(if tries < 10 { 2 } else { 10 })).await;
                    if !me.wanted(turn, &t) {
                        return;
                    }
                    continue;
                }
                log::warn!("YouTube Music audio for “{}”: {e:#}", t.title);
                return me.play_own_elsewhere(t, turn).await;
            }
        });
    }

    /// Something was asked to play: what was on its way before doesn't start anymore.
    fn next_turn(&self) -> u64 {
        self.turn.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Whether `t`, asked for in `turn`, is still what should play from Liquify's queue.
    fn wanted(&self, turn: u64, t: &Track) -> bool {
        let g = self.inner.lock();
        self.turn.load(std::sync::atomic::Ordering::Relaxed) == turn && g.np.source == Source::Local && g.queue.current().is_some_and(|c| c.uri == t.uri)
    }

    /// Spotify's own player can play `t` in YouTube Music's place.
    fn spotify_can(&self, t: &Track) -> bool {
        let st = self.engine.status();
        is_spotify_song(&t.uri) && (st.has_credentials || st.connected) && self.engine.can_play()
    }

    /// `t`, the queue's current song, plays in Spotify's player, and the queue goes on after
    /// it. False when it can't (`t` shows as Liquify's own again).
    async fn on_spotify_instead(&self, t: &Track, turn: u64, why: &str) -> bool {
        if !self.spotify_can(t) {
            return false;
        }
        // (One Spotify keeps from this country: another release of it that plays here.)
        let alt = match self.elsewhere.get() {
            _ if t.playable => t.clone(),
            Some(el) => match el.resolve(t, true).await {
                elsewhere::Resolved::Spotify(a) => a,
                _ => return false,
            },
            None => return false,
        };
        if !self.wanted(turn, t) {
            return true; // something else meanwhile
        }
        self.say_once("spotify", format!("“{}” {why}: Spotify's player plays this one", t.title));
        let uri = alt.uri.clone();
        let next = {
            let mut g = self.inner.lock();
            g.list = None;
            g.stand_in = Some(StandIn { uri: uri.clone(), title: alt.title.clone(), seen: false, tracks: vec![], next: 0, context: None, own: true });
            g.queue.peek_next().cloned()
        };
        let r = self.play_on_spotify(vec![alt], 0, None).await;
        let current = self.now().target == uri && self.turn.load(std::sync::atomic::Ordering::Relaxed) <= turn + 1;
        if let Err(e) = r {
            log::warn!("Spotify's player: {e:#}");
            if current {
                let mut g = self.inner.lock();
                g.stand_in = None;
                g.np.source = Source::Local;
            }
            return !current;
        }
        if current {
            // (What follows is fetched meanwhile, as after the queue's other songs.)
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
        }
        true
    }

    /// A song of the queue that another player has (see [`StandIn::own`]) is the queue's again:
    /// that player stops, and Liquify's own engine plays whatever comes next.
    fn take_back(&self) {
        let (was, volume) = {
            let mut g = self.inner.lock();
            if !g.stand_in.as_ref().is_some_and(|s| s.own) {
                return;
            }
            g.stand_in = None;
            g.pending_start = None;
            g.start_watch = None;
            let was = std::mem::replace(&mut g.np.source, Source::Local);
            if was == Source::Spotify {
                // (A late report of that song isn't a start.)
                g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
            }
            g.np.ad = false;
            (was, g.np.volume)
        };
        if was == Source::YouTube {
            self.ytm.stop();
        } else if was == Source::Spotify {
            let engine = self.engine.clone();
            tokio::spawn(async move {
                if let Err(e) = engine.send(json!({"command": "pause"})).await {
                    log::warn!("pausing Spotify's player: {e:#}");
                }
            });
        }
        self.local.volume(volume);
    }

    /// `t`, whose audio YouTube Music doesn't hand out: Spotify's player plays it, else YouTube
    /// Music's own web player, else it's skipped.
    async fn play_own_elsewhere(&self, t: Track, turn: u64) {
        if self.on_spotify_instead(&t, turn, "doesn't come from YouTube Music right now").await {
            return;
        }
        // (Of one behind SoundCloud Go its player has only a preview.)
        let on_soundcloud = soundcloud::is_soundcloud(&t.uri);
        if on_soundcloud && !youtube::video_id(&t.uri).is_some_and(soundcloud::is_protected) {
            return self.skip_unplayable(&t, "is only a preview on SoundCloud");
        }
        if webplayer::AVAILABLE && (on_soundcloud || !youtube::is_away()) {
            let id = if on_soundcloud { youtube::video_id(&t.uri).map(str::to_string) } else { youtube::id_of(&t).filter(|id| soundcloud::number(id).is_none()) };
            if let Some(id) = id {
                self.ytm.know(&t.uri, &id);
            }
            if matches!(self.play_from_youtube(vec![t.clone()], 0, None, true).await, Ok(true)) {
                return;
            }
            let mut g = self.inner.lock();
            if g.np.target != t.uri || g.np.source != Source::YouTube {
                return; // something else meanwhile
            }
            g.np.source = Source::Local;
        }
        self.skip_unplayable(&t, if on_soundcloud { "couldn't be played from SoundCloud" } else { "couldn't be played from YouTube Music" });
    }

    /// The queue's current song `t` can't play (`why`): the next one does, unless several in
    /// a row couldn't (then something else is wrong).
    fn skip_unplayable(&self, t: &Track, why: &str) {
        let (next, stand_in) = {
            let mut g = self.inner.lock();
            let recent = g.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60));
            g.broken = (if recent { g.broken.0 + 1 } else { 1 }, Some(Instant::now()));
            if g.broken.0 <= 4 { (g.queue.next(false).cloned(), g.stand_in.is_some()) } else { (None, false) }
        };
        match next {
            Some(n) => {
                self.notice(Notice::Info(format!("“{}” {why}: skipped", t.title)));
                self.load_own(&n);
                self.notice(Notice::QueueChanged);
            }
            // In place of a Spotify song: its list goes on.
            None if stand_in => {
                self.notice(Notice::Info(format!("“{}” {why}: skipped", t.title)));
                self.stand_in_over();
            }
            None => self.stop_here(format!("“{}” {why}", t.title)),
        }
    }

    /// Nothing more to try: shown paused, and Play tries the song again.
    fn stop_here(&self, why: String) {
        {
            let mut g = self.inner.lock();
            g.loading = false;
            g.np.playing = false;
            g.np.buffering = false;
            g.np.restored = true;
        }
        self.publish();
        self.notice(Notice::Error(why));
    }

    /// `t`, the queue's current song, which YouTube Music doesn't have: Spotify's player
    /// plays it, and the queue goes on from YouTube Music after it. Without Spotify's player
    /// it's skipped.
    async fn not_on_youtube(&self, t: Track, turn: u64) {
        if soundcloud::is_soundcloud(&t.uri) {
            return self.play_own_elsewhere(t, turn).await;
        }
        log::info!("YouTube Music doesn't have “{}”", t.title);
        // (A song that was starting counts as playing: one tapped just now goes to Spotify too.)
        let wanted = {
            let g = self.inner.lock();
            g.np.playing || g.np.buffering || g.loading
        };
        if !wanted {
            return self.stop_here(format!("“{}” isn't on YouTube Music", t.title));
        }
        if !self.on_spotify_instead(&t, turn, "isn't on YouTube Music").await {
            self.skip_unplayable(&t, "isn't on YouTube Music");
        }
    }

    /// Spotify's player couldn't load `uri`: it plays from YouTube Music in its place (Spotify
    /// paused), and Spotify's list goes on after it; else it's skipped, saying why.
    async fn unavailable_on_spotify(&self, uri: &str) {
        let (tracks, context) = {
            let g = self.inner.lock();
            let list = if g.web_list.iter().any(|t| t.uri == uri) { g.web_list.clone() } else { g.list.as_ref().map(|l| l.tracks.clone()).unwrap_or_default() };
            (list, g.list.as_ref().and_then(|l| l.context.clone()))
        };
        let Some(index) = tracks.iter().position(|t| t.uri == uri) else {
            return self.notice(Notice::Info("That song isn't available on Spotify here; skipping it.".into()));
        };
        let t = tracks[index].clone();
        match self.youtube.stand_in(&t).await {
            Ok(Some(alt)) => {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
                self.notice(Notice::Info(format!("“{}” plays from {}: Spotify couldn't play it here", t.title, service(&alt.uri))));
                if let Err(e) = self.play_stand_in(tracks, index, context, alt).await {
                    log::warn!("YouTube Music in Spotify's place: {e:#}");
                }
            }
            r => {
                if let Err(e) = r {
                    log::info!("YouTube Music search: {e:#}");
                }
                if self.inner.lock().own_queue() {
                    self.take_back();
                    return self.skip_unplayable(&t, "isn't playable on Spotify here, nor on YouTube Music");
                }
                self.notice(Notice::Info(format!("“{}” isn't playable on Spotify here, nor on YouTube Music: skipped", t.title)));
            }
        }
    }

    /// A YouTube Music song playing in place of a Spotify one is shown as the Spotify song:
    /// its row lights up, its heart is Spotify's, its album and artist open on Spotify.
    fn show_stand_in(inner: &mut Inner) {
        let Some(si) = &inner.stand_in else { return };
        if inner.np.source != Source::Local || inner.np.target != si.uri {
            return;
        }
        let Some(row) = si.next.checked_sub(1).and_then(|i| si.tracks.get(i)) else { return };
        inner.np.target = row.uri.clone();
        inner.np.album_uri = row.album_uri.clone();
        inner.np.artist_uri = artist_uri(row);
    }

    /// Saves Liquify's own queue (a YouTube Music or local list) for the next start: at every
    /// song start, pause and change of the queue. (A thread: it waits for whoever holds the
    /// state, and needs no runtime.)
    fn save_queue(&self) {
        let me = self.clone();
        std::thread::spawn(move || me.save_queue_now());
    }

    /// Where the queue's song is, when it's Liquify's own.
    fn save_position(&self) {
        let me = self.clone();
        std::thread::spawn(move || {
            let _one = WRITING_QUEUE.lock();
            let at = {
                let g = me.inner.lock();
                if !g.own_order() {
                    return;
                }
                let Some(cur) = g.queue.current() else { return };
                SavedPosition { current: cur.target().to_string(), position_ms: resume_at(&g.np) }
            };
            write_whole(saved_position_path(), &at);
        });
    }

    fn save_queue_now(&self) {
        // One at a time, each as the queue is at its turn: the last one written is the newest.
        let _one = WRITING_QUEUE.lock();
        if let Some(q) = self.queue_snapshot() {
            write_whole(saved_queue_path(), &q);
        }
    }

    fn queue_snapshot(&self) -> Option<SavedQueue> {
        let g = self.inner.lock();
        if !g.own_order() {
            return None;
        }
        let cur = g.queue.current()?;
        Some({
            // (Queued songs aren't in the list itself: they go where they'd play.)
            let (at, queued) = g.queue.queued();
            // shortcut: 500 songs of the list are kept, up to 100 of them before this one; all, once
            // someone misses the rest (the file is written again at every song).
            let from = at.saturating_sub(100).min(g.queue.list().len().saturating_sub(500));
            let mut list: Vec<Track> = g.queue.list().iter().skip(from).take(500).cloned().collect();
            let mut at = (at - from).min(list.len());
            list.splice(at..at, queued);
            if list.get(at).is_none_or(|t| t.target() != cur.target()) {
                at = at.saturating_sub(1); // the list's own song, before the queued ones
            }
            if !list.iter().any(|t| t.target() == cur.target()) {
                list.push(cur.clone());
            }
            SavedQueue {
                current: cur.target().to_string(),
                at,
                list,
                position_ms: resume_at(&g.np),
                shuffle: g.queue.shuffle,
                order: g.queue.shuffled().filter(|(o, _)| o.len() <= 500),
                repeat: match g.queue.repeat {
                    Repeat::Off => 0,
                    Repeat::All => 1,
                    Repeat::One => 2,
                },
            }
        })
    }

    /// At start: Liquify's own queue as it was, paused, when its song is the one played
    /// last (`last`, from the history), or nothing else could show one (Spotify's player shows
    /// its own); Play goes on where it stopped.
    pub fn restore_queue(&self, last: &str) {
        let Some(q) = read_queue(&saved_queue_path(), &saved_position_path()) else { return };
        if q.current != last && !self.youtube_all() {
            return;
        }
        let is_it = |t: &Track| t.target() == q.current;
        let Some(index) = Some(q.at).filter(|&i| q.list.get(i).is_some_and(is_it)).or_else(|| q.list.iter().position(is_it)) else { return };
        // (Spotify's songs, from when everything played from YouTube Music, and it doesn't
        // anymore: Spotify's player shows what it played last itself.)
        if !q.list.iter().all(|t| self.own(t) || youtube::is_downloaded(&t.uri)) {
            return;
        }
        {
            let mut g = self.inner.lock();
            if g.np.source != Source::None {
                return;
            }
            g.queue.shuffle = false;
            g.queue.set(q.list.clone(), index);
            g.queue.set_shuffle(q.shuffle);
            if let Some((order, pos)) = q.order {
                g.queue.set_shuffled(order, pos);
            }
            g.queue.repeat = match q.repeat {
                1 => Repeat::All,
                2 => Repeat::One,
                _ => Repeat::Off,
            };
            let t = q.list[index].clone();
            show_own(&mut g, &t, 0);
            g.np.playing = false;
            g.np.position_ms = q.position_ms;
            g.np.restored = true;
        }
        // (Play is the likely next click.)
        let song = self.inner.lock().queue.current().cloned();
        if let (Some(t), Ok(_)) = (song, tokio::runtime::Handle::try_current()) {
            self.warm(&t);
        }
        log::info!("showing the song Liquify played last");
        self.publish();
        self.notice(Notice::QueueChanged);
    }

    /// Tells the engine what follows (for gapless): a YouTube Music song once its audio is
    /// in the cache (it's downloaded now, while this one plays).
    fn set_next_own(&self, next: Option<&Track>) {
        let Some(t) = next else { return self.local.set_next(None) };
        let path = media_path(t);
        if t.is_local() || path.exists() {
            return self.local.set_next(Some(path));
        }
        self.local.set_next(None);
        let (me, t) = (self.clone(), t.clone());
        // Its address at once (one small request): a quick Next has no more to wait for.
        self.warm(&t);
        static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        tokio::spawn(async move {
            // (Skipping through songs doesn't download each one's next. Later: the network was
            // away, or something else wanted it; without the song in time there's a gap.)
            for wait in [1, 3, 5, 10, 15, 30, 30, 60, 60] {
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                let still = || me.inner.lock().queue.peek_next().is_some_and(|n| n.uri == t.uri);
                if !still() || (wait > 1 && ASKED.load(std::sync::atomic::Ordering::Relaxed) != n) {
                    return;
                }
                match me.youtube.song_audio(&t, Some(youtube::AS_NEXT)).await.and_then(|p| p.ok_or_else(|| anyhow!("YouTube Music doesn't have it"))) {
                    Ok(p) => {
                        if !still() {
                            return;
                        }
                        let after = me.inner.lock().queue.upcoming(2).get(1).map(|t| (*t).clone());
                        me.local.set_next(Some(p));
                        // (And the one after: its address now, so two quick Nexts don't wait.)
                        if let Some(a) = after {
                            me.warm(&a);
                        }
                        return;
                    }
                    Err(e) => {
                        log::info!("“{}” not downloaded ahead ({e:#})", t.title);
                        if !youtube::offline(&e) && !youtube::overtaken(&e) {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// The list nears its end, the song `last`: YouTube Music's radio from it joins the queue,
    /// so the music goes on without a gap and a quick Next has a song to go to. `over`: the
    /// list stands at its end already (`at_end`), and the radio starts as soon as it's there.
    fn radio_after(&self, last: Track, over: bool) {
        if last.is_local() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            // (On its way already: asked again only when the list waits for it.)
            if me.inner.lock().radio_of.replace(last.uri.clone()).is_some_and(|u| u == last.uri) && !over {
                return;
            }
            me.go_on_after(&last).await;
            let mut g = me.inner.lock();
            if g.radio_of.as_ref() == Some(&last.uri) {
                g.radio_of = None;
            }
        });
    }

    async fn go_on_after(&self, last: &Track) {
        let ends = |g: &Inner| g.np.source == Source::Local && g.stand_in.is_none() && g.queue.ending().is_some_and(|t| t.uri == last.uri);
        // (Asked again for a while when the network is away.)
        for wait in [0, 3, 10, 30, 60, 120] {
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
            if !ends(&self.inner.lock()) {
                return;
            }
            let radio = match self.youtube.match_song(last).await {
                Ok(Some(id)) => self.youtube.radio(&id).await,
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let radio = match radio {
                Ok(r) => r,
                Err(e) => {
                    log::info!("YouTube Music radio: {e:#}");
                    continue;
                }
            };
            let (had, over, next) = {
                let mut g = self.inner.lock();
                if !ends(&g) {
                    return;
                }
                let have: std::collections::HashSet<String> = g.queue.list().iter().filter_map(youtube::id_of).collect();
                let fresh: Vec<Track> = radio.into_iter().filter(|t| youtube::id_of(t).is_none_or(|id| !have.contains(&id))).take(25).collect();
                if fresh.is_empty() {
                    return;
                }
                let had = g.queue.peek_next().is_some();
                g.queue.go_on_with(fresh);
                // Nothing was started since the list came to its end: on it goes.
                let over = g.at_end.take() == Some(self.turn.load(std::sync::atomic::Ordering::Relaxed));
                (had, over, if over { g.queue.next(false).cloned() } else { g.queue.peek_next().cloned() })
            };
            log::info!("the list is at its end; YouTube Music's radio goes on");
            match next {
                Some(t) if over => self.load_own(&t),
                n if !had => self.set_next_own(n.as_ref()),
                _ => {}
            }
            return self.notice(Notice::QueueChanged);
        }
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
                Source::Spotify | Source::YouTube => false,
            };
            if !current {
                return;
            }
            // Another song is on its way: what the engine says about the one before it
            // (its end would move the queue on) is past.
            if inner.loading {
                match &e {
                    LocalEvent::Started { path, gapless: false, .. } if inner.queue.current().is_none_or(|t| plays_from(t, path)) => inner.loading = false,
                    LocalEvent::Error(_) => inner.loading = false,
                    _ => return,
                }
            }
            match e {
                LocalEvent::Started { path, duration_ms, gapless } => {
                    if gapless {
                        inner.queue.next(true);
                        inner.resuming = false;
                        // The queue changed as that one started: its own next song plays.
                        if let Some(t) = inner.queue.current().cloned().filter(|t| !plays_from(t, &path)) {
                            drop(g);
                            log::info!("the queue changed at the last moment; “{}” plays", t.title);
                            return self.load_own(&t);
                        }
                        youtube::touch(&path);
                    }
                    let t = inner.queue.current().cloned().filter(|t| plays_from(t, &path)).unwrap_or_else(|| Track {
                        title: path.file_stem().unwrap_or_default().to_string_lossy().into(),
                        path: path.to_string_lossy().into(),
                        ..Default::default()
                    });
                    show_own(inner, &t, duration_ms);
                    inner.np.restored = false;
                    if !inner.resuming {
                        inner.cuts = (0, 0);
                    }
                    let next = inner.queue.peek_next().cloned();
                    self.level.set_albums(inner.queue.albums());
                    self.set_next_own(next.as_ref());
                    Self::show_stand_in(inner);
                    started = true;
                    if let Some(last) = inner.queue.ending().cloned() {
                        self.radio_after(last, false);
                    }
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
                    // (Songs play again: the ones skipped before it don't count anymore.)
                    if ms > 3_000 && inner.np.playing {
                        inner.broken.0 = 0;
                    }
                    // The next song is one only Spotify's player has, and that takes ~8 s to
                    // start: it gets ready now.
                    let close = inner.np.playing && ms + 30_000 > inner.np.duration_ms;
                    if close && inner.queue.peek_next().is_some_and(|n| youtube::looked_up(&n.uri) && youtube::id_of(n).is_none() && self.spotify_can(n)) && self.engine.web_cold() {
                        let engine = self.engine.clone();
                        tokio::spawn(async move { engine.prewarm_if(true).await });
                    }
                }
                LocalEvent::Waiting(w) => {
                    inner.np.buffering = w && inner.np.playing;
                    if inner.np.buffering {
                        // (Said when it lasts: the network is away.)
                        let (me, song, at) = (self.clone(), inner.np.target.clone(), inner.np.position_ms);
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                            let n = me.now();
                            if n.buffering && n.playing && n.target == song && n.position_ms == at {
                                me.notice(Notice::Info(format!("The connection is away: “{}” goes on as soon as it's back", n.title)));
                            }
                        });
                    }
                }
                LocalEvent::Ended => {
                    drop(g);
                    return self.own_over();
                }
                LocalEvent::Cut(ms) => {
                    let Some(t) = inner.queue.current().cloned() else { return };
                    // Cut off again and again at the same place, it isn't the network: the file
                    // is fetched anew once, then the song is left (it played its first second
                    // over and over).
                    let (n, at) = inner.cuts;
                    inner.cuts = (if ms > at + 10_000 { 1 } else { n + 1 }, ms);
                    let n = inner.cuts.0;
                    drop(g);
                    if n > 3 || (n > 1 && media_path(&t).exists() && (youtube::is_downloaded(&t.uri) || !inner_retry(&t))) {
                        return self.skip_unplayable(&t, "stops before its end");
                    }
                    return self.load_own_from(&t, ms.max(1));
                }
                LocalEvent::Error(msg) => {
                    // A file that can't be read (not the audio device): a YouTube Music
                    // download is fetched again once, other files are skipped.
                    let file = msg.starts_with("Can't open") || msg.starts_with("Can't decode");
                    if let Some(t) = inner.queue.current().cloned().filter(|t| file && !t.is_local() && inner_retry(t)) {
                        drop(g);
                        log::warn!("{msg}: downloading it again");
                        self.load_own(&t);
                        return;
                    }
                    let recent = inner.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(20));
                    inner.broken = (if recent { inner.broken.0 + 1 } else { 1 }, Some(Instant::now()));
                    let next = (file && inner.broken.0 <= 3).then(|| inner.queue.next(false).cloned()).flatten();
                    // No sound output (a minute of trying): Play goes on from here.
                    if next.is_none() {
                        inner.np.position_ms = inner.np.position_now();
                        inner.np.playing = false;
                        inner.np.buffering = false;
                        inner.np.restored = true;
                    }
                    drop(g);
                    self.notice(Notice::Error(msg));
                    if let Some(t) = next {
                        self.load_own(&t);
                    }
                    return;
                }
            }
        }
        if started {
            self.save_queue();
            let np = self.now();
            let resumed = std::mem::take(&mut self.inner.lock().resuming);
            let source = if soundcloud::is_soundcloud(&np.target) { "soundcloud" } else if youtube::is_youtube(&np.target) { "youtube" } else if np.target.starts_with("spotify:") { "spotify" } else { "local" };
            if !resumed {
                self.record_history(source, &np);
            }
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
                self.notice(Notice::Engine(st));
                self.publish();
            }
            EngineEvent::ShowLiquify => self.notice(Notice::ShowWindow),
            EngineEvent::Json(v) => self.on_engine_json(&v),
        }
    }

    /// Spotify plays a song that's neither the one before nor another one asked for lately:
    /// it's the one asked for, under a title worded another way (a translation). It was taken
    /// for a start that never came: the song started over and over, then stopped.
    fn adopt_renamed(&self) -> bool {
        let report = {
            let mut g = self.inner.lock();
            let Some(v) = g.held.as_ref().filter(|v| v["status"] == "playing") else { return false };
            let t = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
            if t.is_empty() || same_title(t, &g.reported_title) || g.asked.iter().any(|a| same_title(t, a)) {
                return false;
            }
            let mut v = g.held.take().unwrap();
            if v["item"]["uri"].as_str().is_none_or(str::is_empty) {
                v["item"]["uri"] = json!(g.np.target);
            }
            g.pending_start = None;
            if let Some((_, _, seen)) = g.start_watch.as_mut() {
                *seen = Some(Instant::now());
            }
            if let Some(si) = g.stand_in.as_mut() {
                si.title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("").to_string();
            }
            v
        };
        self.on_engine_json(&report);
        true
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
        // Spotify's player couldn't load a song (librespot, for this account or country):
        // YouTube Music plays it in its place.
        if kind == "unavailable" {
            if let Some(uri) = v["uri"].as_str() {
                let (me, uri) = (self.clone(), uri.to_string());
                tokio::spawn(async move { me.unavailable_on_spotify(&uri).await });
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
        let mut adopted = false;
        let mut unrepeat = false;
        let target_before = self.inner.lock().np.target.clone();
        {
            let mut g = self.inner.lock();
            // Liquify plays nothing yet this run, and Spotify's player restored its last
            // song (paused) as it started: that's shown, and Play goes on with it (as
            // Spotify's apps do). Not a play: no history, no "now playing" notice.
            if g.np.source == Source::None && kind == "playback_state" && v["status"] == "paused" && !v["item"].is_null() && v["ad"] != true && g.superseded.is_none() {
                g.np.source = Source::Spotify;
                g.np.restored = true;
                adopted = true;
                log::info!("showing the song Spotify's player restored");
            }
            let status = match kind {
                "playback_state" | "playback_changed" => v["status"].as_str(),
                _ => None,
            };
            if matches!(status, Some("playing") | Some("buffering")) {
                g.np.restored = false;
                match classify_spotify_start(g.np.source, g.superseded) {
                    SpotifyStart::Follow => {}
                    // Spotify started playing while something else was
                    // active, e.g. from a phone via Spotify Connect.
                    SpotifyStart::TakeOver => {
                        if g.np.source == Source::Local {
                            self.local.stop();
                        }
                        if g.np.source == Source::YouTube {
                            g.stand_in = None;
                            self.ytm.stop();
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
                // (By its ID too: its player can word a title another way than the list.)
                let uri = v["item"]["uri"].as_str().unwrap_or("");
                let same = same_title(title, want) || (!uri.is_empty() && uri == g.np.target);
                // (One still watched for isn't given up yet: the song before came back on screen
                // for a moment, cover and all.)
                let late = Instant::now() > *until && !matches!(g.start_watch, Some((_, _, None)));
                if late || v["ad"] == true || (same && v["status"] == "playing") {
                    g.pending_start = None;
                    g.held = None;
                } else {
                    g.held = Some(v.clone());
                    return;
                }
            }
            if kind == "playback_state"
                && let Some(t) = v["item"]["decorations"]["identity"]["name"].as_str()
            {
                g.reported_title = t.to_string();
            }
            // The watched start plays (see watch_start).
            if kind == "playback_state" && v["status"] == "playing" {
                let title = v["item"]["decorations"]["identity"]["name"].as_str().unwrap_or("");
                let it = v["item"]["uri"].as_str().is_some_and(|u| !u.is_empty() && u == g.np.target);
                if let Some((_, want, seen @ None)) = g.start_watch.as_mut()
                    && (it || same_title(title, want))
                {
                    *seen = Some(Instant::now());
                }
            }
            // Spotify's page can undo a start for a moment (paused at 0:00) and play it
            // again (bridge.js presses play once more): not shown, so play doesn't flicker
            // to pause, unless the listener paused.
            if kind == "playback_state" && v["status"] == "paused" && v["position"]["position_ms"].as_u64().unwrap_or(0) < 3000 {
                let fresh = matches!(&g.start_watch, Some((_, _, Some(at))) if at.elapsed() < std::time::Duration::from_secs(6))
                    || matches!(&g.start_watch, Some((_, _, None)));
                let theirs = g.paused_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(8));
                if fresh && !theirs && g.np.playing {
                    return;
                }
            }
            // Its row in the list, for its name and cover: its player can have other ones for it
            // (a later release) than the list the listener knows, or a report comes without.
            let listed = v["item"]["uri"].as_str().filter(|u| !u.is_empty()).and_then(|u| {
                let find = |l: &[Track]| row_of(l, u).map(|i| l[i].clone());
                find(&g.web_list).or_else(|| find(&g.list.as_ref()?.tracks))
            });
            // One lent from Liquify's own queue: shuffle and repeat stay that one's.
            let lent = g.own_queue();
            let np = &mut g.np;
            let apply_item = |item: &Value, np: &mut NowPlaying| {
                if let Some((title, artist, album, art, uri, album_uri, artist_uri, dur)) = entity_fields(item) {
                    let (title, artist, album) = match &listed {
                        Some(t) if !same_title(&title, &t.title) => (t.title.clone(), t.artist_names(), t.album.clone()),
                        _ => (title, artist, album),
                    };
                    let changed = np.title != title || np.target != uri;
                    np.title = title;
                    np.artist = artist;
                    np.main_artist = item["decorations"]["creators"][0]["entity"]["decorations"]["identity"]["name"].as_str().unwrap_or("").to_string();
                    np.album = album;
                    // (The list's cover, as it was shown when the song was picked; without any
                    // it's never the one of the song before.)
                    let own = listed.as_ref().map(|t| t.art.for_px(640)).filter(|a| !a.is_none());
                    if changed || own.is_some() || !art.is_none() {
                        np.art = own.unwrap_or(art);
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
                    let repeat = repeat_of(v["options"]["repeat"].as_str());
                    if lent {
                        // (Repeating the one song it has, it would never be over.)
                        unrepeat = repeat != Repeat::Off;
                    } else {
                        np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(np.shuffle);
                        np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                        if !web {
                            np.smart_ok = Some(false); // librespot has no Smart Shuffle
                        } else if let Some(ok) = v["options"]["smart_ok"].as_bool() {
                            np.smart_ok = Some(ok);
                        }
                        np.pick = false;
                        np.repeat = repeat;
                    }
                    // Spotify Free: ads, and the controls Spotify allows right now.
                    np.ad = web && v["ad"].as_bool().unwrap_or(false);
                    let allowed = |k: &str| !web || v["controls"][k].as_bool().unwrap_or(true);
                    np.can_next = lent || allowed("next");
                    np.can_prev = lent || allowed("prev");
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
                "options_changed" if !lent => {
                    np.shuffle = v["options"]["shuffle"].as_bool().unwrap_or(false);
                    np.smart = np.shuffle && v["options"]["smart_shuffle"].as_bool().unwrap_or(false);
                    np.repeat = repeat_of(v["options"]["repeat"].as_str());
                }
                _ => {}
            }
            if kind == "playback_state" && v["status"] == "playing" && !g.np.ad {
                started |= std::mem::take(&mut g.unheard);
            }
        }
        if unrepeat {
            let me = self.clone();
            tokio::spawn(async move {
                let _ = me.spotify_repeat(Repeat::Off).await;
            });
        }
        // After a song played in place of an unavailable one: the list goes on when it
        // ends, or when Spotify moves on to something else (its autoplay, Next).
        let over = {
            let mut g = self.inner.lock();
            let g = &mut *g;
            g.stand_in.as_mut().is_some_and(|si| {
                let np = &g.np;
                // Spotify may name it by another of its IDs: the title says it's the one.
                let it = np.target == si.uri || same_title(&np.title, &si.title);
                if it && np.playing && g.pending_start.is_none() {
                    si.seen = true;
                }
                let elsewhere = si.seen && started && !it && !np.ad;
                let ended = si.seen && it && !np.playing && np.duration_ms > 0 && np.position_now() + 2000 >= np.duration_ms;
                elsewhere || ended
            })
        };
        if over {
            self.stand_in_over();
        }
        if adopted {
            started = false;
        }
        // Spotify moved on by itself (a song ended, or its own Next) past a song it keeps
        // from this country: that one plays first, in its place, and the list goes on after.
        if started && !over {
            let skipped = {
                let g = self.inner.lock();
                let mine = g.started_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(10));
                match g.list.as_ref() {
                    Some(l) if g.np.source == Source::Spotify && !g.np.shuffle && !g.np.ad && g.stand_in.is_none() && !mine => {
                        let (from, to) = (row_of(&l.tracks, &target_before), row_of(&l.tracks, &g.np.target));
                        match (from, to) {
                            (Some(a), b) if b.is_none_or(|b| b > a + 1) && l.tracks.get(a + 1).is_some_and(is_banned) => Some((l.tracks.clone(), a + 1, l.context.clone())),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            };
            if let Some((tracks, row, context)) = skipped {
                log::info!("Spotify went past a song it keeps from this country; playing it in its place");
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.go_to(tracks, row, context).await {
                        log::warn!("playing a song Spotify keeps from this country: {e:#}");
                    }
                });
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
        let cold = self.engine.web_cold();
        let r = self.engine.send(cmd.clone()).await;
        if r.is_ok() && self.engine.is_webplayer() {
            self.watch_start(cmd, cold, false);
        }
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

    /// A start sent to Spotify's player is watched: seen live (Dec 2026, on a phone), its
    /// page undid a start and then sat with nothing loaded, its own button saying Pause,
    /// and no song started there again until Liquify was restarted. If the song hasn't
    /// played after 5 s (9 s after a player that boots first is ready), the same start is sent
    /// again; if it still hasn't 6 s later, Spotify's player starts afresh and gets the start
    /// once more.
    fn watch_start(&self, cmd: Value, cold: bool, retried: bool) {
        let (number, title) = {
            let mut g = self.inner.lock();
            g.start_gen += 1;
            let title = g.np.title.clone();
            g.start_watch = Some((g.start_gen, title.clone(), None));
            g.held = None;
            g.asked.push(title.clone());
            let old = g.asked.len().saturating_sub(4);
            g.asked.drain(..old);
            (g.start_gen, title)
        };
        if title.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let stuck = |me: &Player| {
                let g = me.inner.lock();
                matches!(&g.start_watch, Some((n, _, None)) if *n == number) && g.np.source == Source::Spotify && g.np.title == title && !g.np.ad
            };
            // A start that works plays in 1.5–4 s (measured on two phones, Dec 2026). A player
            // that boots first needs its page (5–9 s) and up to 4 s for Spotify's own session
            // restore (bridge.js `settled`) before that.
            let boot = Instant::now();
            while cold && me.engine.web_play_waits() && boot.elapsed() < std::time::Duration::from_secs(30) {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(if cold { 9 } else { 5 })).await;
            if !stuck(&me) || me.adopt_renamed() {
                return;
            }
            // First the cheap way (well under a second): play, when the song is the one
            // loaded (starting it again would load it twice: a jump back to 0:00), else the
            // same start once more.
            if !retried {
                let loaded = same_title(&me.inner.lock().reported_title, &title);
                log::info!("Spotify's player hasn't started “{title}” yet; {}", if loaded { "pressing play" } else { "asking again" });
                let again = if loaded { json!({"command": "play"}) } else { cmd.clone() };
                let _ = me.engine.send(again).await;
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                if !stuck(&me) || me.adopt_renamed() {
                    return;
                }
            }
            if retried {
                log::warn!("Spotify's player didn't start “{title}” after starting afresh either");
                let lent = {
                    let g = me.inner.lock();
                    g.queue.current().cloned().filter(|_| g.own_queue())
                };
                if let Some(t) = lent {
                    me.take_back();
                    return me.skip_unplayable(&t, "didn't start in Spotify's player");
                }
                // The music goes on: the song from YouTube Music (the list carries on with
                // Spotify after it), when the listener has that on.
                let row = {
                    let g = me.inner.lock();
                    g.list.clone().and_then(|l| row_of(&l.tracks, &g.np.target).map(|i| (l.tracks, i, l.context)))
                };
                if config::load_settings().youtube_fallback
                    && let Some((tracks, i, context)) = row
                    && let Ok(Some(alt)) = me.youtube.stand_in(&tracks[i]).await
                    && stuck(&me)
                {
                    me.notice(Notice::Info(format!("Spotify's player didn't start “{title}”: it plays from {}", service(&alt.uri))));
                    if me.play_stand_in(tracks, i, context, alt).await.is_ok() {
                        return;
                    }
                }
                {
                    let mut g = me.inner.lock();
                    g.start_watch = None;
                    g.np.playing = false;
                    g.np.buffering = false;
                }
                me.publish();
                // On to the next song (a few in a row: then something else is wrong).
                let go_on = {
                    let mut g = me.inner.lock();
                    let recent = g.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(180));
                    g.broken = (if recent { g.broken.0 + 1 } else { 1 }, Some(Instant::now()));
                    g.broken.0 <= 2 && Player::list_row(&g, 1).is_some()
                };
                if go_on {
                    me.notice(Notice::Info(format!("Spotify's player didn't start “{title}”: skipped")));
                    let broken = me.inner.lock().broken;
                    let _ = me.next().await;
                    // (That wasn't the person pressing Next: the count goes on.)
                    me.inner.lock().broken = broken;
                } else {
                    me.notice(Notice::Error(format!("Spotify's player didn't start “{title}”. Try again in a moment.")));
                }
                return;
            }
            // Then afresh: Spotify's player starts again (~5 s) and gets the start.
            log::warn!("Spotify's player didn't start “{title}”; starting it afresh and trying again");
            me.engine.stop_webplayer();
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            {
                let mut g = me.inner.lock();
                g.np.playing = true;
                g.np.buffering = true;
                g.pending_start = Some((title.clone(), Instant::now() + PENDING_WAKE));
            }
            me.publish();
            match me.engine.send(cmd.clone()).await {
                Ok(()) => me.watch_start(cmd, true, true),
                Err(e) => log::warn!("starting it again: {e:#}"),
            }
        });
    }

    /// Play `tracks` starting at `index`. Local tracks use Liquify's queue;
    /// Spotify tracks play in `context_uri` (album/playlist) when given.
    pub async fn play_list(&self, tracks: Vec<Track>, index: usize, context_uri: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        let downloads = self.from_downloads(&tracks, context_uri.as_deref());
        let own = |t: &Track| downloads || self.own(t);
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.back_to = None;
            g.started_at = Some(Instant::now());
            g.list = (!own(&t)).then(|| ListPlay { tracks: tracks.clone(), context: context_uri.clone() });
            g.own_context = context_uri.clone().filter(|_| own(&t)).map(|c| (c, tracks.len()));
        }
        if own(&t) {
            // What Liquify's own engine can't play stays out of its queue (an episode, or a
            // file of Spotify's own app, in a Spotify list).
            let index = tracks[..index].iter().filter(|x| own(x)).count();
            let tracks: Vec<Track> = tracks.into_iter().filter(|x| own(x)).collect();
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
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
                g.np.restored = false;
                g.np.playing = true;
                g.np.buffering = true;
            }
            self.local.volume(self.inner.lock().np.volume);
            self.load_own(&t);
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
        self.play_on_spotify(tracks, index, context_uri).await
    }

    /// A list's Play, Shuffle or Smart Shuffle on Liquify's own engine: in that order,
    /// whatever shuffle was left at before.
    pub async fn play_list_as(&self, tracks: Vec<Track>, index: usize, context: Option<String>, shuffle: bool, smart: bool) -> Result<()> {
        {
            // (Only noted here: the new list takes them. Changing the list still playing
            // would fetch a next song that never plays.)
            let mut g = self.inner.lock();
            g.queue.shuffle = shuffle;
            g.queue.smart = false;
        }
        self.play_list(tracks, index, context).await?;
        if smart { self.set_smart_shuffle(true).await } else { Ok(()) }
    }

    /// [`Player::play_list`]'s Spotify half: `tracks` from `index` in Spotify's player.
    async fn play_on_spotify(&self, tracks: Vec<Track>, index: usize, context_uri: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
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
        // One song in another's place: Liquify plays what follows, not Spotify.
        if self.inner.lock().stand_in.is_some() {
            cmd["alone"] = json!(true);
        }
        self.look_ahead(&tracks, index);
        self.start_cmd(cmd).await
    }

    /// Row `index` of `tracks`, which Spotify keeps from this country, played as `alt`
    /// (another release of the same recording that plays here, or the listener's own copy).
    /// Spotify's player can't hold it in the list (it skips the row), so it plays on its
    /// own, and the list goes on from the next row when it's over.
    pub async fn play_stand_in(&self, tracks: Vec<Track>, index: usize, context: Option<String>, alt: Track) -> Result<()> {
        let (uri, title) = (alt.uri.clone(), alt.title.clone());
        if youtube::is_streamed(&alt.uri) {
            // Liquify's own engine plays it (shown as the list's song: its cover, its
            // heart); when it's over the Spotify list goes on (see `on_local`).
            let shown = Track { uri: alt.uri.clone(), id: alt.id.clone(), ..tracks[index].clone() };
            self.play_list(vec![shown], 0, None).await?;
            let mut g = self.inner.lock();
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri, title, seen: true, tracks, next: index + 1, context, own: false });
            // (Its audio may have started already.)
            Self::show_stand_in(&mut g);
            drop(g);
            self.publish();
            return Ok(());
        }
        if alt.is_local() {
            // Local music has Liquify's own queue: the list's local rows and this copy.
            let mut list = vec![alt];
            list.extend(tracks.iter().skip(index + 1).filter(|t| t.is_local()).cloned());
            return self.play_list(list, 0, None).await;
        }
        {
            let mut g = self.inner.lock();
            g.back_to = None;
            g.own_context = None;
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri, title, seen: false, tracks, next: index + 1, context, own: false });
        }
        let r = self.play_on_spotify(vec![alt], 0, None).await;
        if r.is_err() {
            self.inner.lock().stand_in = None;
        }
        r
    }

    /// Row `index` of `tracks` (`t`), which Spotify keeps from this country and has on no
    /// other release here, from YouTube Music (see ytmusic.rs): shown at once as Spotify's
    /// song (its cover, its heart), and the list goes on from the next row when it's over.
    /// False when YouTube Music doesn't have it either.
    /// `own`: it's the current song of Liquify's own queue, which goes on after it.
    async fn play_from_youtube(&self, tracks: Vec<Track>, index: usize, context: Option<String>, own: bool) -> Result<bool> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        let was = self.source();
        if was == Source::Spotify && self.now().playing {
            let _ = self.engine_cmd(json!({"command": "pause"})).await;
        }
        if was == Source::Local {
            self.local.stop();
        }
        self.show_now(&t, PENDING_WAKE);
        let volume = {
            let mut g = self.inner.lock();
            if was == Source::Spotify {
                // A late report of the song Spotify played before isn't this one.
                g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
            }
            g.pending_start = None;
            g.np.source = Source::YouTube;
            g.np.restored = false;
            g.np.quality = service(&t.uri).into();
            g.np.ad = false;
            g.np.can_next = true;
            g.np.can_prev = true;
            g.np.can_seek = true;
            g.web_list.clear();
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri: t.uri.clone(), title: t.title.clone(), seen: true, tracks, next: index + 1, context, own });
            g.unheard = false;
            g.np.volume
        };
        self.publish();
        let w = ytmusic::Wanted::of(&t);
        let found = self.ytm.play(&w, volume).await;
        let still = self.source() == Source::YouTube && self.inner.lock().stand_in.as_ref().is_some_and(|si| si.uri == t.uri);
        match found {
            Ok(Some(_)) if still => {
                self.record_history(if soundcloud::is_soundcloud(&t.uri) { "soundcloud" } else { "spotify" }, &self.now());
                self.notice(Notice::TrackStarted(Box::new(self.now())));
                Ok(true)
            }
            // Something else started meanwhile: that one plays.
            Ok(Some(_)) => {
                self.ytm.stop();
                Ok(true)
            }
            other => {
                if still {
                    let mut g = self.inner.lock();
                    g.np.playing = false;
                    g.np.buffering = false;
                    g.stand_in = None;
                }
                self.publish();
                other.map(|_| false)
            }
        }
    }

    /// YouTube Music's report on the song it plays (ytm.js `report`).
    fn on_youtube(&self, v: &Value) {
        if v["type"] != "ytm_state" {
            return;
        }
        let ended = {
            let mut g = self.inner.lock();
            if g.np.source != Source::YouTube {
                return;
            }
            let np = &mut g.np;
            let ad = v["ad"] == true;
            np.ad = ad;
            np.playing = v["playing"] == true;
            np.buffering = false;
            // An ad's own time isn't the song's.
            if !ad {
                if let Some(d) = v["d"].as_f64().filter(|d| *d > 1.0) {
                    np.duration_ms = (d * 1000.0) as u64;
                }
                np.position_ms = (v["t"].as_f64().unwrap_or(0.0).max(0.0) * 1000.0) as u64;
                np.position_at = Instant::now();
            }
            np.can_seek = !ad;
            if v["stalled"] == true {
                log::warn!("YouTube cut the song off in its player; the list goes on");
            }
            v["ended"] == true
        };
        self.publish();
        if ended {
            self.youtube_over();
        }
    }

    /// The own queue's song is over: its next one plays. After its last one a YouTube Music
    /// list goes on with its radio, as YouTube Music does, and a song played in place of a
    /// Spotify one goes back to its Spotify list.
    fn own_over(&self) {
        let (last, next, stand_in) = {
            let mut g = self.inner.lock();
            let g = &mut *g;
            let last = g.queue.current().cloned();
            let next = g.queue.next(true).cloned();
            if next.is_none() {
                g.np.playing = false;
                g.np.position_ms = g.np.duration_ms;
                g.at_end = Some(self.turn.load(std::sync::atomic::Ordering::Relaxed));
            }
            (last, next, g.stand_in.is_some())
        };
        // (Not under the lock: a song still to download is shown first, and showing it takes
        // the lock.)
        match next {
            Some(t) => self.load_own(&t),
            None if stand_in => self.stand_in_over(),
            None => {
                if let Some(last) = last.filter(|t| !t.is_local()) {
                    self.radio_after(last, true);
                }
            }
        }
        self.publish();
    }

    /// YouTube Music's song is over (or Next): the list goes on.
    fn youtube_over(&self) {
        self.ytm.stop();
        {
            let mut g = self.inner.lock();
            g.np.playing = false;
            g.np.buffering = false;
        }
        self.publish();
        self.stand_in_over();
    }

    /// The stand-in (see [`Player::play_stand_in`]) is over, or something else came on
    /// after it: the list goes on at its next song Spotify plays here.
    fn stand_in_over(&self) {
        if self.inner.lock().stand_in.as_ref().is_some_and(|s| s.own) {
            log::info!("the song another player had is over; the queue goes on");
            self.take_back();
            return self.own_over();
        }
        let Some(si) = self.inner.lock().stand_in.take() else { return };
        // The next row (one Spotify keeps from here too plays in its own place).
        let Some(next) = (si.next..si.tracks.len()).find(|&i| !si.tracks[i].is_local() || si.tracks[i].playable) else { return };
        log::info!("the song played in place of an unavailable one is over; the list goes on");
        let me = self.clone();
        let back = (si.tracks.clone(), si.next - 1, si.context.clone());
        tokio::spawn(async move {
            if let Err(e) = me.go_to(si.tracks, next, si.context).await {
                log::warn!("going on with the list after another version: {e:#}");
            }
            me.inner.lock().back_to = Some(back);
        });
    }

    /// Where songs Spotify keeps from this country play (see elsewhere.rs).
    pub fn set_elsewhere(&self, e: elsewhere::Elsewhere) {
        let _ = self.elsewhere.set(e);
    }

    /// Row `index` of `tracks` (a list's, in `context`): played as any row, or, when it's a
    /// song Spotify keeps from this country, from another release that plays here, the
    /// listener's own copy or YouTube Music (see elsewhere.rs), and the list goes on after
    /// it. Shown at once either way.
    pub async fn play_index(&self, tracks: Vec<Track>, index: usize, context: Option<String>) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        self.go_to(tracks, index, context).await
    }

    /// [`Player::play_index`], not by the person: songs skipped before it still count.
    async fn go_to(&self, tracks: Vec<Track>, index: usize, context: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        if !is_banned(&t) || self.own(&t) || self.from_downloads(&tracks, context.as_deref()) {
            return self.play_list(tracks, index, context).await;
        }
        let Some(el) = self.elsewhere.get() else { return Err(anyhow!("“{}” isn't available in your country", t.title)) };
        // What plays stops, and this song shows at once while its place is looked for.
        self.next_turn();
        let before = self.now();
        match before.source {
            Source::Spotify if before.playing => {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
            }
            Source::Local => self.local.stop(),
            Source::YouTube => self.ytm.act("pause", None),
            _ => {}
        }
        let youtube = config::load_settings().youtube_fallback;
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
        }
        self.show_now(&t, PENDING_WAKE);
        // YouTube Music's catalogue is searched at the same time (natively, ~1 s): if
        // Spotify has no release of it, its match plays at once.
        let ahead = youtube.then(|| {
            let (yt, song) = (self.youtube.clone(), t.clone());
            tokio::spawn(async move { yt.stand_in(&song).await.unwrap_or_else(|e| { log::info!("YouTube Music search: {e:#}"); None }) })
        });
        let _ = el;
        let mut resolving = {
            let (me, song) = (self.clone(), t.clone());
            tokio::spawn(async move {
                match me.elsewhere.get() {
                    Some(el) => el.resolve(&song, true).await,
                    None => elsewhere::Resolved::Elsewhere,
                }
            })
        };
        let unresolved = || elsewhere::Resolved::Elsewhere;
        // Spotify's answer, and YouTube Music's match (looked for at the same time). Once
        // YouTube Music has one, Spotify gets a moment more, then YouTube Music plays:
        // Spotify's look goes on and is remembered, so a release it finds plays next time.
        let (place, found) = match ahead {
            None => (resolving.await.unwrap_or_else(|_| unresolved()), None),
            Some(mut a) => tokio::select! {
                r = &mut resolving => {
                    let place = r.unwrap_or_else(|_| unresolved());
                    if matches!(place, elsewhere::Resolved::Elsewhere) {
                        (place, a.await.ok().flatten())
                    } else {
                        a.abort();
                        (place, None)
                    }
                }
                y = &mut a => {
                    let found = y.ok().flatten();
                    if found.is_none() {
                        (resolving.await.unwrap_or_else(|_| unresolved()), None)
                    } else {
                        match tokio::time::timeout(std::time::Duration::from_millis(1500), &mut resolving).await {
                            Ok(r) => (r.unwrap_or_else(|_| unresolved()), found),
                            Err(_) => {
                                log::info!("Spotify is still looking for another release; YouTube Music plays meanwhile");
                                (elsewhere::Resolved::Elsewhere, found)
                            }
                        }
                    }
                }
            },
        };
        // Something else was started meanwhile: that one plays.
        if self.inner.lock().np.target != t.uri {
            return Ok(());
        }
        match place {
            elsewhere::Resolved::Spotify(alt) => {
                self.say_once("release", format!("“{}” plays from another release: the same recording, available in your country", t.title));
                self.play_stand_in(tracks, index, context, alt).await
            }
            elsewhere::Resolved::Local(alt) => {
                self.say_once("own", format!("Playing your own copy of “{}”", t.title));
                self.play_stand_in(tracks, index, context, alt).await
            }
            elsewhere::Resolved::Elsewhere if youtube => match match found {
                // Its audio on Liquify's own engine; the list goes on after it.
                Some(alt) => self.play_stand_in(tracks, index, context, alt).await.map(|_| true),
                // Not in its catalogue's songs: its web player's search (videos too).
                None => self.play_from_youtube(tracks, index, context, false).await,
            } {
                Ok(true) => {
                    self.say_once("youtube", format!("“{}” plays from YouTube Music: Spotify doesn't have it in your country", t.title));
                    Ok(())
                }
                other => {
                    self.restore(before);
                    if let Err(e) = other {
                        log::warn!("YouTube Music: {e:#}");
                    }
                    self.notice(Notice::Link(format!("“{}” isn't on Spotify in your country, and YouTube Music has no match.", t.title), "Search YouTube Music".into(), elsewhere::youtube_music_link(&t)));
                    Ok(())
                }
            },
            elsewhere::Resolved::Elsewhere => {
                self.restore(before);
                self.notice(Notice::Link(format!("“{}” isn't on Spotify in your country, on any release.", t.title), "YouTube Music".into(), elsewhere::youtube_music_link(&t)));
                Ok(())
            }
        }
    }

    /// What showed before a song that found no place to play: shown again, paused.
    fn restore(&self, mut before: NowPlaying) {
        before.playing = false;
        before.buffering = false;
        before.position_at = Instant::now();
        {
            let mut g = self.inner.lock();
            g.pending_start = None;
            g.stand_in = None;
            g.np = NowPlaying { volume: g.np.volume, ..before };
        }
        self.publish();
    }

    /// Where songs Spotify keeps from this country play next to `index` in `tracks`, found
    /// ahead (Spotify's catalogue and the local library, no search), so they start at once.
    fn look_ahead(&self, tracks: &[Track], index: usize) {
        let Some(el) = self.elsewhere.get() else { return };
        let around: Vec<Track> = (index.saturating_sub(1)..(index + 6).min(tracks.len())).filter(|&i| i != index && is_banned(&tracks[i])).map(|i| tracks[i].clone()).collect();
        if around.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let Some(el) = me.elsewhere.get() else { return };
            for t in around {
                el.resolve(&t, false).await;
            }
        });
        let _ = el;
    }

    /// The list row `step` away from the one playing (+1 next, -1 previous), when Liquify
    /// knows the list and plays it in order: (list, row, context).
    fn list_step(&self, step: isize) -> Option<(Vec<Track>, usize, Option<String>)> {
        let g = self.inner.lock();
        let to = Self::list_row(&g, step)?;
        let l = g.list.as_ref()?;
        Some((l.tracks.clone(), to, l.context.clone()))
    }

    /// [`Player::list_step`]'s row.
    fn list_row(g: &Inner, step: isize) -> Option<usize> {
        let l = g.list.as_ref()?;
        if g.np.shuffle && g.stand_in.is_none() && g.np.source == Source::Spotify {
            return None; // Spotify's shuffled order isn't known here
        }
        let here = match &g.stand_in {
            Some(si) => si.next.checked_sub(1)?,
            None => row_of(&l.tracks, &g.np.target)?,
        };
        here.checked_add_signed(step).filter(|&to| to < l.tracks.len())
    }

    /// Next/Previous in a list Liquify knows: a song Spotify keeps from here is played in
    /// its place (Spotify's own buttons skip it); another song is shown at once and
    /// Spotify moves on (or, after a song from elsewhere, starts it).
    async fn step_to(&self, tracks: Vec<Track>, to: usize, context: Option<String>, step: isize) -> Result<()> {
        let elsewhere_now = self.inner.lock().stand_in.is_some() || self.source() == Source::YouTube;
        if is_banned(&tracks[to]) || elsewhere_now || self.own(&tracks[to]) {
            return self.play_index(tracks, to, context).await;
        }
        self.show_now(&tracks[to], PENDING_START);
        self.engine_cmd(json!({"command": if step > 0 { "skip_next" } else { "skip_prev" }})).await
    }

    /// The songs either side of the one playing, as a swipe reaches them: (previous, next).
    /// Liquify's own queue has its order; else it's the list the song was started from, while
    /// Spotify doesn't shuffle it (its shuffled order isn't known here).
    pub fn neighbors(&self) -> (Option<Track>, Option<Track>) {
        let g = self.inner.lock();
        (Self::there(&g, -1).cloned(), Self::there(&g, 1).cloned())
    }

    fn there(g: &Inner, steps: isize) -> Option<&Track> {
        if g.own_order() {
            return g.queue.there(steps);
        }
        g.list.as_ref()?.tracks.get(Self::list_row(g, steps)?)
    }

    /// The song after `target` (`dir` -1: before it), one of the next few that way: a second
    /// swipe finds it before the first one's song is reported.
    pub fn beyond(&self, target: &str, dir: isize) -> Option<Track> {
        let g = self.inner.lock();
        let at = (1..9).find(|n| Self::there(&g, n * dir).is_some_and(|t| t.target() == target))?;
        Self::there(&g, (at + 1) * dir).cloned()
    }

    /// The covers of the next `n` songs, as far as they're known here (see `neighbors`).
    pub fn covers_ahead(&self, n: usize) -> Vec<Art> {
        let g = self.inner.lock();
        if g.own_order() {
            return g.queue.upcoming(n).into_iter().map(|t| t.art.clone()).collect();
        }
        Self::list_rows_ahead(&g).take(n).map(|(_, t)| t.art.clone()).collect()
    }

    /// Shows `t` as playing at once (Spotify takes a moment to start it); the player's
    /// reports are held back until it says `t` plays, or `wait` passes.
    fn show_now(&self, t: &Track, wait: std::time::Duration) {
        {
            let mut g = self.inner.lock();
            let np = &mut g.np;
            np.title = t.title.clone();
            np.artist = t.artist_names();
            np.main_artist = main_artist(t);
            np.album = t.album.clone();
            // The list's thumbnail, as the sharp rendition Now Playing needs.
            match &t.art {
                Art::Url(u) => np.art = Art::Url(crate::core::model::sharper_url(u, 640)),
                a => np.art = a.clone(),
            }
            np.target = t.uri.clone();
            np.album_uri = t.album_uri.clone();
            np.artist_uri = artist_uri(t);
            np.duration_ms = t.duration_ms;
            np.position_ms = 0;
            np.position_at = Instant::now();
            np.playing = true;
            np.buffering = true;
            np.ad = false;
            g.pending_start = Some((t.title.clone(), Instant::now() + wait));
            g.unheard = true;
        }
        self.publish();
    }

    /// A swipe on the playing song: on to the next (`dir` > 0) or the previous one. The
    /// song the swipe showed plays (shown at once), and back always goes to the previous
    /// song: a swipe never just restarts the current one, as the Previous button does.
    pub async fn swipe(&self, dir: i32) -> Result<()> {
        if dir > 0 {
            return self.next().await;
        }
        self.inner.lock().broken.0 = 0;
        self.take_back();
        let before = {
            let mut g = self.inner.lock();
            match g.np.source {
                Source::None => return Ok(()),
                _ if g.own_order() => Some(g.queue.prev().cloned()),
                _ => None,
            }
        };
        if let Some(prev) = before {
            if let Some(t) = prev {
                self.load_own(&t);
            }
            return Ok(());
        }
        // A song Spotify's player doesn't have, on either side of this step: Liquify starts the
        // one before.
        let elsewhere = {
            let g = self.inner.lock();
            g.np.source != Source::Spotify || g.stand_in.is_some() || g.back_to.is_some()
        };
        let prev = self.neighbors().0;
        if elsewhere || prev.as_ref().is_some_and(is_banned) {
            return self.back(false).await;
        }
        // Spotify's Previous restarts a song past its first seconds (a second press
        // goes back), like the button everywhere: read where it is before anything moves.
        let past_start = self.now().position_now() > 2500;
        if let Some(t) = prev {
            self.show_now(&t, PENDING_START);
        }
        if past_start {
            self.engine_cmd(json!({"command": "skip_prev"})).await?;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        self.engine_cmd(json!({"command": "skip_prev"})).await
    }

    /// The songs after the one playing in the Spotify list it was started from (also after one
    /// in place of one of its songs), while Spotify doesn't shuffle it. (An ad can come in
    /// between.)
    pub fn list_upcoming(&self, n: usize) -> Vec<Track> {
        let g = self.inner.lock();
        Self::list_rows_ahead(&g).take(n).map(|(_, t)| t.clone()).collect()
    }

    fn list_rows_ahead(g: &Inner) -> impl Iterator<Item = (usize, &Track)> {
        let next = Self::list_row(g, 1).unwrap_or(usize::MAX);
        g.list.iter().flat_map(|l| l.tracks.iter().enumerate()).skip(next).filter(|(_, t)| !t.is_local())
    }

    /// Plays the `i`-th of [`Player::list_upcoming`]; the list goes on after it.
    pub async fn list_jump(&self, i: usize) -> Result<()> {
        let to = {
            let g = self.inner.lock();
            Self::list_rows_ahead(&g).nth(i).map(|(row, _)| row).zip(g.list.clone())
        };
        let Some((row, l)) = to else { return Ok(()) };
        self.play_index(l.tracks, row, l.context).await
    }

    /// Someone is at Liquify (window focused, pointer over it): Spotify's
    /// player starts ahead of the first song, and one stopped while idle
    /// gets ready to play on (see [`Engine::prewarm`]). Not while local
    /// music plays.
    pub async fn prewarm(&self) {
        self.prewarm_if(false).await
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

    /// The songs behind a Spotify link (see [`elsewhere::Elsewhere::tracks_of`]).
    async fn songs_of(&self, uri: &str) -> Result<Vec<Track>> {
        let el = self.elsewhere.get().ok_or_else(|| anyhow!("Sign in to Spotify first"))?;
        let tracks = el.tracks_of(uri).await?;
        if tracks.is_empty() { Err(anyhow!("Nothing to play here")) } else { Ok(tracks) }
    }

    /// More of the Spotify list `context` came in while it plays from Liquify's own queue
    /// (a long one loads page by page): its songs from `offset` on.
    pub fn list_grew(&self, context: &str, offset: usize, tracks: &[Track]) {
        {
            let mut g = self.inner.lock();
            match &mut g.own_context {
                Some((c, rows)) if c == context && *rows == offset => *rows += tracks.len(),
                _ => return,
            }
            g.queue.extend(tracks.iter().filter(|t| self.own(t)).cloned().collect());
        }
        self.notice(Notice::QueueChanged);
    }

    /// A list just opened (`rows`): its first songs, the ones on screen, are looked for on
    /// YouTube Music now, once each ever, so that a tap on one starts ~0.5 s sooner (a
    /// phone has no pointer resting on a row first).
    pub fn look_up(&self, rows: &[Track]) {
        let todo: Vec<Track> = rows.iter().take(8).filter(|t| is_spotify_song(&t.uri) && self.own(t) && !youtube::looked_up(&t.uri)).cloned().collect();
        if todo.is_empty() {
            return;
        }
        let yt = self.youtube.clone();
        tokio::spawn(async move {
            for t in todo {
                if yt.match_song(&t).await.is_err() {
                    return;
                }
            }
        });
    }

    /// `t` is likely played next (hovered, or first in what's shown): what it needs from
    /// YouTube Music is looked up now, so it starts sooner.
    pub fn warm(&self, t: &Track) {
        if t.is_local() || !self.own(t) {
            return;
        }
        let (yt, t) = (self.youtube.clone(), t.clone());
        tokio::spawn(async move {
            if let Ok(Some(id)) = yt.match_song(&t).await {
                yt.warm(&id);
            }
        });
    }

    pub async fn prewarm_if(&self, sure: bool) {
        if self.youtube_all() || self.youtube_first.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let local_playing = {
            let g = self.inner.lock();
            matches!(g.np.source, Source::Local | Source::YouTube) && g.np.playing
        };
        if !local_playing && self.engine.web_cold() {
            self.engine.prewarm_if(sure).await;
        }
    }

    /// Spotify Free: have the (already running) web player open a list in
    /// the background, so a song picked from it starts sooner. Never starts
    /// the web player, never interrupts a start or a search.
    pub async fn web_prefetch(&self, uri: String) {
        if !self.engine.is_webplayer() || self.youtube_all() {
            return;
        }
        if let Err(e) = self.engine.send(json!({"command": "prefetch", "uri": uri})).await {
            log::debug!("prefetch: {e:#}");
        }
    }

    fn begin_spotify(&self) {
        self.next_turn();
        let was_local = {
            let mut g = self.inner.lock();
            let w = g.np.source == Source::Local;
            if g.np.source == Source::YouTube {
                self.ytm.stop();
            }
            g.np.source = Source::Spotify;
            g.np.restored = false;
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
        if self.youtube_all() {
            let tracks = self.songs_of(uri).await?;
            let start = if shuffle { rand::random_range(0..tracks.len()) } else { 0 };
            self.inner.lock().queue.shuffle = shuffle;
            return self.play_list(tracks, start, Some(uri.to_string())).await;
        }
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.list = None;
            g.started_at = Some(Instant::now());
        }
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
        if self.youtube_all() && is_spotify_song(uri) {
            return self.play_list(self.songs_of(uri).await?, 0, None).await;
        }
        if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
            {
                let mut g = self.inner.lock();
                g.stand_in = None;
                g.list = None;
                g.started_at = Some(Instant::now());
            }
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
            Source::Local if self.inner.lock().np.restored || self.gone() => {
                // The song shown since the start: it goes on where it stopped.
                let (t, pos) = {
                    let mut g = self.inner.lock();
                    g.np.restored = false;
                    g.np.playing = true;
                    g.np.buffering = true;
                    (g.queue.current().cloned(), g.np.position_ms)
                };
                let Some(t) = t else { return Err(anyhow!("Pick something to play")) };
                self.publish();
                self.load_own_from(&t, pos);
                Ok(())
            }
            Source::Local => {
                // A YouTube Music song still on its way starts playing once it's in.
                let waiting = {
                    let mut g = self.inner.lock();
                    let w = g.np.buffering;
                    if w {
                        g.np.playing = true;
                    }
                    w
                };
                if waiting {
                    self.publish();
                }
                self.local.play();
                Ok(())
            }
            // Everything plays from YouTube Music now, and Spotify's player stopped with a
            // song in it (one it plays for want of a match stays its own).
            Source::Spotify if self.youtube_all() && is_spotify_song(&self.now().target) && self.inner.lock().stand_in.is_none() => self.move_to_youtube().await,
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
            Source::YouTube if self.ytm.is_running() => {
                self.ytm.act("play", None);
                Ok(())
            }
            // Its player went while paused: the song is found again and goes on from there.
            Source::YouTube => {
                let (si, pos) = {
                    let g = self.inner.lock();
                    (g.stand_in.as_ref().map(|si| (si.tracks.clone(), si.next.saturating_sub(1), si.context.clone(), si.own)), g.np.position_now())
                };
                let Some((tracks, index, context, own)) = si else { return Err(anyhow!("Pick something to play")) };
                if !self.play_from_youtube(tracks, index, context, own).await? {
                    return Err(anyhow!("YouTube Music didn't find the song again"));
                }
                if pos > 5000 {
                    self.ytm.act("seek", Some(pos as f64 / 1000.0));
                }
                Ok(())
            }
            Source::None => Err(anyhow!("Pick something to play")),
        }
    }

    /// The song paused was still downloading, and that was given up meanwhile.
    fn gone(&self) -> bool {
        let playing = self.now().playing;
        self.local.state().path.is_some_and(|p| !playing && youtube::is_audio_file(&p) && !p.exists() && !youtube::downloading(&p))
    }

    pub async fn pause(&self) -> Result<()> {
        {
            let mut g = self.inner.lock();
            g.paused_at = Some(Instant::now());
            g.start_watch = None;
        }
        match self.source() {
            Source::Local => {
                // (Shown at once: a song still on its way has no player to say so yet.)
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = false;
                }
                self.publish();
                self.local.pause();
                self.save_queue();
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
            Source::YouTube => {
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = false;
                    g.np.buffering = false;
                }
                self.publish();
                self.ytm.act("pause", None);
                self.ytm.close_if_unused(std::time::Duration::from_secs(120));
                Ok(())
            }
            Source::None => Ok(()),
        }
    }

    pub async fn next(&self) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        self.take_back();
        match self.source() {
            Source::Local => {
                let (last, next) = {
                    let mut g = self.inner.lock();
                    let last = g.queue.current().cloned().filter(|t| !t.is_local());
                    let next = g.queue.next(false).cloned();
                    if next.is_none() && g.stand_in.is_none() {
                        self.local.pause();
                        if last.is_some() {
                            g.np.playing = false;
                            g.at_end = Some(self.turn.load(std::sync::atomic::Ordering::Relaxed));
                        }
                    }
                    (last, next)
                };
                match next {
                    Some(t) => self.load_own(&t),
                    // In place of a Spotify song: its list goes on.
                    None if self.inner.lock().stand_in.is_some() => self.stand_in_over(),
                    // The end of a YouTube Music list: its radio goes on.
                    None => {
                        if let Some(last) = last {
                            self.radio_after(last, true);
                        }
                    }
                }
                Ok(())
            }
            Source::Spotify | Source::YouTube => {
                if let Some((tracks, to, context)) = self.list_step(1) {
                    if self.source() == Source::YouTube {
                        self.ytm.stop();
                    }
                    let leaving = self.inner.lock().stand_in.as_ref().map(|si| (tracks.clone(), si.next - 1, context.clone()));
                    let r = self.step_to(tracks, to, context, 1).await;
                    if leaving.is_some() {
                        self.inner.lock().back_to = leaving;
                    }
                    return r;
                }
                match self.source() {
                    // The list goes on (its next song Spotify plays here).
                    Source::YouTube => {
                        self.youtube_over();
                        Ok(())
                    }
                    _ => {
                        // Known from the list Spotify plays: shown at once.
                        if let (_, Some(t)) = self.neighbors() {
                            self.show_now(&t, PENDING_START);
                        }
                        self.engine_cmd(json!({"command": "skip_next"})).await
                    }
                }
            }
            Source::None => Ok(()),
        }
    }

    pub async fn prev(&self) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        if self.now().position_now() <= 3000 {
            self.take_back();
        }
        match self.source() {
            Source::Local => {
                // Like every player: restart the track unless we're at its start.
                if self.now().position_now() > 3000 {
                    return self.seek(0).await;
                }
                if self.inner.lock().stand_in.is_some() {
                    return self.back(false).await;
                }
                let prev = self.inner.lock().queue.prev().cloned();
                if let Some(t) = prev {
                    self.load_own(&t);
                }
                Ok(())
            }
            // Past its first seconds, Previous starts the song over (as everywhere).
            Source::Spotify | Source::YouTube => self.back(self.now().position_now() > 3000).await,
            Source::None => Ok(()),
        }
    }

    /// Previous through a web player: the song over (`past_start`), or the one before it.
    async fn back(&self, past_start: bool) -> Result<()> {
        let back = if past_start { None } else { self.inner.lock().back_to.take() };
        if let Some((tracks, to, context)) = back {
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
            return self.play_index(tracks, to, context).await;
        }
        if !past_start && let Some((tracks, to, context)) = self.list_step(-1) {
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
            return self.step_to(tracks, to, context, -1).await;
        }
        match self.source() {
            Source::YouTube => {
                self.ytm.act("seek", Some(0.0));
                Ok(())
            }
            _ => self.engine_cmd(json!({"command": "skip_prev"})).await,
        }
    }

    pub async fn seek(&self, ms: u64) -> Result<()> {
        {
            let mut g = self.inner.lock();
            g.np.position_ms = ms.min(g.np.duration_ms.max(ms));
            g.np.position_at = Instant::now();
        }
        self.publish();
        self.save_position(); // (killed right after it, Liquify went back to before the jump)
        match self.source() {
            Source::Local => {
                // A streamed song that isn't all in yet starts again there, as soon as it's in
                // up to that place (one asked for this moment too: its seek was lost).
                let (song, on, fresh) = {
                    let g = self.inner.lock();
                    (g.queue.current().cloned(), g.np.playing, g.loading && !g.resuming)
                };
                if let Some(t) = song.as_ref().filter(|t| on && !t.is_local() && !media_path(t).exists()) {
                    self.load_own_from(t, ms.max(1));
                    if fresh {
                        // (Its first start still: it counts as played.)
                        self.inner.lock().resuming = false;
                    }
                    return Ok(());
                }
                // (Paused: Play goes on from there.)
                if song.is_some_and(|t| !t.is_local() && !media_path(&t).exists()) {
                    let mut g = self.inner.lock();
                    g.np.restored = true;
                    g.np.buffering = false;
                    return Ok(());
                }
                self.local.seek(ms);
                Ok(())
            }
            Source::Spotify => self.engine_cmd(json!({"command": "seek", "position_ms": ms})).await,
            Source::YouTube => {
                self.ytm.act("seek", Some(ms as f64 / 1000.0));
                Ok(())
            }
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
            if config::load_settings().local_volume != v {
                let _ = config::change_settings(|s| s.local_volume = v);
            }
        }
        if self.source() == Source::Spotify {
            self.engine_cmd(json!({"command": "set_volume", "volume": v})).await?;
        }
        self.ytm.volume(v);
        Ok(())
    }

    pub async fn set_shuffle(&self, on: bool) -> Result<()> {
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": on})).await,
            _ => {
                let next = {
                    let mut g = self.inner.lock();
                    g.queue.set_shuffle(on);
                    g.np.shuffle = on;
                    g.np.smart = g.queue.smart;
                    self.level.set_albums(g.queue.albums());
                    g.queue.peek_next().cloned()
                };
                self.set_next_own(next.as_ref());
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
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": true, "smart": on})).await,
            _ => {
                let picks = if on { self.local_picks().await } else { vec![] };
                if on && picks.is_empty() {
                    self.apply_local_smart(false, vec![]);
                    return Err(anyhow!("Smart Shuffle found no songs that suit this list"));
                }
                self.apply_local_smart(on, picks);
                Ok(())
            }
        }
    }

    /// Songs to mix into the list playing on Liquify's own engine (Smart Shuffle): from the
    /// library for local files, YouTube Music's radio for songs that play from there.
    async fn local_picks(&self) -> Vec<Track> {
        let (list, now) = {
            let g = self.inner.lock();
            (g.queue.list().to_vec(), g.queue.current().cloned())
        };
        if let Some(t) = now.filter(|t| !t.is_local()) {
            let Ok(Some(id)) = self.youtube.match_song(&t).await else { return vec![] };
            let n = (list.len() / queue::SMART_EVERY).clamp(4, 40);
            let have: std::collections::HashSet<String> = list.iter().filter_map(youtube::id_of).collect();
            let radio = self.youtube.radio(&id).await.unwrap_or_default();
            return radio.into_iter().filter(|t| youtube::id_of(t).is_none_or(|id| !have.contains(&id))).take(n).collect();
        }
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
            if g.np.source == Source::Spotify && !g.own_queue() {
                return;
            }
            g.queue.set_smart(on, picks);
            g.np.smart = g.queue.smart;
            g.np.shuffle = g.queue.shuffle;
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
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
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.spotify_repeat(next).await,
            _ => {
                let n = {
                    let mut g = self.inner.lock();
                    g.queue.repeat = next;
                    g.np.repeat = next;
                    g.queue.peek_next().cloned()
                };
                self.set_next_own(n.as_ref());
                self.publish();
                Ok(())
            }
        }
    }

    async fn spotify_repeat(&self, next: Repeat) -> Result<()> {
        if self.engine.is_webplayer() {
            let mode = match next {
                Repeat::Off => "off",
                Repeat::All => "all",
                Repeat::One => "one",
            };
            return self.engine_cmd(json!({"command": "set_repeat", "mode": mode})).await;
        }
        self.engine_cmd(json!({"command": "set_repeat_context", "enabled": next != Repeat::Off})).await?;
        self.engine_cmd(json!({"command": "set_repeat_track", "enabled": next == Repeat::One})).await
    }

    pub async fn add_to_queue(&self, t: Track) -> Result<()> {
        if self.own(&t) || self.can_play_next(&t) {
            if self.now().queue_source() != Source::Local {
                return Err(anyhow!("Play something first, then add songs to the queue"));
            }
            let next = {
                let mut g = self.inner.lock();
                g.queue.add_next(t);
                g.queue.peek_next().cloned()
            };
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
            return Ok(());
        }
        // (Spotify's player has a queue of its own, which doesn't play now.)
        if self.now().queue_source() == Source::Local {
            return Err(anyhow!("Spotify plays this song, so it can't join the queue playing now. Settings → Playback → Play everything from YouTube Music lets it"));
        }
        self.engine_cmd(json!({"command": "add_to_queue", "uri": t.uri})).await?;
        self.notice(Notice::QueueChanged);
        Ok(())
    }

    /// Whether "Play next" can be offered: Liquify's own queue plays, and can play `t`.
    pub fn can_play_next(&self, t: &Track) -> bool {
        self.now().queue_source() == Source::Local && (self.own(t) || youtube::is_downloaded(&t.uri))
    }

    /// `t` right after the song playing (`from`: its place in the queue, when it's there already).
    pub fn play_next(&self, t: Track, from: Option<usize>) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.play_next(t, from);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    /// A whole list into the queue: right after the song playing (`first`), or behind what
    /// was added before. How many of its songs went in: those Liquify's own queue can play.
    pub fn queue_list(&self, list: Vec<Track>, first: bool) -> usize {
        let songs: Vec<Track> = list.into_iter().filter(|t| self.can_play_next(t)).collect();
        let n = songs.len();
        let next = {
            let mut g = self.inner.lock();
            g.queue.add_list(songs, first);
            g.queue.peek_next().cloned()
        };
        if n > 0 {
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
        }
        n
    }

    /// Upcoming local tracks (Spotify's queue comes from the Web API).

    pub fn local_jump(&self, idx: usize) {
        let t = self.inner.lock().queue.jump(idx).cloned();
        if let Some(t) = t {
            self.load_own(&t);
        }
    }

    pub fn local_remove(&self, idx: usize) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.remove_upcoming(idx);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    pub fn local_move(&self, from: usize, to: usize) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.move_upcoming(from, to);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    pub fn local_clear(&self) {
        let mut g = self.inner.lock();
        g.queue.clear_upcoming();
        drop(g);
        self.local.set_next(None);
        self.notice(Notice::QueueChanged);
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

/// The same song by name, as Spotify's player and its lists may spell it differently: in
/// its signs, or with its note left out ("Bumble Bee" for "Bumble Bee - Remix", seen live
/// Dec 2026: such a song was taken for one that never started, and started over and over).
fn same_title(a: &str, b: &str) -> bool {
    let letters = |t: &str| t.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let bare = |t: &str| letters([" - ", " (", " ["].iter().filter_map(|m| t.find(m)).min().map_or(t, |i| &t[..i]));
    let (x, y) = (letters(a), letters(b));
    !x.is_empty() && (x == y || x == bare(b) || bare(a) == y)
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
    fn a_list_row_is_found_under_the_id_spotify_plays_it_as() {
        let t = |u: &str, playable: bool, linked: &[&str]| Track { uri: format!("spotify:track:{u}"), playable, linked: linked.iter().map(|l| format!("spotify:track:{l}")).collect(), ..Default::default() };
        let list = vec![t("a", true, &[]), t("banned", false, &[]), t("c", true, &["c2"])];
        assert_eq!(row_of(&list, "spotify:track:c2"), Some(2), "a relinked song is its row");
        assert_eq!(row_of(&list, "spotify:track:a"), Some(0));
        assert_eq!(row_of(&list, ""), None);
        assert!(is_banned(&list[1]) && !is_banned(&list[0]));
        let local = Track { path: "/m/x.flac".into(), playable: true, ..Default::default() };
        assert!(!is_banned(&local), "a local file isn't Spotify's to keep");
    }

    #[test]
    fn a_song_is_known_by_either_of_its_names() {
        assert!(same_title("Bumble Bee", "Bumble Bee - Remix"));
        assert!(same_title("Don't Stop (feat. X)", "dont stop"));
        assert!(same_title("Señorita", "SEÑORITA"));
        // Two versions are two songs, and nothing is everything.
        assert!(!same_title("Dancin - Krono Remix", "Dancin - Live"));
        assert!(!same_title("Dancin", "Dancing Queen"));
        assert!(!same_title("", "") && !same_title("", "x") && !same_title("???", "!!!"));
    }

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

    /// Songs following each other, in a sealed sound box: each is sought to its end, and the
    /// next one must come in without a silence. LIQUIFY_TEST_FADE: the crossfade (s, 0: none).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn songs_follow_each_other() {
        use std::sync::atomic::Ordering::Relaxed;
        assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
        let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.youtube_all.store(true, Relaxed);
        if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
            youtube::pretend_matched(&std::fs::read(m).unwrap());
        }
        let fade = env("LIQUIFY_TEST_FADE", 0);
        p.set_crossfade((fade > 0).then(|| std::time::Duration::from_secs(fade)));
        let songs: Vec<Track> = q.list.iter().skip(env("LIQUIFY_TEST_SEED", 0) as usize).filter(|t| t.duration_ms < 400_000).take(5).cloned().collect();
        p.play_list(songs.clone(), 0, None).await.unwrap();
        let mut faults = 0;
        for w in songs.windows(2) {
            let until = |uri: String, over: u64, secs: u64| {
                let p = p.clone();
                async move {
                    let at = Instant::now();
                    while at.elapsed().as_secs() < secs {
                        if p.now().target == uri && p.now().playing && p.local.position() > over {
                            return true;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    false
                }
            };
            assert!(until(w[0].uri.clone(), 2_500, 25).await, "“{}” didn't play", w[0].title);
            p.seek(p.now().duration_ms.saturating_sub(fade * 1000 + 6_000)).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            output::QUIET.store(0, Relaxed);
            output::LONGEST.store(0, Relaxed);
            let on = until(w[1].uri.clone(), 1_500, 20).await;
            let (quiet, block) = (output::QUIET.load(Relaxed), output::LONGEST.load(Relaxed));
            println!("{} silence {quiet:>5} ms  callback {block:>4} ms  {} → {}", if on { "ok " } else { "NOT" }, w[0].title, w[1].title);
            faults += (!on || block > 100) as u32;
        }
        assert_eq!(faults, 0);
    }

    /// A restless listener, in a sealed sound box: anything pressed at any moment, and after each
    /// burst what's shown is what plays. LIQUIFY_TEST_LIST, LIQUIFY_TEST_SEED, LIQUIFY_TEST_SECS.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn anything_pressed_at_any_moment() {
        use rand::{Rng, SeedableRng};
        use std::time::Duration;
        assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("liquify=info")).format_timestamp_millis().try_init();
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
        let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
            youtube::pretend_matched(&std::fs::read(m).unwrap());
        }
        let mut rng = rand::rngs::StdRng::seed_from_u64(env("LIQUIFY_TEST_SEED", 1));
        // A few songs over and over (they're soon all here: the races are what's looked for).
        let at = rng.random_range(0..q.list.len().saturating_sub(12).max(1));
        let songs: Vec<Track> = q.list.iter().skip(at).take(12).cloned().collect();
        let (began, mut bursts, mut bad) = (Instant::now(), 0, vec![]);
        p.play_list(songs.clone(), 0, None).await.unwrap();
        while began.elapsed().as_secs() < env("LIQUIFY_TEST_SECS", 50) {
            let mut done = vec![];
            for _ in 0..rng.random_range(1..7) {
                let dur = p.now().duration_ms.max(20_000);
                let what = rng.random_range(0..22);
                let r = match what {
                    0..3 => { done.push("next".into()); p.next().await }
                    3 | 4 => { done.push("prev".into()); p.prev().await }
                    5 | 6 => { let to = rng.random_range(0..dur - 8_000); done.push(format!("seek {to}")); p.seek(to).await }
                    7 | 8 => { done.push("toggle".into()); p.toggle().await }
                    9 => { let i = rng.random_range(0..songs.len()); done.push(format!("song {i}")); p.play_index(songs.clone(), i, None).await }
                    10 => { let on = rng.random(); done.push(format!("shuffle {on}")); p.set_shuffle(on).await }
                    11 => { let s = rng.random_range(0..3u64) * 6; done.push(format!("crossfade {s}")); p.set_crossfade((s > 0).then(|| Duration::from_secs(s))); Ok(()) }
                    12 => { done.push("near the end".into()); p.seek(dur - 9_000).await }
                    13 => { let i = rng.random_range(0..songs.len()); done.push(format!("play next {i}")); p.play_next(songs[i].clone(), None); Ok(()) }
                    14 => { done.push("repeat".into()); p.cycle_repeat().await }
                    15 => { let i = rng.random_range(0..4); done.push(format!("jump {i}")); p.local_jump(i); Ok(()) }
                    16 => { let i = rng.random_range(0..4); done.push(format!("remove {i}")); p.local_remove(i); Ok(()) }
                    17 => { let (a, b) = (rng.random_range(0..4), rng.random_range(0..4)); done.push(format!("move {a} {b}")); p.local_move(a, b); Ok(()) }
                    18 => { let on = rng.random(); done.push(format!("even loudness {on}")); p.set_even_loudness(on); Ok(()) }
                    19 => { let d = if rng.random() { 10_000 } else { -10_000 }; done.push(format!("skip {d}")); p.seek_by(d).await }
                    20 => { let i = rng.random_range(0..songs.len()); done.push(format!("queue {i}")); p.add_to_queue(songs[i].clone()).await }
                    _ => { let d = if rng.random() { 1 } else { -1 }; done.push(format!("swipe {d}")); p.swipe(d).await }
                };
                if let Err(e) = r {
                    done.push(format!("({e:#})"));
                }
                tokio::time::sleep(Duration::from_millis([0, 5, 40, 150, 400, 1200][rng.random_range(0..6)])).await;
            }
            bursts += 1;
            // Left alone it comes to rest: what's shown plays (or is paused), and gets on.
            let (at, mut state) = (Instant::now(), String::new());
            let fine = loop {
                let (n, e, pos) = (p.now(), p.local.state(), p.local.position());
                tokio::time::sleep(Duration::from_millis(400)).await;
                let (n2, pos2) = (p.now(), p.local.position());
                let same = p.inner.lock().queue.current().is_some_and(|t| t.target() == n.target && e.path.as_ref().is_some_and(|f| plays_from(t, f)));
                let moves = pos2 > pos + 150 && pos2 < pos + 1500;
                // (A seek while paused is where Play goes on: the engine hears of it then.)
                let told = n2.restored || n2.position_now().abs_diff(pos2) < 600;
                if n.target == n2.target && same && e.playing == n.playing && !n2.buffering && moves == n.playing && told {
                    break true;
                }
                state = format!("shows {} playing {} buffering {} at {}; engine {:?} playing {} at {pos} then {pos2}; same {same} told {told}", n2.title, n2.playing, n2.buffering, n2.position_now(), e.path.and_then(|p| p.file_name().map(|f| f.to_owned())), e.playing);
                if at.elapsed().as_secs() > env("LIQUIFY_TEST_REST", 12) {
                    break false;
                }
            };
            if !fine {
                println!("BAD after {done:?}: {state}");
                bad.push(done);
            }
            // (Paused: on again, so the next burst has something to disturb.)
            if !p.now().playing {
                let _ = p.play().await;
            }
        }
        println!("{bursts} bursts, {} bad", bad.len());
        while let Ok(n) = notices.try_recv() {
            if let Notice::Error(m) | Notice::Info(m) = n {
                println!("said: {m}");
            }
        }
        assert!(bad.is_empty());
    }

    /// Real songs over the real network, in a sealed sound box: how soon each is heard, and
    /// that none goes back, stands still or is given up. LIQUIFY_TEST_LIST=<queue.json>,
    /// LIQUIFY_TEST_KBPS (a slow network), LIQUIFY_TEST_COUNT, LIQUIFY_TEST_HOLD (s a song).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn songs_start_and_go_on() {
        assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("liquify=info")).format_timestamp_millis().try_init();
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
        let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
            youtube::pretend_matched(&std::fs::read(m).unwrap());
        }
        let (count, hold) = (env("LIQUIFY_TEST_COUNT", 8) as usize, std::time::Duration::from_secs(env("LIQUIFY_TEST_HOLD", 4)));
        let mut waits = vec![];
        let mut faults = vec![];
        for k in 0..count {
            let i = (env("LIQUIFY_TEST_SEED", 0) as usize + k * 37) % q.list.len();
            let t = q.list[i].clone();
            output::LONGEST.store(0, std::sync::atomic::Ordering::Relaxed);
            let mut at = Instant::now();
            p.play_index(q.list.clone(), i, None).await.unwrap();
            // LIQUIFY_TEST_SEEK (ms), LIQUIFY_TEST_AFTER (ms): a seek there, that soon after.
            let seek = env("LIQUIFY_TEST_SEEK", 0);
            if seek > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(env("LIQUIFY_TEST_AFTER", 0))).await;
                at = Instant::now();
                p.seek(seek).await.unwrap();
            }
            let (mut heard, mut last, mut back, mut still, mut moved, mut traced) = (None, 0, 0, std::time::Duration::ZERO, Instant::now(), 0);
            while heard.is_none_or(|h: Instant| h.elapsed() < hold) && at.elapsed() < hold + std::time::Duration::from_secs(25) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                let pos = p.local.position();
                if p.now().target != t.uri || (pos == 0 || pos < seek) && heard.is_none() {
                    continue;
                }
                if heard.is_none() {
                    (heard, moved) = (Some(Instant::now()), Instant::now());
                }
                if pos + 50 < last {
                    back += 1;
                }
                if pos.abs_diff(last) > 20 {
                    (last, moved) = (pos, Instant::now());
                }
                still = still.max(moved.elapsed());
                if std::env::var("LIQUIFY_TEST_TRACE").is_ok() && at.elapsed().as_secs() / 4 != traced {
                    traced = at.elapsed().as_secs() / 4;
                    println!("trace ms  {:>3} s: at {pos} ms, buffering {}", at.elapsed().as_secs(), p.now().buffering);
                }
            }
            let wait = heard.map(|h| h.duration_since(at).as_millis());
            let block = output::LONGEST.load(std::sync::atomic::Ordering::Relaxed);
            println!("{:>6} ms  back {back}  still {:>5} ms  callback {block:>5} ms  {}", wait.map_or("never".into(), |w| w.to_string()), still.as_millis(), t.title);
            if wait.is_none() {
                let n = p.now();
                println!("       {:?} playing {} buffering {} at {} ms, engine {:?}", n.source, n.playing, n.buffering, n.position_ms, p.local.state());
            }
            waits.push(wait.unwrap_or(99_999));
            if wait.is_none() || back > 0 || block > 100 {
                faults.push(t.title.clone());
            }
        }
        waits.sort();
        println!("{count} songs: median {} ms, slowest {} ms; {} with faults", waits[count / 2], waits[count - 1], faults.len());
        while let Ok(n) = notices.try_recv() {
            if let Notice::Error(m) | Notice::Info(m) = n {
                println!("said: {m}");
            }
        }
        assert!(faults.is_empty(), "{faults:?}");
    }

    /// Live bug (5.1 testing): a Spotify row was still starting when the
    /// listener switched to a local song; Spotify's late start then stopped
    /// the local song and took over.
    /// A song ends and the next is a YouTube Music song not downloaded yet: it's shown
    /// at once (the player's lock taken twice would freeze playback for good).
    #[tokio::test]
    async fn a_song_ending_before_the_next_youtube_song_is_in_does_not_lock_up() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib);
        let yt = |id: &str| Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
        {
            let mut g = p.inner.lock();
            g.queue.set(vec![yt("liquifytst1"), yt("liquifytst2")], 0);
            g.np.source = Source::Local;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (p2, rt) = (p.clone(), tokio::runtime::Handle::current());
        std::thread::spawn(move || {
            let _rt = rt.enter();
            p2.on_local(LocalEvent::Ended);
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok(), "the player locked up");
        assert_eq!(p.now().title, "liquifytst2");
    }

    fn yt(id: &str) -> Track {
        Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, duration_ms: 200_000, ..Default::default() }
    }

    /// What the engine still says about the song before one that's on its way is past: its
    /// end moved the queue on a second time.
    #[tokio::test]
    async fn the_end_of_the_song_before_does_not_skip_the_one_on_its_way() {
        let (p, _np, _notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.play_list(vec![yt("liquifytst1"), yt("liquifytst2"), yt("liquifytst3")], 1, None).await.unwrap();
        p.on_local(LocalEvent::Position(5000));
        p.on_local(LocalEvent::Ended);
        let np = p.now();
        assert_eq!((np.title.as_str(), np.playing, np.position_ms), ("liquifytst2", true, 0));
        // It starts: from then on its own end counts.
        p.on_local(LocalEvent::Started { path: youtube::audio_path("liquifytst2"), duration_ms: 1000, gapless: false });
        p.on_local(LocalEvent::Ended);
        assert_eq!(p.now().title, "liquifytst3");
    }

    /// A download cut off in the middle goes on from there, and isn't another play.
    #[tokio::test]
    async fn a_song_cut_off_goes_on_where_it_stopped() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib.clone());
        p.play_list(vec![yt("liquifytst1"), yt("liquifytst2")], 0, None).await.unwrap();
        let path = youtube::audio_path("liquifytst1");
        p.on_local(LocalEvent::Started { path: path.clone(), duration_ms: 200_000, gapless: false });
        p.on_local(LocalEvent::Playing(true));
        p.on_local(LocalEvent::Cut(61_000));
        let np = p.now();
        assert_eq!((np.title.as_str(), np.position_ms, np.playing, np.buffering), ("liquifytst1", 61_000, true, true));
        p.on_local(LocalEvent::Started { path, duration_ms: 200_000, gapless: false });
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(lib.lock().history_between(0, i64::MAX).unwrap().len(), 1);
    }

    #[test]
    fn the_place_in_a_song_counts_when_its_newer_than_the_queue_and_of_its_song() {
        let dir = tempfile::tempdir().unwrap();
        let (queue, position) = (dir.path().join("q.json"), dir.path().join("p.json"));
        // (As 0.5.4 wrote it.)
        std::fs::write(&queue, r#"{"list":[],"current":"a","position_ms":1000,"shuffle":false,"repeat":0}"#).unwrap();
        let at = || read_queue(&queue, &position).unwrap().position_ms;
        assert_eq!(at(), 1000);
        let note = |song: &str, age: u64| {
            write_whole(position.clone(), &SavedPosition { current: song.into(), position_ms: 31_000 });
            let when = std::fs::metadata(&queue).unwrap().modified().unwrap() + std::time::Duration::from_secs(60) - std::time::Duration::from_secs(age);
            std::fs::File::options().write(true).open(&position).unwrap().set_modified(when).unwrap();
        };
        note("a", 0);
        assert_eq!(at(), 31_000);
        note("a", 90);
        assert_eq!(at(), 1000, "the queue was saved after it");
        note("b", 0);
        assert_eq!(at(), 1000, "another song's");
        std::fs::write(&position, "{").unwrap();
        assert_eq!(at(), 1000);
    }

    /// A song that can't play at all is skipped; when none can, it stops, and Play tries again.
    #[tokio::test]
    async fn songs_that_cannot_play_are_skipped_and_a_run_of_them_stops() {
        let (p, _np, _notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        let list: Vec<Track> = (1..=9).map(|i| yt(&format!("liquifytst{i}"))).collect();
        p.play_list(list.clone(), 0, None).await.unwrap();
        for i in 0..4 {
            p.skip_unplayable(&list[i], "couldn't be played");
            assert_eq!(p.now().title, list[i + 1].title);
        }
        p.skip_unplayable(&list[4], "couldn't be played");
        let np = p.now();
        assert!(!np.playing && !np.buffering && np.restored && np.title == list[4].title);
        p.play().await.unwrap();
        assert!(p.now().playing && p.now().buffering);
    }

    /// Live bug (0.2.0, phone): a song YouTube Music's web player had to play ignored
    /// swipes, so its cover flew off and nothing came.
    #[tokio::test]
    async fn a_swipe_moves_on_from_a_song_youtube_musics_web_player_plays() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib);
        let yt = |id: &str| Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
        let list = vec![yt("liquifytst1"), yt("liquifytst2"), yt("liquifytst3")];
        let at_the_second = |source| {
            let mut g = p.inner.lock();
            g.np.source = source;
            g.np.title = "liquifytst2".into();
            g.np.target = "ytmusic:track:liquifytst2".into();
            // (Well into the song: a swipe back still goes to the one before.)
            g.np.position_ms = 60_000;
            g.list = Some(ListPlay { tracks: list.clone(), context: None });
            g.stand_in = Some(StandIn { uri: g.np.target.clone(), title: g.np.title.clone(), seen: true, tracks: list.clone(), next: 2, context: None, own: false });
            g.back_to = None;
        };
        for (source, dir, to) in [(Source::YouTube, 1, "liquifytst3"), (Source::YouTube, -1, "liquifytst1"), (Source::Local, -1, "liquifytst1")] {
            at_the_second(source);
            let (prev, next) = p.neighbors();
            assert_eq!((prev.unwrap().title.as_str(), next.unwrap().title.as_str()), ("liquifytst1", "liquifytst3"), "the covers either side");
            p.swipe(dir).await.unwrap();
            assert_eq!(p.now().title, to);
        }
    }

    /// Everything from YouTube Music: a Spotify list is Liquify's own queue, shown as
    /// Spotify's songs, without what can't play there, and grows as the list loads.
    #[tokio::test]
    async fn a_spotify_list_plays_from_liquifys_own_queue_when_everything_is_youtube_music() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib);
        let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), artists: vec![("A".into(), "artistid".into())], album_uri: "spotify:album:x".into(), ..Default::default() };
        let episode = Track { uri: "spotify:episode:e".into(), title: "e".into(), playable: true, ..Default::default() };
        p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(!p.own(&song("t1")), "Spotify's own player otherwise");
        p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!p.own(&episode));
        p.inner.lock().queue.shuffle = false;
        // (Songs Spotify keeps from this country too: `playable` is false here.)
        p.play_list(vec![episode.clone(), song("liquifytst1"), song("liquifytst2")], 2, Some("spotify:playlist:p".into())).await.unwrap();
        let np = p.now();
        assert_eq!((np.source, np.target.as_str(), np.artist_uri.as_str()), (Source::Local, "spotify:track:liquifytst2", "spotify:artist:artistid"));
        assert_eq!(p.inner.lock().queue.list().len(), 2, "the episode stays out");
        p.list_grew("spotify:playlist:other", 3, &[song("x")]);
        p.list_grew("spotify:playlist:p", 2, &[song("x")]);
        assert_eq!(p.inner.lock().queue.list().len(), 2, "another list, or rows already in");
        p.list_grew("spotify:playlist:p", 3, &[song("liquifytst3"), episode]);
        p.list_grew("spotify:playlist:p", 5, &[song("liquifytst4")]);
        let up: Vec<String> = p.local_upcoming_marked(9).into_iter().map(|t| t.0.title).collect();
        assert_eq!(up, ["liquifytst3", "liquifytst4"]);
    }

    /// The Downloads page plays the files, also when Spotify's songs play on Spotify.
    #[tokio::test]
    async fn downloads_play_from_their_files_whoever_plays_spotify() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib);
        p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
        let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), ..Default::default() };
        let (a, b) = (song("liquifydl1"), song("liquifydl2"));
        youtube::pretend_downloaded(&a);
        assert!(!p.from_downloads(&[a.clone(), b.clone()], None), "one of them isn't here");
        youtube::pretend_downloaded(&b);
        assert!(!p.from_downloads(&[a.clone()], Some("spotify:album:x")), "an album plays as set");
        // (`playable` is false here: a song Spotify keeps from this country.)
        p.play_index(vec![a, b], 1, None).await.unwrap();
        let np = p.now();
        assert_eq!((np.source, np.target.as_str()), (Source::Local, "spotify:track:liquifydl2"));
        assert_eq!(p.inner.lock().queue.list().len(), 2);
    }

    /// Deep in a long list (Liked Songs), nothing came after the song playing at the next start.
    #[tokio::test]
    async fn a_long_list_is_saved_around_the_song_playing() {
        let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
        let (p, _np, _notices) = Player::new(lib);
        let list: Vec<Track> = (0..1200).map(|i| Track { title: format!("t{i}"), path: format!("/nowhere/{i}.flac"), ..Default::default() }).collect();
        p.inner.lock().queue.shuffle = false;
        for (at, first, after) in [(0, 0, 499), (700, 601, 400), (1199, 700, 0)] {
            {
                let mut g = p.inner.lock();
                g.np.source = Source::Local;
                g.queue.set(list.clone(), at);
            }
            let q = p.queue_snapshot().unwrap();
            assert_eq!((q.list[q.at].title.as_str(), q.list[0].title.as_str()), (format!("t{at}").as_str(), format!("t{first}").as_str()));
            assert_eq!((q.list.len(), q.list.len() - q.at - 1), (500, after));
        }
    }

    #[tokio::test]
    async fn a_song_spotify_names_another_way_is_the_one_asked_for() {
        let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        let ask = || {
            let mut g = p.inner.lock();
            g.np = NowPlaying { source: Source::Spotify, target: "spotify:track:new".into(), title: "夜に駆ける".into(), playing: true, ..g.np.clone() };
            g.reported_title = "Old Song".into();
            g.asked = vec!["夜に駆ける".into()];
            g.pending_start = Some(("夜に駆ける".into(), Instant::now() + std::time::Duration::from_secs(8)));
            g.start_watch = Some((1, "夜に駆ける".into(), None));
        };
        let report = |title: &str| json!({"type": "playback_state", "status": "playing", "item": {"uri": "", "decorations": {"identity": {"name": title}}}, "position_ms": 900, "duration_ms": 200000});
        ask();
        // Still the song before: held back, and not taken for the new one.
        p.on_engine_json(&report("Old Song"));
        assert_eq!(p.now().title, "夜に駆ける");
        assert!(!p.adopt_renamed());
        p.on_engine_json(&report("Racing into the Night"));
        assert_eq!(p.now().title, "夜に駆ける");
        assert!(p.adopt_renamed());
        assert_eq!((p.now().title.as_str(), p.now().target.as_str(), p.now().playing), ("Racing into the Night", "spotify:track:new", true));
        assert!(p.inner.lock().start_watch.as_ref().is_some_and(|w| w.2.is_some()));
    }

    /// Live bug (0.7.0, phone): after a song only Spotify had, Spotify's own picks played on
    /// and the list was gone; it was shuffled anew when it did come back.
    #[tokio::test]
    async fn the_queue_goes_on_after_a_song_lent_to_spotify() {
        let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.engine.pretend_webplayer();
        let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
        let list: Vec<Track> = ["liquifytst1", "liquifytst2", "liquifytst3"].map(song).into();
        let lend = || {
            let mut g = p.inner.lock();
            g.queue.shuffle = false;
            g.queue.set(list.clone(), 1);
            g.queue.repeat = Repeat::All;
            show_own(&mut g, &list[1], 0);
            g.stand_in = Some(StandIn { uri: list[1].uri.clone(), title: list[1].title.clone(), seen: false, tracks: vec![], next: 0, context: None, own: true });
            g.web_list = vec![list[1].clone()];
            g.np.source = Source::Spotify;
            (g.superseded, g.pending_start) = (None, None);
        };
        let report = |status: &str, uri: &str, title: &str, at: u64| {
            p.on_engine_json(&json!({"type": "playback_state", "status": status, "options": {"shuffle": true, "repeat": "off"}, "position": {"position_ms": at},
                "item": {"uri": uri, "decorations": {"identity": {"name": title}, "playback": {"duration_ms": 200_000}}}}));
        };
        let names = |(a, b): (Option<Track>, Option<Track>)| [a, b].map(|t| t.map(|t| t.title).unwrap_or_default());
        // Under the name its player gives it, it's still the queue's song, in the queue's modes.
        lend();
        report("playing", "spotify:track:liquifytst2", "Another name", 1_000);
        let np = p.now();
        assert_eq!((np.title.as_str(), np.source, np.own_queue, np.shuffle, np.repeat), ("liquifytst2", Source::Spotify, true, false, Repeat::All));
        assert_eq!(names(p.neighbors()), ["liquifytst1", "liquifytst3"]);
        assert_eq!(p.queue_snapshot().map(|q| (q.current, q.at)), Some(("spotify:track:liquifytst2".into(), 1)));
        // Over (paused at its end, or on to a pick of Spotify's): the queue's next song.
        report("paused", "spotify:track:liquifytst2", "Another name", 199_900);
        assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
        lend();
        report("playing", "spotify:track:liquifytst2", "Another name", 1_000);
        report("playing", "", "Spotify's pick", 500);
        assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
        // Next, Previous, and a song further down.
        lend();
        p.next().await.unwrap();
        assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
        lend();
        p.swipe(-1).await.unwrap();
        assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst1", Source::Local));
        lend();
        p.local_jump(0);
        assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
        assert!(p.inner.lock().stand_in.is_none());
        while notices.try_recv().is_ok() {}
    }

    /// A Spotify list's songs that Spotify keeps from this country play from elsewhere, so they
    /// are in its queue and either side of a swipe; a song picked in the queue keeps the list.
    #[tokio::test]
    async fn a_spotify_lists_queue_has_every_song_that_will_play() {
        let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
        let song = |id: &str, playable| Track { uri: format!("spotify:track:{id}"), title: id.into(), playable, ..Default::default() };
        let list = vec![song("a", true), song("b", false), song("c", true), song("d", true)];
        {
            let mut g = p.inner.lock();
            (g.np.source, g.np.target) = (Source::Spotify, "spotify:track:a".into());
            g.list = Some(ListPlay { tracks: list, context: Some("spotify:playlist:p".into()) });
        }
        let names = |l: Vec<Track>| l.into_iter().map(|t| t.title).collect::<Vec<_>>().join(" ");
        assert_eq!(names(p.list_upcoming(9)), "b c d");
        assert_eq!(p.neighbors().1.unwrap().title, "b");
        let _ = p.list_jump(1).await;
        assert_eq!((p.now().title.as_str(), names(p.list_upcoming(9)).as_str()), ("c", "d"));
        p.inner.lock().np.shuffle = true;
        assert!(p.list_upcoming(9).is_empty() && p.neighbors().1.is_none(), "Spotify's own shuffled order isn't known");
    }

    /// A song picked in a Spotify list is a play once its player says it plays: it never got
    /// into the history (it was shown already, so its first report changed nothing).
    #[tokio::test]
    async fn a_song_picked_on_spotify_counts_as_played() {
        let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        let t = Track { uri: "spotify:track:a".into(), title: "A".into(), playable: true, ..Default::default() };
        p.inner.lock().np.source = Source::Spotify;
        p.show_now(&t, PENDING_START);
        let mut plays = |status: &str| {
            p.on_engine_json(&json!({"type": "playback_state", "status": status, "item": {"uri": "spotify:track:a", "decorations": {"identity": {"name": "A"}}}}));
            std::iter::from_fn(|| notices.try_recv().ok()).filter(|n| matches!(n, Notice::TrackStarted(_))).count()
        };
        assert_eq!((plays("paused"), plays("playing"), plays("paused"), plays("playing")), (0, 1, 0, 0));
    }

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
