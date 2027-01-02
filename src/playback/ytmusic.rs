//! Songs Spotify keeps from the listener's country, from YouTube Music: its own web player
//! (music.youtube.com), signed out, without a window, beside Spotify's (see `Mode::YtMusic`
//! and player/ytm.js). Liquify asks it for one song at a time: it loads YouTube Music's own
//! search for the song, plays the result that is the same song (the same title, an artist in
//! common, nearly the same length) and reports how it plays. Its ads play as they come.
//!
//! It runs only while it plays something: soon after the last song it played, or at once
//! when it couldn't play one, it goes (its page is ~600 MB, measured).

use super::webplayer::{Mode, WebPlayer};
use crate::core::{config, soundcloud};
use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long finding and starting a song may take (a cold start loads YouTube Music first;
/// measured 2–4 s).
const FIND_LIMIT: Duration = Duration::from_secs(8);
/// A video found before plays from its own page in ~1–2 s: past this, it's looked for again.
const KNOWN_LIMIT: Duration = Duration::from_secs(5);
/// How long it stays after the last song it played: when the next one needs it too, it's
/// asked for within a second or two. (It was 3 min: a whole next song long.)
const STAY: Duration = Duration::from_secs(20);

/// What Liquify asks YouTube Music for.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    /// The Spotify song it stands for (its YouTube video is remembered under it).
    pub uri: String,
    pub title: String,
    pub artists: Vec<String>,
    /// The Spotify song's length, in seconds (0: unknown).
    pub secs: f64,
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
}

/// The video found for a song before: its own page, straight away (no search).
pub fn watch_url(w: &Wanted, n: u64, id: &str) -> String {
    if let Some(track) = soundcloud::number(id) {
        // SoundCloud's own player (player/sc.js), for a song it only hands out encrypted.
        let want = json!({"n": n, "title": w.title, "dur": (w.secs * 10.0).round() / 10.0, "play": id});
        return format!("https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/{track}&auto_play=true&show_comments=false&visual=false&lqn={n}#lqy={}", enc(&want.to_string()));
    }
    let want = json!({"n": n, "title": w.title, "artists": w.artists, "dur": (w.secs * 10.0).round() / 10.0, "play": id});
    // (`lqn`: every request its own address. The same video's page again with only another
    // #lqy= part was taken as a move within the page: nothing loaded, nothing answered.)
    format!("https://music.youtube.com/watch?v={}&lqn={n}#lqy={}", enc(id), enc(&want.to_string()))
}

impl Wanted {
    pub fn of(t: &crate::core::model::Track) -> Self {
        Self { uri: t.uri.clone(), title: t.title.clone(), artists: t.artists.iter().map(|(n, _)| n.clone()).collect(), secs: t.duration_ms as f64 / 1000.0 }
    }
}

/// YouTube Music's search for `w`, with what Liquify wants after `#lqy=` (player/ytm.js
/// reads it; its own search only sees the query).
pub fn search_url(w: &Wanted, n: u64) -> String {
    let title = w.title.split(" - ").next().unwrap_or(&w.title);
    let title = title.split(" (feat").next().unwrap_or(title).split(" [feat").next().unwrap_or(title).trim();
    let q = format!("{title} {}", w.artists.first().map(String::as_str).unwrap_or("")).trim().to_string();
    let want = json!({"n": n, "title": w.title, "artists": w.artists, "dur": (w.secs * 10.0).round() / 10.0});
    format!("https://music.youtube.com/search?q={}&lqn={n}#lqy={}", enc(&q), enc(&want.to_string()))
}

#[derive(Clone)]
pub struct YtMusic(Arc<Inner>);

struct Inner {
    web: Mutex<Option<WebPlayer>>,
    /// It was started with Widevine (SoundCloud's encrypted songs need it).
    widevine: std::sync::atomic::AtomicBool,
    /// Songs asked for, waiting for YouTube Music's answer (found or not), by number.
    waiting: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Option<Value>>>>,
    next: AtomicU64,
    /// The song asked for last: only its reports count.
    current: AtomicU64,
    /// Bumped by every use: a pending close finds it moved on and leaves the player.
    used: AtomicU64,
    on_event: Arc<dyn Fn(Value) + Send + Sync>,
    /// The video found for each Spotify song (kept on disk): the next time it's its page
    /// at once, without a search.
    ids: Mutex<HashMap<String, String>>,
}

fn ids_file() -> std::path::PathBuf {
    config::cache_dir().join("ytmusic-ids.json")
}

