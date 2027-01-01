//! Backup and restore: one file with this device's playlists, hearts, listening history and
//! settings. Never in it: sign-ins, downloads, the music itself.
//!
//! Restoring only ever adds: nothing here is deleted or replaced but the settings, and doing it
//! twice changes nothing more (so songs copied over later find their playlists by a second go).

use super::config::{self, Settings};
use super::library::{Library, LocalTrack};
use super::model::Track;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Goes up when an older Liquify could no longer read the file.
const FORMAT: u32 = 1;

/// Settings about this one device, its screen or its accounts: they stay out of the file.
const HERE_ONLY: [&str; 17] = [
    "device_name", "output_device", "local_volume", "last_tier", "signed_out", "librespot_failed_at", "music_dirs", "import_dir",
    "window_blur", "lite_glass", "phone_calm", "window_width", "window_height", "update_checked_at", "update_offered", "update_offered_at",
    "webplayer_idle_minutes",
];

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Backup {
    /// The format's number: what tells this file from any other JSON.
    liquify_backup: u32,
    version: String,
    made_at: i64,
    settings: serde_json::Map<String, serde_json::Value>,
    playlists: Vec<Playlist>,
    hearts: Vec<Heart>,
    /// Two addresses of one song (core/likes.rs).
    twins: Vec<(String, String)>,
    history: Vec<Played>,
}
#[derive(Serialize, Deserialize)]
struct Playlist {
    name: String,
    created_at: i64,
    songs: Vec<Track>,
}
#[derive(Serialize, Deserialize)]
struct Heart {
    song: Track,
    at: i64,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Played {
    at: i64,
    source: String,
    title: String,
    artist: String,
    album: String,
    target: String,
    main_artist: String,
    artist_uri: String,
    album_uri: String,
    art: String,
    duration_ms: i64,
    ms: i64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Restored {
    pub playlists: usize,
    pub songs: usize,
    pub hearts: usize,
    pub plays: usize,
    /// Files in playlists and hearts that aren't on this device.
    pub missing: usize,
}

/// Where backups go: Documents (on a phone the shared Download folder, which any file manager
/// shows and Android lets an app put any file in).
pub fn dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return PathBuf::from("/storage/emulated/0/Download");
    #[cfg(not(target_os = "android"))]
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

fn portable(s: &Settings) -> Result<serde_json::Map<String, serde_json::Value>> {
    let serde_json::Value::Object(mut all) = serde_json::to_value(s)? else { bail!("settings are no object") };
    HERE_ONLY.iter().for_each(|k| drop(all.remove(*k)));
    Ok(all)
}

/// The settings `now` with those of a backup: one this Liquify can't read stays as it is.
fn with_settings(now: &Settings, from: serde_json::Map<String, serde_json::Value>) -> Result<Settings> {
    let serde_json::Value::Object(mut all) = serde_json::to_value(now)? else { bail!("settings are no object") };
    for (k, v) in from {
        if HERE_ONLY.contains(&k.as_str()) {
            continue;
        }
        let was = all.insert(k.clone(), v);
        if serde_json::from_value::<Settings>(serde_json::Value::Object(all.clone())).is_err() {
            match was {
                Some(w) => drop(all.insert(k, w)),
                None => drop(all.remove(&k)),
            }
        }
    }
    Ok(serde_json::from_value(serde_json::Value::Object(all))?)
}

/// Everything into one file in `dir`, named after the day. The file's path.
pub fn save(lib: &Library, dir: &Path) -> Result<PathBuf> {
    let now: i64 = lib.conn.query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |r| r.get(0))?;
    let day: String = lib.conn.query_row("SELECT strftime('%Y-%m-%d','now','localtime')", [], |r| r.get(0))?;
    let b = collect(lib, &config::load_settings(), now)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let bytes = serde_json::to_vec(&b)?;
    // (Another one of the same day stays.)
    for n in 1..1000 {
        let file = dir.join(if n == 1 { format!("Liquify backup {day}.json") } else { format!("Liquify backup {day} ({n}).json") });
        if file.exists() {
            continue;
        }
        config::write_private(&file, &bytes, 0o600).with_context(|| format!("write {}", file.display()))?;
        return Ok(file);
    }
    bail!("There are too many backups of today in {}", dir.display())
}

fn collect(lib: &Library, settings: &Settings, now: i64) -> Result<Backup> {
    let made = lib.conn.prepare("SELECT id, created_at FROM playlists")?.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?.collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut playlists = vec![];
    for p in lib.playlists()? {
        playlists.push(Playlist { created_at: made.get(&p.id).copied().unwrap_or(now), songs: lib.playlist(p.id)?, name: p.name });
    }
    let mut st = lib.conn.prepare("SELECT played_at,source,title,artist,album,target,main_artist,artist_uri,album_uri,art,duration_ms,ms FROM history ORDER BY id")?;
    let history = st
        .query_map([], |r| {
            Ok(Played {
                at: r.get(0)?,
                source: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                target: r.get(5)?,
                main_artist: r.get(6)?,
                artist_uri: r.get(7)?,
                album_uri: r.get(8)?,
                art: r.get(9)?,
                duration_ms: r.get(10)?,
                ms: r.get(11)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Backup {
        liquify_backup: FORMAT,
        version: env!("CARGO_PKG_VERSION").into(),
        made_at: now,
        settings: portable(settings)?,
        playlists,
        hearts: lib.device_likes()?.into_iter().map(|(song, at)| Heart { song, at }).collect(),
        twins: lib.like_twins()?,
        history,
    })
}

/// What `file` holds is added to this device. The settings that were are kept beside
/// (`settings.json.before-restore`).
pub fn restore(lib: &Library, file: &Path) -> Result<Restored> {
    let bytes = std::fs::read(file).with_context(|| format!("read {}", file.display()))?;
    let b: Backup = serde_json::from_slice(&bytes).ok().filter(|b: &Backup| b.liquify_backup > 0).context("This file isn't a Liquify backup")?;
    if b.liquify_backup > FORMAT {
        bail!("This backup was made by a newer Liquify ({}). Update Liquify first.", b.version);
    }
    let settings = with_settings(&config::load_settings(), b.settings.clone())?;
    let done = add(lib, b)?;
    let path = config::config_dir().join("settings.json");
    if path.exists() {
        std::fs::copy(&path, path.with_extension("json.before-restore"))?;
    }
    config::save_settings(&settings)?;
    Ok(done)
}

/// A file of the backup on this device: at its old path, or the same song somewhere else.
struct Files {
    by_path: HashMap<String, i64>,
    by_song: HashMap<(String, String), Vec<(u64, i64)>>,
    tracks: HashMap<i64, LocalTrack>,
}
impl Files {
    fn new(lib: &Library) -> Result<Self> {
        let mut f = Self { by_path: HashMap::new(), by_song: HashMap::new(), tracks: HashMap::new() };
        for t in lib.tracks(None)? {
            f.by_path.insert(t.path.clone(), t.id);
            f.by_song.entry((t.title.to_lowercase(), t.artist.to_lowercase())).or_default().push((t.duration_ms, t.id));
            f.tracks.insert(t.id, t);
        }
        Ok(f)
    }
    fn find(&self, t: &Track) -> Option<&LocalTrack> {
        let same = || {
            let all = self.by_song.get(&(t.title.to_lowercase(), t.artist_names().to_lowercase()))?;
            all.iter().filter(|(ms, _)| ms.abs_diff(t.duration_ms) <= 2_000).min_by_key(|(ms, _)| ms.abs_diff(t.duration_ms)).map(|(_, id)| id)
        };
        self.by_path.get(&t.path).or_else(same).and_then(|id| self.tracks.get(id))
    }
}

/// All of it or nothing.
fn add(lib: &Library, b: Backup) -> Result<Restored> {
    let conn: &Connection = &lib.conn;
    let tx = conn.unchecked_transaction()?;
    let files = Files::new(lib)?;
    let mut done = Restored::default();
    let mut missing: HashSet<String> = HashSet::new();
    for p in b.playlists {
        // One of that name here gets the songs it hasn't got.
        let here: Option<i64> = conn.query_row("SELECT id FROM playlists WHERE name = ?1 ORDER BY id LIMIT 1", [&p.name], |r| r.get(0)).optional()?;
        let id = match here {
            Some(id) => id,
            None => {
                conn.execute("INSERT INTO playlists(name, created_at) VALUES(?1, ?2)", params![p.name, p.created_at])?;
                done.playlists += 1;
                conn.last_insert_rowid()
            }
        };
        // (A song in it twice is added twice, once.)
        let mut have: HashMap<String, usize> = HashMap::new();
        for t in lib.playlist(id)? {
            *have.entry(t.target().to_string()).or_default() += 1;
        }
        for t in p.songs {
            let t = if t.is_local() {
                match files.find(&t) {
                    Some(f) => f.to_track(),
                    None => {
                        missing.insert(t.path);
                        continue;
                    }
                }
            } else if t.uri.is_empty() {
                continue;
            } else {
                t
            };
            match have.get_mut(t.target()).filter(|n| **n > 0) {
                Some(n) => *n -= 1,
                None => {
                    lib.playlist_add_song(id, &t)?;
                    done.songs += 1;
                }
            }
        }
    }
    for h in b.hearts {
        let t = if !h.song.is_local() {
            h.song
        } else if let Some(f) = files.find(&h.song) {
            f.to_track()
        } else {
            missing.insert(h.song.path);
            continue;
        };
        if t.target().is_empty() {
            continue;
        }
        done.hearts += conn.execute("INSERT OR IGNORE INTO saved_tracks(uri, json, added_at) VALUES(?1, ?2, ?3)", params![t.target(), serde_json::to_string(&t)?, h.at])?;
    }
    for (x, y) in &b.twins {
        lib.add_like_twin(x, y)?;
    }
    // A play is the same one when it's the same song at the same second. What's read is by time
    // and by row ("the last one"), so older plays go before the ones here.
    if !b.history.is_empty() {
        conn.execute_batch("CREATE TEMP TABLE plays AS SELECT played_at,source,title,artist,album,target,ms,duration_ms,main_artist,artist_uri,album_uri,art FROM history;")?;
        let before: i64 = conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))?;
        {
            let mut known: HashSet<(i64, String)> = conn.prepare("SELECT played_at, target FROM history")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let mut put = conn.prepare("INSERT INTO plays VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)")?;
            for h in &b.history {
                // (A file that lies somewhere else here counts as the one here.)
                let moved = (h.source == "local")
                    .then(|| files.find(&Track { path: h.target.clone(), title: h.title.clone(), artists: vec![(h.artist.clone(), String::new())], duration_ms: h.duration_ms.max(0) as u64, ..Default::default() }))
                    .flatten();
                let target = moved.map_or(h.target.as_str(), |f| f.path.as_str());
                if known.insert((h.at, target.to_string())) {
                    put.execute(params![h.at, h.source, h.title, h.artist, h.album, target, h.ms, h.duration_ms, h.main_artist, h.artist_uri, h.album_uri, h.art])?;
                }
            }
        }
        conn.execute_batch(
            "DELETE FROM history;
             INSERT INTO history(played_at,source,title,artist,album,target,ms,duration_ms,main_artist,artist_uri,album_uri,art) SELECT * FROM plays ORDER BY played_at, rowid;
             DROP TABLE plays;",
        )?;
        let after: i64 = conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))?;
        done.plays = (after - before).max(0) as usize;
    }
    tx.commit()?;
    done.missing = missing.len();
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::Play;

