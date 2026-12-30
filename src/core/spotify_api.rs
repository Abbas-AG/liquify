//! Spotify login and the Web API request manager.
//!
//! Login is Spotify's normal account page (OAuth 2.0 Authorization Code +
//! PKCE) using the Spotify desktop client ID and the loopback redirect
//! librespot uses, so no developer app is needed. Liquify shows that page in
//! its Spotify component's sign-in window (playback/webplayer.rs), which
//! signs the web player in at the same time; the browser is the fallback.
//! One login yields a token for both playback (handed to librespot, which
//! then stores reusable credentials) and the Web API (library/search/
//! metadata). Tokens never reach the web page.

use crate::core::config;
use crate::core::metastore::Store;
use crate::core::writes::{Edit, Writes};
use crate::core::native::Browse;
use crate::core::webcache::{self, WebCache};
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use rand::Rng;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const API_BASE: &str = "https://api.spotify.com/v1";
const AUTH_URL: &str = "https://accounts.spotify.com/authorize";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";

/// Spotify desktop client ID (the same one librespot, spotifyd, ncspot use).
pub const CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";

/// The configuration every librespot session of Liquify's uses (browsing, `metadata_only`,
/// and playback). The client ID is the one Liquify signs in with ([`CLIENT_ID`]), which its
/// access tokens and the credentials saved from them belong to: librespot's default on
/// Android is the Android app's ID, and Spotify refuses a login under another client's ID
/// (INVALID_CREDENTIALS). The device ID is Liquify's own, kept for good.
pub fn session_config(metadata_only: bool) -> librespot_core::config::SessionConfig {
    librespot_core::config::SessionConfig {
        client_id: CLIENT_ID.to_string(),
        device_id: config::librespot_device_id(),
        metadata_only,
        ..Default::default()
    }
}
pub const REDIRECT_PORT: u16 = 8898;

pub const SCOPES: &[&str] = &[
    "streaming",
    "user-read-private",
    "playlist-read-private",
    "playlist-read-collaborative",
    "playlist-modify-private",
    "playlist-modify-public",
    "user-library-read",
    "user-library-modify",
    "user-follow-read",
    "user-follow-modify",
    "user-read-playback-state",
    "user-modify-playback-state",
    "user-read-currently-playing",
    "user-read-recently-played",
    "user-top-read",
];


struct AccessToken {
    value: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
}

/// What the network layer is doing, for the UI's status pill.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetState {
    /// Spotify asked us to pause until then (429 Retry-After).
    pub cooldown_until: Option<Instant>,
    /// Requests waiting for the cooldown to end.
    pub waiting: usize,
    /// Last request failed to reach Spotify at all.
    pub offline: bool,
    /// Spotify ended the saved login (its refresh was refused). The UI
    /// signs in again quietly with the saved Spotify session when it can.
    pub signed_out: bool,
}

/// Per-process request counters (shown in logs and Settings → About).
#[derive(Debug, Default)]
pub struct Stats {
    pub network: AtomicU64,
    pub cache_fresh: AtomicU64,
    pub cache_stale: AtomicU64,
    pub coalesced: AtomicU64,
    pub rate_limited: AtomicU64,
    /// Answered by the native session instead of the Web API.
    pub native: AtomicU64,
}

impl Stats {
    pub fn summary(&self) -> String {
        format!(
            "{} native · {} Web API · {} from cache · {} stale · {} shared · {} rate-limited",
            self.native.load(Ordering::Relaxed),
            self.network.load(Ordering::Relaxed),
            self.cache_fresh.load(Ordering::Relaxed),
            self.cache_stale.load(Ordering::Relaxed),
            self.coalesced.load(Ordering::Relaxed),
            self.rate_limited.load(Ordering::Relaxed)
        )
    }
}

type Pending = Shared<BoxFuture<'static, Result<Value, String>>>;

/// Global request gate: one place that decides when a request may go out.
/// * cooldown after 429 (Retry-After + jitter, growing on repeats)
/// * at most `MAX_CONCURRENT` requests in flight
/// * at least `MIN_SPACING` between request starts (no bursts)
struct Gate {
    cooldown_until: parking_lot::Mutex<Option<Instant>>,
    strikes: parking_lot::Mutex<u32>,
    slots: tokio::sync::Semaphore,
    next_start: Mutex<Instant>,
    /// After a 429, only one request at a time "probes" whether Spotify
    /// accepts requests again (half-open circuit breaker), so a blocked
    /// client costs one request per cooldown — never a burst.
    probe: Mutex<()>,
}

/// Held while a request is in flight.
struct Ticket<'a> {
    _slot: tokio::sync::SemaphorePermit<'a>,
    _probe: Option<tokio::sync::MutexGuard<'a, ()>>,
}

const MAX_CONCURRENT: usize = 2;
const MIN_SPACING: Duration = Duration::from_millis(150);
/// A request waits this long at most for a cooldown before failing (the UI
/// keeps showing cached content and the status pill meanwhile).
const MAX_COOLDOWN_WAIT: Duration = Duration::from_secs(150);

tokio::task_local! {
    /// A shorter cooldown budget for interactive requests (search): better
    /// to show what's there and retry later than to keep someone waiting.
    static WAIT_BUDGET: Duration;
}

fn wait_budget() -> Duration {
    WAIT_BUDGET.try_with(|d| *d).unwrap_or(MAX_COOLDOWN_WAIT)
}
/// A Retry-After longer than this is treated as "this endpoint is closed for
/// now": only that kind of request waits, not the whole app.
const LONG_RETRY: Duration = Duration::from_secs(10 * 60);
/// Longest such endpoint block (Spotify has sent `Retry-After: 86400` for
/// endpoints that answered normally a second later).
const MAX_ENDPOINT_BLOCK: Duration = Duration::from_secs(3600);
/// After the native session fails to connect, wait this long before trying again (after one
/// failure it's tried again soon: a phone that just woke has no network for a second or two).
fn native_retry(failures: u32) -> Duration {
    Duration::from_secs(30).min(Duration::from_secs(2) * 2u32.saturating_pow(failures.saturating_sub(1)))
}

/// How a failure for want of a connection begins.
const UNREACHABLE: &str = "Can't reach Spotify";

/// Cached responses are served (and revalidated in the background) for this
/// long after they expire.
const MAX_STALE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Development/testing override of a service's address (e.g. a local mock
/// server). Only loopback addresses are accepted, so it can never send a
/// token anywhere off this machine.
pub(super) fn loopback_override(var: &str) -> Option<String> {
    let v = std::env::var(var).ok()?;
    let u = url::Url::parse(&v).ok()?;
    if !matches!(u.host_str(), Some("127.0.0.1") | Some("localhost") | Some("[::1]")) {
        log::warn!("{var} ignored: only loopback addresses are allowed");
        return None;
    }
    log::warn!("{var} override active: {v}");
    Some(v.trim_end_matches('/').to_string())
}

fn jitter(max_ms: u64) -> Duration {
    Duration::from_millis(rand::rng().random_range(0..=max_ms))
}

/// Cooldown for a 429: Spotify's Retry-After plus jitter (so clients that
/// were told the same thing don't all come back at once); repeated 429s
/// without a Retry-After back off exponentially, capped at 2 minutes.
pub fn cooldown_for(retry_after: Option<u64>, strikes: u32) -> Duration {
    let base = match retry_after {
        Some(s) => Duration::from_secs(s.max(1)),
        None => Duration::from_secs((2u64 << strikes.min(6)).min(120)),
    };
    base + jitter(1500)
}

/// Why an edit didn't go through.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteFail {
    /// Rate limit, network or server trouble: send it again later
    /// (after the given wait, if Spotify named one).
    Retry(Option<Duration>),
    /// Spotify rejected it (permissions, gone, bad request).
    Definitive(String),
}

/// "/me/top/artists?x" → "/me/top", "/albums/ID" → "/albums".
pub fn endpoint_family(rel: &str) -> String {
    let path = rel.split('?').next().unwrap_or(rel);
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).take(2).collect();
    match segs.as_slice() {
        ["me", second] => format!("/me/{second}"),
        [first, ..] => format!("/{first}"),
        [] => "/".into(),
    }
}

/// No account to send to: signed out, or Spotify ended the sign-in. An edit waits for the
/// next sign-in (signing out by hand clears them).
const SIGNED_OUT: &str = "not logged in";
const ENDED: &str = "Spotify ended Liquify's sign-in; signing in again";

