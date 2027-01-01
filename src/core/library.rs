//! Local music library: SQLite catalogue of audio files the user owns,
//! tag/artwork extraction with lofty, local playlists, and an
//! "import & organize" step that copies files into Artist/Album folders.

use anyhow::{Context, Result, bail};
use super::model::Track;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::prelude::{Accessor, ItemKey};
use parking_lot::Mutex;
use rodio::Source;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const AUDIO_EXT: &[&str] = &["flac", "mp3", "ogg", "oga", "opus", "m4a", "mp4", "aac", "wav", "aiff", "aif", "alac", "wv", "caf", "mka"];

#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct LocalTrack {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub codec: String,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub channels: Option<u8>,
    pub has_art: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalPlaylist {
    pub id: i64,
    pub name: String,
    pub track_count: i64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ScanReport {
    pub scanned: usize,
    pub added_or_updated: usize,
    pub removed: usize,
    pub errors: Vec<String>,
}

/// A song that started playing, as the history keeps it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Play {
    /// "local" | "spotify" | "youtube"
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub target: String,
    /// The first of its artists, by name and page ("" in entries from before 0.3).
    pub main_artist: String,
    pub artist_uri: String,
    /// Its album's page (a local album's key).
    pub album_uri: String,
    /// The cover's address ("" for local files).
    pub art: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub target: String,
    pub played_at: i64,
}

pub struct Library {
    pub(super) conn: Connection,
    /// Its file was damaged: this is a new one, with what could be read of the old.
    pub rescued: bool,
    /// Its file can't be written: this is a copy in memory.
    pub unsaved: bool,
}

/// The library's file itself is damaged (not a full drive, a lock or a missing permission).
fn damaged(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    e.downcast_ref::<rusqlite::Error>().and_then(|e| e.sqlite_error_code()).is_some_and(|c| matches!(c, DatabaseCorrupt | NotADatabase))
}

/// Beside a library found damaged while it was in use: the next start rescues it.
fn damage_note(path: &Path) -> PathBuf {
    path.with_extension("damaged")
}

/// Reads through the library's file, at most once a week; damage only shows where it's read, so
/// it could go on for months while songs and playlists went missing.
pub fn check_file(path: &Path) -> Result<()> {
    let week = 7 * 86_400;
    let conn = Connection::open(path)?;
    let fresh: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM kv WHERE key='checked_at' AND value + ?1 > CAST(strftime('%s','now') AS INTEGER))", [week], |r| r.get(0)).unwrap_or(false);
    if fresh {
        return Ok(());
    }
    let found: Result<String> = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0)).map_err(Into::into);
    match found {
        Ok(ok) if ok == "ok" => drop(conn.execute("INSERT OR REPLACE INTO kv(key,value) VALUES('checked_at', strftime('%s','now'))", [])?),
        Err(e) if !damaged(&e) => return Err(e),
        bad => {
            log::warn!("the library's file is damaged ({bad:?}): the next start makes a new one from it");
            std::fs::write(damage_note(path), "")?;
        }
    }
    Ok(())
}

pub fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXT.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The tags in `path`, by what it is, not what it's called (Opus in an .ogg).
fn tags_of(path: &Path) -> Result<lofty::file::TaggedFile> {
    Ok(lofty::probe::Probe::open(path)?.guess_file_type()?.read()?)
}

/// Read tags + audio properties. Falls back to the file name for the title.
pub fn read_track(path: &Path) -> Result<LocalTrack> {
    let tagged = match tags_of(path) {
        Ok(t) => t,
        // Tags lofty can't read (.caf, .mka), sound Liquify can play: listed by its name.
        Err(e) => {
            let song = crate::playback::local::decoder(path).ok().filter(|d| d.total_duration().is_some_and(|d| !d.is_zero()));
            let song = song.ok_or(e).with_context(|| format!("read tags: {}", path.display()))?;
            return Ok(LocalTrack {
                path: path.to_string_lossy().into_owned(),
                title: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                duration_ms: song.total_duration().unwrap_or_default().as_millis() as u64,
                codec: path.extension().unwrap_or_default().to_string_lossy().to_ascii_uppercase(),
                sample_rate: Some(song.sample_rate().get()),
                channels: Some(song.channels().get() as u8),
                ..Default::default()
            });
        }
    };
    let props = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let get = |k: ItemKey| tag.and_then(|t| t.get_string(k).map(str::to_string));
    let artist = tag.and_then(|t| t.artist().map(|s| s.to_string())).unwrap_or_default();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase();
    Ok(LocalTrack {
        id: 0,
        path: path.to_string_lossy().into_owned(),
        title: tag.and_then(|t| t.title().map(|s| s.to_string())).filter(|s| !s.is_empty()).unwrap_or(stem),
        album_artist: get(ItemKey::AlbumArtist).unwrap_or_else(|| artist.clone()),
        artist,
        album: tag.and_then(|t| t.album().map(|s| s.to_string())).unwrap_or_default(),
        track_no: tag.and_then(|t| t.track()),
        disc_no: tag.and_then(|t| t.disk()),
        year: tag.and_then(|t| t.date().map(|d| d.year as u32)),
        genre: tag.and_then(|t| t.genre().map(|s| s.to_string())),
        duration_ms: props.duration().as_millis() as u64,
        codec: ext,
        sample_rate: props.sample_rate(),
        bit_depth: props.bit_depth(),
        bitrate_kbps: props.audio_bitrate(),
        channels: props.channels(),
        has_art: tag.map(|t| !t.pictures().is_empty()).unwrap_or(false),
    })
}

fn row_to_track(r: &rusqlite::Row) -> rusqlite::Result<LocalTrack> {
    Ok(LocalTrack {
        id: r.get("id")?,
        path: r.get("path")?,
        title: r.get("title")?,
        artist: r.get("artist")?,
        album: r.get("album")?,
        album_artist: r.get("album_artist")?,
        track_no: r.get("track_no")?,
        disc_no: r.get("disc_no")?,
        year: r.get("year")?,
        genre: r.get("genre")?,
        duration_ms: r.get::<_, i64>("duration_ms")? as u64,
        codec: r.get("codec")?,
        sample_rate: r.get("sample_rate")?,
        bit_depth: r.get("bit_depth")?,
        bitrate_kbps: r.get("bitrate_kbps")?,
        channels: r.get("channels")?,
        has_art: r.get("has_art")?,
    })
}

/// Make a string safe as a single path component.
pub fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') || c.is_control() { '_' } else { c })
        .collect();
    let t = cleaned.trim().trim_matches('.').trim();
    // (A name on a disk holds 255 bytes, its number and ending too: 120 Japanese letters are 360.)
    let mut room = 230;
    let t: String = t.chars().take(120).take_while(|c| room >= c.len_utf8() && { room -= c.len_utf8(); true }).collect();
    if t.is_empty() { "Unknown".into() } else { t }
}

/// `<root>/<Album Artist>/<Album>/<disc-track> - <Title>.<ext>`
pub fn organized_path(root: &Path, t: &LocalTrack, ext: &str) -> PathBuf {
    let artist = sanitize(if t.album_artist.is_empty() { &t.artist } else { &t.album_artist });
    let album = sanitize(if t.album.is_empty() { "Singles" } else { &t.album });
    let num = match (t.disc_no, t.track_no) {
        (Some(d), Some(n)) if d > 1 => format!("{d}-{n:02} - "),
        (_, Some(n)) => format!("{n:02} - "),
        _ => String::new(),
    };
    root.join(artist).join(album).join(format!("{num}{}.{}", sanitize(&t.title), ext.to_ascii_lowercase()))
}