    fn file(path: &str, title: &str) -> LocalTrack {
        LocalTrack { path: path.into(), title: title.into(), artist: "A".into(), album: "B".into(), album_artist: "A".into(), duration_ms: 200_000, codec: "FLAC".into(), ..Default::default() }
    }
    fn song(uri: &str) -> Track {
        Track { uri: uri.into(), title: uri.into(), playable: true, ..Default::default() }
    }
    fn names(l: &Library, name: &str) -> Vec<String> {
        let id = l.playlists().unwrap().into_iter().find(|p| p.name == name).unwrap().id;
        l.playlist(id).unwrap().iter().map(|t| t.target().to_string()).collect()
    }

    /// The old device: a playlist with files and a web song twice, hearts, plays.
    fn old() -> Library {
        let l = Library::open_in_memory().unwrap();
        for (p, t) in [("/old/one.flac", "One"), ("/old/two.flac", "Two")] {
            l.upsert(&file(p, t), 1).unwrap();
        }
        let id = l.create_playlist("Mix").unwrap();
        let of = |p: &str| l.track_by_path(p).unwrap().unwrap().to_track();
        for t in [song("yt:a"), of("/old/one.flac"), song("yt:a"), of("/old/two.flac")] {
            l.playlist_add_song(id, &t).unwrap();
        }
        l.put_device_like("yt:a", &serde_json::to_string(&song("yt:a")).unwrap(), 50).unwrap();
        l.put_device_like("/old/one.flac", &serde_json::to_string(&of("/old/one.flac")).unwrap(), 60).unwrap();
        for (i, t) in ["yt:a", "/old/one.flac"].iter().enumerate() {
            l.history_add(&Play { source: if i == 0 { "youtube" } else { "local" }.into(), title: if i == 0 { "a" } else { "One" }.into(), artist: "A".into(), target: t.to_string(), duration_ms: 200_000, ..Default::default() }).unwrap();
            l.history_heard(100_000).unwrap();
        }
        l.conn.execute("UPDATE history SET played_at = 1000 + id", []).unwrap();
        l
    }