pub struct Inner {
    http: reqwest::Client,
    token: Mutex<Option<AccessToken>>,
    /// One token refresh at a time. Spotify rotates refresh tokens, so two
    /// concurrent refreshes with the same token make the second one fail
    /// with invalid_grant (and used to log the user out).
    refresh_lock: Mutex<()>,
    token_url: String,
    auth_url: parking_lot::Mutex<String>,
    secrets_file: std::path::PathBuf,
    /// Serialises login attempts so two flows can't race on the port.
    login_lock: Arc<Mutex<()>>,
    cache: WebCache,
    /// Web API base URL (overridable in tests).
    base: String,
    gate: Gate,
    inflight: parking_lot::Mutex<HashMap<String, Pending>>,
    net_tx: tokio::sync::watch::Sender<NetState>,
    waiting: AtomicU64,
    /// Endpoint family → blocked until (very long Retry-After values).
    blocked: parking_lot::Mutex<HashMap<String, Instant>>,
    /// Native browse session (Spotify's client protocol, per-user limits).
    native: tokio::sync::Mutex<Option<Arc<Browse>>>,
    native_failed: parking_lot::Mutex<Option<(Instant, u32)>>,
    native_enabled: std::sync::atomic::AtomicBool,
    /// Songs Spotify keeps from this country → another release that plays here (None:
    /// none does), found this run (see [`Spotify::stand_in`]).
    stand_ins: parking_lot::Mutex<HashMap<String, Option<String>>>,
    /// Persistent Spotify metadata (playlist snapshots, songs, collections).
    pub meta: Arc<Store>,
    /// Library/playlist edits on their way to Spotify.
    pub writes: Arc<Writes>,
    pub stats: Stats,
}

/// Cheap to clone; all clones share one gate, cache and in-flight table.
#[derive(Clone)]
pub struct Spotify(Arc<Inner>);

