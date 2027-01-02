//! YouTube Music, natively: the InnerTube API music.youtube.com itself calls (signed out)
//! for search, home, albums, playlists, artists and radio, and its songs as plain audio
//! files. The audio comes from the visionOS client's direct URLs (no signature puzzle, no
//! proof-of-origin token), is downloaded to the cache, and plays through Liquify's own
//! audio engine like a local file (playback/local.rs): no web page runs for it.
//!
//! Everything YouTube Music is named by a `ytmusic:<kind>:<id>` URI, used as both the ID
//! and the URI of its tracks and cards (so pages and links tell it from Spotify's).
//! Approach checked against Limusic (github.com/SimoHypers/limusic), written anew here.

mod audio;
mod kept;
mod matching;
mod pages;
mod parse;
mod stream;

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
pub use audio::*;
pub use kept::*;
pub use matching::*;
use parse::*;
pub use stream::*;

/// YouTube Music's API, or a test's stand-in.
static API: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| super::spotify_api::loopback_override("LIQUIFY_YOUTUBE").map_or_else(|| "https://music.youtube.com/youtubei/v1/".into(), |t| t + "/"));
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

/// Two addresses of one playlist (its page's ID is the playlist's, after "VL").
pub fn same_list(a: &str, b: &str) -> bool {
    let id = |uri| browse_id(uri).trim_start_matches("VL");
    is_youtube(a) && is_youtube(b) && id(a) == id(b)
}

fn dir() -> PathBuf {
    super::config::cache_dir().join("youtube")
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

const FULL: &str = "This device's storage is full";

/// There was no room for the song.
pub fn full(e: &anyhow::Error) -> bool {
    e.to_string().contains(FULL)
}

/// An error in words, when it's that the storage is full ("os error 28").
fn out_of_room(e: anyhow::Error) -> anyhow::Error {
    use std::io::ErrorKind::{QuotaExceeded, StorageFull};
    if e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), StorageFull | QuotaExceeded)) { anyhow!(FULL) } else { e }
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
        let before = self.0.account.lock().as_ref().map(Account::cookie_header).filter(|_| c.name == WEB_REMIX.name);
        let mut r = self.call_as(c, endpoint, body.clone()).await;
        let ended = match &r {
            Ok(v) => endpoint == "browse" && !logged_in(v),
            Err(e) => e.to_string() == SESSION_ENDED,
        };
        if ended
            && let Some(before) = before
            && self.renewed_in_browser(&before).await
        {
            r = self.call_as(c, endpoint, body.clone()).await;
        }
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

    /// The session `before` has ended here: goes on with the newer key the person's browser has
    /// for it (playback/signin.rs, `renewed`). True: there's another one to try now.
    #[cfg(not(target_os = "android"))]
    async fn renewed_in_browser(&self, before: &str) -> bool {
        static LOOKED_AT: tokio::sync::Mutex<Option<std::time::Instant>> = tokio::sync::Mutex::const_new(None);
        let mut at = LOOKED_AT.lock().await;
        let Some(kept) = self.0.account.lock().clone() else { return false };
        if kept.cookie_header() != before {
            return true; // (Several pages asked at once: the first one did it.)
        }
        if at.is_some_and(|a| a.elapsed() < Duration::from_secs(60)) {
            return false;
        }
        *at = Some(std::time::Instant::now());
        let Some(new) = crate::playback::signin::renewed(&kept).await else { return false };
        let mut g = self.0.account.lock();
        // (Signed out or in meanwhile: that counts.)
        if g.as_ref().is_some_and(|a| a.cookie_header() == before) {
            log::info!("YouTube Music: the sign-in goes on with the browser's newer key");
            if let Err(e) = new.save() {
                log::warn!("YouTube Music account: {e:#}");
            }
            *g = Some(new);
        }
        g.is_some()
    }
    #[cfg(target_os = "android")]
    async fn renewed_in_browser(&self, _: &str) -> bool {
        false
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
        let own = c.name == WEB_REMIX.name && (endpoint == "browse" || endpoint.starts_with("like/") || endpoint.starts_with("account/") || endpoint.contains("playlist"));
        let mut account = if own { self.0.account.lock().clone() } else { None };
        // (Their library and likes can't be had any other way; a page can.)
        let only_theirs = endpoint != "browse" || body["browseId"].as_str().is_some_and(|id| id.starts_with("FEmusic_li") || id == "VLLM");
        // (The next page of a list: the older kind of token is read from the address.)
        let more = body["continuation"].as_str().map(|t| url::form_urlencoded::byte_serialize(t.as_bytes()).collect::<String>()).map(|t| format!("&ctoken={t}&continuation={t}&type=next")).unwrap_or_default();
        body["context"] = json!({"client": client, "user": {"lockedSafetyMode": false}, "request": {"useSsl": true, "internalExperimentFlags": []}});
        // A dropped connection or a busy server is asked once more, a moment later.
        let mut last = anyhow!("no answer");
        // (Not a new playlist: its first answer may have been lost on the way, and there'd be two.)
        for attempt in 0..if endpoint == "playlist/create" { 1 } else { 2 } {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let mut req = self
                .0
                .http
                .post(format!("{}{endpoint}?prettyPrint=false{more}", *API))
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

    /// The connections SoundCloud's side shares (core/scaccount.rs).
    pub fn http(&self) -> &reqwest::Client {
        &self.0.http
    }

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

    /// The account's session, for the person's phone (core/pairing.rs).
    pub fn session(&self) -> Option<String> {
        self.0.account.lock().as_ref().map(|a| a.session())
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

    async fn browse(&self, id: &str) -> Result<Value> {
        self.call(&WEB_REMIX, "browse", json!({"browseId": id})).await
    }
}

#[cfg(test)]
mod tests;

/// Against YouTube Music itself (network): `XDG_CACHE_HOME=<scratch> cargo test --profile
/// fastrel youtube::live -- --ignored --nocapture`. Prints counts and timings.
#[cfg(test)]
mod live;

/// More of YouTube Music's shapes (network): `cargo test --profile fastrel
/// youtube::wide -- --ignored --nocapture`. Prints what each page gave.
#[cfg(test)]
mod wide;