    #[test]
    fn a_backup_comes_back_on_another_device_and_twice_changes_nothing() {
        let b = || collect(&old(), &Settings::default(), 7).unwrap();
        let json = serde_json::to_vec(&b()).unwrap();
        let read = || serde_json::from_slice::<Backup>(&json).unwrap();
        // The new one has one of the files, elsewhere, a playlist of that name, and a play since.
        let l = Library::open_in_memory().unwrap();
        l.upsert(&file("/new/music/1.flac", "One"), 1).unwrap();
        let id = l.create_playlist("Mix").unwrap();
        l.playlist_add_song(id, &song("yt:z")).unwrap();
        l.history_add(&Play { source: "youtube".into(), title: "z".into(), target: "yt:z".into(), ..Default::default() }).unwrap();
        let done = add(&l, read()).unwrap();
        assert_eq!(done, Restored { playlists: 0, songs: 3, hearts: 2, plays: 2, missing: 1 });
        assert_eq!(names(&l, "Mix"), ["yt:z", "yt:a", "/new/music/1.flac", "yt:a"]);
        assert_eq!(l.device_like_keys().unwrap().len(), 2);
        let heard: Vec<_> = l.history_between(0, i64::MAX).unwrap().into_iter().map(|h| (h.play.target, h.ms)).collect();
        assert_eq!(heard, [("yt:a".into(), 100_000), ("/new/music/1.flac".into(), 100_000), ("yt:z".to_string(), 0)], "in order, the newest last");
        assert_eq!(add(&l, read()).unwrap(), Restored { missing: 1, ..Default::default() }, "a second time");
        // The other file is there now: a second go finds it its place.
        l.upsert(&file("/new/music/2.flac", "Two"), 1).unwrap();
        assert_eq!(add(&l, read()).unwrap(), Restored { songs: 1, ..Default::default() });
    }