impl Deref for Spotify {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

pub fn redirect_uri() -> String {
    format!("http://127.0.0.1:{REDIRECT_PORT}/login")
}

/// Spotify's answer (the query of the address its page was sent to), given to the waiting
/// login as a browser would.
pub fn hand_in(answer: &str) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", REDIRECT_PORT))?;
    s.write_all(format!("GET /login?{answer} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())?;
    s.read(&mut [0; 64]).map(drop)
}

/// A login waiting for Spotify's redirect (from [`Spotify::begin_login`]).
pub struct PendingLogin {
    url: String,
    listener: TcpListener,
    verifier: String,
    state: String,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl PendingLogin {
    /// Spotify's authorisation page for this login.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// The loopback redirect's listener. Another app's login (most
/// librespot-based apps use the same port) can hold it for a moment: a few
/// tries before giving up.
async fn bind_redirect() -> Result<TcpListener> {
    let mut last = None;
    for _ in 0..6 {
        match TcpListener::bind(("127.0.0.1", REDIRECT_PORT)).await {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(anyhow!(
        "Liquify can't receive Spotify's sign-in: port {REDIRECT_PORT} is in use (another Spotify app may be signing in). Close it and try again. ({})",
        last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn pkce_pair() -> (String, String) {
    const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    let mut rng = rand::rng();
    let verifier: String = (0..96).map(|_| CHARSET[rng.random_range(0..CHARSET.len())] as char).collect();
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn random_state() -> String {
    let mut buf = [0u8; 16];
    rand::rng().fill(&mut buf);
    b64url(&buf)
}

/// Parse `GET /callback?code=..&state=.. HTTP/1.1` into query pairs.
pub fn parse_callback(request: &str) -> Option<Vec<(String, String)>> {
    let line = request.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/login" {
        return None;
    }
    Some(url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect())
}

#[cfg(not(target_os = "android"))]
const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><title>Liquify</title>\
<body style='font-family:sans-serif;background:#111;color:#eee;display:grid;place-items:center;height:90vh'>\
<div><h2>MSG</h2><p>You can close this tab and return to Liquify.</p></div>";

/// Android: the page hands the person back to Liquify (the app opens
/// liquify://signed-in, see packaging/android/AndroidManifest.xml), by itself
/// when the browser lets a page do that, else with the button.
#[cfg(target_os = "android")]
const DONE_PAGE: &str = "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
<title>Liquify</title>\
<body style='font-family:sans-serif;background:#111;color:#eee;display:grid;place-items:center;height:90vh;text-align:center'>\
<div><h2>MSG</h2><p><a href='liquify://signed-in' style='display:inline-block;margin-top:12px;padding:14px 26px;border-radius:26px;\
background:#7c8cff;color:#0b0c12;font-weight:700;text-decoration:none'>Open Liquify</a></p></div>\
<script>setTimeout(function(){location.href='liquify://signed-in'},300)</script>";

#[derive(Debug, Clone)]
enum Fail {
    /// Couldn't reach Spotify.
    Offline(#[allow(dead_code)] String),
    /// Spotify still limiting after we waited as long as we're willing to.
    Limited(Duration),
    Other(String),
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Fail::Offline(_) => format!("{UNREACHABLE}. Check your internet connection — Liquify will keep trying."),
            Fail::Limited(d) => format!(
                "Spotify is busy for every app that uses its desktop login. Liquify will load this automatically in {}.",
                webcache::human_wait(*d)
            ),
            Fail::Other(m) => m.clone(),
        }
    }
}

impl Spotify {
    pub fn new() -> Self {
        let cache = WebCache::open(&config::cache_dir().join("webapi.sqlite3"));
        let base = loopback_override("LIQUIFY_SPOTIFY_API").unwrap_or_else(|| API_BASE.to_string());
        let accounts = loopback_override("LIQUIFY_SPOTIFY_ACCOUNTS");
        let token_url = accounts.as_ref().map(|a| format!("{a}/api/token")).unwrap_or_else(|| TOKEN_URL.to_string());
        let mut me = Self::with_all(cache, base, token_url, config::secrets_path());
        if let Some(inner) = Arc::get_mut(&mut me.0) {
            inner.meta = Arc::new(Store::open(&config::cache_dir().join("meta.sqlite3")));
            inner.writes = Writes::new(inner.meta.clone());
        }
        if let Some(a) = accounts {
            *me.auth_url.lock() = format!("{a}/authorize");
        }
        me
    }

    /// Nothing on disk and nowhere to ask.
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        let mut me = Self::with_all(WebCache::in_memory(), "http://127.0.0.1:9/v1".into(), "http://127.0.0.1:9/token".into(), Default::default());
        let inner = Arc::get_mut(&mut me.0).unwrap();
        inner.writes = Writes::new(inner.meta.clone());
        me
    }

    #[cfg(test)]
    fn with_parts(cache: WebCache, base: String) -> Self {
        Self::with_all(cache, base, TOKEN_URL.to_string(), config::secrets_path())
    }

    fn with_all(cache: WebCache, base: String, token_url: String, secrets_file: std::path::PathBuf) -> Self {
        Self(Arc::new(Inner {
            refresh_lock: Mutex::new(()),
            token_url,
            auth_url: parking_lot::Mutex::new(AUTH_URL.to_string()),
            secrets_file,
            http: crate::http_client_builder()
                .user_agent(concat!("Liquify/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(20))
                .pool_max_idle_per_host(2)
                .build()
                .expect("http client"),
            token: Mutex::new(None),
            login_lock: Arc::new(Mutex::new(())),
            cache,
            base,
            gate: Gate {
                cooldown_until: parking_lot::Mutex::new(None),
                strikes: parking_lot::Mutex::new(0),
                slots: tokio::sync::Semaphore::new(MAX_CONCURRENT),
                next_start: Mutex::new(Instant::now()),
                probe: Mutex::new(()),
            },
            inflight: parking_lot::Mutex::new(HashMap::new()),
            net_tx: tokio::sync::watch::channel(NetState::default()).0,
            waiting: AtomicU64::new(0),
            blocked: parking_lot::Mutex::new(HashMap::new()),
            native: tokio::sync::Mutex::new(None),
            native_failed: parking_lot::Mutex::new(None),
            // Tests talk to a mock Web API; the native session is opt-out there.
            native_enabled: std::sync::atomic::AtomicBool::new(!cfg!(test) && std::env::var_os("LIQUIFY_NO_NATIVE").is_none()),
            stand_ins: parking_lot::Mutex::new(HashMap::new()),
            meta: Arc::new(Store::in_memory()),
            writes: Writes::new(Arc::new(Store::in_memory())),
            stats: Stats::default(),
        }))
    }

    /// Live network state (cooldown, waiting requests, offline).
    pub fn net_state(&self) -> tokio::sync::watch::Receiver<NetState> {
        self.net_tx.subscribe()
    }

    /// Authenticated request to `https://api.spotify.com/v1{path}`.
    /// `path` may also be a full `https://api.spotify.com/v1/...` URL
    /// (pagination `next` links).
    ///
    /// GETs are answered, in order of preference, from a fresh cached copy,
    /// from an expired copy (refreshed in the background), from a request
    /// already in flight for the same URL, or from the network through the
    /// global gate.
    /// The account's plan as Spotify says it now ("premium", "free", …):
    /// the native session's (live, and no Web API request, so no rate
    /// limit), else /me from Spotify itself, never the cache (a cached /me
    /// kept saying Free for a while after an upgrade to Premium).
    pub async fn plan_now(&self) -> Result<String> {
        if let Some(b) = self.browse().await
            && let Some(p) = b.product().filter(|p| !p.is_empty())
        {
            return Ok(p);
        }
        let v = self.ask_now("/me").await?;
        v["product"].as_str().filter(|p| !p.is_empty()).map(str::to_string).ok_or_else(|| anyhow!("Spotify didn't say which plan this account has"))
    }

    /// `rel` from Spotify itself. What's saved of it stays until the answer is here: without
    /// a connection that's all there is.
    pub async fn ask_now(&self, rel: &str) -> Result<Value> {
        self.get_shared(webcache::cache_key(rel, None), rel.into(), None, true).await.map_err(|e| anyhow!(e))
    }

    pub(super) fn owner_known(&self) -> bool {
        self.meta.collection("owner-unsure").is_none()
    }

    /// Makes sure that what's stored here (the library, edits not sent yet) is the signed-in
    /// account's: after a sign-in that ended, somebody else's may follow, and nothing of the
    /// first one's may reach it.
    pub async fn check_owner(&self) -> Result<()> {
        if self.owner_known() && self.meta.collection("owner").is_some() {
            return Ok(());
        }
        let me = self.request("GET", "/me", None, None).await?;
        let id = me["id"].as_str().filter(|x| !x.is_empty()).ok_or_else(|| anyhow!("Spotify didn't say whose account this is"))?;
        let was = self.meta.collection("owner").and_then(|(v, _)| v.into_iter().next());
        if was.is_some_and(|(w, _)| !w.eq_ignore_ascii_case(id)) {
            log::info!("another Spotify account signed in: the last one's library and unsent changes are forgotten");
            self.meta.clear();
            self.cache.clear();
        }
        self.meta.put_collection("owner", &[(id.to_string(), 0)]);
        self.meta.forget_collection("owner-unsure");
        Ok(())
    }

    pub async fn request(&self, method: &str, path: &str, query: Option<Vec<(String, String)>>, body: Option<Value>) -> Result<Value> {
        let rel = if let Some(rest) = path.strip_prefix(self.base.as_str()).or_else(|| path.strip_prefix(API_BASE)) {
            rest.to_string()
        } else if path.starts_with('/') && !path.contains("://") && !path.contains("..") {
            path.to_string()
        } else {
            bail!("refusing request outside the Spotify Web API: {path}");
        };
        let method = Method::from_bytes(method.to_ascii_uppercase().as_bytes())?;
        if method != Method::GET {
            let r = self.send(method, rel.clone(), query, body).await.map_err(|f| anyhow!(f.message()));
            if r.is_ok() {
                self.cache.invalidate(&webcache::invalidated_by(&rel));
                if rel.starts_with("/me/library")
                    && let Ok(n) = self.native.try_lock()
                    && let Some(b) = n.as_ref()
                {
                    b.invalidate_collection();
                }
            }
            return r;
        }
        let key = webcache::cache_key(&rel, query.as_deref());
        let ttl = webcache::ttl_for(&rel);
        if let Some(ttl) = ttl
            && let Some((v, age)) = self.cache.get(&key)
        {
            if age < ttl {
                self.stats.cache_fresh.fetch_add(1, Ordering::Relaxed);
                log::debug!("GET {key} → cache");
                return Ok(v);
            }
            if age < MAX_STALE {
                // Stale-while-revalidate: answer now, refresh quietly.
                self.stats.cache_stale.fetch_add(1, Ordering::Relaxed);
                log::debug!("GET {key} → stale cache, revalidating");
                let me = self.clone();
                tokio::spawn(async move {
                    let _ = me.get_shared(key, rel, query, true).await;
                });
                return Ok(v);
            }
        }
        self.get_shared(key, rel, query, ttl.is_some()).await.map_err(|e| anyhow!(e))
    }

    /// One network GET per URL at a time: concurrent callers share it.
    async fn get_shared(&self, key: String, rel: String, query: Option<Vec<(String, String)>>, cache: bool) -> Result<Value, String> {
        let fut = {
            let mut map = self.inflight.lock();
            if let Some(f) = map.get(&key) {
                self.stats.coalesced.fetch_add(1, Ordering::Relaxed);
                log::debug!("GET {key} → joined request in flight");
                f.clone()
            } else {
                let me = self.clone();
                let k = key.clone();
                let f: Pending = async move {
                    let r = me.fetch(rel, query).await;
                    me.inflight.lock().remove(&k);
                    match r {
                        Ok(v) => {
                            if cache {
                                me.cache.put(&k, &v);
                            }
                            Ok(v)
                        }
                        Err(f) => Err(f.message()),
                    }
                }
                .boxed()
                .shared();
                map.insert(key, f.clone());
                f
            }
        };
        fut.await
    }

    /// Like [`Self::request`], but waits at most `budget` for a rate-limit
    /// cooldown before failing with "Spotify is busy".
    pub async fn request_within(&self, budget: Duration, method: &str, path: &str, query: Option<Vec<(String, String)>>, body: Option<Value>) -> Result<Value> {
        WAIT_BUDGET.scope(budget, self.request(method, path, query, body)).await
    }

    /// One GET from the network: the native session when it serves the
    /// path, else the Web API through the gate.
    async fn fetch(&self, rel: String, query: Option<Vec<(String, String)>>) -> Result<Value, Fail> {
        // A session that turns out to have ended (a phone slept, the network changed) is
        // replaced: the Web API's shared limits made a page say "Spotify is busy" for that.
        for _ in 0..2 {
            let Some(b) = self.browse().await else { break };
            match b.get(&rel, query.as_deref()).await {
                Some(Ok(v)) => {
                    self.stats.native.fetch_add(1, Ordering::Relaxed);
                    self.publish(|s| s.offline = false);
                    log::debug!("GET {rel} → native");
                    return Ok(v);
                }
                Some(Err(e)) => {
                    log::info!("GET {rel}: native session failed ({e:#})");
                    if b.is_alive() {
                        break;
                    }
                }
                None => break,
            }
        }
        let r = self.send(Method::GET, rel.clone(), query.clone(), None).await;
        // Busy there: by now the native session may connect again.
        if let Err(Fail::Limited(_)) = &r
            && let Some(b) = self.browse().await
            && let Some(Ok(v)) = b.get(&rel, query.as_deref()).await
        {
            return Ok(v);
        }
        r
    }

    /// Send an edit (non-GET) once, sorting failures into "try again later"
    /// (rate limit, network, server error) and "Spotify said no".
    pub async fn write(&self, method: &str, path: &str, query: Option<Vec<(String, String)>>, body: Option<Value>) -> Result<(), WriteFail> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|e| WriteFail::Definitive(e.to_string()))?;
        let rel = path.to_string();
        match self.send(method, rel.clone(), query, body).await {
            Ok(_) => {
                self.cache.invalidate(&webcache::invalidated_by(&rel));
                Ok(())
            }
            Err(Fail::Limited(d)) => Err(WriteFail::Retry(Some(d + jitter(1000)))),
            Err(Fail::Offline(_)) => Err(WriteFail::Retry(None)),
            Err(Fail::Other(m)) if m.contains("API 5") || m.contains(SIGNED_OUT) || m.contains(ENDED) => Err(WriteFail::Retry(None)),
            Err(Fail::Other(m)) => Err(WriteFail::Definitive(m)),
        }
    }

    /// A like or unlike, the way Spotify's own apps save one (see
    /// `Browse::collection_write`); the Web API without a browse session, for what the
    /// collection doesn't hold, or when that write fails.
    pub async fn library_write(&self, uri: &str, saved: bool) -> Result<(), WriteFail> {
        if let Some(b) = self.browse().await
            && let Some(r) = b.collection_write(uri, saved).await
        {
            match r {
                Ok(()) => {
                    self.cache.invalidate(&webcache::invalidated_by("/me/library"));
                    return Ok(());
                }
                Err(e) => log::info!("Spotify's collection didn't take the change ({e:#}); trying the Web API"),
            }
        }
        self.write(if saved { "PUT" } else { "DELETE" }, "/me/library", Some(vec![("uris".into(), uri.to_string())]), None).await
    }

    /// A playlist edit the way Spotify's own apps send one (`Browse::playlist_add` /
    /// `playlist_remove`): no Web API limits. The Web API without a browse session or when
    /// that fails.
    pub async fn playlist_write(&self, edit: &Edit) -> Result<(), WriteFail> {
        if let Some(b) = self.browse().await {
            let r = match edit {
                Edit::PlaylistAdd { playlist, uris } => Some(b.playlist_add(playlist, uris).await),
                Edit::PlaylistRemove { playlist, uri, .. } => Some(b.playlist_remove(playlist, uri).await),
                Edit::Library { .. } => None,
            };
            match r {
                Some(Ok(())) => return Ok(()),
                Some(Err(e)) => log::info!("Spotify's playlist didn't take the change ({e:#}); trying the Web API"),
                None => {}
            }
        }
        let (method, path, query, body) = edit.request();
        self.write(method, &path, query, body).await
    }

    /// An edit reached Spotify: forget what it made stale.
    pub async fn edited(&self, playlist: Option<&str>, library: bool) {
        if let Some(id) = playlist {
            self.meta.forget_playlist(id);
            self.cache.invalidate(&webcache::invalidated_by(&format!("/playlists/{id}")));
        }
        if library {
            self.cache.invalidate(&webcache::invalidated_by("/me/library"));
        }
        if let Some(b) = self.native.lock().await.as_ref() {
            if let Some(id) = playlist {
                b.invalidate_playlist(id);
            }
            if library {
                b.invalidate_collection();
            }
        }
    }

    fn publish(&self, f: impl FnOnce(&mut NetState)) {
        self.net_tx.send_if_modified(|s| {
            let before = s.clone();
            f(s);
            *s != before
        });
    }

    /// Wait until the gate lets a request start. Every wait (cooldown,
    /// pacing, probe, slot) is followed by a fresh cooldown check, so a 429
    /// that lands meanwhile stops everyone queued behind it.
    async fn admit(&self) -> Result<Ticket<'_>, Fail> {
        let started = Instant::now();
        let cooling = || self.gate.cooldown_until.lock().is_some_and(|t| t > Instant::now());
        loop {
            self.wait_cooldown(started).await?;
            // Pacing: reserve the next start slot.
            let wait = {
                let mut next = self.gate.next_start.lock().await;
                let now = Instant::now();
                let start = (*next).max(now);
                *next = start + MIN_SPACING;
                start - now
            };
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            if cooling() {
                continue;
            }
            let probe = if *self.gate.strikes.lock() > 0 {
                // Recovering from a 429: one request at a time.
                let g = self.gate.probe.lock().await;
                if cooling() {
                    continue; // the previous probe failed: wait again
                }
                if *self.gate.strikes.lock() == 0 { None } else { Some(g) }
            } else {
                None
            };
            let slot = self.gate.slots.acquire().await.map_err(|e| Fail::Other(e.to_string()))?;
            if cooling() {
                continue;
            }
            return Ok(Ticket { _slot: slot, _probe: probe });
        }
    }

    async fn wait_cooldown(&self, started: Instant) -> Result<(), Fail> {
        loop {
            let until = *self.gate.cooldown_until.lock();
            match until {
                Some(t) if t > Instant::now() => {
                    let left = t - Instant::now();
                    if started.elapsed() + left > wait_budget() {
                        return Err(Fail::Limited(left));
                    }
                    let n = self.waiting.fetch_add(1, Ordering::Relaxed) + 1;
                    self.publish(|s| s.waiting = n as usize);
                    tokio::time::sleep(left + jitter(400)).await;
                    let n = self.waiting.fetch_sub(1, Ordering::Relaxed) - 1;
                    self.publish(|s| s.waiting = n as usize);
                }
                _ => return Ok(()),
            }
        }
    }

    fn start_cooldown(&self, retry_after: Option<u64>) -> Duration {
        let strikes = {
            let mut s = self.gate.strikes.lock();
            *s += 1;
            *s
        };
        let d = cooldown_for(retry_after, strikes - 1);
        let until = Instant::now() + d;
        {
            let mut c = self.gate.cooldown_until.lock();
            *c = Some(c.map_or(until, |t| t.max(until)));
        }
        let until = *self.gate.cooldown_until.lock();
        self.publish(|s| s.cooldown_until = until);
        self.stats.rate_limited.fetch_add(1, Ordering::Relaxed);
        d
    }

    fn mark_ok(&self) {
        *self.gate.strikes.lock() = 0;
        let expired = self.gate.cooldown_until.lock().is_some_and(|t| t <= Instant::now());
        if expired {
            *self.gate.cooldown_until.lock() = None;
        }
        self.publish(|s| {
            s.offline = false;
            if expired {
                s.cooldown_until = None;
            }
        });
    }

    /// Send through the gate, handling 401 (refresh once), 429 (cooldown,
    /// then wait and retry within the wait budget) and 5xx (two retries).
    /// No token: only final when the sign-in is gone. Otherwise it's the connection, and an
    /// edit made meanwhile waits instead of being dropped.
    fn token_fail(&self, e: anyhow::Error) -> Fail {
        if !self.has_refresh_token() {
            return Fail::Other(e.to_string());
        }
        if e.to_string().starts_with(UNREACHABLE) {
            self.publish(|s| s.offline = true);
        }
        Fail::Offline(e.to_string())
    }

    async fn send(&self, method: Method, rel: String, query: Option<Vec<(String, String)>>, body: Option<Value>) -> Result<Value, Fail> {
        let url = format!("{}{rel}", self.base);
        let is_get = method == Method::GET;
        let mut tried_refresh = false;
        let mut server_errors = 0u32;
        loop {
            let family = endpoint_family(&rel);
            if let Some(until) = self.blocked.lock().get(&family).copied().filter(|t| *t > Instant::now()) {
                return Err(Fail::Limited(until - Instant::now()));
            }
            let permit = self.admit().await?;
            let token = self.access_token(false).await.map_err(|e| self.token_fail(e))?;
            let mut req = self.http.request(method.clone(), &url).bearer_auth(&token);
            if let Some(q) = &query {
                req = req.query(q);
            }
            if let Some(b) = &body {
                req = req.json(b);
            } else if !is_get {
                req = req.header("Content-Length", "0");
            }
            self.stats.network.fetch_add(1, Ordering::Relaxed);
            // Everything normally goes through Spotify's own protocols (the browse session);
            // a Web API call is a fallback, and the per-app limits live here: each is logged.
            log::info!("Web API {method} {}", rel.split('?').next().unwrap_or(&rel));
            let resp = req.send().await;
            if resp.is_ok() {
                self.publish(|s| s.offline = false); // (whatever it says, it was reached)
            }
            // Arm the cooldown before releasing the probe so waiters see it.
            if let Ok(r) = &resp
                && r.status() == StatusCode::TOO_MANY_REQUESTS
            {
                let ra = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
                if let Some(secs) = ra.filter(|s| Duration::from_secs(*s) > LONG_RETRY) {
                    // Not a busy moment but a closed endpoint: block just this
                    // kind of request and keep everything else going.
                    let d = Duration::from_secs(secs).min(MAX_ENDPOINT_BLOCK);
                    self.blocked.lock().insert(family.clone(), Instant::now() + d);
                    self.stats.rate_limited.fetch_add(1, Ordering::Relaxed);
                    log::info!("{method} {rel} → 429 (Retry-After {secs}); pausing only {family} for {d:?}");
                    return Err(Fail::Limited(d));
                }
                let d = self.start_cooldown(ra);
                log::info!("{method} {rel} → 429 (Retry-After {ra:?}); pausing all requests for {d:?}");
                drop(permit);
                continue; // admit() waits out the cooldown, or gives up past the budget
            }
            drop(permit);
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    log::info!("{method} {rel} → network error: {e}");
                    self.publish(|s| s.offline = true);
                    return Err(Fail::Offline(e.to_string()));
                }
            };
            let status = resp.status();
            log::debug!("{method} {rel} → {}", status.as_u16());
            if status == StatusCode::UNAUTHORIZED && !tried_refresh {
                tried_refresh = true;
                self.access_token(true).await.map_err(|e| self.token_fail(e))?;
                continue;
            }
            if status.is_server_error() && server_errors < 2 {
                server_errors += 1;
                tokio::time::sleep(Duration::from_millis(800 << server_errors) + jitter(500)).await;
                continue;
            }
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let msg = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                    .unwrap_or_else(|| text.chars().take(200).collect());
                return Err(Fail::Other(format!("Spotify API {} {}: {}", status.as_u16(), rel.split('?').next().unwrap_or(""), msg)));
            }
            self.mark_ok();
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)));
        }
    }
}

