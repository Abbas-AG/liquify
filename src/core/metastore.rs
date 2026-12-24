//! Persistent Spotify metadata (SQLite, in the cache directory).
//!
//! Three kinds of rows, all re-fetchable, so the file is a cache:
//! * `entities`: track, album and artist objects by URI. Metadata rarely
//!   changes, so a playlist whose songs were seen before opens without
//!   asking Spotify for them again, also after a restart.
//! * `playlists`: one row per playlist: its revision, header and the item
//!   URIs **in Spotify's order** (a JSON array, so position = index and
//!   duplicates keep their places). A snapshot is only ever replaced whole,
//!   never merged with another revision.
//! * `collections`: Liked Songs, saved albums and followed artists, already
//!   sorted newest first.

use super::model::{self, Track};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Entity rows older than this are fetched again when next needed.
pub const ENTITY_MAX_AGE_SECS: i64 = 30 * 24 * 3600;

#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistSnap {
    pub id: String,
    /// Spotify's revision of the list (hex). Pages are only combined when
    /// they carry the same one.
    pub revision: String,
    /// name, description, owner, images (Web API shape).
    pub header: Value,
    /// Item URIs in playlist order.
    pub uris: Vec<String>,
    pub fetched_at: i64,
}

pub struct Store {
    conn: parking_lot::Mutex<Option<Connection>>,
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

const SCHEMA: &str = "
    PRAGMA journal_mode=WAL;
    PRAGMA synchronous=NORMAL;
    CREATE TABLE IF NOT EXISTS entities(uri TEXT PRIMARY KEY, json TEXT NOT NULL, fetched_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS playlists(id TEXT PRIMARY KEY, revision TEXT NOT NULL, header TEXT NOT NULL, uris TEXT NOT NULL, fetched_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS collections(name TEXT PRIMARY KEY, items TEXT NOT NULL, fetched_at INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS writes(id INTEGER PRIMARY KEY AUTOINCREMENT, edit TEXT NOT NULL, created_at INTEGER NOT NULL);
";

impl Store {
    /// Open (or create) the store. A damaged file is replaced: it's a cache.
    pub fn open(path: &Path) -> Self {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path).and_then(|c| c.execute_batch(SCHEMA).map(|_| c)).or_else(|e| {
            log::warn!("metadata store unusable ({e}); starting a new one");
            let _ = std::fs::remove_file(path);
            Connection::open(path).and_then(|c| c.execute_batch(SCHEMA).map(|_| c))
        });
        Self { conn: parking_lot::Mutex::new(conn.ok()) }
    }

    pub fn in_memory() -> Self {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        Self { conn: parking_lot::Mutex::new(Some(c)) }
    }

    fn with<T: Default>(&self, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> T {
        let mut g = self.conn.lock();
        let Some(c) = g.as_mut() else { return T::default() };
        f(c).unwrap_or_else(|e| {
            log::debug!("metadata store: {e}");
            T::default()
        })
    }

    /// Fresh entities for `uris` (missing and expired ones are left out).
    pub fn entities(&self, uris: &[String]) -> HashMap<String, Value> {
        self.entities_as(uris, |j| serde_json::from_str(j).ok())
    }

    /// ... as the songs they are: a list of thousands opens without building each one's JSON.
    pub fn tracks(&self, uris: &[String]) -> HashMap<String, Track> {
        self.entities_as(uris, model::track_from_json)
    }

    fn entities_as<T>(&self, uris: &[String], read: impl Fn(&str) -> Option<T>) -> HashMap<String, T> {
        let oldest = now() - ENTITY_MAX_AGE_SECS;
        self.with(|c| {
            let mut stmt = c.prepare_cached("SELECT json FROM entities WHERE uri = ?1 AND fetched_at >= ?2")?;
            let mut out = HashMap::with_capacity(uris.len());
            for u in uris {
                if out.contains_key(u) {
                    continue;
                }
                if let Some(Some(v)) = stmt.query_row(params![u, oldest], |r| Ok(r.get_ref(0)?.as_str().ok().and_then(&read))).optional()? {
                    out.insert(u.clone(), v);
                }
            }
            Ok(out)
        })
    }

    /// Counts every change made here: the same number, the same contents.
    pub fn changes(&self) -> u64 {
        self.conn.lock().as_ref().map_or(0, |c| c.total_changes())
    }

    pub fn put_entities(&self, items: &[(String, Value)]) {
        if items.is_empty() {
            return;
        }
        let t = now();
        self.with(|c| {
            let tx = c.transaction()?;
            {
                let mut stmt = tx.prepare_cached("INSERT OR REPLACE INTO entities(uri, json, fetched_at) VALUES (?1, ?2, ?3)")?;
                for (u, v) in items {
                    stmt.execute(params![u, v.to_string(), t])?;
                }
            }
            tx.commit()
        })
    }

    pub fn playlist(&self, id: &str) -> Option<PlaylistSnap> {
        self.with(|c| {
            c.query_row("SELECT revision, header, uris, fetched_at FROM playlists WHERE id = ?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
            })
            .optional()
        })
        .and_then(|(revision, header, uris, fetched_at)| {
            Some(PlaylistSnap {
                id: id.to_string(),
                revision,
                header: serde_json::from_str(&header).ok()?,
                uris: serde_json::from_str(&uris).ok()?,
                fetched_at,
            })
        })
    }

    /// Replace the stored snapshot (never merges with an older one).
    pub fn put_playlist(&self, s: &PlaylistSnap) {
        let uris = serde_json::to_string(&s.uris).unwrap_or_default();
        self.with(|c| {
            c.execute(
                "INSERT OR REPLACE INTO playlists(id, revision, header, uris, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![s.id, s.revision, s.header.to_string(), uris, s.fetched_at],
            )
            .map(|_| ())
        })
    }

    /// A stored collection list: (uri, added_at) newest first, and when it was read.
    pub fn collection(&self, name: &str) -> Option<(Vec<(String, i64)>, i64)> {
        self.with(|c| {
            c.query_row("SELECT items, fetched_at FROM collections WHERE name = ?1", [name], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .optional()
        })
        .and_then(|(items, t)| Some((serde_json::from_str(&items).ok()?, t)))
    }

    pub fn put_collection(&self, name: &str, items: &[(String, i64)]) {
        let j = serde_json::to_string(items).unwrap_or_default();
        self.with(|c| c.execute("INSERT OR REPLACE INTO collections(name, items, fetched_at) VALUES (?1, ?2, ?3)", params![name, j, now()]).map(|_| ()))
    }

    pub fn forget_collection(&self, name: &str) {
        self.with(|c| c.execute("DELETE FROM collections WHERE name = ?1", [name]).map(|_| ()))
    }

    /// Stored entities whose name (or first artist's name) contains `q`
    /// (case-insensitive), for one URI kind ("track", "album", "artist").
    pub fn search(&self, kind: &str, q: &str, limit: usize) -> Vec<(String, Value)> {
        let pattern = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let prefix = format!("spotify:{kind}:%");
        self.with(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT uri, json FROM entities WHERE uri LIKE ?1 AND (json_extract(json, '$.name') LIKE ?2 ESCAPE '\\' OR json_extract(json, '$.artists[0].name') LIKE ?2 ESCAPE '\\') LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![prefix, pattern, limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.filter_map(|r| r.ok()).filter_map(|(u, j)| Some((u, serde_json::from_str(&j).ok()?))).collect())
        })
    }

    /// Songs Spotify keeps from this account's country (stored as not playable) whose
    /// title, artists or album hold every word of `q`. Spotify's own search leaves them out.
    pub fn search_unplayable(&self, q: &str, limit: usize) -> Vec<(String, Value)> {
        let words: Vec<String> = q.split_whitespace().filter(|w| w.chars().count() >= 2).take(6).map(|w| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))).collect();
        if words.is_empty() {
            return vec![];
        }
        let mut sql = String::from("SELECT uri, json FROM entities WHERE uri LIKE 'spotify:track:%' AND json_extract(json, '$.is_playable') = 0");
        for i in 0..words.len() {
            sql.push_str(&format!(" AND (json_extract(json, '$.name') || ' ' || ifnull(json_extract(json, '$.artists[0].name'), '') || ' ' || ifnull(json_extract(json, '$.artists[1].name'), '') || ' ' || ifnull(json_extract(json, '$.album.name'), '')) LIKE ?{} ESCAPE '\\'", i + 1));
        }
        sql.push_str(&format!(" LIMIT {limit}"));
        self.with(|c| {
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(words.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.filter_map(|r| r.ok()).filter_map(|(u, j)| Some((u, serde_json::from_str(&j).ok()?))).collect())
        })
    }

    /// Forget a playlist snapshot (it was edited).
    pub fn forget_playlist(&self, id: &str) {
        self.with(|c| c.execute("DELETE FROM playlists WHERE id = ?1", [id]).map(|_| ()))
    }

    /// Edits waiting to reach Spotify, oldest first (see `writes.rs`).
    pub fn pending_edits<T: serde::de::DeserializeOwned>(&self) -> Vec<(i64, T)> {
        self.with(|c| {
            let mut stmt = c.prepare_cached("SELECT id, edit FROM writes ORDER BY id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.filter_map(|r| r.ok()).filter_map(|(id, j)| Some((id, serde_json::from_str(&j).ok()?))).collect())
        })
    }

    pub fn push_edit<T: serde::Serialize>(&self, edit: &T) {
        let j = serde_json::to_string(edit).unwrap_or_default();
        self.with(|c| c.execute("INSERT INTO writes(edit, created_at) VALUES (?1, ?2)", params![j, now()]).map(|_| ()))
    }

    pub fn remove_edit(&self, id: i64) {
        self.with(|c| c.execute("DELETE FROM writes WHERE id = ?1", [id]).map(|_| ()))
    }

    /// Forget everything (logout), including edits not yet sent.
    pub fn clear(&self) {
        self.with(|c| c.execute_batch("DELETE FROM entities; DELETE FROM playlists; DELETE FROM collections; DELETE FROM writes;"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn songs_spotify_keeps_from_this_country_are_found_by_every_word() {
        let s = Store::in_memory();
        let song = |id: &str, name: &str, artist: &str, playable: bool| {
            (format!("spotify:track:{id}"), json!({"name": name, "artists": [{"name": artist}], "album": {"name": "Flower Boy"}, "is_playable": playable}))
        };
        s.put_entities(&[
            song("a", "See You Again (feat. Kali Uchis)", "Tyler, The Creator", false),
            song("b", "See You Again (feat. Charlie Puth)", "Wiz Khalifa", true),
            song("c", "Boredom", "Tyler, The Creator", false),
        ]);
        let found = |q: &str| s.search_unplayable(q, 10).into_iter().map(|(u, _)| u).collect::<Vec<_>>();
        assert_eq!(found("see you again"), vec!["spotify:track:a"], "only the one Spotify keeps from here");
        assert_eq!(found("see you again tyler"), vec!["spotify:track:a"], "words across title and artist");
        assert_eq!(found("flower boy boredom"), vec!["spotify:track:c"], "the album counts too");
        assert!(found("see you again wiz").is_empty());
        assert!(found("%").is_empty(), "too short to mean anything");
    }

    #[test]
    fn playlist_snapshot_roundtrip_keeps_order_and_duplicates() {
        let s = Store::in_memory();
        let uris: Vec<String> = ["c", "a", "b", "a", "c"].iter().map(|x| format!("spotify:track:{x}")).collect();
        let snap = PlaylistSnap { id: "p".into(), revision: "r1".into(), header: json!({"name": "N"}), uris: uris.clone(), fetched_at: 5 };
        s.put_playlist(&snap);
        assert_eq!(s.playlist("p"), Some(snap.clone()));
        // A new revision replaces the whole list.
        let snap2 = PlaylistSnap { revision: "r2".into(), uris: vec![uris[1].clone()], ..snap };
        s.put_playlist(&snap2);
        assert_eq!(s.playlist("p").unwrap().uris, vec![uris[1].clone()]);
        assert_eq!(s.playlist("missing"), None);
    }

    #[test]
    fn entities_and_collections() {
        let s = Store::in_memory();
        s.put_entities(&[("spotify:track:a".into(), json!({"name": "A"}))]);
        let before = s.changes();
        let got = s.entities(&["spotify:track:a".into(), "spotify:track:b".into(), "spotify:track:a".into()]);
        assert_eq!(s.changes(), before);
        s.put_entities(&[("spotify:track:z".into(), json!({"name": "Z", "avail": 2}))]);
        assert!(s.changes() > before);
        assert_eq!(got.len(), 1);
        assert_eq!(got["spotify:track:a"]["name"], "A");
        s.put_collection("tracks", &[("u2".into(), 20), ("u1".into(), 10)]);
        assert_eq!(s.collection("tracks").unwrap().0, vec![("u2".to_string(), 20), ("u1".to_string(), 10)]);
        s.put_entities(&[("spotify:track:b".into(), json!({"name": "Blue 100%", "artists": [{"name": "Zed"}]})), ("spotify:album:c".into(), json!({"name": "blue"}))]);
        assert_eq!(s.search("track", "BLUE", 10).len(), 1);
        assert_eq!(s.search("track", "zed", 10).len(), 1);
        assert_eq!(s.search("track", "100%", 10).len(), 1);
        assert_eq!(s.search("track", "1_0", 10).len(), 0);
        assert_eq!(s.search("album", "blu", 10).len(), 1);
        s.clear();
        assert!(s.collection("tracks").is_none());
        assert!(s.entities(&["spotify:track:a".into()]).is_empty());
    }
}
