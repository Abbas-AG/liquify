//! Where a song Spotify keeps from the listener's country plays instead (see
//! `Player::play_index`): the same recording on another Spotify release that plays here, the
//! listener's own copy in Local Music, or YouTube Music (its own player inside Liquify). What
//! plays is always what its service plays in this country: nothing fakes the country.
//!
//! The answer is looked for all at once (Spotify's catalogue, the local library and Spotify's
//! search), and remembered on disk, so a song is looked for once: after that it starts as
//! fast as any other.

use crate::core::library::Library;
use crate::core::model::Track;
use crate::core::spotify_api::Spotify;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where a song Spotify keeps from this country plays.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    /// The same recording on another Spotify release: this row, under that release's ID.
    Spotify(Track),
    /// The listener's own copy.
    Local(Track),
    /// Neither: YouTube Music, if the listener has it on (else nowhere).
    Elsewhere,
}

/// A remembered answer. `kind`: "spotify" (value: the release's URI), "local" (the file's
/// path) or "none"; `full`: Spotify's search was asked too (a quick look skips it).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    kind: String,
    value: String,
    at: u64,
    full: bool,
}

/// A "nowhere on Spotify" answer is looked for again after this long (releases come out).
const NONE_FOR_SECS: u64 = 3 * 24 * 3600;
/// Spotify's search, when it's asked: no longer than this (the rest goes on without it).
const SEARCH_LIMIT: Duration = Duration::from_secs(3);

pub struct Elsewhere {
    sp: Spotify,
    lib: Arc<parking_lot::Mutex<Library>>,
    engine: super::spotify_engine::Engine,
    known: Mutex<HashMap<String, Entry>>,
    file: PathBuf,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The song's title and first artist, for a search (release notes left out).
pub fn song_query(t: &Track) -> String {
    let title = t.title.split(" - ").next().unwrap_or(&t.title);
    let title = title.split(" (feat").next().unwrap_or(title).split(" [feat").next().unwrap_or(title);
    format!("{} {}", title.trim(), t.artists.first().map(|(n, _)| n.as_str()).unwrap_or("")).trim().to_string()
}

/// YouTube Music's search for `t` (the listener's own YouTube Music, in its app or site).
pub fn youtube_music_link(t: &Track) -> String {
    let mut u = url::Url::parse("https://music.youtube.com/search").expect("static url");
    u.query_pairs_mut().append_pair("q", &song_query(t));
    u.into()
}

/// `t` under another release's ID `uri` (what Spotify plays here).
fn as_release(t: &Track, uri: &str) -> Track {
    let mut alt = t.clone();
    alt.id = uri.rsplit(':').next().unwrap_or_default().to_string();
    alt.uri = uri.to_string();
    alt.playable = true;
    alt.linked.clear();
    alt.position = None;
    alt
}

impl Elsewhere {
    pub fn new(sp: Spotify, lib: Arc<parking_lot::Mutex<Library>>, engine: super::spotify_engine::Engine) -> Self {
        let file = crate::core::config::cache_dir().join("elsewhere.json");
        let known = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { sp, lib, engine, known: Mutex::new(known), file }
    }

    /// The songs behind a Spotify link, for Liquify's own queue (see `Player::set_youtube_all`).
    pub async fn tracks_of(&self, uri: &str) -> anyhow::Result<Vec<Track>> {
        crate::core::catalog::tracks_of(&self.sp, uri).await
    }

    /// Songs Spotify suggests for a list (see [`crate::core::catalog::recommended`]).
    pub async fn recommended(&self, context: &str, seeds: &[String], skip: &[String], n: usize) -> anyhow::Result<Vec<Track>> {
        let context = if context.starts_with("spotify:playlist:") { context } else { "" };
        crate::core::catalog::recommended(&self.sp, context, seeds, skip, n).await
    }

    fn remember(&self, uri: &str, kind: &str, value: &str, full: bool) {
        let data = {
            let mut k = self.known.lock();
            k.insert(uri.to_string(), Entry { kind: kind.into(), value: value.into(), at: now(), full });
            serde_json::to_vec(&*k).unwrap_or_default()
        };
        let file = self.file.clone();
        tokio::task::spawn_blocking(move || {
            let tmp = file.with_extension("tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, &file);
            }
        });
    }

    /// The answer remembered for `t`, if it still holds (`full`: one that asked search too).
    fn remembered(&self, t: &Track, full: bool) -> Option<Resolved> {
        let e = self.known.lock().get(&t.uri).cloned()?;
        match e.kind.as_str() {
            "spotify" => Some(Resolved::Spotify(as_release(t, &e.value))),
            "local" if std::path::Path::new(&e.value).is_file() => {
                let lib = self.lib.lock();
                lib.tracks(None).ok()?.into_iter().find(|l| l.path == e.value).map(|l| Resolved::Local(l.to_track()))
            }
            "none" if (e.full || !full) && now().saturating_sub(e.at) < NONE_FOR_SECS => Some(Resolved::Elsewhere),
            _ => None,
        }
    }