impl Inner {
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// The native browse session, connecting it on first use. `None` while
    /// logged out, disabled, or shortly after a failed connection attempt.
    pub async fn browse(&self) -> Option<Arc<Browse>> {
        if !self.native_enabled.load(Ordering::Relaxed) {
            return None;
        }
        let mut slot = self.native.lock().await;
        if let Some(b) = slot.as_ref() {
            if b.is_alive() {
                return Some(b.clone());
            }
            log::info!("browse session ended; reconnecting");
            slot.take();
        }
        if self.native_failed.lock().is_some_and(|(at, n)| at.elapsed() < native_retry(n)) {
            return None;
        }
        let dir = config::librespot_dir();
        let stored = dir.join("credentials.json").exists();
        if !stored && !self.has_refresh_token() {
            return None;
        }
        let token = if stored { None } else { self.access_token(false).await.ok() };
        let mut result = Browse::connect(&dir, token, Some(self.meta.clone()), session_config(true)).await;
        // Saved credentials Spotify refuses (see config::credentials_refused): the
        // account's token signs the session in, which saves fresh ones.
        if stored
            && result.as_ref().is_err_and(|e| config::credentials_refused(&format!("{e:#}")))
            && let Ok(t) = self.access_token(false).await
        {
            log::info!("Spotify refused the saved login; signing in with the account's token");
            let _ = std::fs::remove_file(dir.join("credentials.json"));
            result = Browse::connect(&dir, Some(t), Some(self.meta.clone()), session_config(true)).await;
        }
        match result {
            Ok(b) => {
                *self.native_failed.lock() = None;
                let b = Arc::new(b);
                *slot = Some(b.clone());
                Some(b)
            }
            Err(e) => {
                log::info!("native session unavailable ({e:#}); using the Web API");
                let mut failed = self.native_failed.lock();
                *failed = Some((Instant::now(), failed.map_or(0, |(_, n)| n) + 1));
                None
            }
        }
    }