impl YtMusic {
    /// `on_event`: the playing song's reports (`ytm_state`), for the player.
    pub fn new(on_event: Arc<dyn Fn(Value) + Send + Sync>) -> Self {
        let ids = std::fs::read(ids_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self(Arc::new(Inner { web: Mutex::new(None), widevine: Default::default(), waiting: Mutex::new(HashMap::new()), next: AtomicU64::new(1), current: AtomicU64::new(0), used: AtomicU64::new(0), on_event, ids: Mutex::new(ids) }))
    }

    fn running(&self) -> Option<WebPlayer> {
        self.0.web.lock().clone().filter(|w| w.status().running)
    }

    async fn ensure(&self, volume: u8, protected: bool) -> Result<WebPlayer> {
        if let Some(w) = self.running() {
            if !protected || self.0.widevine.load(Ordering::Relaxed) {
                return Ok(w);
            }
            // (Started again with it; its profile is free once it has gone.)
            self.0.web.lock().take();
            w.stop_and_wait().await;
        }
        let cdm = if protected { Some(super::widevine::ensure(&crate::http_client_builder().build()?).await?) } else { None };
        self.0.widevine.store(protected, Ordering::Relaxed);
        let me = self.clone();
        let st = config::load_settings();
        let w = WebPlayer::start(
            cdm.as_deref(),
            config::data_dir().join("ytmusic"),
            config::cache_dir().join("ytmusic"),
            Mode::YtMusic,
            st.youtube_adblock,
            // Nobody sees its page: no pictures (less memory and data). An ad may need its
            // pictures, so they stay when ads aren't blocked.
            st.youtube_adblock,
            st.effects.enabled.then(|| super::effects::SINK.to_string()),
            volume,
            Arc::new(move |v| me.on_message(v)),
            Arc::new(|_| {}),
        )?;
        log::info!("YouTube Music's player started");
        *self.0.web.lock() = Some(w.clone());
        Ok(w)
    }

    fn on_message(&self, v: Value) {
        let n = v["n"].as_u64().unwrap_or(0);
        match v["type"].as_str() {
            Some("ytm_found") | Some("ytm_none") | Some("ytm_held") => {
                let found = v["type"] != "ytm_none";
                if found {
                    log::info!("YouTube Music has it: a {} of {} s", v["kind"].as_str().unwrap_or("result"), v["dur"]);
                } else {
                    log::info!("YouTube Music doesn't have it ({})", v["why"].as_str().unwrap_or("?"));
                }
                if let Some(tx) = self.0.waiting.lock().remove(&n) {
                    let _ = tx.send(found.then_some(v));
                }
            }
            Some("ytm_state") if n == self.0.current.load(Ordering::Relaxed) => (self.0.on_event)(v),
            Some("error") => log::warn!("YouTube Music's player: {}", v["message"].as_str().unwrap_or("?")),
            _ => {}
        }
    }

    /// A YouTube Music song Liquify already knows the video of (it plays from its page).
    pub fn know(&self, uri: &str, id: &str) {
        self.0.ids.lock().insert(uri.to_string(), id.to_string());
    }

    fn remember_id(&self, w: &Wanted, found: Option<&Value>) {
        if let Some(id) = found.and_then(|v| v["id"].as_str()).filter(|i| !i.is_empty()) {
            let data = {
                let mut ids = self.0.ids.lock();
                ids.insert(w.uri.clone(), id.to_string());
                serde_json::to_vec(&*ids).unwrap_or_default()
            };
            let _ = std::fs::write(ids_file(), data);
        }
    }

    /// Finds `w` on YouTube Music and plays it: its answer (`ytm_found`: what plays), or
    /// None when YouTube Music doesn't have it (or didn't answer in time). A video found
    /// for it before plays straight from its page.
    pub async fn play(&self, w: &Wanted, volume: u8) -> Result<Option<Value>> {
        let known = self.0.ids.lock().get(&w.uri).cloned();
        if let Some(id) = known {
            // (SoundCloud's player starts cold with Widevine; there's nothing to search after it.)
            let protected = soundcloud::number(&id).is_some();
            let limit = if protected { Duration::from_secs(15) } else { KNOWN_LIMIT };
            let found = self.play_url(w, volume, Some(&id), limit).await?;
            if protected {
                return Ok(found);
            }
            if let Some(found) = found {
                return Ok(Some(found));
            }
            log::info!("YouTube Music's video for it is gone; searching again");
            self.0.ids.lock().remove(&w.uri);
        }
        let found = self.play_url(w, volume, None, FIND_LIMIT).await?;
        self.remember_id(w, found.as_ref());
        Ok(found)
    }

    async fn play_url(&self, w: &Wanted, volume: u8, id: Option<&str>, limit: Duration) -> Result<Option<Value>> {
        self.0.used.fetch_add(1, Ordering::Relaxed);
        let n = self.0.next.fetch_add(1, Ordering::Relaxed);
        self.0.current.store(n, Ordering::Relaxed);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0.waiting.lock().insert(n, tx);
        let web = self.ensure(volume, id.is_some_and(|id| soundcloud::number(id).is_some())).await?;
        let _ = web.volume(volume);
        let url = match id {
            Some(id) => watch_url(w, n, id),
            None => search_url(w, n),
        };
        web.command(json!({"cmd": "load", "url": url}))?;
        let answer = tokio::time::timeout(limit, rx).await;
        self.0.waiting.lock().remove(&n);
        // Nothing plays in it (and no other song was asked for meanwhile): it goes soon.
        // (Nothing else closed it, so it stayed until Liquify quit.)
        if !matches!(answer, Ok(Ok(Some(_)))) && self.0.current.load(Ordering::Relaxed) == n {
            self.stop();
        }
        match answer {
            Ok(Ok(found)) => Ok(found),
            Ok(Err(_)) => Err(anyhow!("YouTube Music's player stopped")),
            Err(_) => {
                log::warn!("YouTube Music didn't answer in {} s", limit.as_secs());
                Ok(None)
            }
        }
    }

    /// play | pause | seek (`t`, seconds) | stop, for the song playing.
    pub fn act(&self, op: &str, t: Option<f64>) {
        self.0.used.fetch_add(1, Ordering::Relaxed);
        if let Some(w) = self.running()
            && let Err(e) = w.command(json!({"cmd": "ytm", "op": op, "t": t.unwrap_or(0.0)}))
        {
            log::warn!("YouTube Music's player: {e:#}");
        }
    }

    pub fn louder(&self) {
        if let Some(w) = self.running() {
            w.louder();
        }
    }

    pub fn volume(&self, pct: u8) {
        if let Some(w) = self.running() {
            let _ = w.volume(pct);
        }
    }

    /// Its song is over or something else plays: it stops, and goes a while later unless
    /// it's used again meanwhile.
    pub fn stop(&self) {
        self.act("stop", None);
        self.0.current.store(0, Ordering::Relaxed);
        let seen = self.0.used.load(Ordering::Relaxed);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(STAY).await;
            if me.0.used.load(Ordering::Relaxed) == seen
                && let Some(w) = me.0.web.lock().take()
            {
                log::info!("YouTube Music's player goes (unused for {} s)", STAY.as_secs());
                w.stop();
            }
        });
    }

    /// Its player is up (it may have gone after a long pause: see [`YtMusic::close_if_unused`]).
    pub fn is_running(&self) -> bool {
        self.running().is_some()
    }

    /// Paused: if nothing uses the player for `after`, it goes (its page gives its memory
    /// back); play then finds the song again and goes on from where it was.
    pub fn close_if_unused(&self, after: Duration) {
        let seen = self.0.used.load(Ordering::Relaxed);
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            if me.0.used.load(Ordering::Relaxed) == seen
                && let Some(w) = me.0.web.lock().take()
            {
                log::info!("YouTube Music's player goes (paused for {} min)", after.as_secs() / 60);
                w.stop();
            }
        });
    }

    /// A setting of its changed (the ad blocker): a player that isn't playing goes, so the
    /// next song starts with it.
    pub fn settings_changed(&self) {
        if self.0.current.load(Ordering::Relaxed) == 0
            && let Some(w) = self.0.web.lock().take()
        {
            w.stop();
        }
    }

    /// Liquify quits.
    pub fn shutdown(&self) {
        if let Some(w) = self.0.web.lock().take() {
            w.stop_blocking(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_request_has_its_own_address() {
        let w = Wanted { uri: "spotify:track:x".into(), title: "T".into(), artists: vec![], secs: 1.0 };
        assert_ne!(watch_url(&w, 1, "abc"), watch_url(&w, 2, "abc"));
        assert_ne!(search_url(&w, 1), search_url(&w, 2));
        assert!(watch_url(&w, 4, "sc.12").starts_with("https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/12&auto_play=true"));
        assert!(watch_url(&w, 3, "abc").starts_with("https://music.youtube.com/watch?v=abc&lqn=3#lqy="));
    }

    #[test]
    fn the_search_names_the_song_and_carries_what_liquify_wants() {
        let w = Wanted { uri: "spotify:track:x".into(), title: "See You Again (feat. Kali Uchis)".into(), artists: vec!["Tyler, The Creator".into(), "Kali Uchis".into()], secs: 180.386 };
        let u = search_url(&w, 7);
        assert!(u.starts_with("https://music.youtube.com/search?q=See%20You%20Again%20Tyler%2C%20The%20Creator&lqn=7#lqy="), "{u}");
        let hash = u.split("#lqy=").nth(1).unwrap();
        let want: Value = serde_json::from_str(&url::form_urlencoded::parse(format!("x={hash}").as_bytes()).next().unwrap().1).unwrap();
        assert_eq!(want["n"], 7);
        assert_eq!(want["title"], "See You Again (feat. Kali Uchis)");
        assert_eq!(want["artists"][1], "Kali Uchis");
        assert_eq!(want["dur"], 180.4);
    }
}