    /// Where `t` plays. `full`: Spotify's search is asked too (a person waits for this one;
    /// looking ahead skips it, it drives Spotify's page).
    pub async fn resolve(&self, t: &Track, full: bool) -> Resolved {
        if let Some(r) = self.remembered(t, full) {
            return r;
        }
        let started = Instant::now();
        let web = full && self.engine.is_webplayer();
        // All at once: Spotify's catalogue (the artists' releases), the local library and
        // Spotify's search (other artists' compilations).
        let catalogue = async { self.sp.stand_in(&t.uri, &[]).await };
        let own = async {
            let lib = self.lib.clone();
            let want = crate::core::native::core_title(&t.title);
            let artist = t.artists.first().map(|(n, _)| n.to_lowercase()).unwrap_or_default();
            let title = t.title.split(" (").next().unwrap_or(&t.title).to_string();
            tokio::task::spawn_blocking(move || {
                let found = lib.lock().tracks(Some(&title)).unwrap_or_default();
                found
                    .into_iter()
                    .find(|l| crate::core::native::core_title(&l.title) == want && (artist.is_empty() || l.artist.to_lowercase().contains(&artist) || l.album_artist.to_lowercase().contains(&artist)))
            })
            .await
            .ok()
            .flatten()
        };
        let want = crate::core::native::core_title(&t.title);
        // Spotify's search runs alongside (its own task: it starts now, and the catalogue's
        // answer doesn't wait for it when it finds a release).
        let search = web.then(|| {
            let (engine, q, uri) = (self.engine.clone(), song_query(t), t.uri.clone());
            tokio::spawn(async move {
                let Ok(mut rx) = engine.web_search(&q).await else { return Vec::new() };
                match tokio::time::timeout(SEARCH_LIMIT, rx.recv()).await {
                    // Only results with the song's title are worth asking Spotify about.
                    Ok(Some(m)) if m["error"].is_null() => crate::core::catalog::from_web_search(&m["results"])
                        .tracks
                        .into_iter()
                        .filter(|r| r.uri != uri && crate::core::native::core_title(&r.title) == want)
                        .map(|r| r.uri)
                        .collect(),
                    _ => Vec::new(),
                }
            })
        });
        let (catalogue, own) = tokio::join!(catalogue, own);
        let mut release = catalogue.unwrap_or_else(|e| {
            log::info!("another version: {e:#}");
            None
        });
        match search {
            Some(task) if release.is_none() => {
                let found = task.await.unwrap_or_default();
                if !found.is_empty() {
                    release = self.sp.stand_in_among(&t.uri, &found).await.ok().flatten();
                }
            }
            Some(task) => task.abort(),
            None => {}
        }
        let r = match (release, own) {
            (Some(u), _) => {
                self.remember(&t.uri, "spotify", &u, full);
                Resolved::Spotify(as_release(t, &u))
            }
            (None, Some(l)) => {
                self.remember(&t.uri, "local", &l.path, full);
                Resolved::Local(l.to_track())
            }
            (None, None) => {
                self.remember(&t.uri, "none", "", full);
                Resolved::Elsewhere
            }
        };
        log::info!(
            "a song Spotify keeps from this country: {} ({} ms{})",
            match &r {
                Resolved::Spotify(_) => "another release plays here",
                Resolved::Local(_) => "the listener's own copy",
                Resolved::Elsewhere => "on no Spotify release here",
            },
            started.elapsed().as_millis(),
            if full { ", search included" } else { "" }
        );
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_names_the_song_without_release_notes() {
        let t = Track { title: "See You Again (feat. Kali Uchis)".into(), artists: vec![("Tyler, The Creator".into(), "x".into())], ..Default::default() };
        assert_eq!(song_query(&t), "See You Again Tyler, The Creator");
        let t = Track { title: "Heroes - 2017 Remaster".into(), artists: vec![("David Bowie".into(), "x".into())], ..Default::default() };
        assert_eq!(song_query(&t), "Heroes David Bowie");
    }

    #[test]
    fn another_release_plays_as_the_same_row_under_its_own_id() {
        let t = Track { uri: "spotify:track:A".into(), id: "A".into(), playable: false, linked: vec!["x".into()], position: Some(4), title: "T".into(), ..Default::default() };
        let alt = as_release(&t, "spotify:track:B");
        assert_eq!((alt.uri.as_str(), alt.id.as_str(), alt.playable, alt.position), ("spotify:track:B", "B", true, None));
        assert!(alt.linked.is_empty());
        assert_eq!(alt.title, "T");
    }
}