    /// Another release of the song `uri`, which Spotify keeps from this account's country,
    /// that plays here (see `native::Browse::stand_in`; `extra`: search results to try too).
    /// Remembered for the run, found or not.
    pub async fn stand_in(&self, uri: &str, extra: &[String]) -> Result<Option<String>> {
        if let Some(hit) = self.stand_ins.lock().get(uri).cloned() {
            return Ok(hit);
        }
        let b = self.browse().await.ok_or_else(|| anyhow!("Spotify's catalogue can't be reached right now"))?;
        let found = b.stand_in(uri, extra).await?;
        self.stand_ins.lock().insert(uri.to_string(), found.clone());
        Ok(found)
    }

    /// [`Spotify::stand_in`] among search results `cands` only (not remembered).
    pub async fn stand_in_among(&self, uri: &str, cands: &[String]) -> Result<Option<String>> {
        let b = self.browse().await.ok_or_else(|| anyhow!("Spotify's catalogue can't be reached right now"))?;
        b.stand_in_among(uri, cands).await
    }

    /// Close the native session (logout, or a different account logged in).
    pub async fn reset_browse(&self) {
        if let Some(b) = self.native.lock().await.take() {
            b.shutdown();
        }
        *self.native_failed.lock() = None;
    }

    pub fn has_refresh_token(&self) -> bool {
        config::load_secrets_at(&self.secrets_file).refresh_token.is_some()
    }

    /// The saved login stopped working: forget it, keep everything cached.
    async fn expire(&self) {
        // (The next sign-in may be another account's.)
        self.meta.put_collection("owner-unsure", &[]);
        self.cache.forget(&webcache::cache_key("/me", None));
        *self.token.lock().await = None;
        let mut s = config::load_secrets_at(&self.secrets_file);
        s.refresh_token = None;
        let _ = config::save_secrets_at(&self.secrets_file, &s);
        self.net_tx.send_if_modified(|n| !std::mem::replace(&mut n.signed_out, true));
    }

    pub async fn logout(&self) -> Result<()> {
        self.reset_browse().await;
        self.meta.clear();
        *self.token.lock().await = None;
        self.cache.clear();
        let mut s = config::load_secrets_at(&self.secrets_file);
        s.refresh_token = None;
        config::save_secrets_at(&self.secrets_file, &s)
    }

    /// Turn transport errors into something a person can act on.
    fn friendly(e: reqwest::Error) -> anyhow::Error {
        if e.is_connect() || e.is_timeout() || e.is_request() {
            anyhow!("{UNREACHABLE}. Check your internet connection and try again.")
        } else {
            anyhow!("Network error talking to Spotify: {e}")
        }
    }

    /// Full interactive login in the browser: opens Spotify's login page,
    /// waits for the loopback redirect (max 5 minutes), exchanges the code,
    /// stores the refresh token and returns a fresh access token.
    pub async fn login(&self, open_url: impl FnOnce(&str)) -> Result<String> {
        let pending = self.begin_login().await?;
        open_url(pending.url());
        self.finish_login(pending, std::future::pending()).await
    }

    /// First half of a login: listens on the loopback redirect and makes
    /// the authorisation address to show (see [`PendingLogin::url`]).
    pub async fn begin_login(&self) -> Result<PendingLogin> {
        let guard = self.login_lock.clone().lock_owned().await;
        let listener = bind_redirect().await?;
        let (verifier, challenge) = pkce_pair();
        let state = random_state();
        let redirect = redirect_uri();
        let mut url = url::Url::parse(&self.auth_url.lock().clone())?;
        url.query_pairs_mut()
            .append_pair("client_id", CLIENT_ID)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("state", &state)
            .append_pair("scope", &SCOPES.join(" "));
        Ok(PendingLogin { url: url.into(), listener, verifier, state, _guard: guard })
    }

    /// Second half: waits for Spotify's redirect (5 minutes at most), or
    /// until `cancelled` ends with the reason, exchanges the code, stores
    /// the refresh token and returns a fresh access token.
    pub async fn finish_login(&self, pending: PendingLogin, cancelled: impl std::future::Future<Output = String>) -> Result<String> {
        let PendingLogin { listener, verifier, state, _guard, .. } = pending;
        let redirect = redirect_uri();
        // Ten minutes: a sign-in by email waits for a code from the mailbox.
        let wait = tokio::time::timeout(Duration::from_secs(600), async {
            loop {
                let (mut sock, _) = listener.accept().await?;
                // Up to its blank line. (Browsers open connections ahead and say nothing on
                // them: not waited for.)
                let mut buf = Vec::new();
                let whole = async { while !buf.ends_with(b"\r\n\r\n") && buf.len() < 65536 && sock.read_buf(&mut buf).await.is_ok_and(|n| n > 0) {} };
                let _ = tokio::time::timeout(Duration::from_secs(2), whole).await;
                let req = String::from_utf8_lossy(&buf).to_string();
                let Some(q) = parse_callback(&req) else {
                    let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
                    continue;
                };
                let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
                if get("state").as_deref() != Some(state.as_str()) {
                    // Another sign-in's answer (a second tab, an earlier
                    // attempt): never this one's, and not the end of it
                    // either. Say so and keep waiting.
                    let body = DONE_PAGE.replace("MSG", "This Spotify page belonged to an earlier sign-in");
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    log::info!("ignored a sign-in answer for another sign-in");
                    continue;
                }
                let (msg, result) = if let Some(err) = get("error") {
                    ("Login was cancelled or denied", Err(anyhow!("Spotify returned: {err}")))
                } else if let Some(code) = get("code") {
                    ("Signed in to Liquify", Ok(code))
                } else {
                    ("Login failed", Err(anyhow!("no code in callback")))
                };
                let body = DONE_PAGE.replace("MSG", msg);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                return result;
            }
        });
        let code = tokio::select! {
            r = wait => {
                let code = r.map_err(|_| anyhow!("Spotify's sign-in timed out; try again"))??;
                log::info!("sign-in: Spotify answered; exchanging the code");
                code
            }
            why = cancelled => bail!("{why}"),
        };

        // The code is good for minutes: a dropped connection or a hiccup at Spotify's end
        // is tried again rather than losing the whole sign-in.
        let mut tries = 0u64;
        let resp = loop {
            let sent = self
                .http
                .post(&self.token_url)
                .form(&[
                    ("grant_type", "authorization_code"),
                    ("code", code.as_str()),
                    ("redirect_uri", redirect.as_str()),
                    ("client_id", CLIENT_ID),
                    ("code_verifier", verifier.as_str()),
                ])
                .send()
                .await;
            match sent {
                Ok(r) if (r.status().is_server_error() || r.status() == StatusCode::TOO_MANY_REQUESTS) && tries < 2 => {
                    log::warn!("sign-in: Spotify answered {} to the code exchange; trying again", r.status());
                }
                Ok(r) => break r,
                Err(e) if tries < 2 && (e.is_connect() || e.is_timeout() || e.is_request()) => {
                    log::warn!("sign-in: the code exchange didn't reach Spotify ({e}); trying again");
                }
                Err(e) => return Err(Self::friendly(e)),
            }
            tries += 1;
            tokio::time::sleep(Duration::from_millis(900 * tries)).await;
        };
        if resp.status() == StatusCode::BAD_REQUEST {
            let body = resp.text().await.unwrap_or_default();
            log::warn!("sign-in: Spotify refused the code: {}", body.chars().take(200).collect::<String>());
            bail!("Spotify's sign-in ran out before Liquify could finish it. Please sign in again.");
        }
        self.store_token_response(resp).await?;
        log::info!("sign-in: signed in (token stored)");
        self.net_tx.send_if_modified(|n| std::mem::replace(&mut n.signed_out, false));
        // A new login may be a different account: the next request opens a
        // fresh native session.
        self.reset_browse().await;
        self.access_token(false).await
    }

