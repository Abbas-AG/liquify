//! YouTube Music, natively: the InnerTube API music.youtube.com itself calls (signed out)
//! for search, home, albums, playlists, artists and radio, and its songs as plain audio
//! files. The audio comes from the visionOS client's direct URLs (no signature puzzle, no
//! proof-of-origin token), is downloaded to the cache, and plays through Liquify's own
//! audio engine like a local file (playback/local.rs): no web page runs for it.
//!
//! Everything YouTube Music is named by a `ytmusic:<kind>:<id>` URI, used as both the ID
//! and the URI of its tracks and cards (so pages and links tell it from Spotify's).
//! Approach checked against Limusic (github.com/SimoHypers/limusic), written anew here.

use super::{net, soundcloud};
use std::sync::atomic::Ordering::Relaxed;
use super::catalog::{Header, SearchResults};
use super::model::{Art, Card, CardKind, Track};
use super::ytaccount::Account;
use anyhow::{Result, anyhow, bail};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const API: &str = "https://music.youtube.com/youtubei/v1/";
const ORIGIN: &str = "https://music.youtube.com";
pub const PREFIX: &str = "ytmusic:";
/// The account's own "Liked Music".
pub const LIKED_MUSIC: &str = "ytmusic:playlist:VLLM";

struct Client {
    name: &'static str,
    version: &'static str,
    id: &'static str,
    ua: &'static str,
    extra: &'static [(&'static str, &'static str)],
}

/// The web app's identity: what search, browse and next answer in their full shape for.
const WEB_REMIX: Client = Client {
    name: "WEB_REMIX",
    version: "1.20260213.01.00",
    id: "67",
    ua: "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0",
    extra: &[],
};

/// Direct audio URLs (itag 140 AAC, 251 Opus) whose whole file answers range requests.
/// shortcut: one stream client (checked 2026-12-09; ANDROID_VR/IOS/TV now refuse or cap),
/// when YouTube closes it the player falls back to YouTube Music's web player (ytmusic.rs).
const VISIONOS: Client = Client {
    name: "VISIONOS",
    version: "0.1",
    id: "101",
    ua: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
    extra: &[("osName", "visionOS"), ("osVersion", "1.3.21O771"), ("deviceMake", "Apple"), ("deviceModel", "RealityDevice14,1")],
};

/// The iOS app: the only identity lyrics come with their timing for (checked 2026-12-09).
const IOS_MUSIC: Client = Client {
    name: "IOS_MUSIC",
    version: "7.01.05",
    id: "26",
    ua: "com.google.ios.youtubemusic/7.01.05 (iPhone16,2; U; CPU iOS 18_2 like Mac OS X;)",
    extra: &[("osName", "iOS"), ("osVersion", "18.2.22C152"), ("deviceMake", "Apple"), ("deviceModel", "iPhone16,2")],
};

const FILTER_SONGS: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA%3D%3D";
const FILTER_ALBUMS: &str = "EgWKAQIYAWoKEAkQBRAKEAMQBA%3D%3D";
/// What the cache of downloaded songs may hold (oldest played go first).
const CACHE_BYTES: u64 = if cfg!(target_os = "android") { 400 } else { 1024 } * 1024 * 1024;

pub fn is_youtube(uri: &str) -> bool {
    uri.starts_with(PREFIX)
}

/// A song (or page) Liquify itself streams: YouTube Music's or SoundCloud's.
pub fn is_streamed(uri: &str) -> bool {
    is_youtube(uri) || soundcloud::is_soundcloud(uri)
}

/// The ID in a `ytmusic:track:` URI, or in a `soundcloud:track:` one (`sc.123`): what its
/// audio is kept under here.
pub fn video_id(uri: &str) -> Option<&str> {
    uri.strip_prefix("ytmusic:track:").or_else(|| uri.strip_prefix("soundcloud:track:")).filter(|id| !id.is_empty())
}

/// The song behind an ID [`id_of`] gives: a match can be SoundCloud's.
pub fn uri_of(id: &str) -> String {
    let place = if soundcloud::number(id).is_some() { "soundcloud" } else { "ytmusic" };
    format!("{place}:track:{id}")
}

/// The browse ID behind a `ytmusic:<kind>:` URI.
fn browse_id(uri: &str) -> &str {
    uri.splitn(3, ':').nth(2).unwrap_or("")
}

fn dir() -> PathBuf {
    super::config::cache_dir().join("youtube")
}

/// Spotify songs found on YouTube Music: Spotify URI → (video ID, "" when it has none; when
/// that was looked up). Kept on disk: a song is looked for once.
static MATCHES: std::sync::LazyLock<Mutex<HashMap<String, (String, u64)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::fs::read(dir().join("matches.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()));

/// A song YouTube Music didn't have is looked for again after this long.
const NO_MATCH_SECS: u64 = 3 * 24 * 3600;
/// Songs not found before the search last got better (0.7: it asks twice; 0.4: also with the other
/// artists' names) are looked for again at once.
const MATCHER_SINCE: u64 = 1798447220;

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether a Spotify song was looked for already (found or not).
pub fn looked_up(uri: &str) -> bool {
    known_match(uri).is_some()
}

/// The match known for a Spotify song: None = not looked for yet (or long ago).
fn known_match(uri: &str) -> Option<Option<String>> {
    if let Some(id) = KEPT.lock().iter().find(|(_, t)| t.uri == uri).map(|(id, _)| id.clone()) {
        return Some(Some(id));
    }
    let (id, at) = MATCHES.lock().get(uri).cloned()?;
    match id.is_empty() {
        false => Some(Some(id)),
        true => (at >= MATCHER_SINCE && unix_now().saturating_sub(at) < NO_MATCH_SECS).then_some(None),
    }
}

/// shortcut: the whole list is written for each new match (~70 bytes a song); fine into the
/// tens of thousands of songs, a table after that.
fn remember_match(uri: &str, id: &str) {
    let data = {
        let mut m = MATCHES.lock();
        m.insert(uri.to_string(), (id.to_string(), unix_now()));
        serde_json::to_vec(&*m).unwrap_or_default()
    };
    tokio::task::spawn_blocking(move || {
        static WRITING: Mutex<()> = Mutex::new(());
        let _one = WRITING.lock();
        let (file, tmp) = (dir().join("matches.json"), dir().join("matches.tmp"));
        let _ = std::fs::create_dir_all(dir());
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    });
}

/// The video a song's audio comes from: a YouTube Music song's own, or the match found for
/// a Spotify one (see [`YouTube::match_song`]), or for one whose own video went away.
pub fn id_of(t: &Track) -> Option<String> {
    known_match(&t.uri).flatten().or_else(|| video_id(&t.uri).map(str::to_string))
}

/// Where a song's audio is: its download when it has one, else its place in the cache.
pub fn audio_path(video_id: &str) -> PathBuf {
    let kept = kept_dir().join(format!("{video_id}.m4a"));
    if kept.exists() { kept } else { dir().join(format!("{video_id}.m4a")) }
}

/// A YouTube Music song's file (one of [`audio_path`]'s).
pub fn is_audio_file(path: &std::path::Path) -> bool {
    (path.parent() == Some(dir().as_path()) || path.parent() == Some(kept_dir().as_path())) && path.extension().is_some_and(|e| e == "m4a")
}

// ------------------------------------------------------------ downloads

/// Downloaded songs: in the data folder, out of reach of the cache's pruning (and of the
/// system's, which empties caches when storage runs low).
fn kept_dir() -> PathBuf {
    super::config::data_dir().join("downloads")
}

/// The downloaded songs, in the order they came: (video ID, song). The song's video is kept with it,
/// so a Spotify song still finds its audio when the cache (and its matches) is gone.
static KEPT: std::sync::LazyLock<Mutex<Vec<(String, Track)>>> =
    std::sync::LazyLock::new(|| Mutex::new(super::config::read_json(&kept_dir().join("downloads.json"))));

fn save_kept(kept: &[(String, Track)]) {
    let r = serde_json::to_vec(kept).map_err(Into::into).and_then(|b| super::config::write_private(&kept_dir().join("downloads.json"), &b, 0o644));
    if let Err(e) = r {
        log::warn!("the list of downloads wasn't saved: {e:#}");
    }
}

/// The downloaded songs, in the order they came.
pub fn downloads() -> Vec<Track> {
    KEPT.lock().iter().map(|(_, t)| t.clone()).collect()
}

/// A song that can be downloaded: YouTube Music's, or Spotify's (through its match).
pub fn can_download(t: &Track) -> bool {
    video_id(&t.uri).is_some() || t.uri.starts_with("spotify:track:")
}

/// What the downloads take on disk (a file two songs share counted once).
pub fn downloads_bytes() -> u64 {
    let ids: std::collections::HashSet<String> = KEPT.lock().iter().map(|(id, _)| id.clone()).collect();
    ids.iter().filter_map(|id| kept_dir().join(format!("{id}.m4a")).metadata().ok()).map(|m| m.len()).sum()
}

pub fn is_downloaded(uri: &str) -> bool {
    KEPT.lock().iter().any(|(_, t)| t.uri == uri)
}

/// The downloads' URIs, for marking them in lists.
pub fn downloaded_uris() -> std::collections::HashSet<String> {
    KEPT.lock().iter().map(|(_, t)| t.uri.clone()).collect()
}

/// Every one of `tracks` is a download.
pub fn all_downloaded(tracks: &[Track]) -> bool {
    let kept = KEPT.lock();
    let uris: std::collections::HashSet<&str> = kept.iter().map(|(_, t)| t.uri.as_str()).collect();
    !tracks.is_empty() && tracks.iter().all(|t| uris.contains(t.uri.as_str()))
}

/// The matches in `json` (a matches.json), in this run only.
#[cfg(test)]
pub fn pretend_matched(json: &[u8]) {
    *MATCHES.lock() = serde_json::from_slice(json).unwrap();
}

/// The file `path`, all there, read as one still downloading (`on` false: as itself again).
#[cfg(test)]
pub fn pretend_growing(path: &std::path::Path, on: bool) {
    let mut g = PARTIALS.lock();
    g.remove(path);
    if on {
        let len = path.metadata().unwrap().len();
        g.insert(path.to_path_buf(), Arc::new(Partial { len, starts: vec![0], state: std::sync::Mutex::new((vec![len], Some(Ok(())))), part: path.to_path_buf(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() }));
    }
}

/// `t` listed as a download (with no file), in this run only.
#[cfg(test)]
pub fn pretend_downloaded(t: &Track) {
    KEPT.lock().push((format!("test-{}", t.id), t.clone()));
}

/// The cached file of `video_id` made a download (a second name for the same file where the
/// system allows it, else a copy); `t` listed with it.
fn keep(video_id: &str, t: Option<&Track>) -> Result<()> {
    keep_file(&dir(), &kept_dir(), video_id)?;
    if let Some(t) = t {
        let mut kept = KEPT.lock();
        kept.retain(|(_, k)| k.uri != t.uri);
        kept.push((video_id.to_string(), t.clone()));
        save_kept(&kept);
    }
    Ok(())
}

fn keep_file(cache: &std::path::Path, kept: &std::path::Path, video_id: &str) -> Result<()> {
    std::fs::create_dir_all(kept)?;
    let (from, to) = (cache.join(format!("{video_id}.m4a")), kept.join(format!("{video_id}.m4a")));
    // (A copy cut off half-way, the app closed or the storage full, is made again: it played
    // as a song that ends early, for good. Android allows no second name, so it copies.)
    let len = |p: &std::path::Path| p.metadata().ok().map(|m| m.len());
    if !to.exists() || len(&to) < len(&from) {
        let tmp = kept.join(format!("{video_id}.tmp"));
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = std::fs::hard_link(&from, &tmp).or_else(|_| std::fs::copy(&from, &tmp).map(|_| ())).and_then(|_| std::fs::rename(&tmp, &to)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    Ok(())
}

/// `uri`'s download removed. Its file goes back to the cache (played again soon, it's still
/// there; else the cache's pruning takes it).
pub fn remove_download(uri: &str) {
    let mut kept = KEPT.lock();
    if unkeep(&dir(), &kept_dir(), &mut kept, uri) {
        save_kept(&kept);
    }
}

fn unkeep(cache: &std::path::Path, kept_dir: &std::path::Path, kept: &mut Vec<(String, Track)>, uri: &str) -> bool {
    let Some(i) = kept.iter().position(|(_, t)| t.uri == uri) else { return false };
    let (id, _) = kept.remove(i);
    // (Another downloaded song can have the same video: a Spotify song and YouTube's own.)
    if !kept.iter().any(|(k, _)| *k == id) {
        let file = kept_dir.join(format!("{id}.m4a"));
        let _ = std::fs::rename(&file, cache.join(format!("{id}.m4a")));
        // (Two names of one file, when the cache still has its own: the rename leaves both.)
        let _ = std::fs::remove_file(&file);
    }
    true
}

/// `t`'s song was played just now: the cache keeps it longest (the oldest played go first).
pub fn touch(path: &std::path::Path) {
    if !is_audio_file(path) {
        return; // the listener's own files keep their dates
    }
    let _ = std::fs::File::options().append(true).open(path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
}

/// (Without the address: googlevideo's carry the listener's own IP, and the log goes into
/// problem reports.)
fn unreachable(e: reqwest::Error) -> anyhow::Error {
    anyhow!("Couldn't reach YouTube Music ({})", e.without_url())
}

/// Its download ended because something else was wanted meanwhile: wanted again, it's asked for
/// again.
pub fn overtaken(e: &anyhow::Error) -> bool {
    e.to_string().contains(OVERTAKEN)
}

/// The network is away (not an answer Liquify didn't like): worth waiting for.
pub fn offline(e: &anyhow::Error) -> bool {
    let e = format!("{e:#}");
    e.contains("Couldn't reach") || e.contains("cut off")
}

/// YouTube Music can't be reached, though the network is there.
pub fn is_away() -> bool {
    AWAY_AT.lock().is_some_and(|at| at.elapsed() < AWAY_FOR)
}

/// Said when YouTube Music refused a search (too many came from this network).
const BUSY: &str = "isn't answering searches right now";
/// Refused for asking too much, it's left alone for this long (asking on keeps it closed).
const BUSY_FOR: Duration = Duration::from_secs(10 * 60);
/// How long YouTube Music may send nothing of a song before SoundCloud is asked too.
const TUBE_WAIT: Duration = Duration::from_secs(5);
/// When anything last came from YouTube Music.
static HEARD_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// When SoundCloud last answered where YouTube Music didn't, and how long that's kept in mind.
static AWAY_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const AWAY_FOR: Duration = Duration::from_secs(3 * 60);
/// Songs SoundCloud didn't have (asked once a run).
static WITHOUT: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);
/// The songs being looked for.
static LOOKING: std::sync::LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = std::sync::LazyLock::new(Default::default);
/// When it last refused a search.
static REFUSED_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// A search would be refused now.
pub fn is_busy() -> bool {
    REFUSED_AT.lock().is_some_and(|at| at.elapsed() < BUSY_FOR)
}

/// YouTube Music won't play this video here (taken down, blocked): another one may.
pub fn refused(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("won't play this here")
}

// One file written and read at several places at once.
#[cfg(unix)]
fn write_at(f: &std::fs::File, b: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, b, at)
}
#[cfg(unix)]
fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, b, at)
}
#[cfg(windows)]
fn write_at(f: &std::fs::File, mut b: &[u8], mut at: u64) -> std::io::Result<()> {
    while !b.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, b, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        (b, at) = (&b[n..], at + n as u64);
    }
    Ok(())
}
#[cfg(windows)]
fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, b, at)
}

type Download = Shared<BoxFuture<'static, Result<PathBuf, String>>>;

/// A section of Home: (title, style, cards, rows).
pub type Shelf = (String, String, Vec<Card>, Vec<Track>);

/// Home as last seen (instant at start, before YouTube Music answers).
pub fn home_saved() -> Option<Vec<Shelf>> {
    serde_json::from_slice(&std::fs::read(dir().join("home.json")).ok()?).ok()
}

#[derive(Clone)]
pub struct YouTube(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    /// visitorData (YouTube's anonymous session) and the country it was issued for.
    visitor: tokio::sync::Mutex<Option<(String, String)>>,
    /// Downloads under way, by video ID (a song asked for twice downloads once).
    downloads: Mutex<HashMap<String, Download>>,
    /// Pages seen in the last minutes (going back to one is instant), as read (a page's
    /// JSON takes ~14× its size in memory: never kept): URI → (when, page).
    pages: Mutex<HashMap<String, (std::time::Instant, Page)>>,
    /// Audio addresses looked up ahead (see [`YouTube::warm`]): video ID → (when, URL, length).
    urls: Mutex<HashMap<String, (std::time::Instant, String, u64)>>,
    /// Songs about to be fetched from their middle on, by their file's name.
    places: Mutex<HashMap<String, Place>>,
    /// Searches answered in the last minutes (going back to Search is instant).
    searches: Mutex<HashMap<String, (std::time::Instant, SearchResults)>>,
    /// The web app's current version, once YouTube refused the one built in.
    web_version: Mutex<Option<String>>,
    /// The listener's own account, once signed in.
    account: Mutex<Option<Account>>,
}

/// What a library call gets when Google ended the session (a changed password, a sign-out
/// elsewhere).
pub const SESSION_ENDED: &str = "Your YouTube Music sign-in has ended. Sign in again in Settings → Account.";

/// How long an audio address found ahead is used (googlevideo's last about 6 hours).
const URL_FRESH: Duration = Duration::from_secs(60 * 60);

/// How long a page seen is shown again without asking YouTube Music.
const PAGE_FRESH: Duration = Duration::from_secs(10 * 60);

/// An album, playlist or artist page as read: header, songs, cards.
type Page = (Header, Vec<Track>, Vec<Card>);

impl Default for YouTube {
    fn default() -> Self {
        Self::new()
    }
}

impl YouTube {
    pub fn new() -> Self {
        let http = crate::http_client_builder().connect_timeout(Duration::from_secs(8)).build().unwrap_or_default();
        Self(Arc::new(Inner { http, visitor: tokio::sync::Mutex::new(None), downloads: Mutex::new(HashMap::new()), pages: Mutex::new(HashMap::new()), urls: Mutex::new(HashMap::new()), places: Mutex::new(HashMap::new()), searches: Mutex::new(HashMap::new()), web_version: Mutex::new(None), account: Mutex::new(Account::load()) }))
    }