impl Library {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let found = damage_note(path).exists();
        let e = match Connection::open(path).map_err(Into::into).and_then(Self::init) {
            Ok(l) if !found => return Ok(l),
            Err(e) if !damaged(&e) => e,
            bad => {
                drop(bad); // (Its connection, too: the rescue wants the file to itself.)
                match Self::rescue(path) {
                    Ok(l) => return Ok(l),
                    Err(e) => e,
                }
            }
        };
        // Nothing can be written there (a full drive, most likely). Music still plays, from a
        // copy in memory; the file stays as it is.
        log::warn!("the library can't be written, so nothing new is kept this time: {e:#}");
        let mut l = Self::init(Connection::open_in_memory()?)?;
        l.unsaved = true;
        l.copy_from(path)?;
        Ok(l)
    }

    /// The damaged file is put aside (never deleted), and what can be read of it goes into a
    /// new one, which takes its place once it's whole.
    fn rescue(path: &Path) -> Result<Self> {
        let secs = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let aside = path.with_file_name(format!("library.damaged-{secs}.sqlite3"));
        let with = |p: &Path, end: &str| PathBuf::from(format!("{}{end}", p.display()));
        let fresh = path.with_extension("new");
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(with(&fresh, end));
        }
        let saved = {
            let new = Self::init(Connection::open(&fresh)?)?;
            let saved = new.copy_from(path)?;
            new.conn.execute_batch("PRAGMA journal_mode=DELETE")?;
            saved
        };
        std::fs::rename(path, &aside)?;
        for end in ["-wal", "-shm"] {
            let _ = std::fs::rename(with(path, end), with(&aside, end));
        }
        std::fs::rename(&fresh, path)?;
        let _ = std::fs::remove_file(damage_note(path));
        log::warn!("the library's file was damaged; it's kept as {}, and a new one has {}", aside.display(), saved.join(", "));
        let mut new = Self::init(Connection::open(path)?)?;
        new.rescued = true;
        Ok(new)
    }

    /// What can be read of the library at `path`; says how much that was.
    fn copy_from(&self, path: &Path) -> Result<Vec<String>> {
        let mut saved = vec![];
        let Ok(old) = Connection::open(path) else { return Ok(saved) };
        // (No other connection: its index of the newest changes needs no file of its own then.)
        let _ = old.execute_batch("PRAGMA locking_mode=EXCLUSIVE");
        // (A file that can't be written can't be locked, and so not read, either: a copy can.)
        #[cfg(not(target_os = "android"))]
        let (_copy, old) = if old.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(())).is_ok() {
            (None, old)
        } else {
            let copy = super::browsers::Copy::of(path, &std::env::temp_dir().join(format!("liquify-library-{}", std::process::id()))).ok();
            let Some(there) = copy.as_ref().and_then(|c| Connection::open(c.file()).ok()) else { return Ok(saved) };
            (copy, there)
        };
        let tx = self.conn.unchecked_transaction()?;
        for table in ["tracks", "playlists", "playlist_tracks", "playlist_songs", "saved_tracks", "account_likes", "like_queue", "like_twins", "history", "kv", "loudness", "lyrics_cache"] {
            // From both ends, up to the damage.
            for order in ["ASC", "DESC"] {
                if let Err(e) = copy_rows(&old, &self.conn, table, order) {
                    log::info!("{table}, {order}: {e:#}");
                }
            }
            let n: i64 = self.conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
            saved.push(format!("{n} {table}"));
        }
        tx.commit()?;
        Ok(saved)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS tracks(
               id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, artist TEXT NOT NULL,
               album TEXT NOT NULL, album_artist TEXT NOT NULL, track_no INTEGER, disc_no INTEGER, year INTEGER,
               genre TEXT, duration_ms INTEGER NOT NULL, codec TEXT NOT NULL, sample_rate INTEGER, bit_depth INTEGER,
               bitrate_kbps INTEGER, channels INTEGER, has_art INTEGER NOT NULL DEFAULT 0, mtime INTEGER NOT NULL,
               added_at INTEGER NOT NULL DEFAULT (strftime('%s','now')));
             CREATE INDEX IF NOT EXISTS tracks_album ON tracks(album_artist, album, disc_no, track_no);
             CREATE TABLE IF NOT EXISTS playlists(id INTEGER PRIMARY KEY, name TEXT NOT NULL,
               created_at INTEGER NOT NULL DEFAULT (strftime('%s','now')));
             CREATE TABLE IF NOT EXISTS playlist_tracks(
               playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
               track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
               pos INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS playlist_songs(
               playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
               json TEXT NOT NULL, pos INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS playlist_tracks_list ON playlist_tracks(playlist_id);
             CREATE INDEX IF NOT EXISTS playlist_tracks_track ON playlist_tracks(track_id);
             CREATE INDEX IF NOT EXISTS playlist_songs_list ON playlist_songs(playlist_id);
             CREATE TABLE IF NOT EXISTS lyrics_cache(key TEXT PRIMARY KEY, json TEXT NOT NULL,
               fetched_at INTEGER NOT NULL DEFAULT (strftime('%s','now')));
             CREATE TABLE IF NOT EXISTS loudness(key TEXT PRIMARY KEY, stamp INTEGER NOT NULL, lufs REAL NOT NULL, peak REAL NOT NULL, secs REAL NOT NULL);
             CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS history(id INTEGER PRIMARY KEY, played_at INTEGER NOT NULL DEFAULT (strftime('%s','now')),
               source TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT NOT NULL, target TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS history_time ON history(played_at);
             CREATE TABLE IF NOT EXISTS saved_tracks(uri TEXT PRIMARY KEY, json TEXT NOT NULL,
               added_at INTEGER NOT NULL DEFAULT (strftime('%s','now')));
             CREATE TABLE IF NOT EXISTS account_likes(uri TEXT PRIMARY KEY, json TEXT NOT NULL, added_at INTEGER NOT NULL, pos INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS like_queue(uri TEXT PRIMARY KEY, json TEXT NOT NULL, liked INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS like_twins(a TEXT NOT NULL, b TEXT NOT NULL, PRIMARY KEY(a, b));",
        )?;
        // 0.3: what Wrapped counts (see core/wrapped.rs). Plays from before have no time
        // listened: the time to the next play stands for it, 4 minutes at most.
        if conn.prepare("SELECT ms FROM history LIMIT 0").is_err() {
            conn.execute_batch(
                "BEGIN;
                 ALTER TABLE history ADD COLUMN ms INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE history ADD COLUMN duration_ms INTEGER NOT NULL DEFAULT 0;
                 ALTER TABLE history ADD COLUMN main_artist TEXT NOT NULL DEFAULT '';
                 ALTER TABLE history ADD COLUMN artist_uri TEXT NOT NULL DEFAULT '';
                 ALTER TABLE history ADD COLUMN album_uri TEXT NOT NULL DEFAULT '';
                 ALTER TABLE history ADD COLUMN art TEXT NOT NULL DEFAULT '';
                 UPDATE history SET ms = 1000 * MAX(0, MIN(240, COALESCE((SELECT n.played_at FROM history n WHERE n.id > history.id ORDER BY n.id LIMIT 1) - played_at, 240)));
                 COMMIT;",
            )?;
        }
        Ok(Self { conn, rescued: false, unsaved: false })
    }

    pub fn upsert(&self, t: &LocalTrack, mtime: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO tracks(path,title,artist,album,album_artist,track_no,disc_no,year,genre,duration_ms,codec,
                sample_rate,bit_depth,bitrate_kbps,channels,has_art,mtime)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)
             ON CONFLICT(path) DO UPDATE SET title=excluded.title,artist=excluded.artist,album=excluded.album,
               album_artist=excluded.album_artist,track_no=excluded.track_no,disc_no=excluded.disc_no,year=excluded.year,
               genre=excluded.genre,duration_ms=excluded.duration_ms,codec=excluded.codec,sample_rate=excluded.sample_rate,
               bit_depth=excluded.bit_depth,bitrate_kbps=excluded.bitrate_kbps,channels=excluded.channels,
               has_art=excluded.has_art,mtime=excluded.mtime",
            params![
                t.path, t.title, t.artist, t.album, t.album_artist, t.track_no, t.disc_no, t.year, t.genre,
                t.duration_ms as i64, t.codec, t.sample_rate, t.bit_depth, t.bitrate_kbps, t.channels, t.has_art, mtime
            ],
        )?;
        Ok(self.conn.query_row("SELECT id FROM tracks WHERE path=?1", [&t.path], |r| r.get(0))?)
    }

    /// All songs, or those whose title, artist and album hold every word of `filter`.
    pub fn tracks(&self, filter: Option<&str>) -> Result<Vec<LocalTrack>> {
        let base = "SELECT * FROM tracks";
        let order = " ORDER BY album_artist COLLATE NOCASE, album COLLATE NOCASE, disc_no, track_no, title COLLATE NOCASE";
        let out = match filter.map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) => {
                let mut likes: Vec<String> = vec![];
                let mut every = vec![];
                for w in f.split_whitespace().take(12) {
                    // (SQLite's LIKE knows only the capitals of a to z: "É" and "Ж" are asked for both ways.)
                    let mut ways = vec![w.to_string()];
                    if !w.is_ascii() {
                        let low = w.to_lowercase();
                        let mut c = low.chars();
                        let title = c.next().map(|a| a.to_uppercase().chain(c).collect()).unwrap_or_default();
                        ways.extend([w.to_uppercase(), title, low]);
                    }
                    let any: Vec<String> = ways
                        .into_iter()
                        .map(|w| {
                            likes.push(format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")));
                            format!("title || ' ' || artist || ' ' || album LIKE ?{} ESCAPE '\\'", likes.len())
                        })
                        .collect();
                    every.push(format!("({})", any.join(" OR ")));
                }
                let mut st = self.conn.prepare(&format!("{base} WHERE {}{order}", every.join(" AND ")))?;
                st.query_map(rusqlite::params_from_iter(likes), row_to_track)?.collect::<rusqlite::Result<Vec<_>>>()?
            }
            None => {
                let mut st = self.conn.prepare(&format!("{base}{order}"))?;
                st.query_map([], row_to_track)?.collect::<rusqlite::Result<Vec<_>>>()?
            }
        };
        Ok(out)
    }

    /// A music folder was taken off the list: its songs go, but not those in the folders of `keep`
    /// or in a playlist (adding the folder again wouldn't bring their places back).
    pub fn forget_folder(&self, dir: &str, keep: &[String]) -> Result<()> {
        let mut st = self.conn.prepare("SELECT path FROM tracks WHERE id NOT IN (SELECT track_id FROM playlist_tracks)")?;
        let paths = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let tx = self.conn.unchecked_transaction()?;
        for p in paths.iter().map(Path::new).filter(|p| p.starts_with(dir) && !keep.iter().any(|k| !k.is_empty() && p.starts_with(k))) {
            self.conn.execute("DELETE FROM tracks WHERE path=?1", [p.to_string_lossy()])?;
        }
        Ok(tx.commit()?)
    }

    pub fn playlists(&self) -> Result<Vec<LocalPlaylist>> {
        let mut st = self.conn.prepare(
            "SELECT p.id, p.name, (SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id=p.id) + (SELECT COUNT(*) FROM playlist_songs WHERE playlist_id=p.id) FROM playlists p ORDER BY p.name COLLATE NOCASE",
        )?;
        Ok(st
            .query_map([], |r| Ok(LocalPlaylist { id: r.get(0)?, name: r.get(1)?, track_count: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn create_playlist(&self, name: &str) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            bail!("playlist name is empty");
        }
        self.conn.execute("INSERT INTO playlists(name) VALUES(?1)", [name])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_playlist(&self, id: i64, name: &str) -> Result<()> {
        self.conn.execute("UPDATE playlists SET name=?2 WHERE id=?1", params![id, name.trim()])?;
        Ok(())
    }

    pub fn delete_playlist(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM playlists WHERE id=?1", [id])?;
        Ok(())
    }

    /// A playlist's songs in order: files as the library has them now, and the songs of
    /// YouTube Music, SoundCloud and Spotify as they were when they came in.
    pub fn playlist(&self, id: i64) -> Result<Vec<Track>> {
        if id < 0 { super::smart::songs(self, id) } else { self.playlist_songs(id, -1) }
    }

    /// A playlist's first song, whose cover stands for it.
    pub fn playlist_first(&self, id: i64) -> Result<Option<Track>> {
        Ok(self.playlist_songs(id, 1)?.into_iter().next())
    }

    /// At least the first `most` songs (-1: all).
    fn playlist_songs(&self, id: i64, most: i64) -> Result<Vec<Track>> {
        let mut st = self.conn.prepare("SELECT t.*, pt.pos FROM playlist_tracks pt JOIN tracks t ON t.id=pt.track_id WHERE pt.playlist_id=?1 ORDER BY pt.pos LIMIT ?2")?;
        let files = st.query_map([id, most], |r| Ok((r.get("pos")?, row_to_track(r)?.to_track())))?;
        let mut st = self.conn.prepare("SELECT json, pos FROM playlist_songs WHERE playlist_id=?1 ORDER BY pos LIMIT ?2")?;
        // (One that can't be read keeps its line: songs are removed by their place.)
        let songs = st.query_map([id, most], |r| Ok((r.get(1)?, serde_json::from_str(&r.get::<_, String>(0)?).unwrap_or_default())))?;
        let mut all = files.chain(songs).collect::<rusqlite::Result<Vec<(i64, Track)>>>()?;
        all.sort_by_key(|(pos, _)| *pos);
        Ok(all.into_iter().map(|(_, t)| t).collect())
    }

    /// Adds a song at the end, wherever it's from.
    pub fn playlist_add_song(&self, id: i64, t: &Track) -> Result<()> {
        if t.is_local() {
            let file = self.track_by_path(&t.path)?.context("This file isn't in your library")?;
            return self.playlist_add(id, &[file.id]);
        }
        let t = Track { position: None, ..t.clone() }; // (its place in the list it came from)
        self.conn.execute("INSERT INTO playlist_songs(playlist_id,json,pos) VALUES(?1,?2,?3)", params![id, serde_json::to_string(&t)?, self.playlist_end(id)?])?;
        Ok(())
    }

    fn playlist_end(&self, id: i64) -> Result<i64> {
        let sql = "SELECT COALESCE(MAX(pos)+1,0) FROM (SELECT pos FROM playlist_tracks WHERE playlist_id=?1 UNION ALL SELECT pos FROM playlist_songs WHERE playlist_id=?1)";
        Ok(self.conn.query_row(sql, [id], |r| r.get(0))?)
    }

    /// Adds files by their rows in the library.
    pub fn playlist_add(&self, id: i64, track_ids: &[i64]) -> Result<()> {
        // (All or none; its caller may have a transaction open already.)
        let tx = self.conn.is_autocommit().then(|| self.conn.unchecked_transaction()).transpose()?;
        let mut pos = self.playlist_end(id)?;
        for t in track_ids {
            self.conn.execute("INSERT INTO playlist_tracks(playlist_id,track_id,pos) VALUES(?1,?2,?3)", params![id, t, pos])?;
            pos += 1;
        }
        Ok(tx.map_or(Ok(()), |t| t.commit())?)
    }

    /// Remove the entry at `index` (0-based position in the ordered list).
    pub fn playlist_remove_at(&self, id: i64, index: usize) -> Result<()> {
        // (In `playlist`'s order: a Liquify from before 0.8 may have put a file at a song's place.)
        let row: Option<(i64, bool)> = self
            .conn
            .query_row(
                "SELECT rowid, 0 AS song, pos FROM playlist_tracks WHERE playlist_id=?1 UNION ALL SELECT rowid, 1, pos FROM playlist_songs WHERE playlist_id=?1 ORDER BY pos, song LIMIT 1 OFFSET ?2",
                params![id, index as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((row, song)) = row {
            self.conn.execute(&format!("DELETE FROM {} WHERE rowid=?1", if song { "playlist_songs" } else { "playlist_tracks" }), [row])?;
        }
        Ok(())
    }

    /// Counts every change made here: the same number, the same contents.
    pub fn changes(&self) -> u64 {
        self.conn.total_changes()
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0)).optional()?)
    }
    pub fn kv_put(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)", params![key, value])?;
        Ok(())
    }

    /// A song's measured loudness (LUFS, peak, seconds), when its file's date is still `stamp`.
    pub fn loudness_get(&self, key: &str, stamp: i64) -> Result<Option<(f32, f32, f32)>> {
        Ok(self.conn.query_row("SELECT lufs, peak, secs FROM loudness WHERE key=?1 AND stamp=?2", params![key, stamp], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?)
    }
    pub fn loudness_put(&self, key: &str, stamp: i64, (lufs, peak, secs): (f32, f32, f32)) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO loudness(key,stamp,lufs,peak,secs) VALUES(?1,?2,?3,?4,?5)", params![key, stamp, lufs, peak, secs])?;
        Ok(())
    }

    pub fn lyrics_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT json FROM lyrics_cache WHERE key=?1", [key], |r| r.get(0)).optional()?)
    }
    pub fn lyrics_put(&self, key: &str, json: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO lyrics_cache(key,json) VALUES(?1,?2)", params![key, json])?;
        Ok(())
    }
    /// Songs liked on this device (Liquify's own list: files, YouTube Music's and Spotify's
    /// songs, no account needed) and when, newest first. A file is as the library has it now,
    /// and one that's gone stays, marked as not playable.
    pub fn device_likes(&self) -> Result<Vec<(Track, i64)>> {
        let mut st = self.conn.prepare("SELECT json, added_at FROM saved_tracks ORDER BY added_at DESC, rowid DESC")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        let mut out = vec![];
        for (j, at) in rows.flatten() {
            let Ok(mut t) = serde_json::from_str::<Track>(&j) else { continue };
            if t.is_local() {
                match self.track_by_path(&t.path)? {
                    Some(l) => t = l.to_track(),
                    None => t.playable = Path::new(&t.path).exists(),
                }
            }
            out.push((t, at));
        }
        Ok(out)
    }

    /// Their keys only (see `core/likes.rs`): what the hearts need at the start.
    pub fn device_like_keys(&self) -> Result<Vec<String>> {
        self.strings("SELECT uri FROM saved_tracks")
    }

    /// Likes `t` on this device (again: it keeps its date).
    pub fn like_on_device(&self, t: &Track) -> Result<()> {
        self.conn.execute("INSERT INTO saved_tracks(uri, json) VALUES(?1, ?2) ON CONFLICT(uri) DO UPDATE SET json = excluded.json", params![t.target(), serde_json::to_string(t)?])?;
        Ok(())
    }

    /// Takes a like off this device; what it was, so that Undo puts it back in its place.
    pub fn take_device_like(&self, key: &str) -> Result<Option<(String, i64)>> {
        let was = self.conn.query_row("SELECT json, added_at FROM saved_tracks WHERE uri = ?1", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        self.conn.execute("DELETE FROM saved_tracks WHERE uri = ?1", [key])?;
        Ok(was)
    }
    pub fn put_device_like(&self, key: &str, json: &str, at: i64) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO saved_tracks(uri, json, added_at) VALUES(?1, ?2, ?3)", params![key, json, at])?;
        Ok(())
    }

    fn strings(&self, sql: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(sql)?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// The YouTube Music and SoundCloud accounts' likes as last read, in their order. YouTube
    /// Music doesn't say when each was liked: a song new since the last read has that time,
    /// the first read's have none (0).
    pub fn account_likes(&self) -> Result<Vec<(Track, i64)>> {
        let mut st = self.conn.prepare("SELECT json, added_at FROM account_likes ORDER BY pos")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        Ok(rows.flatten().filter_map(|(j, at)| Some((serde_json::from_str(&j).ok()?, at))).collect())
    }
    pub fn account_like_keys(&self) -> Result<Vec<String>> {
        self.strings("SELECT uri FROM account_likes")
    }
    /// The likes of the account whose songs begin with `prefix`, as just read (newest first):
    /// each with when it was liked, 0 if it isn't said.
    pub fn put_account_likes(&self, prefix: &str, likes: &[(Track, i64)]) -> Result<()> {
        let new = likes.iter().map(|(t, _)| serde_json::to_string(t)).collect::<Result<Vec<_>, _>>()?;
        // (The same as before, at most visits: nothing to write.)
        let mut st = self.conn.prepare("SELECT json FROM account_likes WHERE uri GLOB ?1 || '*' ORDER BY pos")?;
        if st.query_map([prefix], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()? == new {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        let old: std::collections::HashMap<String, i64> = {
            let mut st = tx.prepare("SELECT uri, added_at FROM account_likes WHERE uri GLOB ?1 || '*'")?;
            st.query_map([prefix], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        tx.execute("DELETE FROM account_likes WHERE uri GLOB ?1 || '*'", [prefix])?;
        {
            let mut st = tx.prepare("INSERT OR IGNORE INTO account_likes(uri, json, added_at, pos) VALUES(?1, ?2, ?3, ?4)")?;
            for (i, (t, at)) in likes.iter().enumerate() {
                let at = if *at > 0 { *at } else { old.get(&t.uri).copied().unwrap_or(if old.is_empty() { 0 } else { now }) };
                st.execute(params![t.uri, new[i], at, i as i64])?;
            }
        }
        Ok(tx.commit()?)
    }
    /// One like that just reached the account, or left it.
    pub fn account_like(&self, t: &Track, on: bool) -> Result<()> {
        self.conn.execute("DELETE FROM account_likes WHERE uri = ?1", [&t.uri])?;
        if on {
            self.conn.execute(
                "INSERT INTO account_likes(uri, json, added_at, pos) VALUES(?1, ?2, strftime('%s','now'), (SELECT COALESCE(MIN(pos), 0) - 1 FROM account_likes))",
                params![t.uri, serde_json::to_string(t)?],
            )?;
        }
        Ok(())
    }

    /// Likes on their way to the YouTube Music or SoundCloud account, oldest first (Spotify's are in
    /// `core/writes.rs`).
    pub fn like_queue(&self) -> Result<Vec<(Track, bool)>> {
        let mut st = self.conn.prepare("SELECT json, liked FROM like_queue ORDER BY rowid")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))?;
        Ok(rows.flatten().filter_map(|(j, on)| Some((serde_json::from_str(&j).ok()?, on))).collect())
    }
    /// Queues one (`None`: it arrived, or was taken back).
    pub fn queue_like(&self, t: &Track, liked: Option<bool>) -> Result<()> {
        match liked {
            Some(on) => self.conn.execute("INSERT OR REPLACE INTO like_queue(uri, json, liked) VALUES(?1, ?2, ?3)", params![t.uri, serde_json::to_string(t)?, on])?,
            None => self.conn.execute("DELETE FROM like_queue WHERE uri = ?1", [&t.uri])?,
        };
        Ok(())
    }
    /// The account whose songs begin with `prefix` signed out: its likes and what was on its
    /// way there go.
    pub fn forget_account_likes(&self, prefix: &str) -> Result<()> {
        self.conn.execute("DELETE FROM account_likes WHERE uri GLOB ?1 || '*'", [prefix])?;
        self.conn.execute("DELETE FROM like_queue WHERE uri GLOB ?1 || '*'", [prefix])?;
        Ok(())
    }

    /// Songs liked in the other service too, from their card: (Spotify's, YouTube Music's).
    pub fn like_twins(&self) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare("SELECT a, b FROM like_twins")?;
        Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn add_like_twin(&self, a: &str, b: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO like_twins(a, b) VALUES(?1, ?2)", [a, b])?;
        Ok(())
    }

    /// Record a play (local file path or Spotify URI). Keeps the newest 200,000.
    pub fn history_add(&self, p: &Play) -> Result<()> {
        self.conn.execute(
            "INSERT INTO history(source,title,artist,album,target,main_artist,artist_uri,album_uri,art,duration_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![p.source, p.title, p.artist, p.album, p.target, p.main_artist, p.artist_uri, p.album_uri, p.art, p.duration_ms as i64],
        )?;
        // (Years of listening, some tens of MB at the very most.)
        self.conn.execute("DELETE FROM history WHERE id <= (SELECT MAX(id) FROM history) - 200000", [])?;
        Ok(())
    }
    /// `ms` more listened to the song of the last entry.
    pub fn history_heard(&self, ms: u64) -> Result<()> {
        if ms > 0 {
            self.conn.execute("UPDATE history SET ms = ms + ?1 WHERE id = (SELECT MAX(id) FROM history)", [ms as i64])?;
        }
        Ok(())
    }
    /// Every play since `from` (unix seconds) and before `to`, oldest first, for Wrapped.
    pub fn history_between(&self, from: i64, to: i64) -> Result<Vec<super::wrapped::Heard>> {
        let mut st = self.conn.prepare(
            "SELECT source,title,artist,album,target,main_artist,artist_uri,art,duration_ms,ms,album_uri,
                    strftime('%Y-%m-%d',played_at,'unixepoch','localtime'), CAST(strftime('%H',played_at,'unixepoch','localtime') AS INTEGER),
                    CAST(julianday(played_at,'unixepoch','localtime') + 0.5 AS INTEGER)
             FROM history WHERE played_at >= ?1 AND played_at < ?2 ORDER BY id",
        )?;
        let rows = st.query_map([from, to], |r| {
            Ok(super::wrapped::Heard {
                play: Play {
                    source: r.get(0)?,
                    title: r.get(1)?,
                    artist: r.get(2)?,
                    album: r.get(3)?,
                    target: r.get(4)?,
                    main_artist: r.get(5)?,
                    artist_uri: r.get(6)?,
                    art: r.get(7)?,
                    duration_ms: r.get::<_, i64>(8)?.max(0) as u64,
                    album_uri: r.get(10)?,
                },
                ms: r.get::<_, i64>(9)?.max(0) as u64,
                date: r.get(11)?,
                hour: r.get(12)?,
                day: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// The years (local time) with plays in them, newest first.
    pub fn history_years(&self) -> Result<Vec<i32>> {
        let mut st = self.conn.prepare("SELECT DISTINCT CAST(strftime('%Y',played_at,'unixepoch','localtime') AS INTEGER) AS y FROM history ORDER BY y DESC")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// The first second of a year, local time (unix).
    pub fn year_start(&self, year: i32) -> i64 {
        self.conn.query_row("SELECT CAST(strftime('%s', ?1, 'utc') AS INTEGER)", [format!("{year:04}-01-01 00:00:00")], |r| r.get(0)).unwrap_or(0)
    }
    /// Most recent distinct plays, newest first: (source, title, artist, album, target, played_at).
    pub fn history_recent(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let mut st = self.conn.prepare(
            "SELECT source,title,artist,album,target,MAX(played_at) AS t FROM (SELECT * FROM history ORDER BY id DESC LIMIT 2000) GROUP BY target ORDER BY t DESC, MAX(id) DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            Ok(HistoryEntry { source: r.get(0)?, title: r.get(1)?, artist: r.get(2)?, album: r.get(3)?, target: r.get(4)?, played_at: r.get(5)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    /// How often each song was played (by path or URI), for recommendations.
    pub fn play_counts(&self) -> Result<std::collections::HashMap<String, u32>> {
        let mut st = self.conn.prepare("SELECT target, COUNT(*) FROM (SELECT target FROM history ORDER BY id DESC LIMIT 5000) GROUP BY target")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn track_by_path(&self, path: &str) -> Result<Option<LocalTrack>> {
        Ok(self.conn.query_row("SELECT * FROM tracks WHERE path=?1", [path], row_to_track).optional()?)
    }

}

/// `table`'s rows that `from` still gives and `to` hasn't got.
fn copy_rows(from: &Connection, to: &Connection, table: &str, order: &str) -> Result<()> {
    let mut old = from.prepare(&format!("SELECT rowid AS row, * FROM {table} ORDER BY rowid {order}"))?;
    let known: Vec<String> = to.prepare(&format!("SELECT * FROM {table} LIMIT 0"))?.column_names().map(|c| c.to_string()).collect();
    let columns: Vec<(usize, String)> = old.column_names().enumerate().map(|(i, c)| (i, c.to_string())).filter(|(_, c)| known.contains(c) || (c == "row" && !known.contains(&"id".to_string()))).collect();
    let names: Vec<&str> = columns.iter().map(|(_, c)| if c == "row" { "rowid" } else { c }).collect();
    let mut put = to.prepare(&format!("INSERT OR IGNORE INTO {table}({}) VALUES({})", names.join(","), vec!["?"; names.len()].join(",")))?;
    let mut rows = old.query([])?;
    while let Some(r) = rows.next()? {
        let values = columns.iter().map(|(i, _)| r.get::<_, rusqlite::types::Value>(*i)).collect::<rusqlite::Result<Vec<_>>>()?;
        match put.execute(rusqlite::params_from_iter(values)) {
            // (A place in a playlist whose song is lost goes, too.)
            Err(e) if e.sqlite_error_code() != Some(rusqlite::ErrorCode::ConstraintViolation) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// One scan or import at a time: a scan would read files still being copied.
static FILES: Mutex<()> = Mutex::new(());

fn remember(marks: &mut std::collections::HashMap<String, String>, dir: &Path) {
    match dir_mark(dir) {
        Some(m) => marks.insert(dir.to_string_lossy().into_owned(), m),
        None => marks.remove(dir.to_string_lossy().as_ref()),
    };
}

/// Which directory this is, not just where: a drive's own folder and the empty one it leaves
/// behind when it's unplugged differ. None where that can't be told.
fn dir_mark(p: &Path) -> Option<String> {
    let m = std::fs::metadata(p).ok().filter(|m| m.is_dir())?;
    let born = m.created().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    #[cfg(unix)]
    return Some(format!("{born}:{}", std::os::unix::fs::MetadataExt::ino(&m)));
    #[cfg(not(unix))]
    Some(born.to_string())
}

#[cfg(unix)]
fn device(m: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(m)
}
#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

/// Incremental scan: only re-reads files whose mtime changed; drops rows for files that
/// disappeared from the scanned folders. The files are read with `lib` let go: the first
/// scan of a big library takes minutes, and hearts, history and searches need it meanwhile.
pub fn scan(lib: &Mutex<Library>, dirs: &[String]) -> Result<ScanReport> {
    let _one = FILES.lock();
    let mut rep = ScanReport::default();
    let known: std::collections::HashMap<String, i64> = {
        let l = lib.lock();
        let mut st = l.conn.prepare("SELECT path, mtime FROM tracks")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(|r| r.ok()).collect()
    };
    let save = |read: &mut Vec<(LocalTrack, i64)>| -> Result<()> {
        let l = lib.lock();
        let tx = l.conn.unchecked_transaction()?;
        for (t, mt) in read.drain(..) {
            l.upsert(&t, mt)?;
        }
        Ok(tx.commit()?)
    };
    let mut read = vec![];
    let mut seen = std::collections::HashSet::new();
    // Folders that didn't open, or whose reading broke off: what's in them isn't gone.
    let mut unread: Vec<PathBuf> = vec![];
    // The music folders and the drives mounted inside them, as they were when they last had
    // something in them (see `dir_mark`).
    let marks_before: std::collections::HashMap<String, String> = lib.lock().kv_get("folder_marks")?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    let mut marks = marks_before.clone();
    let has_files = |p: &Path| std::fs::read_dir(p).is_ok_and(|mut d| d.next().is_some());
    for dir in dirs {
        let root = Path::new(dir);
        // An unplugged drive can leave its folder behind, empty. The same folder as before,
        // now empty, was emptied.
        if !has_files(root) && (marks_before.get(dir).is_none() || dir_mark(root).as_ref() != marks_before.get(dir)) {
            unread.push(root.into());
            continue;
        }
        if has_files(root) {
            remember(&mut marks, root);
        }
        let root_dev = std::fs::metadata(root).map(|m| device(&m)).unwrap_or(0);
        for e in walkdir::WalkDir::new(root).follow_links(true) {
            let e = match e {
                Ok(e) => e,
                Err(e) => {
                    unread.push(e.path().unwrap_or(root).into());
                    continue;
                }
            };
            let p = e.path();
            if e.file_type().is_dir() && e.depth() > 0 && e.metadata().is_ok_and(|m| device(&m) != root_dev) && has_files(p) {
                remember(&mut marks, p);
            }
            if !e.file_type().is_file() || !is_audio(p) {
                continue;
            }
            rep.scanned += 1;
            let ps = p.to_string_lossy().into_owned();
            seen.insert(ps.clone());
            let mt = mtime(p);
            if known.get(&ps) == Some(&mt) {
                continue;
            }
            match read_track(p) {
                Ok(t) => {
                    read.push((t, mt));
                    rep.added_or_updated += 1;
                    if read.len() >= 100 {
                        save(&mut read)?;
                    }
                }
                Err(e) => {
                    if rep.errors.len() < 50 {
                        rep.errors.push(e.to_string());
                    }
                }
            }
        }
    }
    save(&mut read)?;
    // A drive inside a music folder that isn't there now.
    unread.extend(marks_before.iter().map(|(p, m)| (Path::new(p), m)).filter(|(p, m)| !has_files(p) && dir_mark(p).as_ref() != Some(m)).map(|(p, _)| p.to_path_buf()));
    if marks != marks_before {
        lib.lock().kv_put("folder_marks", &serde_json::to_string(&marks)?)?;
    }
    // Remove rows for vanished files that were inside the scanned roots.
    // A folder that can't be read now (an unplugged drive) keeps its songs, and their places in playlists.
    let gone: std::collections::HashSet<&String> = known.keys().filter(|p| !seen.contains(*p) && dirs.iter().any(|d| Path::new(p).starts_with(d)) && !unread.iter().any(|u| Path::new(p).starts_with(u))).collect();
    let l = lib.lock();
    // One moved or renamed is the same song at another place: its playlists and its heart go along.
    let mut all = if gone.is_empty() { vec![] } else { l.tracks(None)? };
    all.sort_by_key(|t| !known.contains_key(&t.path)); // (a file new here before a copy there was)
    let song = |t: &LocalTrack| (t.title.clone(), t.artist.clone(), t.album.clone(), t.duration_ms);
    let here: std::collections::HashMap<_, _> = all.iter().filter(|t| seen.contains(&t.path)).map(|t| (song(t), t)).collect();
    let tx = l.conn.unchecked_transaction()?;
    for old in all.iter().filter(|t| gone.contains(&t.path)) {
        let path = &old.path;
        if let Some(new) = here.get(&song(old)) {
            l.conn.execute("UPDATE playlist_tracks SET track_id=?2 WHERE track_id=?1", [old.id, new.id])?;
            l.conn.execute("UPDATE OR REPLACE saved_tracks SET uri=?2, json=json_set(json, '$.path', ?2) WHERE uri=?1", [path, &new.path])?;
        }
        l.conn.execute("DELETE FROM tracks WHERE path=?1", [path])?;
        rep.removed += 1;
    }
    tx.commit()?;
    Ok(rep)
}

/// Copy (or move) files into `<root>/Artist/Album/NN - Title.ext` and
/// register them. Existing files at the destination are never overwritten.
/// (`lib` is held only to register them, as in [`scan`].)
pub fn import(lib: &Mutex<Library>, files: &[String], root: &Path, move_files: bool) -> Result<ScanReport> {
    let _one = FILES.lock();
    let mut rep = ScanReport::default();
    let mut queue: Vec<PathBuf> = Vec::new();
    for f in files {
        let p = PathBuf::from(f);
        if p.is_dir() {
            queue.extend(walkdir::WalkDir::new(&p).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file() && is_audio(e.path())).map(|e| e.into_path()));
        } else if is_audio(&p) {
            queue.push(p);
        }
    }
    for src in queue {
        rep.scanned += 1;
        let res = (|| -> Result<()> {
            let t = read_track(&src)?;
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("bin");
            let mut dest = organized_path(root, &t, ext);
            if dest == src {
                lib.lock().upsert(&t, mtime(&src))?;
                return Ok(());
            }
            let mut n = 2;
            let stem = dest.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            while dest.exists() {
                dest.set_file_name(format!("{stem} ({n}).{}", ext.to_ascii_lowercase()));
                n += 1;
            }
            std::fs::create_dir_all(dest.parent().unwrap())?;
            if !(move_files && std::fs::rename(&src, &dest).is_ok()) {
                // (Half a copy, the drive full, isn't left in the library.)
                std::fs::copy(&src, &dest).inspect_err(|_| {
                    let _ = std::fs::remove_file(&dest);
                })?;
                if move_files {
                    std::fs::remove_file(&src)?;
                }
            }
            let mut t2 = t;
            t2.path = dest.to_string_lossy().into_owned();
            lib.lock().upsert(&t2, mtime(&dest))?;
            rep.added_or_updated += 1;
            Ok(())
        })();
        if let Err(e) = res {
            rep.errors.push(format!("{}: {e}", src.display()));
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(title: &str) -> LocalTrack {
        LocalTrack { path: format!("/m/{title}.flac"), title: title.into(), artist: "A".into(), album: "B".into(), album_artist: "A".into(), codec: "FLAC".into(), duration_ms: 1000, ..Default::default() }
    }

    #[test]
    fn songs_are_found_by_words_from_anywhere_in_any_case() {
        let l = Library::open_in_memory().unwrap();
        for (i, (title, artist, album)) in [("Élan", "Björk Ñu", "Été"), ("100% Pure_Love", "A\\B", "Х"), ("طير يا طير", "فيروز", "ليالي"), ("Copper Wire", "Glass Atlas", "Continents")].into_iter().enumerate() {
            l.upsert(&LocalTrack { path: format!("/m/{i}"), title: title.into(), artist: artist.into(), album: album.into(), ..t("x") }, 1).unwrap();
        }
        let find = |q: &str| l.tracks(Some(q)).unwrap().iter().map(|t| t.path[3..].to_string()).collect::<String>();
        for (q, want) in [("élan", "0"), ("ÉLAN björk", "0"), ("BJÖRK", "0"), ("100%", "1"), ("%", "1"), ("pure_", "1"), ("r_l", ""), ("a\\b", "1"), ("х", "1"), ("فيروز طير", "2"), ("atlas  copper", "3"), ("copper glass continents", "3"), ("copper björk", "")] {
            assert_eq!(find(q), want, "{q}");
        }
        assert_eq!(l.tracks(Some("  ")).unwrap().len(), 4);
    }

    /// Likes from before 0.6 (YouTube Music's songs only, in `saved_tracks`) stay as they are.
    #[test]
    fn likes_on_this_device_hold_any_song_and_undo_keeps_their_place() {
        let l = Library::open_in_memory().unwrap();
        let old = Track { uri: "ytmusic:track:v".into(), title: "Old".into(), playable: true, ..Default::default() };
        l.conn.execute("INSERT INTO saved_tracks(uri, json, added_at) VALUES(?1, ?2, 100)", params![old.uri, serde_json::to_string(&old).unwrap()]).unwrap();
        l.upsert(&t("File"), 1).unwrap();
        let file = l.tracks(None).unwrap()[0].to_track();
        l.like_on_device(&file).unwrap();
        l.like_on_device(&Track { uri: "spotify:track:a".into(), title: "Spot".into(), ..Default::default() }).unwrap();
        assert_eq!(l.device_like_keys().unwrap().len(), 3);
        let likes = l.device_likes().unwrap();
        assert_eq!((likes.len(), &likes[2]), (3, &(old.clone(), 100)));
        // Taken off and put back: where it was.
        let was = l.take_device_like(&old.uri).unwrap().unwrap();
        assert_eq!(l.device_likes().unwrap().len(), 2);
        l.put_device_like(&old.uri, &was.0, was.1).unwrap();
        assert_eq!(l.device_likes().unwrap()[2], (old, 100));
        // Its file went: the like stays, and says it doesn't play.
        l.conn.execute("DELETE FROM tracks", []).unwrap();
        let gone = l.device_likes().unwrap().into_iter().find(|(t, _)| t.is_local()).unwrap().0;
        assert_eq!((gone.title.as_str(), gone.playable), ("File", false));
    }

    #[test]
    fn the_accounts_likes_keep_their_order_and_new_ones_get_a_date() {
        let l = Library::open_in_memory().unwrap();
        let y = |id: &str| Track { uri: format!("ytmusic:track:{id}"), title: id.into(), ..Default::default() };
        let put = |v: &[Track]| l.put_account_likes("ytmusic:", &v.iter().map(|t| (t.clone(), 0)).collect::<Vec<_>>()).unwrap();
        put(&[y("a"), y("b")]);
        assert!(l.account_likes().unwrap().iter().all(|(_, at)| *at == 0), "when isn't known");
        put(&[y("new"), y("a"), y("b")]);
        let written = l.changes();
        put(&[y("new"), y("a"), y("b")]);
        assert_eq!(l.changes(), written, "the same likes read again: nothing written");
        l.account_like(&y("here"), true).unwrap();
        l.account_like(&y("b"), false).unwrap();
        let got = l.account_likes().unwrap();
        assert_eq!(got.iter().map(|(t, _)| t.title.as_str()).collect::<Vec<_>>(), ["here", "new", "a"]);
        assert!(got[0].1 > 0 && got[1].1 > 0 && got[2].1 == 0);
        // The queue holds the last word for each song, and goes with the account.
        l.queue_like(&y("q"), Some(true)).unwrap();
        l.queue_like(&y("q"), Some(false)).unwrap();
        assert_eq!(l.like_queue().unwrap(), [(y("q"), false)]);
        // Another account's are its own: neither read nor forgotten with these.
        let s = Track { uri: "soundcloud:track:sc.1".into(), title: "s".into(), ..Default::default() };
        l.put_account_likes("soundcloud:", &[(s.clone(), 77)]).unwrap();
        l.queue_like(&s, Some(true)).unwrap();
        l.forget_account_likes("ytmusic:").unwrap();
        assert_eq!((l.like_queue().unwrap(), l.account_likes().unwrap()), (vec![(s.clone(), true)], vec![(s, 77)]));
    }

    #[cfg(unix)]
    #[test]
    fn songs_in_a_folder_that_cant_be_read_now_stay() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for d in [&a, &b] {
            std::fs::create_dir(d).unwrap();
            write_wav(&d.join("x.wav"), 1);
        }
        let l = Mutex::new(Library::open_in_memory().unwrap());
        let root = [dir.path().to_string_lossy().into_owned()];
        assert_eq!(scan(&l, &root).unwrap().scanned, 2);
        std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0)).unwrap();
        std::fs::remove_file(b.join("x.wav")).unwrap();
        let rep = scan(&l, &root).unwrap();
        std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((rep.scanned, rep.removed), (0, 1), "only the one that was deleted");
    }

    /// A full drive kept Liquify from starting at all. (Here: the file the database needs
    /// beside it can't be made.)
    #[cfg(unix)]
    #[test]
    fn a_library_that_cant_be_written_still_opens_with_everything_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        {
            let l = Library::open(&path).unwrap();
            let id = l.upsert(&t("One"), 1).unwrap();
            let p = l.create_playlist("Mine").unwrap();
            l.playlist_add(p, &[id]).unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        std::os::unix::fs::symlink("nowhere", dir.path().join("library.sqlite3-shm")).unwrap();
        let l = Library::open(&path).unwrap();
        assert!(l.unsaved && !l.rescued);
        let p = &l.playlists().unwrap()[0];
        assert_eq!((p.name.as_str(), l.playlist(p.id).unwrap()[0].title.as_str()), ("Mine", "One"));
        l.kv_put("works", "yes").unwrap();
        drop(l);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(dir.path().join("library.sqlite3-shm")).unwrap();
        // Damaged as well, and no room for a new one: the damaged one stays where it is.
        std::fs::write(damage_note(&path), "").unwrap();
        std::fs::create_dir(dir.path().join("library.new")).unwrap();
        let l = Library::open(&path).unwrap();
        assert!(l.unsaved && l.tracks(None).unwrap().len() == 1);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(damage_note(&path).exists());
    }

    #[test]
    fn a_damaged_library_is_rescued_and_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite3");
        let aside = || std::fs::read_dir(dir.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("library.damaged-") && e.file_name().to_string_lossy().ends_with(".sqlite3")).count();
        {
            let l = Library::open(&path).unwrap();
            let tx = l.conn.unchecked_transaction().unwrap();
            let ids: Vec<i64> = (0..3000).map(|i| l.upsert(&t(&format!("a song with a long enough title, number {i}")), 1).unwrap()).collect();
            let p = l.create_playlist("Kept").unwrap();
            l.playlist_add(p, &[ids[0], ids[2999]]).unwrap();
            l.playlist_add_song(p, &Track { uri: "ytmusic:track:x".into(), title: format!("{} streamed", "-".repeat(31)), ..Default::default() }).unwrap();
            l.playlist_add(p, &[ids[1]]).unwrap();
            tx.commit().unwrap();
            l.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        }
        check_file(&path).unwrap();
        assert!(!Library::open(&path).unwrap().rescued, "nothing wrong with it");
        // Pages in the middle of the songs overwritten: it opens, and only the check sees it.
        let mut b = std::fs::read(&path).unwrap();
        let mid = b.len() / 2 / 4096 * 4096;
        b[mid..mid + 3 * 4096].fill(0xA5);
        std::fs::write(&path, &b).unwrap();
        check_file(&path).unwrap();
        assert!(!damage_note(&path).exists(), "looked at this week");
        Connection::open(&path).unwrap().execute("DELETE FROM kv", []).unwrap();
        check_file(&path).unwrap();
        assert!(damage_note(&path).exists());
        let l = Library::open(&path).unwrap();
        assert!(l.rescued && aside() == 1);
        let left = l.tracks(None).unwrap().len();
        assert!((2000..3000).contains(&left), "{left}");
        let p = &l.playlists().unwrap()[0];
        let songs: Vec<String> = l.playlist(p.id).unwrap().into_iter().map(|t| t.title[32..].to_string()).collect();
        assert_eq!((p.name.as_str(), songs), ("Kept", vec![" number 0".to_string(), " number 2999".into(), "streamed".into(), " number 1".into()]));
        drop(l);
        assert!(!Library::open(&path).unwrap().rescued, "once");
        // No database at all: a new, empty one, and Liquify starts.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&path, vec![7u8; 9000]).unwrap();
        assert!(Library::open(&path).unwrap().rescued && aside() == 2);
        // Something else in the way isn't damage.
        let other = dir.path().join("dir.sqlite3");
        std::fs::create_dir(&other).unwrap();
        assert!(Library::open(&other).unwrap().unsaved && other.is_dir() && aside() == 2);
        // A library that may only be read (Liquify was started with sudo once) shows what it has.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let may = |p: &Path, mode| std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
            let theirs = dir.path().join("theirs");
            let file = theirs.join("library.sqlite3");
            Library::open(&file).unwrap().create_playlist("Mine").unwrap();
            may(&file, 0o444);
            may(&theirs, 0o555);
            let l = Library::open(&file).unwrap();
            may(&theirs, 0o755);
            assert_eq!((l.unsaved, l.playlists().unwrap().len()), (true, 1));
        }
    }

    #[test]
    fn a_folder_emptied_on_purpose_and_an_unplugged_drive_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("music");
        let drive = root.join("drive");
        std::fs::create_dir_all(&drive).unwrap();
        for f in [root.join("a.wav"), drive.join("b.wav")] {
            write_wav(&f, 1);
        }
        let l = Mutex::new(Library::open_in_memory().unwrap());
        let dirs = [root.to_string_lossy().into_owned()];
        let paths = || l.lock().tracks(None).unwrap().len();
        assert_eq!(scan(&l, &dirs).unwrap().scanned, 2);
        // As if `drive` had been a drive's own folder: the one left behind is another.
        let key = drive.to_string_lossy().into_owned();
        let mut marks: std::collections::HashMap<String, String> = serde_json::from_str(&l.lock().kv_get("folder_marks").unwrap().unwrap()).unwrap();
        assert!(!marks.contains_key(&key), "a plain folder inside isn't a drive");
        marks.insert(key, "of the drive".into());
        l.lock().kv_put("folder_marks", &serde_json::to_string(&marks).unwrap()).unwrap();
        std::fs::remove_file(drive.join("b.wav")).unwrap();
        assert_eq!(scan(&l, &dirs).unwrap().removed, 0, "unplugged, its empty folder left");
        std::fs::remove_dir(&drive).unwrap();
        assert_eq!(scan(&l, &dirs).unwrap().removed, 0, "unplugged, its folder gone too");
        // The music folder: another one in its place keeps the songs, the same one emptied doesn't.
        let away = dir.path().join("away");
        std::fs::rename(&root, &away).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert_eq!((scan(&l, &dirs).unwrap().removed, paths()), (0, 2));
        std::fs::remove_dir(&root).unwrap();
        std::fs::rename(&away, &root).unwrap();
        std::fs::remove_file(root.join("a.wav")).unwrap();
        assert_eq!((scan(&l, &dirs).unwrap().removed, paths()), (1, 1), "emptied; the drive's song stays");
    }

    #[test]
    fn a_song_moved_or_renamed_keeps_its_playlists_and_its_heart() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["old", "new"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        let (a, b, moved) = (dir.path().join("old/a.wav"), dir.path().join("old/b.wav"), dir.path().join("new/a.wav"));
        write_wav(&a, 1);
        write_wav(&b, 2);
        let l = Mutex::new(Library::open_in_memory().unwrap());
        let dirs = [dir.path().to_string_lossy().into_owned()];
        scan(&l, &dirs).unwrap();
        let id = l.lock().create_playlist("Mine").unwrap();
        let songs = l.lock().tracks(None).unwrap();
        for t in songs {
            l.lock().playlist_add(id, &[t.id]).unwrap();
            l.lock().like_on_device(&t.to_track()).unwrap();
        }
        std::fs::rename(&a, &moved).unwrap();
        std::fs::remove_file(&b).unwrap();
        assert_eq!(scan(&l, &dirs).unwrap().removed, 2);
        let l = l.into_inner();
        let moved = moved.to_string_lossy().into_owned();
        assert_eq!(l.playlist(id).unwrap().iter().map(|t| t.path.clone()).collect::<Vec<_>>(), [moved.clone()], "b is gone for good");
        assert!(l.device_like_keys().unwrap().contains(&moved));
        assert!(l.device_likes().unwrap().iter().any(|(t, _)| t.path == moved && t.playable));
    }

    #[test]
    fn a_folder_taken_off_the_list_takes_its_songs_along() {
        let l = Library::open_in_memory().unwrap();
        let ids: Vec<i64> = ["/m/a.mp3", "/m/in a playlist.mp3", "/m/import/b.mp3", "/music/c.mp3"].into_iter().map(|p| l.upsert(&LocalTrack { path: p.into(), title: p.into(), ..Default::default() }, 0).unwrap()).collect();
        let list = l.create_playlist("P").unwrap();
        l.playlist_add(list, &ids[1..2]).unwrap();
        l.forget_folder("/m", &["/m/import".into(), String::new()]).unwrap();
        let left: Vec<String> = l.tracks(None).unwrap().into_iter().map(|t| t.path).collect();
        assert_eq!(left, ["/m/import/b.mp3", "/m/in a playlist.mp3", "/music/c.mp3"]);
    }

    #[test]
    fn a_name_with_a_backslash_is_found() {
        let l = Library::open_in_memory().unwrap();
        l.upsert(&t("AC\\DC 100%"), 0).unwrap();
        l.upsert(&t("ACDC"), 0).unwrap();
        let found = l.tracks(Some("C\\D")).unwrap();
        assert_eq!(found.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["AC\\DC 100%"]);
    }

    #[test]
    fn history_dedupes_and_orders() {
        let l = Library::open_in_memory().unwrap();
        let p = |source: &str, title: &str, target: &str| Play { source: source.into(), title: title.into(), artist: "x".into(), target: target.into(), ..Default::default() };
        l.history_add(&p("local", "A", "/a.flac")).unwrap();
        l.history_add(&p("spotify", "B", "spotify:track:b")).unwrap();
        l.history_heard(5000).unwrap();
        l.history_add(&p("local", "A", "/a.flac")).unwrap();
        let heard = l.history_between(0, i64::MAX).unwrap();
        assert_eq!(heard.iter().map(|h| h.ms).collect::<Vec<_>>(), [0, 5000, 0], "the time is the song's that played");
        assert_eq!(l.history_years().unwrap().len(), 1);
        let h = l.history_recent(10).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].target, "/a.flac");
        assert_eq!(h[1].source, "spotify");
    }

    #[test]
    fn a_history_from_before_wrapped_gets_its_times() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("l.sqlite3");
        Connection::open(&p).unwrap().execute_batch(
            "CREATE TABLE history(id INTEGER PRIMARY KEY, played_at INTEGER NOT NULL DEFAULT (strftime('%s','now')),
               source TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT NOT NULL, target TEXT NOT NULL);
             INSERT INTO history(played_at,source,title,artist,album,target) VALUES(1000,'local','A','x','y','/a'),(1012,'local','B','x','y','/b'),(9000,'local','C','x','y','/c');",
        ).unwrap();
        for _ in 0..2 {
            let l = Library::open(&p).unwrap();
            let ms: Vec<u64> = l.history_between(0, i64::MAX).unwrap().iter().map(|h| h.ms).collect();
            assert_eq!(ms, [12_000, 240_000, 240_000], "skipped after 12 s; then at most 4 minutes; done once");
        }
        let l = Library::open(&p).unwrap();
        let y = l.year_start(2026);
        assert!((1_767_139_200..=1_767_312_000).contains(&y), "{y}");
    }

    #[test]
    fn sanitize_strips_separators() {
        assert_eq!(sanitize("AC/DC: Live?"), "AC_DC_ Live_");
        assert_eq!(sanitize("  ..  "), "Unknown");
        assert_eq!(sanitize("../../etc"), "_.._etc");
        assert_eq!((sanitize(&"a".repeat(300)).len(), sanitize(&"音".repeat(300)).len()), (120, 228));
    }

    #[test]
    fn organized_layout() {
        let mut x = t("Song");
        x.track_no = Some(3);
        x.disc_no = Some(2);
        assert_eq!(organized_path(Path::new("/r"), &x, "FLAC"), PathBuf::from("/r/A/B/2-03 - Song.flac"));
        x.disc_no = Some(1);
        x.album.clear();
        assert_eq!(organized_path(Path::new("/r"), &x, "mp3"), PathBuf::from("/r/A/Singles/03 - Song.mp3"));
    }

    #[test]
    fn playlists_crud_and_order() {
        let l = Library::open_in_memory().unwrap();
        let a = l.upsert(&t("one"), 1).unwrap();
        let b = l.upsert(&t("two"), 1).unwrap();
        // upsert is idempotent on path
        assert_eq!(l.upsert(&t("one"), 2).unwrap(), a);
        let p = l.create_playlist("Mix").unwrap();
        l.playlist_add(p, &[b, a, b]).unwrap();
        let names = || l.playlist(p).unwrap().into_iter().map(|t| t.title).collect::<Vec<_>>();
        assert_eq!(names(), ["two", "one", "two"]);
        l.playlist_remove_at(p, 1).unwrap();
        assert_eq!(names(), ["two", "two"]);
        assert_eq!(l.playlists().unwrap()[0].track_count, 2);
        // Songs from elsewhere stand between the files, in the order they came.
        let song = |title: &str| Track { uri: format!("ytmusic:track:{title}"), title: title.into(), position: Some(7), ..Default::default() };
        l.playlist_add_song(p, &song("three")).unwrap();
        l.playlist_add_song(p, &l.track_by_path("/m/one.flac").unwrap().unwrap().to_track()).unwrap();
        l.playlist_add_song(p, &song("three")).unwrap();
        assert_eq!(names(), ["two", "two", "three", "one", "three"]);
        assert_eq!(l.playlists().unwrap()[0].track_count, 5);
        assert_eq!(l.playlist(p).unwrap()[2], Track { position: None, ..song("three") });
        assert_eq!(l.playlist_first(p).unwrap().unwrap().title, "two");
        assert!(l.playlist_add_song(p, &Track { path: "/not/here.mp3".into(), ..Default::default() }).is_err());
        l.playlist_remove_at(p, 2).unwrap();
        l.playlist_remove_at(p, 9).unwrap();
        assert_eq!(names(), ["two", "two", "one", "three"]);
        // A file an older Liquify put at a song's place: one at a time goes.
        l.conn.execute("INSERT INTO playlist_tracks SELECT playlist_id, ?1, pos FROM playlist_songs", [a]).unwrap();
        assert_eq!(names(), ["two", "two", "one", "one", "three"]);
        l.playlist_remove_at(p, 4).unwrap();
        assert_eq!(names(), ["two", "two", "one", "one"]);
        assert_eq!(l.tracks(Some("on")).unwrap().len(), 1);
        assert_eq!(l.tracks(Some("100%")).unwrap().len(), 0);
        l.delete_playlist(p).unwrap();
        assert!(l.playlists().unwrap().is_empty());
    }

    #[test]
    fn lyrics_cache_roundtrip() {
        let l = Library::open_in_memory().unwrap();
        assert!(l.lyrics_get("k").unwrap().is_none());
        l.lyrics_put("k", "{}").unwrap();
        assert_eq!(l.lyrics_get("k").unwrap().as_deref(), Some("{}"));
    }
    /// Minimal valid 16-bit PCM WAV (no tags -> title falls back to file stem).
    fn write_wav(path: &Path, secs: u32) {
        let rate = 8000u32;
        let n = rate * secs;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        b.resize(b.len() + (n * 2) as usize, 0);
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn import_copy_move_and_never_overwrite() {
        let base = std::env::temp_dir().join(format!("liquify-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        let lib_root = base.join("lib");
        std::fs::create_dir_all(&src).unwrap();
        write_wav(&src.join("Tune.wav"), 1);
        write_wav(&src.join("Moved.wav"), 2);
        let l = Mutex::new(Library::open_in_memory().unwrap());

        let r = import(&l, &[src.join("Tune.wav").to_string_lossy().into_owned()], &lib_root, false).unwrap();
        assert_eq!((r.scanned, r.added_or_updated, r.errors.len()), (1, 1, 0), "{:?}", r.errors);
        let dest = lib_root.join("Unknown").join("Singles").join("Tune.wav");
        assert!(dest.exists() && src.join("Tune.wav").exists(), "copy keeps source");

        // Importing again must not overwrite: it gets a numbered sibling.
        import(&l, &[src.join("Tune.wav").to_string_lossy().into_owned()], &lib_root, false).unwrap();
        assert!(lib_root.join("Unknown/Singles/Tune (2).wav").exists());

        let r = import(&l, &[src.join("Moved.wav").to_string_lossy().into_owned()], &lib_root, true).unwrap();
        assert_eq!(r.added_or_updated, 1);
        assert!(!src.join("Moved.wav").exists(), "move removes source");
        let t = l.lock().tracks(Some("Moved")).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].duration_ms / 1000, 2);
        assert_eq!(t[0].codec, "WAV");

        // Scan picks everything up and prunes deleted files.
        let l2 = Mutex::new(Library::open_in_memory().unwrap());
        let rep = scan(&l2, &[lib_root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(rep.scanned, 3);
        std::fs::remove_file(&dest).unwrap();
        let rep = scan(&l2, &[lib_root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((rep.scanned, rep.added_or_updated, rep.removed), (2, 0, 1));

        // An unplugged drive: its folder is gone, its songs stay.
        std::fs::rename(&lib_root, base.join("unplugged")).unwrap();
        let rep = scan(&l2, &[lib_root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((rep.scanned, rep.removed), (0, 0));
        assert_eq!(l2.lock().tracks(None).unwrap().len(), 2);
        // The same with its mount folder still there, empty.
        std::fs::create_dir(&lib_root).unwrap();
        let rep = scan(&l2, &[lib_root.to_string_lossy().into_owned()]).unwrap();
        assert_eq!((rep.scanned, rep.removed), (0, 0));
        // Two of a name with brackets: the name stays whole.
        write_wav(&src.join("Tune (Live).wav"), 1);
        for _ in 0..2 {
            import(&l, &[src.join("Tune (Live).wav").to_string_lossy().into_owned()], &lib_root, false).unwrap();
        }
        assert!(dest.with_file_name("Tune (Live) (2).wav").exists());
        std::fs::remove_dir_all(&base).ok();
    }
}

/// Embedded cover of an audio file, else `cover.jpg`/`folder.jpg`/… next to it.
pub fn artwork_for_path(path: &Path) -> Option<Vec<u8>> {
    if let Ok(tagged) = tags_of(path)
        && let Some(p) = tagged.tags().iter().flat_map(|tag| tag.pictures().iter()).next()
    {
        return Some(p.data().to_vec());
    }
    let dir = path.parent()?;
    ["cover.jpg", "cover.png", "folder.jpg", "front.jpg", "Cover.jpg", "Folder.jpg", "cover.webp"]
        .iter()
        .find_map(|n| std::fs::read(dir.join(n)).ok())
}

impl LocalTrack {
    /// As a playable list row.
    pub fn to_track(&self) -> crate::core::model::Track {
        let t = self;
        let mut q = t.codec.clone();
        match (t.bit_depth, t.sample_rate) {
            (Some(b), Some(r)) => q.push_str(&format!(" · {b}-bit / {} kHz", fmt_khz(r))),
            (None, Some(r)) => {
                if let Some(k) = t.bitrate_kbps {
                    q.push_str(&format!(" · {k} kbps"));
                }
                q.push_str(&format!(" · {} kHz", fmt_khz(r)));
            }
            _ => {}
        }
        crate::core::model::Track {
            id: t.id.to_string(),
            uri: String::new(),
            path: t.path.clone(),
            title: t.title.clone(),
            artists: if t.artist.is_empty() { vec![] } else { vec![(t.artist.clone(), String::new())] },
            album: t.album.clone(),
            album_id: album_key(t),
            album_uri: String::new(),
            duration_ms: t.duration_ms,
            explicit: false,
            playable: true,
            number: t.track_no,
            art: crate::core::model::Art::File(t.path.clone()),
            quality: q,
            position: None,
            linked: vec![],
        }
    }
}

fn fmt_khz(r: u32) -> String {
    if r.is_multiple_of(1000) { (r / 1000).to_string() } else { format!("{:.1}", r as f32 / 1000.0) }
}

pub fn album_key(t: &LocalTrack) -> String {
    let artist = if t.album_artist.is_empty() { &t.artist } else { &t.album_artist };
    format!("{}\u{1f}{}", artist, t.album)
}