    async fn store_token_response(&self, resp: reqwest::Response) -> Result<()> {
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            // Token endpoint errors never echo secrets, but keep them short.
            bail!("token endpoint returned {status}: {}", body.chars().take(200).collect::<String>());
        }
        let t: TokenResponse = resp.json().await?;
        if let Some(rt) = t.refresh_token {
            let mut s = config::load_secrets_at(&self.secrets_file);
            s.refresh_token = Some(rt);
            config::save_secrets_at(&self.secrets_file, &s)?;
        }
        *self.token.lock().await = Some(AccessToken {
            value: t.access_token,
            expires_at: Instant::now() + Duration::from_secs(t.expires_in.saturating_sub(60)),
        });
        Ok(())
    }

    async fn refresh(&self) -> Result<()> {
        let mut attempts = 0;
        let mut hiccups = 0u64;
        loop {
            let rt = config::load_secrets_at(&self.secrets_file).refresh_token.ok_or_else(|| anyhow!(SIGNED_OUT))?;
            let sent = self
                .http
                .post(&self.token_url)
                .form(&[("grant_type", "refresh_token"), ("refresh_token", rt.as_str()), ("client_id", CLIENT_ID)])
                .send()
                .await;
            // A network blip or a busy moment at Spotify's end: once more, shortly (the
            // phone's network often wakes a moment after Liquify does).
            let retry = match &sent {
                Ok(r) => r.status().is_server_error() || r.status() == StatusCode::TOO_MANY_REQUESTS,
                Err(e) => e.is_connect() || e.is_timeout() || e.is_request(),
            };
            // (Known to be offline, it isn't: everyone behind this one would wait for it.)
            if retry && hiccups < 2 && !self.net_tx.borrow().offline {
                hiccups += 1;
                log::info!("refreshing the sign-in: {}; trying again", sent.as_ref().map(|r| r.status().to_string()).unwrap_or_else(|e| e.to_string()));
                tokio::time::sleep(Duration::from_millis(1200 * hiccups)).await;
                continue;
            }
            let resp = sent.map_err(Self::friendly)?;
            self.net_tx.send_if_modified(|n| std::mem::replace(&mut n.offline, false));
            if resp.status() == StatusCode::BAD_REQUEST {
                // invalid_grant. If another Liquify process rotated the token
                // meanwhile, the file now holds a newer one: use that.
                let now = config::load_secrets_at(&self.secrets_file).refresh_token;
                if attempts == 0 && now.as_deref().is_some_and(|n| n != rt) {
                    attempts += 1;
                    continue;
                }
                // The login ended (not the person logging out): cached
                // playlists and the library stay; the UI signs in again.
                self.expire().await;
                bail!(ENDED);
            }
            if config::load_secrets_at(&self.secrets_file).refresh_token.is_none() {
                bail!(SIGNED_OUT); // signed out meanwhile
            }
            return self.store_token_response(resp).await;
        }
    }

    pub async fn access_token(&self, force_refresh: bool) -> Result<String> {
        let seen = {
            let tok = self.token.lock().await;
            if let Some(t) = tok.as_ref()
                && !force_refresh
                && Instant::now() < t.expires_at
            {
                return Ok(t.value.clone());
            }
            tok.as_ref().map(|t| t.value.clone())
        };
        let _one_at_a_time = self.refresh_lock.lock().await;
        {
            // Someone refreshed while we waited for the lock: use theirs.
            let tok = self.token.lock().await;
            if let Some(t) = tok.as_ref()
                && Instant::now() < t.expires_at
                && (!force_refresh || Some(&t.value) != seen.as_ref())
            {
                return Ok(t.value.clone());
            }
        }
        self.refresh().await?;
        Ok(self.token.lock().await.as_ref().map(|t| t.value.clone()).unwrap_or_default())
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Spotify instance pointed at a scripted local server, with a token injected.
    /// Each script entry: (status, body, retry-after, delay ms).
    async fn test_client(script: Vec<(u16, &'static str, Option<u64>, u64)>) -> (Spotify, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            let script = Arc::new(script);
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let n = h.fetch_add(1, Ordering::SeqCst);
                let (status, body, retry, delay) = script[n.min(script.len() - 1)];
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    let extra = retry.map(|r| format!("Retry-After: {r}\r\n")).unwrap_or_default();
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let s = Spotify::with_parts(WebCache::in_memory(), format!("http://127.0.0.1:{port}/v1"));
        *s.token.lock().await = Some(AccessToken { value: "t".into(), expires_at: Instant::now() + Duration::from_secs(3600) });
        (s, hits)
    }

    #[tokio::test]
    async fn fresh_cache_skips_the_network() {
        let (s, hits) = test_client(vec![(200, r#"{"id":"a"}"#, None, 0)]).await;
        assert_eq!(s.request("GET", "/albums/a", None, None).await.unwrap()["id"], "a");
        assert_eq!(s.request("GET", "/albums/a", None, None).await.unwrap()["id"], "a");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_identical_requests_share_one_network_call() {
        let (s, hits) = test_client(vec![(200, r#"{"id":"p"}"#, None, 300)]).await;
        let futs: Vec<_> = (0..8).map(|_| s.request("GET", "/playlists/p", None, None)).collect();
        let res = futures_util::future::join_all(futs).await;
        assert!(res.iter().all(|r| r.as_ref().unwrap()["id"] == "p"));
        assert_eq!(hits.load(Ordering::SeqCst), 1, "8 callers, 1 request");
        assert_eq!(s.stats.coalesced.load(Ordering::Relaxed), 7);
    }

    #[tokio::test]
    async fn rate_limit_pauses_everything_then_recovers_without_retry_button() {
        // First answer: 429 with Retry-After 1; afterwards 200.
        let (s, hits) = test_client(vec![(429, "{}", Some(1), 0), (200, r#"{"ok":1}"#, None, 0)]).await;
        let mut net = s.net_state();
        let t0 = Instant::now();
        let a = s.request("GET", "/me/top/artists", None, None);
        let b = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            s.request("GET", "/me/top/tracks", None, None).await
        };
        let (a, b) = tokio::join!(a, b);
        assert_eq!(a.unwrap()["ok"], 1);
        assert_eq!(b.unwrap()["ok"], 1);
        assert!(t0.elapsed() >= Duration::from_millis(1000), "waited out Retry-After");
        // Exactly one 429, then one request each — nothing sent during the cooldown.
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(s.stats.rate_limited.load(Ordering::Relaxed), 1);
        assert!(net.has_changed().unwrap());
        assert!(net.borrow_and_update().cooldown_until.is_none(), "status cleared after recovery");
    }

    #[tokio::test]
    async fn long_cooldown_serves_saved_copy_and_sends_nothing() {
        let (s, hits) = test_client(vec![(429, "{}", Some(600), 0)]).await;
        s.cache.put("/me/player/recently-played", &serde_json::json!({"items": [1]}));
        s.cache.with_conn(|c| c.execute("UPDATE responses SET fetched_at = 0", []).unwrap());
        // Stale copy (older than MAX_STALE here, so it isn't served) -> network -> 429 -> gives up.
        let e = s.request("GET", "/search", Some(vec![("q".into(), "x".into())]), None).await.unwrap_err().to_string();
        assert!(e.contains("automatically"), "{e}");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // During the cooldown nothing else is sent.
        let _ = s.request("GET", "/albums/b", None, None).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1, "no requests during cooldown");
    }

    #[tokio::test]
    async fn queued_edits_wait_out_limits_and_report_rejections() {
        use crate::core::writes::{Edit, Outcome};
        let (s, hits) = test_client(vec![(429, "{}", Some(1), 0), (200, "", None, 0), (403, r#"{"error":{"message":"not allowed"}}"#, None, 0)]).await;
        let mut out = s.writes.outcomes();
        tokio::spawn(s.writes.clone().run(s.clone()));
        let a = Edit::Library { uri: "spotify:track:a".into(), saved: true };
        s.writes.enqueue(a.clone());
        // Rate-limited first: delivered after the Retry-After, nothing lost.
        let o = tokio::time::timeout(Duration::from_secs(10), out.recv()).await.unwrap().unwrap();
        assert_eq!(o, Outcome::Done(a));
        let b = Edit::Library { uri: "spotify:track:b".into(), saved: true };
        s.writes.enqueue(b.clone());
        match tokio::time::timeout(Duration::from_secs(10), out.recv()).await.unwrap().unwrap() {
            Outcome::Rejected(e, msg) => {
                assert_eq!(e, b);
                assert!(msg.contains("not allowed"), "{msg}");
            }
            o => panic!("expected a rejection, got {o:?}"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(*s.writes.pending().borrow(), 0);
    }

    #[tokio::test]
    async fn interactive_requests_fail_fast_during_a_long_cooldown() {
        let (s, hits) = test_client(vec![(429, "{}", Some(60), 0)]).await;
        let t0 = Instant::now();
        let e = s.request_within(Duration::from_secs(2), "GET", "/search", Some(vec![("q".into(), "x".into())]), None).await.unwrap_err().to_string();
        assert!(e.contains("automatically"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(1), "gave up at once instead of waiting 60 s");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn day_long_retry_after_blocks_only_that_endpoint() {
        // Seen live: `Retry-After: 86400` on one endpoint while others worked.
        let (s, hits) = test_client(vec![(429, "{}", Some(86400), 0), (200, r#"{"id":"x"}"#, None, 0)]).await;
        let t0 = Instant::now();
        let e = s.request("GET", "/me/top/artists", None, None).await.unwrap_err().to_string();
        assert!(e.contains("automatically"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(2), "failed fast instead of waiting a day");
        // Everything else keeps working at once…
        assert_eq!(s.request("GET", "/albums/x", None, None).await.unwrap()["id"], "x");
        assert!(s.net_state().borrow().cooldown_until.is_none(), "no global busy state");
        // …and the closed endpoint family sends nothing until its block ends.
        assert!(s.request("GET", "/me/top/tracks", None, None).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn while_blocked_each_cooldown_costs_exactly_one_request() {
        // Spotify keeps answering 429 (Retry-After 2). Six different requests wait.
        let (s, hits) = test_client(vec![(429, "{}", Some(2), 0)]).await;
        let paths: Vec<String> = (0..6).map(|i| format!("/albums/z{i}")).collect();
        let all = futures_util::future::join_all(paths.iter().map(|p| s.request("GET", p, None, None)));
        let _ = tokio::time::timeout(Duration::from_millis(6500), all).await;
        let n = hits.load(Ordering::SeqCst);
        // At most 2 before the first 429 lands, then one probe per 2-3.5 s
        // cooldown (≤ 3 in 6.5 s). Without probing it would be 6 per cycle.
        assert!((2..=5).contains(&n), "sent {n} requests");
    }

    #[tokio::test]
    async fn expired_copy_is_served_instantly_and_refreshed_in_background() {
        let (s, hits) = test_client(vec![(200, r#"{"v":"new"}"#, None, 0)]).await;
        s.cache.put("/me/top/artists", &serde_json::json!({"v": "old"}));
        s.cache.with_conn(|c| c.execute("UPDATE responses SET fetched_at = strftime('%s','now') - 100000", []).unwrap());
        let v = s.request("GET", "/me/top/artists", None, None).await.unwrap();
        assert_eq!(v["v"], "old", "no waiting for the network");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 1, "revalidated once");
        assert_eq!(s.request("GET", "/me/top/artists", None, None).await.unwrap()["v"], "new");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn requests_are_paced_and_capped() {
        let (s, hits) = test_client(vec![(200, "{}", None, 0)]).await;
        let t0 = Instant::now();
        let paths: Vec<String> = (0..5).map(|i| format!("/albums/x{i}")).collect();
        let futs: Vec<_> = paths.iter().map(|p| s.request("GET", p, None, None)).collect();
        futures_util::future::join_all(futs).await;
        assert_eq!(hits.load(Ordering::SeqCst), 5);
        assert!(t0.elapsed() >= MIN_SPACING * 4, "starts spaced by {MIN_SPACING:?}");
    }

    #[tokio::test]
    async fn writes_go_through_and_invalidate() {
        let (s, hits) = test_client(vec![(200, r#"{"items":[]}"#, None, 0), (200, "", None, 0), (200, r#"{"items":[1]}"#, None, 0)]).await;
        s.request("GET", "/me/tracks", None, None).await.unwrap();
        s.request("PUT", "/me/library", Some(vec![("uris".into(), "spotify:track:x".into())]), None).await.unwrap();
        let v = s.request("GET", "/me/tracks", None, None).await.unwrap();
        assert_eq!(v["items"][0], 1, "saved list refetched after a save");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    /// Token endpoint that rotates refresh tokens and rejects reused ones.
    async fn token_server() -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let current = Arc::new(parking_lot::Mutex::new("rt0".to_string()));
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let n = h.fetch_add(1, Ordering::SeqCst);
                let current = current.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let len = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..len]).to_string();
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let presented = req.split("&refresh_token=").nth(1).unwrap_or("").split('&').next().unwrap_or("").to_string();
                    let (status, body) = {
                        let mut cur = current.lock();
                        if presented == *cur {
                            *cur = format!("rt{}", n + 1);
                            (200, format!(r#"{{"access_token":"at{n}","expires_in":3600,"refresh_token":"{}"}}"#, *cur))
                        } else {
                            (400, r#"{"error":"invalid_grant"}"#.to_string())
                        }
                    };
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://127.0.0.1:{port}/api/token"), hits)
    }

    #[tokio::test]
    async fn concurrent_token_requests_refresh_once_and_stay_logged_in() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        config::save_secrets_at(&secrets, &config::Secrets { refresh_token: Some("rt0".into()) }).unwrap();
        let (url, hits) = token_server().await;
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), url, secrets.clone());
        let all = futures_util::future::join_all((0..6).map(|_| s.access_token(false))).await;
        assert!(all.iter().all(|r| r.as_ref().is_ok_and(|t| t == "at0")), "{all:?}");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "one refresh for six callers");
        assert_eq!(config::load_secrets_at(&secrets).refresh_token.as_deref(), Some("rt1"), "rotated token saved, not wiped");
    }

    #[tokio::test]
    async fn an_edit_made_offline_waits_when_the_token_ran_out() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        config::save_secrets_at(&secrets, &config::Secrets { refresh_token: Some("rt".into()) }).unwrap();
        // Nothing listens on port 9: no connection.
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), "http://127.0.0.1:9/token".into(), secrets.clone());
        assert_eq!(s.write("PUT", "/me/library", None, None).await, Err(WriteFail::Retry(None)));
        assert!(s.net_state().borrow().offline, "said, and looked for again");
        // The plan is asked for at every start: the account saved here outlives a start offline.
        s.cache.put(&webcache::cache_key("/me", None), &serde_json::json!({"id": "ana"}));
        let asked = Instant::now();
        assert!(s.plan_now().await.is_err());
        assert!(asked.elapsed() < Duration::from_secs(1), "known to be offline: no second and third try");
        assert_eq!(s.request("GET", "/me", None, None).await.unwrap()["id"], "ana");
        config::save_secrets_at(&secrets, &config::Secrets::default()).unwrap();
        assert_eq!(s.write("PUT", "/me/library", None, None).await, Err(WriteFail::Retry(None)), "signed out: kept for the next sign-in");
    }

    #[tokio::test]
    async fn unsent_likes_wait_for_their_own_account_only() {
        use crate::core::writes::Edit;
        for (me, left) in [(r#"{"id":"Ana"}"#, 1), (r#"{"id":"bo"}"#, 0)] {
            let dir = tempfile::tempdir().unwrap();
            let (mut s, _) = test_client(vec![(200, me, None, 0)]).await;
            Arc::get_mut(&mut s.0).unwrap().secrets_file = dir.path().join("secrets.json");
            s.meta.put_collection("owner", &[("ana".into(), 0)]);
            s.meta.push_edit(&Edit::Library { uri: "spotify:track:a".into(), saved: true });
            assert!(s.owner_known(), "likes don't wait for a look at the account while signed in");
            // (Signed in again, with a new token.)
            let token = s.token.lock().await.take();
            s.expire().await;
            *s.token.lock().await = token;
            assert!(!s.owner_known());
            s.check_owner().await.unwrap();
            assert_eq!(s.meta.pending_edits::<Edit>().len(), left, "{me}");
            assert!(s.owner_known());
            assert!(s.meta.collection("owner").unwrap().0[0].0.eq_ignore_ascii_case(if left == 1 { "ana" } else { "bo" }));
        }
    }

    #[tokio::test]
    async fn token_rotated_by_another_process_is_picked_up() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        config::save_secrets_at(&secrets, &config::Secrets { refresh_token: Some("stale".into()) }).unwrap();
        let (url, _hits) = token_server().await;
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), url, secrets.clone());
        // Another process writes the current token while our stale refresh is in flight.
        let writer = {
            let secrets = secrets.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                config::save_secrets_at(&secrets, &config::Secrets { refresh_token: Some("rt0".into()) }).unwrap();
            }
        };
        let (tok, _) = tokio::join!(s.access_token(false), writer);
        assert!(tok.is_ok(), "{tok:?}");
        assert!(config::load_secrets_at(&secrets).refresh_token.is_some(), "still logged in");
    }

    #[test]
    fn endpoint_families() {
        assert_eq!(endpoint_family("/me/top/artists?limit=1"), "/me/top");
        assert_eq!(endpoint_family("/me/player/recently-played"), "/me/player");
        assert_eq!(endpoint_family("/me"), "/me");
        assert_eq!(endpoint_family("/albums/abc"), "/albums");
        assert_eq!(endpoint_family("/search?q=x"), "/search");
    }

    #[test]
    fn cooldown_respects_retry_after_and_backs_off() {
        let d = cooldown_for(Some(42), 0);
        assert!(d >= Duration::from_secs(42) && d <= Duration::from_millis(43_500));
        assert!(cooldown_for(None, 0) >= Duration::from_secs(2));
        assert!(cooldown_for(None, 3) >= Duration::from_secs(16));
        assert!(cooldown_for(None, 20) <= Duration::from_millis(121_500), "capped");
    }

    #[test]
    fn endpoint_overrides_are_loopback_only() {
        // SAFETY: test-local variable names, not read by other tests.
        unsafe {
            std::env::set_var("LIQUIFY_TEST_OVR_A", "http://127.0.0.1:9/v1/");
            std::env::set_var("LIQUIFY_TEST_OVR_B", "https://evil.example/v1");
        }
        assert_eq!(loopback_override("LIQUIFY_TEST_OVR_A").as_deref(), Some("http://127.0.0.1:9/v1"));
        assert_eq!(loopback_override("LIQUIFY_TEST_OVR_B"), None);
        assert_eq!(loopback_override("LIQUIFY_TEST_OVR_UNSET"), None);
    }

    #[test]
    fn pkce_challenge_matches_rfc7636_shape() {
        let (v, c) = pkce_pair();
        assert!(v.len() >= 43 && v.len() <= 128);
        assert_eq!(c, b64url(&Sha256::digest(v.as_bytes())));
        assert!(!c.contains('=') && !c.contains('+') && !c.contains('/'));
    }

    #[test]
    fn rfc7636_appendix_b_vector() {
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(b64url(&Sha256::digest(v.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    /// Tests that sign in listen on the one loopback port: one at a time.
    static REDIRECT_PORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A token endpoint answering `script` in turn (status, body), then 200s; counts hits.
    async fn scripted_token_endpoint(script: Vec<(u16, &'static str)>) -> (String, Arc<AtomicUsize>) {
        let tl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tl.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = tl.accept().await else { return };
                let n = h.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let (status, body) = script.get(n).copied().unwrap_or((200, r#"{"access_token":"at","expires_in":3600,"refresh_token":"rt"}"#));
                let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://127.0.0.1:{port}/api/token"), hits)
    }

    /// Spotify's answer to a sign-in, as the browser brings it to the loopback listener.
    async fn answer_sign_in(url: String) {
        let state = url::Url::parse(&url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", REDIRECT_PORT)).await.unwrap();
        // (In pieces, as a network may bring it.)
        for piece in ["GET /login?code=c&st", &format!("ate={state} HTTP/1.1\r\nHo"), "st: x\r\n\r\n"] {
            sock.write_all(piece.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let mut out = String::new();
        sock.read_to_string(&mut out).await.unwrap();
    }

    #[tokio::test]
    async fn a_busy_moment_at_spotify_doesnt_lose_the_sign_in() {
        let _port = REDIRECT_PORT_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        let (url, hits) = scripted_token_endpoint(vec![(503, "{}")]).await;
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), url, secrets.clone());
        let pending = s.begin_login().await.unwrap();
        // (A connection a browser opened ahead: it never says anything, and isn't the answer.)
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", REDIRECT_PORT)).await.unwrap();
        let state = url::Url::parse(pending.url()).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
        let page = tokio::task::spawn_blocking(move || hand_in(&format!("code=c&state={state}")));
        let (tok, page) = tokio::join!(s.finish_login(pending, std::future::pending()), page);
        page.unwrap().unwrap();
        assert_eq!(tok.unwrap(), "at");
        assert_eq!(hits.load(Ordering::SeqCst), 2, "tried again after the 503");
        assert_eq!(config::load_secrets_at(&secrets).refresh_token.as_deref(), Some("rt"));
    }

    #[tokio::test]
    async fn a_sign_in_spotify_refuses_says_to_sign_in_again() {
        let _port = REDIRECT_PORT_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let (url, hits) = scripted_token_endpoint(vec![(400, r#"{"error":"invalid_grant"}"#)]).await;
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), url, dir.path().join("secrets.json"));
        let pending = s.begin_login().await.unwrap();
        let browser = answer_sign_in(pending.url().to_string());
        let (tok, ()) = tokio::join!(async { s.finish_login(pending, std::future::pending()).await }, browser);
        let e = format!("{:#}", tok.unwrap_err());
        assert!(e.contains("sign in again"), "{e}");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "a refused code isn't sent twice");
    }

    #[tokio::test]
    async fn a_refresh_rides_out_a_busy_moment() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        config::save_secrets_at(&secrets, &config::Secrets { refresh_token: Some("rt0".into()) }).unwrap();
        let (url, hits) = scripted_token_endpoint(vec![(502, "{}"), (429, "{}")]).await;
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), url, secrets.clone());
        assert_eq!(s.access_token(false).await.unwrap(), "at");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(config::load_secrets_at(&secrets).refresh_token.as_deref(), Some("rt"), "still signed in");
    }

    #[tokio::test]
    async fn a_sign_in_waits_past_answers_meant_for_another_sign_in() {
        let _port = REDIRECT_PORT_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.json");
        // A token endpoint that grants any code.
        let tl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tl.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = tl.accept().await else { return };
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"access_token":"at","expires_in":3600,"refresh_token":"rt"}"#;
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let s = Spotify::with_all(WebCache::in_memory(), API_BASE.into(), format!("http://127.0.0.1:{port}/api/token"), secrets.clone());
        let pending = s.begin_login().await.unwrap();
        let state = url::Url::parse(pending.url()).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
        // The browser: first a tab left from another sign-in, then this one's.
        let answer = |st: String| async move {
            let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", REDIRECT_PORT)).await.unwrap();
            sock.write_all(format!("GET /login?code=c&state={st} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let mut out = String::new();
            sock.read_to_string(&mut out).await.unwrap();
            out
        };
        let browser = async {
            let stale = answer("another-sign-in".into()).await;
            (stale, answer(state.clone()).await)
        };
        let (tok, (stale, right)) = tokio::join!(s.finish_login(pending, std::future::pending()), browser);
        assert_eq!(tok.unwrap(), "at");
        assert!(stale.contains("earlier sign-in"), "{stale}");
        assert!(right.contains("Signed in to Liquify"), "{right}");
        assert_eq!(config::load_secrets_at(&secrets).refresh_token.as_deref(), Some("rt"));
    }

    #[test]
    fn parses_callback() {
        let q = parse_callback("GET /login?code=abc&state=xyz HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        assert_eq!(q, vec![("code".into(), "abc".into()), ("state".into(), "xyz".into())]);
        assert!(parse_callback("GET /favicon.ico HTTP/1.1\r\n").is_none());
        assert!(parse_callback("POST /login HTTP/1.1\r\n").is_none());
    }

    #[tokio::test]
    async fn rejects_foreign_urls() {
        let s = Spotify::with_parts(WebCache::in_memory(), API_BASE.into());
        let e = s.request("GET", "https://evil.example/v1/me", None, None).await.unwrap_err();
        assert!(e.to_string().contains("refusing"));
        let e = s.request("GET", "/../x", None, None).await.unwrap_err();
        assert!(e.to_string().contains("refusing"));
    }
}