    /// YouTube's anonymous session: kept on disk for a month (one request saved per start).
    async fn visitor(&self) -> (String, String) {
        let mut g = self.0.visitor.lock().await;
        if let Some(v) = g.clone() {
            return v;
        }
        let file = dir().join("visitor");
        let fresh = std::fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(30 * 86400));
        if fresh
            && let Ok(s) = std::fs::read_to_string(&file)
            && let Some((v, c)) = s.split_once('\n')
            && !v.trim().is_empty()
        {
            *g = Some((v.trim().to_string(), c.trim().to_string()));
            return g.clone().unwrap();
        }
        let got = async {
            let r = net::send(self.0.http.get(format!("{ORIGIN}/sw.js_data")).header("user-agent", WEB_REMIX.ua).timeout(Duration::from_secs(8))).await.ok()?;
            parse_sw_data(&r.text().await.ok()?)
        }
        .await;
        match got {
            Some(v) => {
                let _ = std::fs::create_dir_all(dir());
                let _ = std::fs::write(&file, format!("{}\n{}", v.0, v.1));
                *g = Some(v.clone());
                v
            }
            // Search and browse answer without one (and hand one out): only streams need it.
            // (No country then: YouTube goes by where the request comes from.)
            None => (String::new(), String::new()),
        }
    }

    async fn call(&self, c: &Client, endpoint: &str, body: Value) -> Result<Value> {
        let r = self.call_as(c, endpoint, body.clone()).await;
        // A web app version YouTube no longer takes (400): the one it publishes, once.
        if c.name == WEB_REMIX.name
            && r.as_ref().err().is_some_and(|e| e.to_string().contains(" 400"))
            && self.0.web_version.lock().is_none()
            && let Some(v) = self.published_version().await
        {
            log::info!("YouTube Music: web app version {} refused; using {v}", WEB_REMIX.version);
            *self.0.web_version.lock() = Some(v);
            return self.call_as(c, endpoint, body).await;
        }
        r
    }

    /// The web app's current version, from sw.js_data.
    async fn published_version(&self) -> Option<String> {
        let r = net::send(self.0.http.get(format!("{ORIGIN}/sw.js_data")).header("user-agent", WEB_REMIX.ua).timeout(Duration::from_secs(8))).await.ok()?;
        let v: Value = serde_json::from_str(r.text().await.ok()?.trim_start_matches(")]}'").trim()).ok()?;
        let mut strings = vec![];
        find_strings(&v, &mut strings);
        strings.into_iter().find(|s| s.starts_with("1.20") && s.split('.').count() == 4).map(str::to_string)
    }

    async fn call_as(&self, c: &Client, endpoint: &str, mut body: Value) -> Result<Value> {
        let search = endpoint == "search";
        if search && is_busy() {
            bail!("YouTube Music {BUSY}");
        }
        let (visitor, gl) = self.visitor().await;
        let version = if c.name == WEB_REMIX.name { self.0.web_version.lock().clone().unwrap_or_else(|| c.version.to_string()) } else { c.version.to_string() };
        let mut client = json!({"clientName": c.name, "clientVersion": version, "hl": "en"});
        if !gl.is_empty() {
            client["gl"] = json!(gl);
        }
        if !visitor.is_empty() {
            client["visitorData"] = json!(visitor);
        }
        for (k, v) in c.extra {
            client[*k] = json!(v);
        }
        // Signed in: what is the listener's own (their pages, likes) is asked for as them.
        // Searches and streams aren't (they'd land in their history, Spotify's matches too).
        let own = c.name == WEB_REMIX.name && (endpoint == "browse" || endpoint.starts_with("like/") || endpoint.starts_with("account/"));
        let mut account = if own { self.0.account.lock().clone() } else { None };
        // (Their library and likes can't be had any other way; a page can.)
        let only_theirs = endpoint != "browse" || body["browseId"].as_str().is_some_and(|id| id.starts_with("FEmusic_li") || id == "VLLM");
        // (The next page of a list: the older kind of token is read from the address.)
        let more = body["continuation"].as_str().map(|t| url::form_urlencoded::byte_serialize(t.as_bytes()).collect::<String>()).map(|t| format!("&ctoken={t}&continuation={t}&type=next")).unwrap_or_default();
        body["context"] = json!({"client": client, "user": {"lockedSafetyMode": false}, "request": {"useSsl": true, "internalExperimentFlags": []}});
        // A dropped connection or a busy server is asked once more, a moment later.
        let mut last = anyhow!("no answer");
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let mut req = self
                .0
                .http
                .post(format!("{API}{endpoint}?prettyPrint=false{more}"))
                .header("x-youtube-client-name", c.id)
                .header("x-youtube-client-version", &version)
                .header("x-origin", ORIGIN)
                .header("referer", format!("{ORIGIN}/"))
                .header("user-agent", c.ua)
                .header("accept-language", "en-US,en;q=0.9")
                .timeout(Duration::from_secs(12))
                .json(&body);
            if !visitor.is_empty() {
                req = req.header("x-goog-visitor-id", &visitor);
            }
            if let Some(a) = &account {
                req = req.header("cookie", a.cookie_header()).header("authorization", a.authorization(ORIGIN, unix_now())?).header("x-goog-authuser", "0").header("origin", ORIGIN);
            }
            // (What changes something is never sent twice.)
            let reads = matches!(endpoint, "player" | "search" | "browse" | "next");
            match if reads { net::send(req).await } else { req.send().await } {
                Ok(r) if r.status().is_success() => {
                    *HEARD_AT.lock() = Some(std::time::Instant::now());
                    if account.is_some() {
                        self.renew(r.headers());
                    }
                    match r.json::<Value>().await {
                        Ok(v) => {
                            // No session yet (sw.js_data didn't give one): every answer carries one.
                            if visitor.is_empty()
                                && let Some(vd) = v["responseContext"]["visitorData"].as_str().filter(|s| s.starts_with("Cg"))
                            {
                                let mut g = self.0.visitor.lock().await;
                                if g.as_ref().is_none_or(|(v, _)| v.is_empty()) {
                                    *g = Some((vd.to_string(), gl.clone()));
                                    let _ = std::fs::create_dir_all(dir());
                                    let _ = std::fs::write(dir().join("visitor"), format!("{vd}\n{gl}"));
                                }
                            }
                            return Ok(v);
                        }
                        Err(e) => last = anyhow!("YouTube Music's answer was cut off ({})", e.without_url()),
                    }
                }
                Ok(r) if account.is_some() && matches!(r.status().as_u16(), 401 | 403) => {
                    if only_theirs || attempt > 0 {
                        bail!(SESSION_ENDED);
                    }
                    // Google ended the session: the page as anyone sees it.
                    account = None;
                }
                Ok(r) if search && matches!(r.status().as_u16(), 403 | 429) => {
                    log::warn!("YouTube Music refused a search ({}): none for {} min", r.status(), BUSY_FOR.as_secs() / 60);
                    *REFUSED_AT.lock() = Some(std::time::Instant::now());
                    bail!("YouTube Music {BUSY}");
                }
                Ok(r) if r.status().is_server_error() || r.status().as_u16() == 429 => last = anyhow!("YouTube Music answered {}", r.status()),
                Ok(r) => bail!("YouTube Music answered {}", r.status()),
                Err(e) => last = unreachable(e),
            }
        }
        Err(last)
    }

    // ------------------------------------------------------------ the listener's account

    /// The account signed in: (name, picture).
    pub fn account(&self) -> Option<(String, String)> {
        self.0.account.lock().as_ref().map(|a| (a.name.clone(), a.photo.clone()))
    }

    /// The cookies Google renewed with an answer.
    fn renew(&self, headers: &reqwest::header::HeaderMap) {
        let mut g = self.0.account.lock();
        let Some(a) = g.as_mut() else { return };
        let changed = headers.get_all("set-cookie").iter().filter_map(|h| h.to_str().ok()).fold(false, |c, h| a.renew(h) | c);
        if changed && let Err(e) = a.save() {
            log::warn!("YouTube Music account: {e:#}");
        }
    }

    /// What was shown for the account before (or without one) goes.
    fn forget_pages(&self) {
        self.0.pages.lock().clear();
        let _ = std::fs::remove_file(dir().join("home.json"));
    }

    /// Signs in with the session of Google's sign-in page (a `Cookie:` line): its name.
    pub async fn sign_in(&self, cookies: &str) -> Result<String> {
        *self.0.account.lock() = Some(Account::from_cookies(cookies)?);
        let named = async {
            let v = self.call(&WEB_REMIX, "account/account_menu", json!({})).await?;
            let h = find(&v, "activeAccountHeaderRenderer").ok_or_else(|| anyhow!("YouTube Music didn't take the sign-in"))?;
            let photo = match thumb(&h["accountPhoto"]) {
                Art::Url(u) => u,
                _ => String::new(),
            };
            Ok::<_, anyhow::Error>((text(&h["accountName"]), photo))
        };
        let (name, photo) = match named.await {
            Ok(n) => n,
            Err(e) => {
                *self.0.account.lock() = None;
                return Err(e);
            }
        };
        self.forget_pages();
        let mut g = self.0.account.lock();
        if let Some(a) = g.as_mut() {
            (a.name, a.photo) = (name.clone(), photo);
            a.save()?;
        }
        log::info!("signed in to YouTube Music");
        Ok(name)
    }

    pub fn sign_out(&self) {
        *self.0.account.lock() = None;
        Account::forget();
        self.forget_pages();
    }

    /// The listener's library: "playlists" (Liked Music first), "albums" or "artists".
    pub async fn library(&self, tab: &str) -> Result<Vec<Card>> {
        if self.account().is_none() {
            bail!("Not signed in to YouTube Music");
        }
        let ids: &[&str] = match tab {
            "albums" => &["FEmusic_liked_albums"],
            // (The ones subscribed to, then the ones of saved songs.)
            "artists" => &["FEmusic_library_corpus_artists", "FEmusic_library_corpus_track_artists"],
            _ => &["FEmusic_liked_playlists"],
        };
        let lists = futures_util::future::join_all(ids.iter().map(|id| self.library_list(id))).await;
        let mut out: Vec<Card> = vec![];
        let mut failed = None;
        for l in lists {
            match l {
                Ok(l) => out.extend(l.into_iter().filter(|c| c.kind != CardKind::Track)),
                Err(e) => failed = Some(e),
            }
        }
        if let Some(e) = failed.filter(|_| out.is_empty()) {
            return Err(e);
        }
        let mut seen = std::collections::HashSet::new();
        // (Episodes for Later is podcasts'.)
        out.retain(|c| !c.uri.ends_with(":VLSE") && seen.insert(c.uri.clone()));
        Ok(out)
    }

    /// Every card of one of the library's lists, page by page.
    async fn library_list(&self, id: &str) -> Result<Vec<Card>> {
        let v = self.browse(id).await?;
        // Signed out meanwhile, YouTube Music shows a page that asks to sign in.
        if !logged_in(&v) {
            bail!(SESSION_ENDED);
        }
        let mut out: Vec<Card> = items(&v["contents"]).into_iter().filter_map(Item::card).collect();
        let mut token = continuation(&v["contents"]);
        for _ in 0..20 {
            let Some(t) = token.take() else { break };
            let Ok(v) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            let got: Vec<Card> = items(&v).into_iter().filter_map(Item::card).collect();
            if got.is_empty() {
                break;
            }
            out.extend(got);
            token = continuation(&v);
        }
        Ok(out)
    }

    /// The account's liked songs, newest first: all of them (up to ~5000), or an error. A
    /// list cut short would read as songs no longer liked.
    pub async fn liked(&self) -> Result<Vec<Track>> {
        let v = self.browse(browse_id(LIKED_MUSIC)).await?;
        if !logged_in(&v) {
            bail!(SESSION_ENDED);
        }
        let shelf = &v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"];
        let mut out: Vec<Track> = rows_in(shelf).into_iter().filter_map(Item::track).collect();
        let mut token = continuation(shelf);
        for _ in 0..50 {
            let Some(t) = token.take() else { break };
            let more = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await?;
            let got: Vec<Track> = rows_in(&more).into_iter().filter_map(Item::track).collect();
            if got.is_empty() {
                break;
            }
            out.extend(got);
            token = continuation(&more);
        }
        Ok(out)
    }

    /// Likes a song on the account, or takes the like back.
    pub async fn like(&self, video_id: &str, on: bool) -> Result<()> {
        self.call(&WEB_REMIX, if on { "like/like" } else { "like/removelike" }, json!({"target": {"videoId": video_id}})).await?;
        self.0.pages.lock().remove(LIKED_MUSIC);
        Ok(())
    }

    async fn browse(&self, id: &str) -> Result<Value> {
        self.call(&WEB_REMIX, "browse", json!({"browseId": id})).await
    }

    /// An album, playlist or artist page: from the last minutes' pages, or read now.
    /// SoundCloud's search, or what a link of its leads to.
    pub async fn search_soundcloud(&self, q: &str) -> Result<SearchResults> {
        if soundcloud::is_link(q) { soundcloud::link(&self.0.http, q).await } else { soundcloud::search(&self.0.http, q).await }
    }

    pub async fn home_soundcloud(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        soundcloud::home(&self.0.http, seed).await
    }

    async fn page(&self, uri: &str) -> Result<Page> {
        if let Some((at, p)) = self.0.pages.lock().get(uri)
            && at.elapsed() < PAGE_FRESH
        {
            return Ok(p.clone());
        }
        let (sc, http) = (soundcloud::is_soundcloud(uri), &self.0.http);
        let p = match uri.split(':').nth(1) {
            Some("artist") if sc => soundcloud::artist(http, uri).await?,
            _ if sc => soundcloud::playlist(http, uri).await.map(|(h, t)| (h, t, vec![]))?,
            Some("artist") => self.artist_now(uri).await?,
            Some("playlist") => self.playlist_now(uri, 9).await.map(|(h, t)| (h, t, vec![]))?,
            _ => self.album_now(uri).await.map(|(h, t)| (h, t, vec![]))?,
        };
        let mut pages = self.0.pages.lock();
        pages.retain(|_, (at, _)| at.elapsed() < PAGE_FRESH);
        pages.insert(uri.to_string(), (std::time::Instant::now(), p.clone()));
        Ok(p)
    }

    pub async fn album(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        self.page(uri).await.map(|(h, t, _)| (h, t))
    }

    pub async fn playlist(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        self.page(uri).await.map(|(h, t, _)| (h, t))
    }

    /// Header, popular songs and the discography.
    pub async fn artist(&self, uri: &str) -> Result<Page> {
        self.page(uri).await
    }

    // ------------------------------------------------------------ catalogue

    /// Songs first (the song search), then the top result, artists, albums and playlists
    /// (the mixed search), both asked at once.
    pub async fn search(&self, q: &str) -> Result<SearchResults> {
        self.search_as(q, true).await
    }

    /// Without `albums`: only its songs count (a match for one), a request less.
    async fn search_as(&self, q: &str, albums: bool) -> Result<SearchResults> {
        let key = format!("{}{}", if albums { "" } else { "songs:" }, q.trim().to_lowercase());
        if let Some((at, r)) = self.0.searches.lock().get(&key)
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(r.clone());
        }
        let r = self.search_now(q, true, albums).await?;
        let mut searches = self.0.searches.lock();
        searches.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
        searches.insert(key, (std::time::Instant::now(), r.clone()));
        Ok(r)
    }

    async fn search_now(&self, q: &str, with_songs: bool, with_albums: bool) -> Result<SearchResults> {
        let (songs, albums, all) = tokio::join!(
            async { if with_songs { self.call(&WEB_REMIX, "search", json!({"query": q, "params": FILTER_SONGS})).await } else { Ok(Value::Null) } },
            async { if with_albums { self.call(&WEB_REMIX, "search", json!({"query": q, "params": FILTER_ALBUMS})).await } else { Ok(Value::Null) } },
            self.call(&WEB_REMIX, "search", json!({"query": q})),
        );
        let all = all?;
        let mut out = SearchResults::default();
        let mut seen = std::collections::HashSet::new();
        let mut top_tracks = vec![];
        for item in items(&all) {
            match item {
                Item::Track(t) => top_tracks.push(t),
                Item::Card(c) => match c.kind {
                    CardKind::Artist => out.artists.push(c),
                    CardKind::Album => out.albums.push(c),
                    CardKind::Playlist => out.playlists.push(c),
                    _ => {}
                },
            }
        }
        // (The mixed search has only a few albums.)
        for item in albums.map(|v| items(&v)).unwrap_or_default() {
            if let Item::Card(c) = item
                && c.kind == CardKind::Album
                && !out.albums.iter().any(|a| a.id == c.id)
            {
                out.albums.push(c);
            }
        }
        let songs: Vec<Track> = songs.map(|v| items(&v).into_iter().filter_map(Item::track).collect()).unwrap_or_default();
        // A song as the top result leads, then the song search, then the mix's others (videos).
        let top = find(&all, "musicCardShelfRenderer").and_then(top_result);
        let lead = match top {
            Some(Item::Card(c)) => {
                out.top = Some(c);
                None
            }
            Some(Item::Track(t)) => Some(t),
            None => None,
        };
        for t in lead.into_iter().chain(songs).chain(top_tracks) {
            if seen.insert(t.uri.clone()) {
                out.tracks.push(t);
            }
        }
        out.tracks.truncate(20);
        Ok(out)
    }

    /// The best match for a song from elsewhere (a Spotify song not available here): the
    /// same title (release notes aside), an artist in common, nearly the same length.
    pub async fn find_song(&self, t: &Track) -> Result<Option<Track>> {
        let q = format!("{} {}", t.title, t.artists.first().map(|a| a.0.as_str()).unwrap_or(""));
        let v = self.call(&WEB_REMIX, "search", json!({"query": q.trim(), "params": FILTER_SONGS})).await?;
        let want = super::native::core_title(&t.title);
        let artists: Vec<String> = t.artists.iter().map(|a| a.0.to_lowercase()).collect();
        Ok(items(&v).into_iter().filter_map(Item::track).enumerate().find(|(i, c)| {
            let near = |ms: u64| t.duration_ms == 0 || c.duration_ms == 0 || c.duration_ms.abs_diff(t.duration_ms) <= ms;
            let artist = c.artists.iter().any(|(n, _)| artists.iter().any(|a| n.to_lowercase() == *a));
            let theirs = super::native::core_title(&c.title);
            let title = !want.is_empty() && (theirs == want || letters(&theirs) == letters(&want));
            // A name spelled another way ("Wa Dallaa", "w Dalaa"): the same artist and the
            // same length to the second, among the first answers.
            let spelled = *i < 3 && t.duration_ms > 0 && near(1500);
            c.playable && artist && near(4000) && (title || spelled)
        }).map(|(_, c)| c))
    }

    /// The video a song plays from (see [`id_of`]), looked for when it isn't known yet:
    /// among YouTube Music's songs, then everything it has (videos, uploads). None: not there.
    pub async fn match_song(&self, t: &Track) -> Result<Option<String>> {
        if let Some(id) = id_of(t) {
            return Ok(Some(id));
        }
        if let Some(known) = known_match(&t.uri) {
            return Ok(known);
        }
        // Its row was pointed at, its list opened, and now it's wanted: one search for all.
        let looking = {
            let mut g = LOOKING.lock();
            g.retain(|_, l| Arc::strong_count(l) > 1);
            g.entry(t.uri.clone()).or_default().clone()
        };
        let _one = looking.lock().await;
        if let Some(known) = known_match(&t.uri) {
            return Ok(known);
        }
        let found = match self.find_song(t).await? {
            Some(c) => Some(c),
            None => match self.find_anywhere(t, false).await? {
                // One "not there" proves nothing: the same search has a song and leaves it out
                // by turns ("See You Again" by Tyler, The Creator: in half of them).
                None => self.find_anywhere(t, true).await?,
                c => c,
            },
        };
        let id = found.as_ref().and_then(|c| video_id(&c.uri)).unwrap_or_default().to_string();
        remember_match(&t.uri, &id);
        Ok((!id.is_empty()).then_some(id))
    }

    /// Another video for a song whose matches so far (`gone`) YouTube Music doesn't play (taken
    /// down, blocked here), remembered in their place. None: nothing else is that song.
    async fn match_another(&self, t: &Track, gone: &[String]) -> Result<Option<String>> {
        let r = self.search_as(&super::super::playback::elsewhere::song_query(t), false).await?;
        let id = r.tracks.iter().filter(|c| if soundcloud::is_soundcloud(&t.uri) { same_recording(t, c) } else { same_song(t, c, 12_000) }).filter_map(|c| video_id(&c.uri)).find(|id| !gone.iter().any(|g| g == id)).unwrap_or_default().to_string();
        if !id.is_empty() || !is_streamed(&t.uri) {
            remember_match(&t.uri, &id);
        }
        Ok((!id.is_empty()).then_some(id))
    }

    async fn audio_of(&self, id: &str, dur: u64, from: Option<u64>) -> Result<PathBuf> {
        match from {
            Some(AS_NEXT) => self.audio_ahead(id).await,
            Some(ms) => self.audio_from(id, ms, dur).await,
            None => self.audio_file(id).await,
        }
    }

    /// `t`'s audio: as soon as it can play `from` there (ms; None: all of it), from
    /// YouTube Music, else from SoundCloud when the very recording is there. None: neither
    /// has the song in a way Liquify can play.
    pub async fn song_audio(&self, t: &Track, from: Option<u64>) -> Result<Option<PathBuf>> {
        let asked = std::time::Instant::now();
        // (Its search already goes before the other downloads.)
        let _first = matches!(from, Some(ms) if ms != AS_NEXT).then(|| {
            let id = id_of(t);
            leave_others(id.as_deref());
            PLACE.store(from.unwrap_or(0), Relaxed);
            *FIRST.lock() = Some(id.unwrap_or_else(|| t.uri.clone()));
            Wanted(t.clone())
        });
        let (me, song) = (self.clone(), t.clone());
        let mut tube = tokio::spawn(async move {
            let id = me.match_song(&song).await?;
            me.playing_video(&song, id, from).await
        });
        // Nothing of it for some seconds: SoundCloud is asked meanwhile. (Some networks keep
        // YouTube away, with or without a word.) The song after this one is in no hurry.
        let away = is_away();
        let wait = if away { Duration::from_millis(1500) } else { TUBE_WAIT };
        let r = match tokio::time::timeout(wait, &mut tube).await {
            Ok(r) => r?,
            Err(_) => {
                let coming = HEARD_AT.lock().is_some_and(|at| at > asked);
                if !coming && (away || from != Some(AS_NEXT)) && let Some(p) = self.from_soundcloud(t, from).await {
                    // (Late, it would put its own match in this one's place.)
                    tube.abort();
                    *AWAY_AT.lock() = Some(std::time::Instant::now());
                    return Ok(Some(p));
                }
                let nothing = || HEARD_AT.lock().is_none_or(|at| at < asked);
                // SoundCloud answers, without the song: the network is there, YouTube Music
                // isn't. A little longer, not all of its half a minute.
                if nothing() && WITHOUT.lock().contains(&t.uri) && (away || from != Some(AS_NEXT)) {
                    match tokio::time::timeout(Duration::from_secs(if away { 2 } else { 6 }), &mut tube).await {
                        Ok(r) => r?,
                        // (Asked now: it may have said so when there still was a network.)
                        Err(_) if nothing() && tokio::time::timeout(Duration::from_secs(4), soundcloud::find(&self.0.http, t)).await.is_ok_and(|r| r.is_ok()) => {
                            tube.abort();
                            *AWAY_AT.lock() = Some(std::time::Instant::now());
                            bail!("YouTube Music can't be reached from this network")
                        }
                        Err(_) => tube.await?,
                    }
                } else {
                    tube.await?
                }
            }
        };
        match r {
            Ok(Some(p)) => {
                *AWAY_AT.lock() = None;
                Ok(Some(p))
            }
            Err(e) if offline(&e) && !soundcloud::is_soundcloud(&t.uri) => {
                let known = WITHOUT.lock().contains(&t.uri);
                // (Without any network this fails at once.)
                match tokio::time::timeout(Duration::from_secs(4), self.from_soundcloud(t, from)).await {
                    Ok(Some(p)) => {
                        *AWAY_AT.lock() = Some(std::time::Instant::now());
                        Ok(Some(p))
                    }
                    // Asked for a second time, not on SoundCloud, and that one answers: the
                    // network is there, waiting for it won't help.
                    Ok(None) if known && soundcloud::find(&self.0.http, t).await.is_ok() => {
                        *AWAY_AT.lock() = Some(std::time::Instant::now());
                        bail!("YouTube Music can't be reached from this network")
                    }
                    _ => Err(e),
                }
            }
            Err(e) if offline(&e) || overtaken(&e) => Err(e),
            r => match self.from_soundcloud(t, from).await {
                Some(p) => Ok(Some(p)),
                None => r,
            },
        }
    }

    /// Whether YouTube Music can be reached: a question with an empty answer.
    pub async fn reachable(&self) -> bool {
        self.0.http.get("https://music.youtube.com/generate_204").timeout(Duration::from_secs(5)).send().await.is_ok()
    }

    /// `t` as YouTube Music or else SoundCloud has it, to play where Spotify can't.
    pub async fn stand_in(&self, t: &Track) -> Result<Option<Track>> {
        let id = match self.match_song(t).await {
            Ok(Some(id)) => id,
            r => match soundcloud::find(&self.0.http, t).await {
                Ok(Some(id)) => {
                    remember_match(&t.uri, &id);
                    id
                }
                _ => return r.map(|_| None),
            },
        };
        Ok(Some(Track { uri: uri_of(&id), ..t.clone() }))
    }

    /// `t`'s audio from SoundCloud, remembered as its match.
    async fn from_soundcloud(&self, t: &Track, from: Option<u64>) -> Option<PathBuf> {
        if soundcloud::is_soundcloud(&t.uri) || WITHOUT.lock().contains(&t.uri) {
            return None;
        }
        let r = async {
            let Some(id) = soundcloud::find(&self.0.http, t).await? else { return Ok(None) };
            first_as(&[&t.uri, &id_of(t).unwrap_or_default()], &id);
            Ok(Some((self.audio_of(&id, t.duration_ms, from).await?, id)))
        };
        let r: Result<_> = r.await;
        match r {
            Ok(Some((p, id))) => {
                log::info!("“{}” comes from SoundCloud", t.title);
                remember_match(&t.uri, &id);
                Some(p)
            }
            Ok(None) => {
                WITHOUT.lock().insert(t.uri.clone());
                None
            }
            Err(e) => {
                log::info!("SoundCloud: {e:#}");
                None
            }
        }
    }

    /// The audio of `t`'s match `found`. A video YouTube Music doesn't play here gives way to
    /// the next upload of the same song, a few times over.
    async fn playing_video(&self, t: &Track, mut found: Option<String>, from: Option<u64>) -> Result<Option<PathBuf>> {
        let mut gone: Vec<String> = vec![];
        while let Some(id) = found {
            first_as(&[&t.uri, gone.last().map_or("", |g| g)], &id);
            let r = self.audio_of(&id, t.duration_ms, from).await;
            match r {
                Err(e) if refused(&e) => {
                    log::info!("YouTube Music audio for {id}: {e:#}; looking for another video of “{}”", t.title);
                    gone.push(id);
                    if gone.len() > 4 {
                        return Ok(None);
                    }
                    found = match self.match_another(t, &gone).await {
                        // (SoundCloud's own player still can.)
                        Err(_) if soundcloud::is_soundcloud(&t.uri) => return Err(e),
                        r => r?,
                    };
                }
                r => return r.map(Some),
            }
        }
        Ok(None)
    }

    /// [`YouTube::find_song`] for songs YouTube Music lists only as videos, or under other
    /// spellings: its whole search, a looser look at the names, a closer one at the length.
    /// `again`: not from the answers kept.
    async fn find_anywhere(&self, t: &Track, again: bool) -> Result<Option<Track>> {
        let named = |c: &Track| super::native::core_title(&c.title) == super::native::core_title(&t.title);
        // The title with its first artist, then with each other one: a song the region
        // doesn't have may still be up as a video, named after the duet ("See You Again" by
        // Tyler, The Creator was found only with Kali Uchis).
        let first = super::super::playback::elsewhere::song_query(t);
        let core = first.strip_suffix(t.artists.first().map_or("", |a| a.0.as_str())).unwrap_or(&first).trim().to_string();
        let queries = std::iter::once(first.clone()).chain(t.artists.iter().skip(1).take(2).map(|(a, _)| format!("{core} {a}")));
        for q in queries {
            let r = if again { self.search_now(&q, false, false).await? } else { self.search_as(&q, false).await? };
            // (Last, the same song in another edit: a shorter or longer one beats none.)
            // (A cover, a remix, a censored one: only when there's still nothing the second time.)
            let itself = |c: &Track| again || !other_take(t, c);
            let own = |c: &Track| !other_take(t, c) && same_song(t, c, 12_000);
            let at = r.tracks.iter().position(own).or_else(|| r.tracks.iter().position(|c| itself(c) && (same_song(t, c, 12_000) || (named(c) && same_song(t, c, 75_000)))));
            if let Some(i) = at {
                return Ok(Some(r.tracks[i].clone()));
            }
            // Last: the same title to the letter and the same length to 2 s, whoever uploaded
            // it (songs up only on someone's channel, under another spelling of the artist),
            // never a cover, a remix or a sped-up copy the song itself isn't.
            if let Some(c) = r.tracks.iter().take(6).find(|c| same_upload(t, c)) {
                return Ok(Some(c.clone()));
            }
        }
        Ok(None)
    }

    /// Home: radio from the song played last (when there is one), YouTube Music's own
    /// shelves, new releases and the top artists, asked at once. Kept on disk: the next
    /// start shows it at once (see [`home_saved`]).
    /// (title, style, cards, rows); style as Home's sections ("rows", "cards", "artists").
    pub async fn home(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        let home = self.home_now(seed).await?;
        if let Ok(b) = serde_json::to_vec(&home) {
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(dir().join("home.json"), b);
        }
        Ok(home)
    }

    async fn home_now(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        let radio = async {
            let seed = seed?;
            let id = match video_id(&seed.uri) {
                Some(id) => id.to_string(),
                None => video_id(&self.find_song(&seed).await.ok()??.uri)?.to_string(),
            };
            let mut r = self.radio(&id).await.ok()?;
            r.retain(|t| t.uri != seed.uri && video_id(&t.uri) != Some(&id));
            r.truncate(12);
            Some((format!("Because you played {}", seed.title), r))
        };
        let (radio, home, explore, charts) = tokio::join!(radio, self.browse("FEmusic_home"), self.browse("FEmusic_explore"), self.browse("FEmusic_charts"));
        let mut out = vec![];
        if let Some((title, rows)) = radio.filter(|r| !r.1.is_empty()) {
            out.push((title, "rows".into(), vec![], rows));
        }
        let home = home?;
        let mut shelves = shelves_of(&home);
        // Signed in, Home goes on with the listener's own shelves (mixes, listen again).
        let mut token = if self.account().is_some() { continuation(&home["contents"]) } else { None };
        for _ in 0..2 {
            let Some(t) = token.take() else { break };
            let Ok(v) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            shelves.extend(shelves_of(&v));
            token = continuation(&v);
        }
        if let Ok(e) = &explore {
            shelves.extend(shelves_of(e).into_iter().filter(|s| s.0.starts_with("New albums")));
        }
        if let Ok(c) = &charts {
            shelves.extend(shelves_of(c).into_iter().filter(|s| s.0.contains("artists")));
        }
        for (title, cards, rows) in shelves {
            if !rows.is_empty() {
                out.push((title, "rows".into(), vec![], rows.into_iter().take(12).collect()));
            } else if !cards.is_empty() {
                let style = if cards.iter().all(|c| c.kind == CardKind::Artist) { "artists" } else { "cards" };
                out.push((title, style.into(), cards, vec![]));
            }
        }
        Ok(out)
    }

    async fn album_now(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        let v = self.browse(browse_id(uri)).await?;
        let h = find(&v, "musicResponsiveHeaderRenderer").ok_or_else(|| anyhow!("YouTube Music has no album here"))?;
        let artists = credits(runs(&h["straplineTextOne"])).artists;
        let art = thumb(&h["thumbnail"]);
        let title = text(&h["title"]);
        let mut rows: Vec<Track> = rows_in(&v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]).into_iter().filter_map(Item::track).collect();
        for (i, t) in rows.iter_mut().enumerate() {
            if t.artists.is_empty() {
                t.artists = artists.clone();
            }
            t.album = title.clone();
            t.album_id = uri.to_string();
            t.album_uri = uri.to_string();
            t.number = t.number.or(Some(i as u32 + 1));
            if t.art.is_none() {
                t.art = art.clone();
            }
        }
        let year = runs(&h["subtitle"]).iter().filter_map(|r| r["text"].as_str()).find(|s| s.len() == 4 && s.parse::<u32>().is_ok()).unwrap_or("").to_string();
        let kind = runs(&h["subtitle"]).first().and_then(|r| r["text"].as_str()).unwrap_or("Album").to_string();
        Ok((
            Header {
                kind,
                title,
                subtitle: artists.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(", "),
                meta: meta(&year, &rows),
                art,
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            rows,
        ))
    }

    /// A playlist, with up to `more` pages after the first (~100 songs each).
    async fn playlist_now(&self, uri: &str, more: usize) -> Result<(Header, Vec<Track>)> {
        let id = browse_id(uri);
        let id = if id.starts_with("VL") { id.to_string() } else { format!("VL{id}") };
        let v = self.browse(&id).await?;
        let h = find(&v, "musicResponsiveHeaderRenderer").or_else(|| find(&v, "musicDetailHeaderRenderer"));
        let shelf = &v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"];
        let mut rows: Vec<Track> = rows_in(shelf).into_iter().filter_map(Item::track).collect();
        // Long playlists come in pages of ~100.
        let mut token = continuation(shelf);
        let mut pages = 0;
        while let Some(t) = token.take()
            && pages < more
        {
            pages += 1;
            let Ok(more) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            let got: Vec<Track> = rows_in(&more).into_iter().filter_map(Item::track).collect();
            if got.is_empty() {
                break;
            }
            rows.extend(got);
            token = continuation(&more);
        }
        let (title, by, art) = match h {
            Some(h) => (text(&h["title"]), text(&h["straplineTextOne"]), thumb(&h["thumbnail"])),
            None => (String::new(), String::new(), Art::None),
        };
        Ok((
            Header {
                kind: "Playlist".into(),
                title,
                subtitle: if by.is_empty() { "YouTube Music".into() } else { by },
                meta: meta("", &rows),
                art: if art.is_none() { rows.first().map(|t| t.art.clone()).unwrap_or_default() } else { art },
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            rows,
        ))
    }

    async fn artist_now(&self, uri: &str) -> Result<Page> {
        let v = self.browse(browse_id(uri)).await?;
        let h = &v["header"];
        let h = if h["musicImmersiveHeaderRenderer"].is_object() { &h["musicImmersiveHeaderRenderer"] } else { &h["musicVisualHeaderRenderer"] };
        let mut top: Vec<Track> = vec![];
        let mut all_songs = None;
        let mut cards = vec![];
        for s in v["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]["content"]["sectionListRenderer"]["contents"].as_array().into_iter().flatten() {
            if let Some(shelf) = s.get("musicShelfRenderer") {
                top = rows_in(shelf).into_iter().filter_map(Item::track).collect();
                all_songs = shelf["bottomEndpoint"]["browseEndpoint"]["browseId"].as_str().map(str::to_string);
            } else if let Some(c) = s.get("musicCarouselShelfRenderer") {
                let title = text(&c["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
                if title.starts_with("Albums") || title.starts_with("Singles") || title == "EPs" {
                    cards.extend(items(c).into_iter().filter_map(Item::card).filter(|c| c.kind == CardKind::Album));
                }
            }
        }
        // The popular songs on the page are five; their playlist has the rest.
        if let Some(id) = all_songs
            && let Ok(Ok((_, more))) = tokio::time::timeout(Duration::from_secs(4), self.playlist_now(&format!("ytmusic:playlist:{id}"), 0)).await
            && more.len() > top.len()
        {
            top = more.into_iter().take(50).collect();
        }
        let listeners = text(&h["monthlyListenerCount"]);
        let subs = text(&h["subscriptionButton"]["subscribeButtonRenderer"]["subscriberCountText"]);
        Ok((
            Header {
                kind: "Artist".into(),
                title: text(&h["title"]),
                subtitle: "YouTube Music".into(),
                meta: if !listeners.is_empty() { listeners } else if !subs.is_empty() { format!("{subs} subscribers") } else { String::new() },
                art: thumb(&h["thumbnail"]),
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            top,
            cards,
        ))
    }

    /// YouTube Music's radio from a song (its "Up next"), the song itself first.
    pub async fn radio(&self, video_id: &str) -> Result<Vec<Track>> {
        if soundcloud::number(video_id).is_some() {
            return soundcloud::radio(&self.0.http, video_id).await;
        }
        let v = self
            .call(&WEB_REMIX, "next", json!({"videoId": video_id, "playlistId": format!("RDAMVM{video_id}"), "isAudioOnly": true, "enablePersistentPlaylistPanel": true, "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"}))
            .await?;
        let mut out = vec![];
        find_all(&v, "playlistPanelVideoRenderer", &mut out);
        Ok(out.into_iter().filter_map(panel_track).collect())
    }

    /// A song's lyrics as YouTube Music shows them (Musixmatch's, mostly): timed when it
    /// has them (as LRC), else plain. None when it has none.
    pub async fn lyrics(&self, video_id: &str) -> Result<Option<super::lyrics::Lyrics>> {
        if soundcloud::number(video_id).is_some() {
            return Ok(None);
        }
        let next = self.call(&WEB_REMIX, "next", json!({"videoId": video_id, "isAudioOnly": true})).await?;
        let mut tabs = vec![];
        find_all(&next, "tabRenderer", &mut tabs);
        let Some(id) = tabs.iter().filter_map(|t| t["endpoint"]["browseEndpoint"]["browseId"].as_str()).find(|b| b.starts_with("MPLY")).map(str::to_string) else {
            return Ok(None);
        };
        let timed = self.call(&IOS_MUSIC, "browse", json!({"browseId": id})).await.ok();
        let source = |v: &Value| find(v, "footer").map(text).map(|f| f.trim_start_matches("Source: ").to_string()).filter(|s| !s.is_empty());
        if let Some(lrc) = timed.as_ref().and_then(|v| find(v, "timedLyricsData")).and_then(timed_lrc) {
            let by = timed.as_ref().and_then(source).unwrap_or_else(|| "YouTube Music".into());
            return Ok(Some(super::lyrics::Lyrics { found: true, synced: Some(lrc), source: by, ..Default::default() }));
        }
        let plain = self.browse(&id).await?;
        let Some(d) = find(&plain, "musicDescriptionShelfRenderer") else { return Ok(None) };
        let words = text(&d["description"]);
        Ok((!words.trim().is_empty()).then(|| super::lyrics::Lyrics { found: true, plain: Some(words), source: source(d).unwrap_or_else(|| "YouTube Music".into()), ..Default::default() }))
    }

    /// The tracks a card plays (album, playlist, artist's popular songs, a song's radio).
    pub async fn tracks_of(&self, uri: &str) -> Result<Vec<Track>> {
        match uri.split(':').nth(1) {
            Some("album") => Ok(self.album(uri).await?.1),
            Some("playlist") => Ok(self.playlist(uri).await?.1),
            Some("artist") => Ok(self.artist(uri).await?.1),
            Some("track") => self.radio(video_id(uri).unwrap_or("")).await,
            _ => bail!("Not a YouTube Music link"),
        }
    }

    // ------------------------------------------------------------ audio

    /// The song's audio as a file in the cache, all of it: downloaded when it isn't there
    /// yet (in parallel parts: googlevideo serves each connection at its own pace).
    pub async fn audio_file(&self, video_id: &str) -> Result<PathBuf> {
        let path = audio_path(video_id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            touch(&path);
            return Ok(path);
        }
        WHOLE.lock().insert(video_id.to_string());
        let r = self.download_task(video_id).await;
        WHOLE.lock().remove(video_id);
        r.map_err(|e| anyhow!(e))
    }

    /// The song's audio for later, behind any wanted now: all of it, or of a long one as much
    /// as is fetched ahead.
    async fn audio_ahead(&self, id: &str) -> Result<PathBuf> {
        *NEXT.lock() = Some(id.to_string());
        let path = audio_path(id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            return self.audio_file(id).await;
        }
        let mut done = self.download_task(id);
        loop {
            tokio::select! {
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.len > AHEAD && p.available() >= AHEAD) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// A file that has song `id` from `ms` on, or will have in a moment, from an earlier jump.
    fn have_from(id: &str, ms: u64, dur: u64) -> Option<PathBuf> {
        let fits = |p: &std::path::Path| song_in(p) == Some(id) && p.extension().is_some_and(|x| x == "m4a") && begins_at(p) > 0 && begins_at(p) <= ms;
        let coming = PARTIALS.lock().iter().filter(|(p, d)| fits(p) && !d.dropped.load(Relaxed) && d.available() >= d.needed(ms - begins_at(p), dur.saturating_sub(begins_at(p)))).map(|(p, _)| p.clone()).next();
        coming.or_else(|| std::fs::read_dir(dir()).ok()?.flatten().map(|e| e.path()).find(|p| fits(p)))
    }

    /// Song `id` fetched from `ms` on: its file, once it can play. (Its start is up to 10 s
    /// before the place wanted.)
    pub(crate) async fn audio_past(&self, id: &str, ms: u64) -> Result<PathBuf> {
        // (What comes in of its start already leaves it the network.)
        stay_first(&format!("{id}@"));
        let (at, place) = if soundcloud::number(id).is_some() {
            let audio = soundcloud::audio_kept(&self.0.http, id).await?;
            let i = audio.starts.partition_point(|s| *s <= ms).saturating_sub(1);
            (audio.starts[i], Place::Cloud(audio, i))
        } else {
            let known = self.0.urls.lock().get(id).filter(|(at, _, _)| at.elapsed() < URL_FRESH).map(|(_, url, len)| (url.clone(), *len));
            let (mut url, mut len) = match known {
                Some(k) => k,
                None => self.audio_url_now(id).await?,
            };
            let ask = |url: &str, last: u32| net::send(self.0.http.get(url).header("user-agent", VISIONOS.ua).header("range", format!("bytes=0-{last}")).timeout(Duration::from_secs(10)));
            let mut index = None;
            // (The index of an hour is 5 KB, one of ten hours 45.)
            for last in [16 * 1024 - 1, 256 * 1024 - 1] {
                let mut r = ask(&url, last).await.map_err(unreachable)?;
                if r.status().as_u16() == 403 {
                    (url, len) = self.audio_url_now(id).await?;
                    r = ask(&url, last).await.map_err(unreachable)?;
                }
                if r.status().as_u16() != 206 {
                    bail!("googlevideo answered {}", r.status());
                }
                let b = r.bytes().await.map_err(unreachable)?;
                *HEARD_AT.lock() = Some(std::time::Instant::now());
                index = index_of(&b).map(|(end, list, whole)| (b[..end].to_vec(), list, whole));
                if index.is_some() {
                    break;
                }
            }
            let (mut head, list, whole) = index.ok_or_else(|| anyhow!("no index"))?;
            let (at, byte) = list[list.partition_point(|(t, _)| *t <= ms).saturating_sub(1)];
            soundcloud::set_length(&mut head, whole);
            (at, Place::Tube(url, len, head, byte))
        };
        if at == 0 {
            bail!("that's its start");
        }
        let name = format!("{id}@{at}");
        let path = dir().join(format!("{name}.m4a"));
        stay_first(&name);
        // (Jumping about in a long song: the earlier ones are over.)
        PARTIALS.lock().iter().filter(|(p, _)| begins_at(p) > 0).for_each(|(p, d)| d.dropped.store(*p != path, Relaxed));
        self.0.places.lock().insert(name.clone(), place);
        let mut done = self.download_task(&name);
        loop {
            tokio::select! {
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.available() >= ((ms - at) * 20 + START_BYTES).min(p.len)) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// The song's audio as soon as it can start playing: the file once its first part is in
    /// (the rest keeps coming, and plays as it does: see [`growing`]), or at once from the
    /// cache.
    pub async fn audio_start(&self, video_id: &str) -> Result<PathBuf> {
        self.audio_from(video_id, 0, 0).await
    }

    /// [`YouTube::audio_start`] for a song of `dur` ms that goes on from `ms`.
    async fn audio_from(&self, video_id: &str, ms: u64, dur: u64) -> Result<PathBuf> {
        let path = audio_path(video_id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            return self.audio_file(video_id).await;
        }
        if let Some(p) = Self::have_from(video_id, ms, dur) {
            touch(&p);
            return Ok(p);
        }
        // From the middle: the rest is fetched from there at once, unless it's close. Then the
        // song up to there mostly comes in quickly, and only when it doesn't.
        let far = (ms * 16).saturating_sub(PARTIALS.lock().get(&path).map_or(0, |p| p.available())) > 512 * 1024;
        let mut jumped = ms < 20_000;
        if far && !jumped {
            jumped = true;
            match self.audio_past(video_id, ms).await {
                Err(e) if !offline(&e) && !overtaken(&e) => log::info!("{video_id} from {} s: {e:#}; its start comes first", ms / 1000),
                r => return r,
            }
        }
        stay_first(video_id);
        let patience = tokio::time::sleep(Duration::from_millis(1500));
        tokio::pin!(patience);
        let mut done = self.download_task(video_id);
        loop {
            tokio::select! {
                _ = &mut patience, if !jumped && PLACE.load(Relaxed) == ms => {
                    jumped = true;
                    match self.audio_past(video_id, ms).await {
                        Ok(p) => return Ok(p),
                        Err(e) if overtaken(&e) => return Err(e),
                        // (The network was away: once more in a moment, it's still the short way.)
                        Err(e) if offline(&e) => {
                            jumped = false;
                            patience.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(1500));
                        }
                        Err(e) => log::info!("{video_id} from {} s: {e:#}; its start comes first", ms / 1000),
                    }
                    stay_first(video_id);
                }
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    if ms > 0 && PLACE.load(Relaxed) != ms {
                        bail!(OVERTAKEN);
                    }
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.available() >= p.needed(ms, dur)) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// `t` downloaded to play offline: a Spotify song through its match on YouTube Music.
    pub async fn download_song(&self, t: &Track) -> Result<()> {
        if self.song_audio(t, None).await?.is_none() {
            bail!("“{}” isn't on YouTube Music or SoundCloud in a way that can be downloaded", t.title)
        }
        let id = id_of(t).ok_or_else(|| anyhow!("no audio"))?;
        let t = t.clone();
        tokio::task::spawn_blocking(move || keep(&id, Some(&t))).await?
    }

    /// The download of a song (one per song at a time; it goes on whoever waits for it).
    fn download_task(&self, video_id: &str) -> Download {
        let mut g = self.0.downloads.lock();
        g.entry(video_id.to_string())
            .or_insert_with(|| {
                let (me, id) = (self.clone(), video_id.to_string());
                let task = tokio::spawn(async move {
                    let r = me.download(&id).await.map_err(|e| format!("{e:#}"));
                    me.0.downloads.lock().remove(&id);
                    let mut first = FIRST.lock();
                    if first.as_deref() == Some(id.as_str()) {
                        *first = None;
                    }
                    r
                });
                async move { task.await.unwrap_or_else(|e| Err(e.to_string())) }.boxed().shared()
            })
            .clone()
    }

    async fn download(&self, video_id: &str) -> Result<PathBuf> {
        let t0 = std::time::Instant::now();
        let place = self.0.places.lock().remove(video_id);
        match place {
            Some(Place::Cloud(audio, first)) => {
                let r = self.fetch_pieces(video_id, audio, first).await;
                return self.downloaded(video_id, t0, r);
            }
            Some(Place::Tube(url, len, head, from)) => {
                let r = self.fetch_audio(video_id, &url, len, head, from).await;
                return self.downloaded(video_id, t0, r);
            }
            None if soundcloud::number(video_id).is_some() => {
                let audio = soundcloud::audio_kept(&self.0.http, video_id).await?;
                let r = self.fetch_pieces(video_id, audio, 0).await;
                return self.downloaded(video_id, t0, r);
            }
            None => {}
        }
        let ahead = self.0.urls.lock().remove(video_id).filter(|(at, _, _)| at.elapsed() < URL_FRESH);
        let (url, len) = match ahead {
            Some((_, url, len)) => (url, len),
            None => self.audio_url_now(video_id).await?,
        };
        let r = match self.fetch_audio(video_id, &url, len, vec![], 0).await {
            // An address belongs to the network it was found on (googlevideo ties it to the
            // address asking), and lasts some hours: on another network (Wi-Fi to mobile, a
            // VPN), or too late, it's refused, and a new one is asked for.
            Err(e) if format!("{e:#}").contains("403") => {
                log::info!("YouTube Music: the audio address was refused; asking again");
                let (url, len) = self.audio_url_now(video_id).await?;
                match self.fetch_audio(video_id, &url, len, vec![], 0).await {
                    // Refused again: the anonymous session is what's stale, once more with a
                    // new one. (Else the song goes to the web player, ~600 MB.)
                    Err(e) if format!("{e:#}").contains("403") => {
                        self.new_session().await;
                        let (url, len) = self.audio_url_now(video_id).await?;
                        self.fetch_audio(video_id, &url, len, vec![], 0).await
                    }
                    r => r,
                }
            }
            r => r,
        };
        self.downloaded(video_id, t0, r)
    }

    fn downloaded(&self, video_id: &str, t0: std::time::Instant, r: Result<PathBuf>) -> Result<PathBuf> {
        if let Ok(p) = &r {
            log::info!("{video_id} downloaded ({} KB) in {} ms", p.metadata().map(|m| m.len() / 1024).unwrap_or(0), t0.elapsed().as_millis());
            // A download's file fetched again (it wouldn't play): it's the download again.
            let again = KEPT.lock().iter().any(|(id, _)| id == video_id).then(|| video_id.to_string());
            let whole = (split_name(video_id).1 == 0).then(|| video_id.to_string());
            tokio::task::spawn_blocking(move || {
                // (All of it is here: what its jumps fetched isn't needed beside it.)
                if let Some(id) = whole {
                    std::fs::read_dir(dir()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| begins_at(p) > 0 && song_in(p) == Some(&id) && !downloading(p)).for_each(|p| drop(std::fs::remove_file(p)));
                }
                if let Some(id) = again {
                    let _ = keep(&id, None);
                }
                prune()
            });
        }
        r
    }

    /// A SoundCloud song's pieces from the one numbered `first` on into its file (`name`), one
    /// after the other: the first as it comes, then a few at once.
    async fn fetch_pieces(&self, name: &str, mut audio: soundcloud::Audio, first: usize) -> Result<PathBuf> {
        let http = &self.0.http;
        let id = split_name(name).0;
        // (The first piece is asked for with it: a round trip less.)
        let early = tokio::spawn({
            let (http, url) = (http.clone(), audio.pieces[first].clone());
            async move { soundcloud::piece(&http, &url).await }
        });
        let mut early = Some(early);
        let head = match soundcloud::piece(http, &audio.init).await {
            // (Its addresses were kept too long.)
            Err(e) if format!("{e:#}").contains("403") => {
                audio = soundcloud::audio(http, id).await?;
                if first >= audio.pieces.len() {
                    return Err(e);
                }
                soundcloud::piece(http, &audio.init).await?
            }
            r => r?,
        };
        let mut head = head.bytes().await.map_err(unreachable)?.to_vec();
        soundcloud::set_length(&mut head, audio.duration_ms);
        std::fs::create_dir_all(dir())?;
        let path = audio_path(name);
        let part_path = path.with_extension("part");
        let file = std::fs::File::create(&part_path)?;
        write_at(&file, &head, 0)?;
        // (How long it gets isn't known until it's all in: see `prefix`.)
        let partial = Arc::new(Partial { len: u64::MAX, starts: vec![0], state: std::sync::Mutex::new((vec![head.len() as u64], None)), part: part_path.clone(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        PARTIALS.lock().insert(path.clone(), partial.clone());
        let n = audio.pieces.len();
        let addresses = tokio::sync::Mutex::new(audio.pieces);
        // Piece `i` whole, however often it takes; what came of the first goes in at once.
        let mut get = |i: usize| {
            let mut early = if i == first { early.take() } else { None };
            let (addresses, partial, file) = (&addresses, &partial, &file);
            async move {
                partial.its_turn(name, partial.available()).await?;
                let (mut got, mut last) = (vec![], anyhow!("no answer"));
                let (mut tries, mut news) = (0, std::time::Instant::now());
                while let Some(wait) = part_wait(tries, news.elapsed(), partial.available() >= START_BYTES) {
                    tokio::time::sleep(wait).await;
                    if others_first(name) {
                        after_the_wanted(name, &partial).await;
                        news = std::time::Instant::now();
                    }
                    if partial.dropped.load(Relaxed) {
                        bail!(OVERTAKEN);
                    }
                    tries += 1;
                    let url = addresses.lock().await[i].clone();
                    let ask = async {
                        match early.take() {
                            Some(e) => e.await?,
                            None => soundcloud::piece(http, &url).await,
                        }
                    };
                    let r = match tokio::time::timeout(Duration::from_secs(6), ask).await {
                        Ok(r) => r,
                        Err(_) => Err(anyhow!("Couldn't reach SoundCloud (no answer)")),
                    };
                    let mut r = match r {
                        Ok(r) => r,
                        // Its address is too old (or another network's): new ones.
                        Err(e) => {
                            if format!("{e:#}").contains("403") {
                                match soundcloud::audio(http, id).await {
                                    Ok(a) if a.pieces.len() == n => *addresses.lock().await = a.pieces,
                                    Err(e) if offline(&e) => {}
                                    r => return Err(r.err().unwrap_or(e)),
                                }
                            }
                            last = e;
                            continue;
                        }
                    };
                    // (Again from its start: only what's new of it counts.)
                    let mut at = 0;
                    loop {
                        match tokio::time::timeout(Duration::from_secs(6), r.chunk()).await {
                            Ok(Ok(Some(b))) => {
                                let new = b.len().min((at + b.len()).saturating_sub(got.len()));
                                let fresh = &b[b.len() - new..];
                                got.extend_from_slice(fresh);
                                if new > 0 {
                                    (tries, news) = (0, std::time::Instant::now());
                                    net::heard();
                                }
                                at += b.len();
                                if i == first && new > 0 {
                                    write_at(file, fresh, partial.done(0))?;
                                    partial.add(0, new as u64);
                                }
                                #[cfg(test)]
                                slow_network(b.len() as u64).await;
                                if others_first(name) || partial.dropped.load(Relaxed) {
                                    break;
                                }
                            }
                            Ok(Ok(None)) => return Ok(got),
                            Ok(Err(e)) => {
                                last = unreachable(e);
                                break;
                            }
                            Err(_) => {
                                last = anyhow!("Couldn't reach SoundCloud (the download stalled)");
                                break;
                            }
                        }
                    }
                }
                Err::<Vec<u8>, _>(last)
            }
        };
        let r = async {
            get(first).await?;
            use futures_util::StreamExt;
            let mut rest = futures_util::stream::iter((first + 1..n).map(get)).buffered(3);
            while let Some(b) = rest.next().await {
                let b = b?;
                write_at(&file, &b, partial.done(0))?;
                partial.add(0, b.len() as u64);
            }
            Ok(std::fs::rename(&part_path, &path)?)
        };
        let r: Result<()> = r.await;
        partial.finish(r.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        PARTIALS.lock().remove(&path);
        if r.is_err() {
            let _ = std::fs::remove_file(&part_path);
        }
        r.map(|_| path)
    }

    /// `url`'s audio (`whole` bytes) into the song's file (`name`), in parallel parts: all of
    /// it, or `head` and what's from byte `from` on.
    async fn fetch_audio(&self, name: &str, url: &str, whole: u64, head: Vec<u8>, from: u64) -> Result<PathBuf> {
        let (video_id, skipped) = (split_name(name).0, from - head.len() as u64);
        let len = whole - skipped;
        // (And how often it was renewed.)
        let address = Arc::new(tokio::sync::Mutex::new((url.to_string(), 0)));
        std::fs::create_dir_all(dir())?;
        let path = audio_path(name);
        let part_path = path.with_extension("part");
        let file = std::fs::File::create(&part_path)?;
        file.set_len(len)?;
        write_at(&file, &head, 0)?;
        let file = Arc::new(file);
        let starts = part_starts(len);
        let parts = starts.len() as u64;
        let partial = Arc::new(Partial { len, state: std::sync::Mutex::new((std::iter::once(head.len() as u64).chain(vec![0; starts.len() - 1]).collect(), None)), starts, part: part_path.clone(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        PARTIALS.lock().insert(path.clone(), partial.clone());
        let fetch = |i: u64| {
            let (address, file, partial) = (address.clone(), file.clone(), partial.clone());
            async move {
                let (a, b) = (partial.starts[i as usize], partial.end(i as usize) - 1);
                partial.its_turn(name, a).await?;
                let mut last = anyhow!("no answer");
                // A part cut off goes on from where it stopped.
                let (mut tries, mut news) = (0, std::time::Instant::now());
                while let Some(wait) = part_wait(tries, news.elapsed(), partial.available() >= START_BYTES) {
                    let from = a + partial.done(i);
                    if from > b {
                        return Ok(());
                    }
                    tokio::time::sleep(wait).await;
                    if others_first(name) {
                        after_the_wanted(name, &partial).await;
                        news = std::time::Instant::now();
                    }
                    if partial.dropped.load(Relaxed) {
                        bail!(OVERTAKEN);
                    }
                    tries += 1;
                    let (url, renewed) = address.lock().await.clone();
                    // (Tests: the network changed after the first part.)
                    #[cfg(test)]
                    let url = if i > 0 && renewed == 0 && std::env::var("LIQUIFY_TEST_MOVED").is_ok() { url.replace("sig=", "sig=x") } else { url };
                    let (client, http) = net::client();
                    let r = http.get(&url).header("user-agent", VISIONOS.ua).header("range", format!("bytes={}-{}", from + skipped, b + skipped)).timeout(Duration::from_secs(300)).send();
                    // (A connection that died without a word is given up after 6 s, sooner while
                    // someone waits for the song's first byte.)
                    let quiet = Duration::from_secs(if partial.available() == 0 && tries == 1 { 3 } else { 6 });
                    let Ok(r) = tokio::time::timeout(quiet, r).await else {
                        last = anyhow!("Couldn't reach YouTube Music (no answer)");
                        net::renew(client);
                        continue;
                    };
                    match r {
                        Ok(mut r) if r.status().as_u16() == 206 => loop {
                            match tokio::time::timeout(quiet, r.chunk()).await {
                                Ok(Ok(Some(bytes))) => {
                                    let at = a + partial.done(i);
                                    let n = (bytes.len() as u64).min(b + 1 - at) as usize;
                                    write_at(&file, &bytes[..n], at)?;
                                    partial.add(i, n as u64);
                                    (tries, news) = (0, std::time::Instant::now());
                                    *HEARD_AT.lock() = Some(news);
                                    net::heard();
                                    #[cfg(test)]
                                    slow_network(n as u64).await;
                                    if others_first(name) || partial.dropped.load(Relaxed) {
                                        break;
                                    }
                                }
                                Ok(Ok(None)) => break,
                                Ok(Err(e)) => {
                                    last = unreachable(e);
                                    break;
                                }
                                Err(_) => {
                                    last = anyhow!("Couldn't reach YouTube Music (the download stalled)");
                                    break;
                                }
                            }
                        },
                        // Refused for good: not asked again with the same address. With some of
                        // the song in, the network changed under it (Wi-Fi to mobile): a new
                        // address of the same audio goes on from there.
                        Ok(r) if r.status().as_u16() == 403 => {
                            last = anyhow!("googlevideo answered {}", r.status());
                            let mut now = address.lock().await;
                            if now.1 != renewed {
                                continue;
                            }
                            if partial.available() == 0 || renewed >= 5 {
                                return Err(last);
                            }
                            match self.audio_url_now(video_id).await {
                                Ok((url, l)) if l == whole => *now = (url, renewed + 1),
                                Err(e) if offline(&e) => {}
                                _ => return Err(last),
                            }
                        }
                        Ok(r) => last = anyhow!("googlevideo answered {}", r.status()),
                        Err(e) => last = unreachable(e),
                    }
                }
                if a + partial.done(i) > b { Ok(()) } else { Err(last) }
            }
        };
        // The first part alone: it's what the song starts with, and how long it takes says how
        // many of the others the network carries at once. (All at once on a slow one, each got
        // too little, and the song ran dry though the network was fast enough for it.)
        let t0 = std::time::Instant::now();
        let r = match fetch(0).await {
            Ok(()) => {
                let at_once = match t0.elapsed().as_millis() {
                    0..1000 => 8,
                    1000..2500 => 3,
                    _ => 1,
                };
                use futures_util::{StreamExt, TryStreamExt};
                futures_util::stream::iter((1..parts).map(fetch)).buffered(at_once).try_collect::<()>().await
            }
            e => e,
        };
        let r = r.and_then(|_| Ok(std::fs::rename(&part_path, &path)?));
        partial.finish(r.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        PARTIALS.lock().remove(&path);
        match r {
            Ok(()) => Ok(path),
            Err(e) => {
                let _ = std::fs::remove_file(&part_path);
                Err(e)
            }
        }
    }

    /// The song most likely played next (the first of a search, of an album opened): its
    /// audio address is looked up now, so a click on it starts ~0.5 s sooner.
    pub fn warm(&self, video_id: &str) {
        let id = video_id.to_string();
        if audio_path(&id).exists() || self.0.urls.lock().get(&id).is_some_and(|(at, _, _)| at.elapsed() < URL_FRESH) {
            return;
        }
        let me = self.clone();
        if soundcloud::number(&id).is_some() {
            tokio::spawn(async move { soundcloud::audio_kept(&me.0.http, &id).await });
            return;
        }
        tokio::spawn(async move {
            match me.audio_url_now(&id).await {
                Ok((url, len)) => {
                    let mut urls = me.0.urls.lock();
                    urls.retain(|_, (at, _, _)| at.elapsed() < URL_FRESH);
                    urls.insert(id, (std::time::Instant::now(), url, len));
                }
                Err(e) => log::debug!("YouTube Music: no audio address ahead for {id} ({e:#})"),
            }
        });
    }

    /// Forgets the anonymous session: the next request starts a new one.
    async fn new_session(&self) {
        log::info!("YouTube Music: a new anonymous session");
        let _ = std::fs::remove_file(dir().join("visitor"));
        *self.0.visitor.lock().await = None;
    }

    /// The direct URL of the song's AAC audio and its length.
    async fn audio_url_now(&self, video_id: &str) -> Result<(String, u64)> {
        // Testing: as if YouTube handed out no direct audio (the web player's turn).
        if std::env::var_os("LIQUIFY_TEST_NO_YT_AUDIO").is_some() {
            bail!("no direct audio (test)");
        }
        let ask = || self.call(&VISIONOS, "player", json!({"videoId": video_id, "contentCheckOk": true, "racyCheckOk": true}));
        let mut v = match ask().await {
            // (What a stale anonymous session gets too: once more with a new one.)
            Err(e) if !offline(&e) => {
                log::info!("YouTube Music: {e:#}");
                self.new_session().await;
                ask().await?
            }
            v => v?,
        };
        // "Sign in to confirm you're not a bot" (checked: what a missing or stale anonymous
        // session gets) or "the page needs to be reloaded": a new session, once.
        if v["playabilityStatus"]["status"] == "UNPLAYABLE" && v["playabilityStatus"]["reason"].as_str().is_some_and(|r| r.contains("bot") || r.contains("reload")) {
            self.new_session().await;
            v = ask().await?;
        }
        let st = &v["playabilityStatus"];
        if st["status"] != "OK" {
            bail!("YouTube Music won't play this here ({})", st["reason"].as_str().unwrap_or(st["status"].as_str().unwrap_or("no answer")));
        }
        // (Relative to -14 LUFS, the level it plays them at.)
        if let Some(db) = v["playerConfig"]["audioConfig"]["loudnessDb"].as_f64() {
            SAID.lock().insert(video_id.to_string(), -14.0 + db as f32);
        }
        pick_audio(&v["streamingData"]["adaptiveFormats"]).ok_or_else(|| anyhow!("YouTube Music sent no audio it can be played from"))
    }
}

/// Tests: the network as slow as LIQUIFY_TEST_KBPS (kilobytes a second, all parts together).
#[cfg(test)]
async fn slow_network(bytes: u64) {
    if let Some(k) = std::env::var("LIQUIFY_TEST_KBPS").ok().and_then(|k| k.parse::<u64>().ok()) {
        static LINE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = LINE.lock().await;
        tokio::time::sleep(Duration::from_millis(bytes / k.max(1))).await;
    }
}

/// AAC (Symphonia decodes it; Opus it doesn't): itag 140, else the best other AAC.
fn pick_audio(formats: &Value) -> Option<(String, u64)> {
    let ok: Vec<&Value> = formats.as_array()?.iter().filter(|f| f["url"].is_string() && f["mimeType"].as_str().is_some_and(|m| m.starts_with("audio/mp4"))).collect();
    let f = ok.iter().find(|f| f["itag"] == 140).or_else(|| ok.iter().max_by_key(|f| f["bitrate"].as_u64().unwrap_or(0)))?;
    let len = f["contentLength"].as_str()?.parse().ok().filter(|n| *n > 0)?;
    Some((f["url"].as_str()?.to_string(), len))
}

/// Timed lyrics lines as LRC (`[mm:ss.cc]line`).
fn timed_lrc(lines: &Value) -> Option<String> {
    let mut out = String::new();
    for l in lines.as_array()? {
        let ms: u64 = l["cueRange"]["startTimeMilliseconds"].as_str()?.parse().ok()?;
        let words = l["lyricLine"].as_str().unwrap_or("");
        out.push_str(&format!("[{:02}:{:02}.{:02}]{}\n", ms / 60_000, (ms / 1000) % 60, (ms % 1000) / 10, if words == "♪" { "" } else { words }));
    }
    (!out.is_empty()).then_some(out)
}

/// Keeps the downloaded songs under [`CACHE_BYTES`], the least recently played going first.
fn prune() {
    let Ok(rd) = std::fs::read_dir(dir()) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "m4a" || x == "part"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    // A download cut off (Liquify quit meanwhile): its part file goes (one under way is
    // written to all the time).
    files.retain(|(at, _, p)| {
        let stale = p.extension().is_some_and(|x| x == "part") && !PARTIALS.lock().values().any(|d| d.part == *p) && at.elapsed().is_ok_and(|age| age > Duration::from_secs(15 * 60));
        !(stale && std::fs::remove_file(p).is_ok())
    });
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, p) in files {
        if total <= CACHE_BYTES {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}

/// A song fetched from its middle on (a jump far into a long one) is a file of its own: its
/// header and the rest from there, named `<id>@<ms>`. That name's two halves.
fn split_name(name: &str) -> (&str, u64) {
    name.split_once('@').map_or((name, 0), |(id, ms)| (id, ms.parse().unwrap_or(0)))
}

/// The song (its ID) a file of ours holds.
pub fn song_in(path: &std::path::Path) -> Option<&str> {
    path.file_stem().and_then(|s| s.to_str()).map(|s| split_name(s).0)
}

/// Where in its song the file `path` begins (ms).
pub fn begins_at(path: &std::path::Path) -> u64 {
    if !is_audio_file(path) {
        return 0;
    }
    path.file_stem().and_then(|s| s.to_str()).map_or(0, |s| split_name(s).1)
}

/// Where a song is fetched from its middle on (see [`split_name`]).
enum Place {
    /// The address, the file's length, its header and the byte the rest starts at.
    Tube(String, u64, Vec<u8>, u64),
    /// The audio and the first piece wanted of it.
    Cloud(soundcloud::Audio, usize),
}

/// A YouTube song's fragments, from the start of its file: where the header ends, and each
/// one's start (ms, byte). And how long it is (ms).
fn index_of(b: &[u8]) -> Option<(usize, Vec<(u64, u64)>, u64)> {
    let u32_at = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as u64);
    let mut at = 0;
    while b.get(at + 4..at + 8)? != b"sidx" {
        let size = u32_at(at)? as usize;
        if size < 8 {
            return None;
        }
        at += size;
    }
    let scale = u32_at(at + 16)?.max(1);
    // (Version 1 has 64-bit times and offsets.)
    let (first, mut i) = if b[at + 8] == 0 { (u32_at(at + 24)?, at + 28) } else { (u32_at(at + 32)?, at + 36) };
    let (mut byte, mut time) = (at as u64 + u32_at(at)? + first, 0);
    let n = u32_at(i)? & 0xffff;
    let mut out = vec![];
    for _ in 0..n {
        i += 4;
        out.push((time * 1000 / scale, byte));
        byte += u32_at(i)? & 0x7fff_ffff;
        time += u32_at(i + 4)?;
        i += 8;
    }
    (!out.is_empty()).then_some((at, out, time * 1000 / scale))
}

/// What must be in before a song starts while it downloads (~4 s of audio: the header and
/// the first fragments; one that runs dry waits without a stutter, see playback/ahead.rs).
const START_BYTES: u64 = 64 * 1024;

/// A song being looked for: found with nothing left to download, or not found, it no longer
/// holds the others up.
struct Wanted(Track);
impl Drop for Wanted {
    fn drop(&mut self) {
        let id = id_of(&self.0);
        FIRST.lock().take_if(|f| (*f == self.0.uri || id.as_deref() == Some(split_name(f).0)) && !downloading(&audio_path(f)));
    }
}

/// `name` is the first now if its song was, or none was: a request overtaken by another song
/// doesn't take the network back from it (that one never started then).
fn stay_first(name: &str) {
    let mut g = FIRST.lock();
    if g.as_deref().is_none_or(|f| split_name(f).0 == split_name(name).0) {
        *g = Some(name.to_string());
    }
}

/// Another song is wanted now (its ID, when that's known): the ones skipped meanwhile end, but
/// the next in line and what's to be kept. (Left waiting, they all went on at once later.)
fn leave_others(id: Option<&str>) {
    let next = NEXT.lock().clone();
    for (p, d) in PARTIALS.lock().iter() {
        let Some(song) = song_in(p) else { continue };
        d.dropped.store(Some(song) != id && Some(song) != next.as_deref() && !WHOLE.lock().contains(song), Relaxed);
    }
}

/// The song wanted, known by `was` until now, comes as `id`.
fn first_as(was: &[&str], id: &str) {
    let mut g = FIRST.lock();
    if g.as_deref().is_some_and(|f| was.contains(&split_name(f).0)) {
        *g = Some(id.to_string());
    }
}

/// The song someone waits for or listens to: until it's in, the other downloads (the song
/// left, the one after it) leave it the network. (Skipping on a slow one, each song left
/// kept coming in, and the wanted one took 14 s to start.)
static FIRST: Mutex<Option<String>> = Mutex::new(None);
/// Where in it (ms): an older jump in the same song gives way to the last one.
static PLACE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The song after it.
static NEXT: Mutex<Option<String>> = Mutex::new(None);

fn others_first(id: &str) -> bool {
    FIRST.lock().as_deref().is_some_and(|f| f != id)
}

/// (Hung up on meanwhile: a connection only left unread kept filling up, on a slow network
/// for seconds.)
async fn after_the_wanted(id: &str, d: &Partial) {
    while others_first(id) && !d.dropped.load(Relaxed) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Why a jump's download ended: the listener is somewhere else by now.
const OVERTAKEN: &str = "something else was asked for meanwhile";
/// How far a download runs ahead of what's played (~8 min): most songs are smaller, and an
/// hour's mix isn't fetched whole for its first minutes.
const AHEAD: u64 = 8 * 1024 * 1024;
/// For [`YouTube::song_audio`]: not wanted yet, it's the song after.
pub const AS_NEXT: u64 = u64::MAX;
/// One nobody plays on from there is given up after this long.
const UNHEARD: Duration = Duration::from_secs(2 * 60 * 60);
/// Songs wanted whole (to keep them): these don't wait.
static WHOLE: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);

/// The wait before try `n` (from 0) of a part that has brought nothing for `dry`; None: given
/// up. A song that plays already keeps what it has and waits for the network for minutes (it
/// goes on 2 s after that is back); one that hasn't started says so soon (the player asks
/// again, or plays a song it has).
fn part_wait(n: usize, dry: Duration, playing: bool) -> Option<Duration> {
    const WAITS: [u64; 4] = [0, 300, 1000, 2000];
    let most = Duration::from_secs(if playing { 180 } else { 6 });
    (n == 0 || dry < most).then(|| Duration::from_millis(WAITS[n.min(WAITS.len() - 1)]))
}

/// Downloads under way, by the file they become (the audio engine reads them as they come).
static PARTIALS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Arc<Partial>>>> = std::sync::LazyLock::new(Default::default);

/// A download under way: its file fills in parts, in parallel.
struct Partial {
    len: u64,
    /// Where each part starts.
    starts: Vec<u64>,
    part: PathBuf,
    /// Bytes in, per part; and the end (Ok, or why it failed).
    state: std::sync::Mutex<(Vec<u64>, Option<Result<(), String>>)>,
    cv: std::sync::Condvar,
    /// How often the audio engine left a song while this came in (see [`let_go`]).
    left: std::sync::atomic::AtomicU64,
    /// How far it was read.
    heard: std::sync::atomic::AtomicU64,
    /// Nobody will play it: it ends with the part it's at.
    dropped: std::sync::atomic::AtomicBool,
}

/// A song of `len` bytes in parts: its first quarter of a megabyte (~15 s), the rest in up to
/// 8 of at least half of one.
fn part_starts(len: u64) -> Vec<u64> {
    const FIRST: u64 = 256 * 1024;
    let rest = len.saturating_sub(FIRST);
    // (A long one in parts of one megabyte: see `its_turn`.)
    let parts = rest.div_ceil(512 * 1024).min(8).max(rest.div_ceil(1024 * 1024));
    std::iter::once(0).chain((0..parts).map(|i| FIRST + i * rest.div_ceil(parts)).filter(|s| *s < len)).collect()
}

impl Partial {
    /// Waits while `at` is further ahead of what's played than [`AHEAD`].
    async fn its_turn(&self, name: &str, at: u64) -> Result<()> {
        let heard = || self.heard.load(Relaxed);
        let dropped = || self.dropped.load(Relaxed);
        let (mut last, mut since) = (heard(), std::time::Instant::now());
        while at > heard() + AHEAD && !WHOLE.lock().contains(name) {
            // (Others may have the network meanwhile.)
            FIRST.lock().take_if(|f| f == name);
            tokio::time::sleep(Duration::from_millis(250)).await;
            if heard() != last {
                (last, since) = (heard(), std::time::Instant::now());
            } else if since.elapsed() > UNHEARD {
                bail!("left where it was");
            }
            if dropped() {
                break;
            }
        }
        if dropped() { Err(anyhow!(OVERTAKEN)) } else { Ok(()) }
    }
    fn done(&self, i: u64) -> u64 {
        self.state.lock().map(|g| g.0[i as usize]).unwrap_or(0)
    }
    fn add(&self, i: u64, n: u64) {
        if let Ok(mut g) = self.state.lock() {
            g.0[i as usize] += n;
        }
        self.cv.notify_all();
    }
    fn finish(&self, r: Result<(), String>) {
        if let Ok(mut g) = self.state.lock() {
            g.1 = Some(r);
        }
        self.cv.notify_all();
    }
    /// How far the file is in, unbroken from its start.
    fn prefix(&self, done: &[u64]) -> u64 {
        for (i, d) in done.iter().enumerate() {
            if self.starts[i] + d < self.end(i) {
                return self.starts[i] + d;
            }
        }
        self.len
    }
    fn end(&self, i: usize) -> u64 {
        self.starts.get(i + 1).copied().unwrap_or(self.len)
    }
    /// How far it must be in for the song (`dur` ms long) to play from `ms`.
    fn needed(&self, ms: u64, dur: u64) -> u64 {
        let at = match self.len {
            _ if ms == 0 => 0,
            // (SoundCloud's length isn't known: at 160 kbit/s, its most.)
            u64::MAX => ms * 20 + START_BYTES,
            len => (len as u128 * ms as u128 / dur.max(ms) as u128) as u64 + START_BYTES,
        };
        (at + START_BYTES).min(self.len)
    }
    fn available(&self) -> u64 {
        self.state.lock().map(|g| self.prefix(&g.0)).unwrap_or(0)
    }
    /// Waits until there's something past `pos` (or the download ended, which it does by
    /// itself after three minutes without a network): how far it is in. `reader`:
    /// `left` when the reader was made.
    fn wait_past(&self, pos: u64, reader: u64) -> std::io::Result<u64> {
        let mut g = self.state.lock().map_err(|_| std::io::Error::other("download state"))?;
        loop {
            let avail = self.prefix(&g.0);
            if avail > pos {
                return Ok(avail);
            }
            if self.left.load(std::sync::atomic::Ordering::Acquire) != reader {
                return Err(std::io::Error::other("another song plays"));
            }
            match &g.1 {
                Some(Ok(())) => return Ok(avail),
                Some(Err(e)) => return Err(std::io::Error::other(e.clone())),
                None => {}
            }
            let (next, timeout) = self.cv.wait_timeout(g, Duration::from_secs(240)).map_err(|_| std::io::Error::other("download state"))?;
            if timeout.timed_out() && self.prefix(&next.0) <= pos {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the download stalled"));
            }
            g = next;
        }
    }
}

/// The audio engine leaves the song it plays: reads of it still waiting for their part end
/// now (they happen on the thread all sound comes from, the next song's too).
pub fn let_go() {
    for p in PARTIALS.lock().values() {
        // (Under its lock: a reader is either before its check or already waiting.)
        let _g = p.state.lock();
        p.left.fetch_add(1, std::sync::atomic::Ordering::Release);
        p.cv.notify_all();
    }
}

/// A song's file while it's still downloading (reads wait for the part they need).
pub struct Growing {
    reader: u64,
    file: std::fs::File,
    pos: u64,
    partial: Arc<Partial>,
}

/// How loud YouTube says its songs are (video ID → LUFS).
static SAID: std::sync::LazyLock<Mutex<HashMap<String, f32>>> = std::sync::LazyLock::new(Default::default);

pub fn said_loudness(path: &std::path::Path) -> Option<f32> {
    SAID.lock().get(song_in(path)?).copied().filter(|_| is_audio_file(path))
}

/// The song `path` (an [`audio_path`]) is still downloading.
pub fn downloading(path: &std::path::Path) -> bool {
    PARTIALS.lock().contains_key(path)
}

/// A reader over the song `path` (an [`audio_path`]) while it downloads, and its length:
/// None when it isn't downloading (it's all there, or not at all).
pub fn growing(path: &std::path::Path) -> Option<(Growing, u64)> {
    let partial = PARTIALS.lock().get(path).cloned()?;
    let file = std::fs::File::open(&partial.part).ok()?;
    let len = partial.len;
    Some((Growing { reader: partial.left.load(std::sync::atomic::Ordering::Acquire), file, pos: 0, partial }, len))
}

impl std::io::Read for Growing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.partial.len || buf.is_empty() {
            return Ok(0);
        }
        self.partial.heard.fetch_max(self.pos, Relaxed);
        let avail = self.partial.wait_past(self.pos, self.reader)?;
        if avail <= self.pos {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(avail - self.pos) as usize;
        let n = read_at(&self.file, &mut buf[..n], self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl std::io::Seek for Growing {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let len = self.partial.len as i64;
        let pos = match to {
            std::io::SeekFrom::Start(p) => p as i64,
            std::io::SeekFrom::End(d) => len + d,
            std::io::SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if pos < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "before the start"));
        }
        self.pos = pos as u64;
        Ok(self.pos)
    }
}

/// Letters and digits only, lower case ("Beyoncé – Halo" ~ "beyoncéhalo").
fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Whether the YouTube Music result `c` (often a video: "Artist - Title (Official Video)")
/// is the song `t`: the title in its name, an artist of it among its credits or in its
/// name (or its artist in the song's), and no more than `off` ms longer or shorter.
/// See [`YouTube::find_anywhere`]'s last pass.
fn same_upload(t: &Track, c: &Track) -> bool {
    let core = letters(&super::native::core_title(&t.title));
    core.chars().count() >= 3
        && letters(&super::native::core_title(&c.title)) == core
        && t.duration_ms > 0
        && c.duration_ms.abs_diff(t.duration_ms) <= 2_000
        && !other_take(t, c)
}

/// `c`'s name says it's another take of the song, which `t`'s doesn't.
fn other_take(t: &Track, c: &Track) -> bool {
    const OTHER: [&str; 15] = ["(clean", "clean version", "cover", "karaoke", "instrumental", "remix", "sped up", "slowed", "nightcore", "8d", "reverb", "live", "remake", "bootleg", "mashup"];
    let (want, theirs) = (t.title.to_lowercase(), c.title.to_lowercase());
    OTHER.iter().any(|w| theirs.contains(w) && !want.contains(w))
}

/// `c` (a SoundCloud upload) is the song `t` itself, with nothing else in its name but the
/// artist's: SoundCloud is full of remixes and covers called after the song.
pub fn same_recording(t: &Track, c: &Track) -> bool {
    let title = letters(&super::native::core_title(&t.title));
    let mut theirs = letters(&super::native::core_title(&c.title));
    for a in t.artists.iter().map(|a| letters(&a.0)).filter(|a| !a.is_empty()) {
        if theirs != title {
            theirs = theirs.replacen(&a, "", 1);
        }
    }
    theirs == title && !other_take(t, c) && !other_take(c, t) && same_song(t, c, 3_000)
}

fn same_song(t: &Track, c: &Track, off: u64) -> bool {
    let title = letters(&super::native::core_title(&t.title));
    let theirs = letters(&c.title);
    let credits = letters(&c.artist_names());
    let artist = t.artists.iter().map(|a| letters(&a.0)).any(|a| !a.is_empty() && (credits.contains(&a) || theirs.contains(&a) || (credits.len() > 3 && a.contains(&credits))))
        || (credits.len() > 3 && letters(&t.title).contains(&credits));
    let near = t.duration_ms > 0 && c.duration_ms.abs_diff(t.duration_ms) <= off;
    !title.is_empty() && theirs.contains(&title) && artist && near
}

/// `)]}'` + JSON: the visitorData (`Cg…`) and the country YouTube sees.
fn parse_sw_data(s: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(s.trim_start_matches(")]}'").trim()).ok()?;
    let country = v[0][2][0][0][1].as_str().filter(|c| c.len() == 2).unwrap_or("").to_string();
    let mut strings = vec![];
    find_strings(&v, &mut strings);
    let visitor = strings.into_iter().find(|s| s.starts_with("Cg") && s.len() > 16)?.to_string();
    Some((visitor, country))
}

fn find_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| find_strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| find_strings(x, out)),
        _ => {}
    }
}

// ---------------------------------------------------------------- parsing

enum Item {
    Track(Track),
    Card(Card),
}

impl Item {
    fn track(self) -> Option<Track> {
        match self {
            Item::Track(t) => Some(t),
            Item::Card(_) => None,
        }
    }
    fn card(self) -> Option<Card> {
        match self {
            Item::Card(c) => Some(c),
            Item::Track(t) => Some(Card { kind: CardKind::Track, id: t.uri.clone(), uri: t.uri, title: t.title, subtitle: t.artists.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(", "), art: t.art }),
        }
    }
}

fn runs(v: &Value) -> &[Value] {
    v["runs"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn text(v: &Value) -> String {
    match v["runs"].as_array() {
        Some(r) => r.iter().filter_map(|x| x["text"].as_str()).collect(),
        None => v["simpleText"].as_str().unwrap_or("").to_string(),
    }
}

/// The first object under `key`, depth first.
fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(o) => o.get(key).or_else(|| o.values().find_map(|x| find(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find(x, key)),
        _ => None,
    }
}

/// Every object under `key` (not looking inside the ones found).
fn find_all<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if k == key {
                    out.push(x);
                } else {
                    find_all(x, key, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| find_all(x, key, out)),
        _ => {}
    }
}

fn continuation(v: &Value) -> Option<String> {
    find(v, "continuationCommand").and_then(|c| c["token"].as_str()).or_else(|| find(v, "nextContinuationData").and_then(|c| c["continuation"].as_str())).map(str::to_string)
}

/// Whether YouTube answered as the account (it says so with every answer).
fn logged_in(v: &Value) -> bool {
    let mut params = vec![];
    find_all(&v["responseContext"]["serviceTrackingParams"], "params", &mut params);
    !params.iter().filter_map(|p| p.as_array()).flatten().any(|p| p["key"] == "logged_in" && p["value"] == "0")
}

/// The largest picture of a thumbnail (YouTube lists them smallest first).
fn thumb(v: &Value) -> Art {
    find(v, "thumbnails").and_then(|t| t.as_array()).and_then(|a| a.last()).and_then(|t| t["url"].as_str()).map(|u| Art::Url(if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })).unwrap_or_default()
}

fn page_type(nav: &Value) -> &str {
    nav["browseEndpoint"]["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"].as_str().unwrap_or("")
}

/// A browse target as a card kind and its URI.
fn browse_target(nav: &Value) -> Option<(CardKind, String)> {
    let id = nav["browseEndpoint"]["browseId"].as_str().filter(|s| !s.is_empty())?;
    let kind = match page_type(nav) {
        "MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK" => CardKind::Album,
        "MUSIC_PAGE_TYPE_PLAYLIST" => CardKind::Playlist,
        "MUSIC_PAGE_TYPE_ARTIST" => CardKind::Artist,
        // (An artist of the library: the same one behind a prefix.)
        "MUSIC_PAGE_TYPE_LIBRARY_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" if id.trim_start_matches("MPLA").starts_with("UC") => {
            return Some((CardKind::Artist, format!("{PREFIX}artist:{}", id.trim_start_matches("MPLA"))));
        }
        "" if id.starts_with("MPRE") => CardKind::Album,
        "" if id.starts_with("UC") => CardKind::Artist,
        "" if id.starts_with("VL") || id.starts_with("PL") || id.starts_with("RD") || id.starts_with("OLAK") => CardKind::Playlist,
        _ => return None,
    };
    Some((kind, format!("{PREFIX}{}:{id}", kind.as_str())))
}

/// `3:20` or `1:02:03` in milliseconds.
fn duration_of(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(parts.iter().fold(0u64, |acc, p| acc * 60 + p.parse::<u64>().unwrap_or(0)) * 1000)
}

const LABELS: [&str; 14] = ["Song", "Video", "Album", "Single", "EP", "Artist", "Artists", "Playlist", "Episode", "Podcast", "Profile", "Station", "Audiobook", "Community playlist"];

#[derive(Default)]
struct Credits {
    artists: Vec<(String, String)>,
    album: Option<(String, String)>,
    duration_ms: u64,
    /// Plain words: an artist without a link, the year, a count…
    plain: Vec<String>,
}

fn credits(runs: &[Value]) -> Credits {
    let mut c = Credits::default();
    for (i, r) in runs.iter().enumerate() {
        let t = r["text"].as_str().unwrap_or("").trim();
        if t.is_empty() || t == "•" || t == "&" || t == "," || (i == 0 && LABELS.contains(&t)) {
            continue;
        }
        let nav = &r["navigationEndpoint"];
        match browse_target(nav) {
            Some((CardKind::Artist, uri)) => c.artists.push((t.to_string(), uri)),
            Some((CardKind::Album, uri)) => c.album = Some((t.to_string(), uri)),
            _ => match duration_of(t) {
                Some(ms) => c.duration_ms = ms,
                None => c.plain.push(t.to_string()),
            },
        }
    }
    c
}

/// Plain words that name an artist (not counts, years or dates).
fn plain_artist(plain: &[String]) -> Option<String> {
    plain
        .iter()
        .find(|p| {
            let l = p.to_lowercase();
            !(l.ends_with(" plays") || l.ends_with(" views") || l.contains("subscriber") || l.contains("monthly") || l.contains(" ago") || (p.len() == 4 && p.parse::<u32>().is_ok()) || l.ends_with(" songs"))
        })
        .cloned()
}

fn watch_id(v: &Value) -> Option<&str> {
    find(v, "watchEndpoint").and_then(|w| w["videoId"].as_str())
}

fn track_from(video_id: &str, title: String, c: Credits, art: Art) -> Track {
    let artists = if c.artists.is_empty() { plain_artist(&c.plain).map(|a| vec![(a, String::new())]).unwrap_or_default() } else { c.artists };
    let (album, album_uri) = c.album.unwrap_or_default();
    Track {
        id: video_id.to_string(),
        uri: format!("{PREFIX}track:{video_id}"),
        title,
        artists,
        album,
        album_id: album_uri.clone(),
        album_uri,
        duration_ms: c.duration_ms,
        playable: true,
        art,
        quality: "YouTube Music".into(),
        ..Default::default()
    }
}

/// A list row (search results, albums, playlists, the artist's songs).
fn row(r: &Value) -> Option<Item> {
    let cols: Vec<&Value> = r["flexColumns"].as_array()?.iter().map(|c| &c["musicResponsiveListItemFlexColumnRenderer"]["text"]).collect();
    let title = text(cols.first()?);
    if title.is_empty() {
        return None;
    }
    let mut rs: Vec<Value> = cols.iter().skip(1).flat_map(|c| runs(c).to_vec()).collect();
    for f in r["fixedColumns"].as_array().into_iter().flatten() {
        rs.extend(runs(&f["musicResponsiveListItemFixedColumnRenderer"]["text"]).to_vec());
    }
    let label = rs.first().and_then(|x| x["text"].as_str()).unwrap_or("").to_string();
    if let Some((kind, uri)) = browse_target(&r["navigationEndpoint"]) {
        let c = credits(&rs);
        let mut sub: Vec<String> = c.artists.iter().map(|a| a.0.clone()).collect();
        sub.extend(c.plain.iter().filter(|p| !LABELS.contains(&p.as_str())).cloned());
        // ("416M monthly audience" doesn't fit under an artist's picture.)
        let subtitle = sub.join(" • ").replace(" monthly audience", " monthly");
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art: thumb(&r["thumbnail"]) }));
    }
    let vid = r["playlistItemData"]["videoId"].as_str().or_else(|| watch_id(&r["overlay"])).or_else(|| watch_id(cols[0]))?;
    if matches!(label.as_str(), "Episode" | "Podcast") {
        return None;
    }
    let mut t = track_from(vid, title, credits(&rs), thumb(&r["thumbnail"]));
    t.explicit = r["badges"].to_string().contains("MUSIC_EXPLICIT_BADGE");
    t.number = r["index"]["runs"][0]["text"].as_str().and_then(|n| n.parse().ok());
    t.playable = r["musicItemRendererDisplayPolicy"] != "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT";
    Some(Item::Track(t))
}

/// A tile in a carousel.
fn two_row(r: &Value) -> Option<Item> {
    let title = text(&r["title"]);
    if title.is_empty() {
        return None;
    }
    let art = thumb(&r["thumbnailRenderer"]);
    let sub = runs(&r["subtitle"]);
    if let Some((kind, uri)) = browse_target(&r["navigationEndpoint"]) {
        let subtitle = sub.iter().filter_map(|x| x["text"].as_str()).collect::<String>();
        let subtitle = LABELS.iter().find_map(|l| subtitle.strip_prefix(&format!("{l} • "))).map(str::to_string).unwrap_or(subtitle);
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art }));
    }
    let vid = r["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str()?;
    Some(Item::Track(track_from(vid, title, credits(sub), art)))
}

/// The top result of a mixed search.
fn top_result(r: &Value) -> Option<Item> {
    let title = text(&r["title"]);
    let nav = &runs(&r["title"]).first()?["navigationEndpoint"];
    let art = thumb(&r["thumbnail"]);
    if let Some((kind, uri)) = browse_target(nav) {
        let subtitle = text(&r["subtitle"]);
        let subtitle = LABELS.iter().find_map(|l| subtitle.strip_prefix(&format!("{l} • "))).map(str::to_string).unwrap_or(subtitle);
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art }));
    }
    let vid = nav["watchEndpoint"]["videoId"].as_str()?;
    Some(Item::Track(track_from(vid, title, credits(runs(&r["subtitle"])), art)))
}

/// A row of the radio ("Up next").
fn panel_track(r: &Value) -> Option<Track> {
    let vid = r["videoId"].as_str()?;
    let mut c = credits(runs(&r["longBylineText"]));
    c.duration_ms = duration_of(&text(&r["lengthText"])).unwrap_or(0);
    Some(track_from(vid, text(&r["title"]), c, thumb(&r["thumbnail"])))
}

fn rows_in(v: &Value) -> Vec<Item> {
    let mut out = vec![];
    find_all(v, "musicResponsiveListItemRenderer", &mut out);
    out.into_iter().filter_map(row).collect()
}

/// Every result of a search page, in order (the top result first).
fn items(v: &Value) -> Vec<Item> {
    let mut out = vec![];
    collect_items(v, &mut out);
    out
}

fn collect_items(v: &Value, out: &mut Vec<Item>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match k.as_str() {
                    "musicResponsiveListItemRenderer" => out.extend(row(x)),
                    "musicTwoRowItemRenderer" => out.extend(two_row(x)),
                    "musicCardShelfRenderer" => {
                        // The top result; songs under an artist's leave the artist out.
                        let top = top_result(x);
                        let by = match &top {
                            Some(Item::Card(c)) if c.kind == CardKind::Artist => Some((c.title.clone(), c.uri.clone())),
                            _ => None,
                        };
                        out.extend(top);
                        let mut under = vec![];
                        collect_items(&x["contents"], &mut under);
                        for it in &mut under {
                            if let (Item::Track(t), Some(by)) = (it, &by)
                                && t.artists.is_empty()
                            {
                                t.artists = vec![by.clone()];
                            }
                        }
                        out.extend(under);
                    }
                    _ => collect_items(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_items(x, out)),
        _ => {}
    }
}

/// A browse page's carousels: (title, cards, rows).
fn shelves_of(v: &Value) -> Vec<(String, Vec<Card>, Vec<Track>)> {
    let mut found = vec![];
    find_all(v, "musicCarouselShelfRenderer", &mut found);
    found
        .into_iter()
        .map(|s| {
            let title = text(&s["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
            let mut cards = vec![];
            let mut rows = vec![];
            for item in items(&s["contents"]) {
                match item {
                    Item::Track(t) if s["contents"][0].get("musicResponsiveListItemRenderer").is_some() => rows.push(t),
                    other => cards.extend(other.card()),
                }
            }
            (title, cards, rows)
        })
        .filter(|s| !s.0.is_empty())
        .collect()
}

/// `2011 · 9 songs · 49 min`.
fn meta(year: &str, rows: &[Track]) -> String {
    let total: u64 = rows.iter().map(|t| t.duration_ms).sum();
    let mut parts = vec![];
    if !year.is_empty() {
        parts.push(year.to_string());
    }
    parts.push(super::model::songs(rows.len()));
    if total > 0 {
        parts.push(super::model::fmt_total(total));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &str, nav: Option<(&str, &str)>) -> Value {
        match nav {
            Some((id, pt)) => json!({"text": t, "navigationEndpoint": {"browseEndpoint": {"browseId": id, "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": pt}}}}}),
            None => json!({"text": t}),
        }
    }

    #[test]
    fn a_song_playing_waits_longer_for_the_network() {
        let s = Duration::from_secs;
        assert_eq!(part_wait(0, s(999), false), Some(Duration::ZERO));
        assert_eq!((part_wait(9, s(5), false), part_wait(9, s(7), false)), (Some(s(2)), None));
        assert_eq!((part_wait(90, s(170), true), part_wait(90, s(181), true)), (Some(s(2)), None));
    }

    #[test]
    fn going_on_from_the_middle_needs_the_song_up_to_there() {
        let p = |len| Partial { len, starts: vec![0], state: std::sync::Mutex::new((vec![0], None)), part: PathBuf::new(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() };
        let song = p(4_000_000);
        assert_eq!(song.needed(0, 0), START_BYTES);
        assert_eq!(song.needed(100_000, 200_000), 2_000_000 + 2 * START_BYTES);
        assert_eq!((song.needed(199_000, 200_000), song.needed(5_000, 0)), (4_000_000, 4_000_000));
        assert_eq!(p(u64::MAX).needed(10_000, 200_000), 200_000 + 2 * START_BYTES);
        assert_eq!(p(1000).needed(0, 0), 1000);
    }

    #[test]
    fn a_songs_index_says_where_its_fragments_are() {
        let atom = |name: &[u8], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat();
        let n = |x: u32| x.to_be_bytes();
        let mut body = [n(0), n(1), n(44_100), n(0), n(0), n(2)].concat();
        for (size, dur) in [(1000, 441_000), (900, 220_500)] {
            body.extend([n(size), n(dur), n(0)].concat());
        }
        let file = [atom(b"ftyp", b"dash"), atom(b"sidx", &body)].concat();
        let end = file.len() as u64;
        assert_eq!(index_of(&file), Some((12, vec![(0, end), (10_000, end + 1000)], 15_000)));
        assert_eq!(index_of(&file[..40]), None);
        assert_eq!((split_name("abc@1500"), split_name("sc.12")), (("abc", 1500), ("sc.12", 0)));
    }

    #[test]
    fn a_match_keeps_its_service() {
        assert_eq!(uri_of("dQw4w9WgXcQ"), "ytmusic:track:dQw4w9WgXcQ");
        assert_eq!(uri_of("sc.12"), "soundcloud:track:sc.12");
        assert_eq!(video_id(&uri_of("sc.12")), Some("sc.12"));
    }

    #[test]
    fn a_search_row_is_a_song_with_its_artist_album_and_length() {
        let r = json!({
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Blinding Lights", "navigationEndpoint": {"watchEndpoint": {"videoId": "J7p4bzqLvCw"}}}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Song", None), run(" • ", None), run("The Weeknd", Some(("UClYV6hHlupm_S_ObS1W-DYw", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("After Hours", Some(("MPREb_x", "MUSIC_PAGE_TYPE_ALBUM"))), run(" • ", None), run("3:21", None)]}}}
            ],
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://a/s=w60-h60"}, {"url": "https://a/s=w120-h120"}]}}}
        });
        let t = row(&r).and_then(Item::track).unwrap();
        assert_eq!(t.uri, "ytmusic:track:J7p4bzqLvCw");
        assert_eq!(t.artists, vec![("The Weeknd".to_string(), "ytmusic:artist:UClYV6hHlupm_S_ObS1W-DYw".to_string())]);
        assert_eq!((t.album.as_str(), t.album_uri.as_str()), ("After Hours", "ytmusic:album:MPREb_x"));
        assert_eq!(t.duration_ms, 201_000);
        assert_eq!(t.art, Art::Url("https://a/s=w120-h120".into()));
        assert!(t.playable && !t.is_local());
    }

    #[test]
    fn a_row_that_opens_a_page_is_a_card_without_its_label() {
        let r = json!({
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "House Of Balloons"}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Album", None), run(" • ", None), run("The Weeknd", Some(("UC1", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("2011", None)]}}}
            ],
            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_abc", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ALBUM"}}}}
        });
        let c = row(&r).and_then(Item::card).unwrap();
        assert_eq!(c.kind, CardKind::Album);
        assert_eq!(c.id, "ytmusic:album:MPREb_abc");
        assert_eq!(c.subtitle, "The Weeknd • 2011");
    }

    #[test]
    fn a_library_page_is_its_cards() {
        let tile = |t: &str, id: &str, pt: &str| json!({"musicTwoRowItemRenderer": {"title": {"runs": [{"text": t}]}, "subtitle": {"runs": [{"text": "Auto playlist"}]},
            "navigationEndpoint": run("", Some((id, pt)))["navigationEndpoint"]}});
        let v = json!({"gridRenderer": {"items": [
            {"musicTwoRowItemRenderer": {"title": {"runs": [{"text": "New playlist"}]}, "navigationEndpoint": {"createPlaylistEndpoint": {}}}},
            tile("Liked Music", "VLLM", "MUSIC_PAGE_TYPE_PLAYLIST"),
            tile("Mine", "VLPLx", "MUSIC_PAGE_TYPE_PLAYLIST"),
            tile("Fairuz", "MPLAUCabc", "MUSIC_PAGE_TYPE_LIBRARY_ARTIST")]}});
        let cards: Vec<Card> = items(&v).into_iter().filter_map(Item::card).collect();
        assert_eq!(cards.iter().map(|c| c.uri.as_str()).collect::<Vec<_>>(), [LIKED_MUSIC, "ytmusic:playlist:VLPLx", "ytmusic:artist:UCabc"]);
        let said = |v: &str| json!({"responseContext": {"serviceTrackingParams": [{"service": "GFEEDBACK", "params": [{"key": "logged_in", "value": v}]}]}});
        assert!(logged_in(&said("1")) && !logged_in(&said("0")) && logged_in(&json!({})));
    }

    #[test]
    fn radio_rows_and_plain_artists() {
        let r = json!({"videoId": "v1", "title": {"runs": [{"text": "Save Your Tears"}]}, "lengthText": {"runs": [{"text": "3:36"}]},
            "longBylineText": {"runs": [run("The Weeknd", Some(("UC1", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("After Hours", Some(("MPREb_2", "MUSIC_PAGE_TYPE_ALBUM"))), run(" • ", None), run("2020", None)]}});
        let t = panel_track(&r).unwrap();
        assert_eq!((t.duration_ms, t.album.as_str(), t.artists.len()), (216_000, "After Hours", 1));
        // An upload's channel without a link still names the artist (not its views).
        let c = credits(&[run("Video", None), run(" • ", None), run("12M views", None), run(" • ", None)]);
        assert_eq!(plain_artist(&c.plain), None);
        let c = credits(&[run("Some Channel", None), run(" • ", None), run("12M views", None)]);
        assert_eq!(plain_artist(&c.plain).as_deref(), Some("Some Channel"));
    }

    #[test]
    fn durations_ids_and_the_visitor() {
        assert_eq!(duration_of("1:02:03"), Some(3_723_000));
        assert_eq!(duration_of("2011"), None);
        assert_eq!(video_id("ytmusic:track:abc"), Some("abc"));
        assert_eq!(video_id("spotify:track:abc"), None);
        assert_eq!(browse_id("ytmusic:playlist:VLRD:x"), "VLRD:x");
        let sw = r#")]}'
[["yt.sw.adr",null,[[["ar","IQ",null,"1.2.3.4",null,"CgstdWhpVmZ6MDBrYyiNxObYBjIKCgJJURIEGgA%3D"]]]]]"#;
        assert_eq!(parse_sw_data(sw), Some(("CgstdWhpVmZ6MDBrYyiNxObYBjIKCgJJURIEGgA%3D".into(), "IQ".into())));
    }

    #[test]
    fn only_the_recording_itself_is_taken_from_soundcloud() {
        let song = |title: &str, by: &str, ms: u64| Track { title: title.into(), artists: vec![(by.into(), String::new())], duration_ms: ms, ..Default::default() };
        let t = song("Midnight City", "M83", 243_960);
        assert!(same_recording(&t, &song("Midnight City", "M83", 243_240)));
        assert!(same_recording(&t, &song("M83 - Midnight City", "steverobertson", 244_153)));
        assert!(!same_recording(&t, &song("M83 - Midnight City (Henri PFR & MAKII Remix)", "Henri PFR", 243_815)));
        assert!(!same_recording(&t, &song("Midnight City", "Someone", 243_960)));
        assert!(!same_recording(&t, &song("M83 - Midnight City Slowed", "x", 243_960)));
        assert!(!same_recording(&song("Midnight City (Slowed)", "M83", 243_960), &song("Midnight City", "M83", 243_960)));
        assert!(!same_recording(&song("Sky", "Playboi Carti", 193_280), &song("Skyline", "Playboi Carti", 193_280)));
    }

    #[test]
    fn a_songs_parts_cover_it_from_a_small_first_one() {
        for len in [1u64, 1000, 256 * 1024, 256 * 1024 + 1, 700_000, 3_100_000, 90_000_000] {
            let starts = part_starts(len);
            assert!(starts[0] == 0 && starts.len() as u64 <= 9.max(len / (1024 * 1024) + 2) && starts.is_sorted_by(|a, b| a < b) && *starts.last().unwrap() < len, "{len}: {starts:?}");
            assert!(starts.get(1).is_none_or(|s| *s == 256 * 1024));
        }
    }

    #[test]
    fn a_refused_search_is_told_from_a_network_away() {
        let e = anyhow!("YouTube Music {BUSY}");
        assert!(!offline(&e) && !refused(&e));
    }

    #[test]
    fn a_song_downloading_reads_in_order_as_its_parts_come_in() {
        use std::io::{Read, Seek, SeekFrom};
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("x.part");
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&part, vec![0u8; data.len()]).unwrap();
        let size = 3_000;
        let p = Arc::new(Partial { len: data.len() as u64, starts: vec![0, size, 2 * size, 3 * size], part: part.clone(), state: std::sync::Mutex::new((vec![0; 4], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        let reader = 0;
        let mut g = Growing { reader, file: std::fs::File::open(&part).unwrap(), pos: 0, partial: p.clone() };
        // The last parts come in first, the first one last: reads wait for it.
        let (w, d) = (p.clone(), data.clone());
        let filler = std::thread::spawn(move || {
            let f = std::fs::OpenOptions::new().write(true).open(&w.part).unwrap();
            for i in [3u64, 1, 2, 0] {
                std::thread::sleep(Duration::from_millis(30));
                let (a, b) = ((i * size) as usize, (((i + 1) * size) as usize).min(d.len()));
                write_at(&f, &d[a..b], a as u64).unwrap();
                w.add(i, (b - a) as u64);
            }
            w.finish(Ok(()));
        });
        let mut got = vec![];
        g.read_to_end(&mut got).unwrap();
        filler.join().unwrap();
        assert_eq!(got, data);
        // Seeking back reads what's there.
        g.seek(SeekFrom::Start(9_990)).unwrap();
        let mut tail = vec![];
        g.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, data[9_990..]);
        // A download that fails ends the reads with its error.
        let p2 = Arc::new(Partial { len: 10, starts: vec![0], part: part.clone(), state: std::sync::Mutex::new((vec![0], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        p2.finish(Err("cut".into()));
        assert!(p2.wait_past(0, reader).is_err());
        // Another song plays: a read still waiting ends at once.
        let p3 = Arc::new(Partial { len: 10, starts: vec![0], part: part.clone(), state: std::sync::Mutex::new((vec![0], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        PARTIALS.lock().insert(part.clone(), p3.clone());
        let waiting = std::thread::spawn(move || p3.wait_past(0, reader).is_err());
        std::thread::sleep(Duration::from_millis(50));
        let t = std::time::Instant::now();
        let_go();
        assert!(waiting.join().unwrap() && t.elapsed() < Duration::from_secs(1));
        PARTIALS.lock().remove(&part);
    }

    #[test]
    fn timed_lyrics_become_lrc() {
        let lines = json!([
            {"lyricLine": "♪", "cueRange": {"startTimeMilliseconds": "0"}},
            {"lyricLine": "بتذكر آخر مرة", "cueRange": {"startTimeMilliseconds": "12470"}},
            {"lyricLine": "Yeah", "cueRange": {"startTimeMilliseconds": "61005"}}
        ]);
        let lrc = timed_lrc(&lines).unwrap();
        assert_eq!(lrc, "[00:00.00]\n[00:12.47]بتذكر آخر مرة\n[01:01.00]Yeah\n");
        let parsed = super::super::lyrics::parse_lrc(&lrc);
        assert_eq!(parsed.iter().map(|l| l.ms).collect::<Vec<_>>(), vec![0, 12_470, 61_000]);
        assert!(timed_lrc(&json!([])).is_none());
    }

    #[test]
    fn the_aac_stream_is_picked() {
        let f = json!([
            {"itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "url": "u251", "contentLength": "10"},
            {"itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "url": "u140", "contentLength": "20"},
            {"itag": 18, "mimeType": "video/mp4", "url": "u18", "contentLength": "30"}
        ]);
        assert_eq!(pick_audio(&f), Some(("u140".into(), 20)));
    }
}

/// Against YouTube Music itself (network): `XDG_CACHE_HOME=<scratch> cargo test --profile
/// fastrel youtube::live -- --ignored --nocapture`. Prints counts and timings.
#[cfg(test)]
mod live {
    use super::*;
    use std::time::Instant;

    /// A Spotify song downloaded through its match plays from its download once the cache is
    /// gone. Also needs `XDG_DATA_HOME=<scratch>` (it writes the downloads list).
    #[tokio::test]
    #[ignore]
    async fn download_outlives_the_cache() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        let song = Track { uri: "spotify:track:liquifydltest".into(), title: "Blinding Lights".into(), artists: vec![("The Weeknd".into(), String::new())], duration_ms: 200_040, ..Default::default() };
        yt.download_song(&song).await.unwrap();
        assert!(is_downloaded(&song.uri) && downloads().last().is_some_and(|t| t.uri == song.uri));
        let id = id_of(&song).unwrap();
        assert!(audio_path(&id).starts_with(kept_dir()), "{}", audio_path(&id).display());
        std::fs::remove_dir_all(dir()).unwrap(); // the cache and its matches, gone
        MATCHES.lock().clear();
        assert_eq!(yt.match_song(&song).await.unwrap().as_deref(), Some(id.as_str()));
        let path = yt.audio_file(&id).await.unwrap();
        println!("plays from {} ({} KB)", path.display(), path.metadata().unwrap().len() / 1024);
        assert!(path.starts_with(kept_dir()));
        remove_download(&song.uri);
        assert!(!is_downloaded(&song.uri) && !kept_dir().join(format!("{id}.m4a")).exists());
    }

    /// A SoundCloud song downloads, becomes an MP3 of its whole length, and stands in for a
    /// Spotify song. Also needs `XDG_DATA_HOME=<scratch>`, `XDG_CACHE_HOME=<scratch>`.
    #[tokio::test]
    #[ignore = "network"]
    async fn a_soundcloud_song_downloads() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        let song = soundcloud::search(&yt.0.http, "phonk").await.unwrap().tracks.into_iter().find(|t| t.playable && !soundcloud::is_protected(&t.id) && t.duration_ms > 60_000).unwrap();
        yt.download_song(&song).await.unwrap();
        assert!(is_downloaded(&song.uri));
        let kept = audio_path(&id_of(&song).unwrap());
        assert!(kept.starts_with(kept_dir()));
        let out = kept_dir().join("test.mp3");
        super::super::mp3::export(&kept, &out, &song, None).unwrap();
        let ms = lofty::file::AudioFile::properties(&lofty::read_from_path(&out).unwrap()).duration().as_millis() as u64;
        println!("“{}” {} ms, its MP3 {ms} ms", song.title, song.duration_ms);
        assert!(ms.abs_diff(song.duration_ms) < 1500);
        remove_download(&song.uri);
        assert!(!is_downloaded(&song.uri) && !kept.exists());
        let away = Track { uri: "spotify:track:liquifystandin".into(), title: "Midnight City".into(), artists: vec![("M83".into(), String::new())], duration_ms: 243_960, ..Default::default() };
        remember_match(&away.uri, "sc.19087066");
        assert_eq!(yt.stand_in(&away).await.unwrap().unwrap().uri, "soundcloud:track:sc.19087066");
    }

    #[tokio::test]
    #[ignore]
    async fn catalogue_and_audio() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        let t = Instant::now();
        let r = yt.search("the weeknd").await.unwrap();
        println!("search {:?}: {} songs, {} artists, {} albums, {} playlists", t.elapsed(), r.tracks.len(), r.artists.len(), r.albums.len(), r.playlists.len());
        assert!(r.tracks.len() >= 5 && !r.artists.is_empty() && !r.albums.is_empty());
        assert!(r.tracks.iter().all(|t| video_id(&t.uri).is_some() && !t.title.is_empty()));
        let t = Instant::now();
        let (h, rows) = yt.album(&r.albums[0].uri).await.unwrap();
        println!("album {:?}: {} “{}” {} rows, {}", t.elapsed(), h.kind, h.title, rows.len(), h.meta);
        assert!(rows.len() >= 3 && rows.iter().all(|t| t.duration_ms > 0 && !t.artists.is_empty()));
        let t = Instant::now();
        let (h, top, cards) = yt.artist(&r.artists[0].uri).await.unwrap();
        println!("artist {:?}: “{}” {} songs, {} albums, {}", t.elapsed(), h.title, top.len(), cards.len(), h.meta);
        assert!(top.len() >= 5 && !cards.is_empty());
        if let Some(p) = r.playlists.first() {
            let t = Instant::now();
            let (h, rows) = yt.playlist(&p.uri).await.unwrap();
            println!("playlist {:?}: “{}” {} rows", t.elapsed(), h.title, rows.len());
            assert!(!rows.is_empty());
        }
        let t = Instant::now();
        let radio = yt.radio(video_id(&r.tracks[0].uri).unwrap()).await.unwrap();
        println!("radio {:?}: {} songs", t.elapsed(), radio.len());
        assert!(radio.len() >= 10);
        let t = Instant::now();
        let home = yt.home(Some(r.tracks[0].clone())).await.unwrap();
        println!("home {:?}: {:?}", t.elapsed(), home.iter().map(|s| (s.0.as_str(), s.1.as_str(), s.2.len() + s.3.len())).collect::<Vec<_>>());
        assert!(home.len() >= 2);
        let want = Track { title: "Blinding Lights".into(), artists: vec![("The Weeknd".into(), String::new())], duration_ms: 200_040, ..Default::default() };
        let t = Instant::now();
        let found = yt.find_song(&want).await.unwrap();
        println!("find_song {:?}: {:?}", t.elapsed(), found.as_ref().map(|f| (&f.title, f.duration_ms)));
        assert!(found.is_some());
        let id = video_id(&r.tracks[0].uri).unwrap().to_string();
        let _ = std::fs::remove_file(audio_path(&id));
        let t = Instant::now();
        let path = yt.audio_file(&id).await.unwrap();
        println!("audio {:?}: {} KB", t.elapsed(), path.metadata().unwrap().len() / 1024);
        let f = std::fs::File::open(&path).unwrap();
        let len = f.metadata().unwrap().len();
        let dec = rodio::Decoder::builder().with_data(std::io::BufReader::new(f)).with_byte_len(len).with_seekable(true).with_hint("m4a").build().unwrap();
        use rodio::Source;
        let secs = dec.total_duration().map(|d| d.as_secs()).unwrap_or(0);
        println!("decodes: {} Hz, {} ch, {} s", dec.sample_rate(), dec.channels(), secs);
        let samples = dec.take(44_100).count();
        assert_eq!(samples, 44_100, "audio decodes");
        // A second ask is the cache's.
        let t = Instant::now();
        yt.audio_file(&id).await.unwrap();
        assert!(t.elapsed() < Duration::from_millis(50));
        // An address found ahead that googlevideo refuses (another network): asked again.
        let id2 = video_id(&r.tracks[1].uri).unwrap().to_string();
        let _ = std::fs::remove_file(audio_path(&id2));
        let (url, len) = yt.audio_url_now(&id2).await.unwrap();
        let spoiled = url.replace("expire=", "expire=1");
        yt.0.urls.lock().insert(id2.clone(), (Instant::now(), spoiled, len));
        let t = Instant::now();
        let p = yt.audio_file(&id2).await.unwrap();
        println!("refused address, asked again: {:?}, {} KB", t.elapsed(), p.metadata().unwrap().len() / 1024);
    }
}

/// More of YouTube Music's shapes (network): `cargo test --profile fastrel
/// youtube::wide -- --ignored --nocapture`. Prints what each page gave.
#[cfg(test)]
mod wide {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn lyrics_timed_and_arabic() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        for id in ["RYUsdVmMxxc", "J7p4bzqLvCw"] {
            let t = std::time::Instant::now();
            let l = yt.lyrics(id).await.unwrap().expect("lyrics");
            let lines = super::super::lyrics::parse_lrc(l.synced.as_deref().unwrap_or(""));
            println!("{id}: {:?}, {} timed lines, source {:?}, first {:?}", t.elapsed(), lines.len(), l.source, lines.iter().find(|x| !x.text.is_empty()).map(|x| (x.ms, &x.text)));
            assert!(lines.len() > 10);
        }
    }

    #[tokio::test]
    #[ignore]
    async fn songs_from_elsewhere_are_matched() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        let song = |t: &str, a: &[&str], s: u64| Track { title: t.into(), artists: a.iter().map(|a| (a.to_string(), String::new())).collect(), duration_ms: s * 1000, ..Default::default() };
        let cases = [
            song("See You Again (feat. Kali Uchis)", &["Tyler, The Creator", "Kali Uchis"], 180),
            song("Bohemian Rhapsody - Remastered 2011", &["Queen"], 355),
            song("Starboy", &["The Weeknd", "Daft Punk"], 230),
            song("Ya Tabtab W Dalaa", &["Nancy Ajram"], 263),
            song("Cupid - Twin Ver.", &["FIFTY FIFTY"], 174),
            song("Shape of You", &["Ed Sheeran"], 233),
            song("Enta Omri", &["Umm Kulthum"], 3471),
        ];
        let mut hits = 0;
        for c in &cases {
            let t = std::time::Instant::now();
            let f = yt.find_song(c).await.unwrap();
            println!("{:45} → {:?} ({:?})", c.title, f.as_ref().map(|f| (f.title.as_str(), f.artist_names(), f.duration_ms / 1000)), t.elapsed());
            hits += f.is_some() as usize;
        }
        println!("{hits} of {} matched", cases.len());
    }

    #[test]
    fn a_video_upload_is_the_song_only_when_names_and_length_agree() {
        let t = |title: &str, artist: &str, s: u64| Track { title: title.into(), artists: vec![(artist.into(), String::new())], duration_ms: s * 1000, ..Default::default() };
        let want = t("Halo - Remastered 2011", "Beyoncé", 261);
        assert!(same_song(&want, &t("Beyoncé - Halo (Official Video)", "BeyoncéVEVO", 268), 12_000));
        assert!(same_song(&want, &t("Halo", "Beyoncé", 260), 12_000));
        // Someone else's, another song, an hour-long loop.
        assert!(!same_song(&want, &t("Halo (piano cover)", "Some Pianist", 261), 12_000));
        let other = |title: &str| other_take(&want, &t(title, "", 261));
        assert!(other("Halo (Clean) - Beyoncé") && other("Beyoncé - Halo (Karaoke)") && !other("Beyoncé - Halo (Lyrics)"));
        assert!(!same_song(&want, &t("Beyoncé - Listen", "Beyoncé", 261), 12_000));
        assert!(!same_song(&want, &t("Beyoncé - Halo (1 hour)", "Beyoncé", 3600), 12_000));
        // A title of signs only never matches everything.
        assert!(!same_song(&t("???", "Beyoncé", 261), &t("Beyoncé - Halo", "Beyoncé", 261), 12_000));
        // A duet up only as someone's upload, named after both (found asking with the second
        // artist: see find_anywhere).
        let duet = Track { artists: vec![("Tyler, The Creator".into(), String::new()), ("Kali Uchis".into(), String::new())], ..t("See You Again (feat. Kali Uchis)", "", 181) };
        assert!(same_song(&duet, &t("Tyler The Creator & Kali Uchis - See You Again [Arabic Sub + Lyrics] مترجمة للعربية", "Hewlle Music", 181), 12_000));
        assert!(!same_song(&duet, &t("see you again - instrumental", "no/vox, karaokey", 180), 12_000));
        assert_eq!(crate::playback::elsewhere::song_query(&duet), "See You Again Tyler, The Creator");
        // The last pass: the same title and length from anyone, never a cover or a remix.
        let phonk = t("Miguel Miguel Phonk", "DJ Somebody", 142);
        assert!(same_upload(&phonk, &t("Miguel Miguel Phonk", "phonk uploads", 143)));
        assert!(!same_upload(&phonk, &t("Miguel Miguel Phonk (Slowed)", "phonk uploads", 143)));
        assert!(!same_upload(&phonk, &t("Miguel Miguel Phonk", "phonk uploads", 150)));
        assert!(!same_upload(&t("Halo", "Beyoncé", 261), &t("Halo (Karaoke Version)", "Sing King", 261)));
    }

    /// How many of the songs in LIQUIFY_TEST_TRACKS ([{uri, title, artists, ms}]) are found.
    #[tokio::test]
    #[ignore]
    async fn spotify_songs_are_found() {
        crate::install_crypto_provider();
        let Some(file) = std::env::var_os("LIQUIFY_TEST_TRACKS") else { return };
        let list: Vec<Value> = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let yt = YouTube::new();
        let (mut strict, mut any, mut took) = (0, 0, vec![]);
        for v in &list {
            let t = Track {
                uri: v["uri"].as_str().unwrap().into(),
                title: v["title"].as_str().unwrap().into(),
                artists: v["artists"].as_array().unwrap().iter().map(|a| (a.as_str().unwrap().to_string(), String::new())).collect(),
                duration_ms: v["ms"].as_u64().unwrap(),
                ..Default::default()
            };
            let at = std::time::Instant::now();
            let song = yt.find_song(&t).await.unwrap_or(None);
            took.push(at.elapsed().as_millis());
            if song.is_some() {
                strict += 1;
                any += 1;
                continue;
            }
            match yt.find_anywhere(&t, false).await.unwrap_or(None) {
                Some(c) => {
                    any += 1;
                    println!("video: {} · {} {}s → {} · {} {}s", t.title, t.artist_names(), t.duration_ms / 1000, c.title, c.artist_names(), c.duration_ms / 1000);
                }
                None => {
                    println!("NONE:  {} · {} {}s", t.title, t.artist_names(), t.duration_ms / 1000);
                    for c in yt.search(&crate::playback::elsewhere::song_query(&t)).await.map(|r| r.tracks).unwrap_or_default().iter().take(8) {
                        println!("       {} · {} {}s", c.title, c.artist_names(), c.duration_ms / 1000);
                    }
                }
            }
        }
        took.sort();
        println!("{strict} as songs, {any} in all, of {}; search p50 {} ms, p90 {} ms", list.len(), took[took.len() / 2], took[took.len() * 9 / 10]);
    }

    #[tokio::test]
    #[ignore]
    async fn many_kinds_of_pages() {
        crate::install_crypto_provider();
        let yt = YouTube::new();
        for q in ["فيروز", "kadim al sahir", "lofi hip hop", "joe rogan", "taylor swift 1989", "عمرو دياب"] {
            let r = yt.search(q).await.unwrap();
            let bad: Vec<&Track> = r.tracks.iter().filter(|t| t.artists.is_empty() || t.duration_ms == 0).collect();
            println!("search {q:?}: {} songs ({} without artist or length), {} artists, {} albums, {} playlists; first: {:?}", r.tracks.len(), bad.len(), r.artists.len(), r.albums.len(), r.playlists.len(), r.tracks.first().map(|t| (&t.title, t.artist_names(), t.duration_ms)));
            for t in bad.iter().take(2) {
                println!("   incomplete: {:?} {:?} {}", t.title, t.artists, t.duration_ms);
            }
            if let Some(a) = r.albums.first() {
                let (h, rows) = yt.album(&a.uri).await.unwrap();
                println!("   album {:?} ({}): {} rows, {}", h.title, h.kind, rows.len(), h.meta);
                assert!(!rows.is_empty());
            }
            if let Some(a) = r.artists.first() {
                let (h, top, cards) = yt.artist(&a.uri).await.unwrap();
                println!("   artist {:?}: {} songs, {} albums, art {}", h.title, top.len(), cards.len(), !h.art.is_none());
            }
            if let Some(p) = r.playlists.first() {
                let (h, rows) = yt.playlist(&p.uri).await.unwrap();
                println!("   playlist {:?}: {} rows", h.title, rows.len());
            }
        }
    }
}


#[cfg(test)]
mod downloads_tests {
    use super::*;

    #[test]
    fn a_download_outlives_the_cache_and_goes_back_to_it_when_removed() {
        let base = std::env::temp_dir().join(format!("liquify-downloads-{}", std::process::id()));
        let (cache, kept) = (base.join("cache"), base.join("kept"));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("vid1.m4a"), b"audio").unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("vid1.m4a"), b"au").unwrap(); // a copy cut off half-way
        keep_file(&cache, &kept, "vid1").unwrap();
        // The cache's pruning deletes its copy: the download stays.
        std::fs::remove_file(cache.join("vid1.m4a")).unwrap();
        assert_eq!(std::fs::read(kept.join("vid1.m4a")).unwrap(), b"audio");
        assert!(keep_file(&cache, &kept, "vid1").is_ok(), "kept already: nothing to copy");
        assert!(keep_file(&cache, &kept, "missing").is_err());
        assert_eq!(std::fs::read_dir(&kept).unwrap().count(), 1, "nothing left over");

        // A Spotify song and YouTube's own on the same video: the file stays while one is kept.
        let song = |uri: &str| Track { uri: uri.into(), ..Default::default() };
        let mut list = vec![("vid1".to_string(), song("spotify:track:a")), ("vid1".to_string(), song("ytmusic:track:vid1"))];
        assert!(unkeep(&cache, &kept, &mut list, "spotify:track:a"));
        assert!(kept.join("vid1.m4a").exists());
        assert!(!unkeep(&cache, &kept, &mut list, "spotify:track:a"), "already gone");
        assert!(unkeep(&cache, &kept, &mut list, "ytmusic:track:vid1"));
        assert!(list.is_empty() && !kept.join("vid1.m4a").exists() && cache.join("vid1.m4a").exists());

        // The cache still has it, as the same file under a second name: the download goes all the same.
        std::fs::hard_link(cache.join("vid1.m4a"), kept.join("vid1.m4a")).unwrap();
        let mut list = vec![("vid1".to_string(), song("spotify:track:a"))];
        assert!(unkeep(&cache, &kept, &mut list, "spotify:track:a"));
        assert!(!kept.join("vid1.m4a").exists() && cache.join("vid1.m4a").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