    #[test]
    fn settings_come_along_but_not_what_belongs_to_the_device() {
        let there = Settings { device_name: "Old PC".into(), output_device: "dac".into(), theme: "xp".into(), crossfade_seconds: 9, ..Default::default() };
        let mut all = portable(&there).unwrap();
        assert!(!all.contains_key("device_name") && !all.contains_key("output_device"));
        all.insert("crossfade_on".into(), "not a yes or no".into());
        all.insert("from_the_future".into(), 1.into());
        all.insert("device_name".into(), "sneaked in".into());
        let s = with_settings(&Settings { device_name: "New PC".into(), ..Default::default() }, all).unwrap();
        assert_eq!((s.device_name.as_str(), s.theme.as_str(), s.crossfade_seconds, s.crossfade_on), ("New PC", "xp", 9, false));
        let known = serde_json::to_value(Settings::default()).unwrap();
        for k in HERE_ONLY {
            assert!(known.get(k).is_some(), "no setting is called {k}");
        }
    }

    #[test]
    fn a_file_goes_out_and_in_and_others_are_refused() {
        let dir = config::cache_dir().join("backup-test");
        let _ = std::fs::remove_dir_all(&dir);
        let one = save(&old(), &dir).unwrap();
        assert_ne!(one, save(&old(), &dir).unwrap(), "the first stays");
        assert!(!std::fs::read_to_string(&one).unwrap().contains("refresh_token"));
        let l = Library::open_in_memory().unwrap();
        assert_eq!(restore(&l, &one).unwrap().playlists, 1);
        for (name, text) in [("other.json", "{\"a\":1}"), ("list.json", "[]"), ("broken.json", "{\"liquify_backup\":1"), ("newer.json", "{\"liquify_backup\":99}")] {
            std::fs::write(dir.join(name), text).unwrap();
            assert!(restore(&l, &dir.join(name)).is_err(), "{name}");
        }
        assert_eq!(l.playlists().unwrap().len(), 1);
    }
}
