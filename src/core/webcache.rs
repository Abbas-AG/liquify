//! Persistent Web API response cache.
//!
//! Liquify signs in with Spotify's desktop client ID, which every
//! librespot-based app shares, and Spotify rate-limits the Web API per
//! client ID — so every request avoided helps. GET responses are kept in
//! SQLite with per-endpoint freshness; expired copies are still served
//! (and refreshed in the background) by the request manager in
//! `spotify_api`, and writes invalidate what they change.

use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIN: u64 = 60;
const HOUR: u64 = 3600;
const DAY: u64 = 86400;

/// How long a GET response stays fresh. `None` = never cache (live player state).
pub fn ttl_for(path: &str) -> Option<Duration> {
    let p = path.split('?').next().unwrap_or(path);
    let secs = if p.starts_with("/me/player/recently-played") {
        3 * MIN
    } else if p.starts_with("/me/player") {
        return None;
    } else if p == "/me" {
        6 * HOUR
    } else if p.starts_with("/me/top/") {
        12 * HOUR
    } else if p.starts_with("/albums/") || p.starts_with("/tracks/") {
        7 * DAY
    } else if p.starts_with("/artists/") {
        DAY
    } else if p.starts_with("/search") {
        HOUR
    } else if p.starts_with("/me/") || p.starts_with("/playlists/") {
        10 * MIN
    } else {
        5 * MIN
    };
    Some(Duration::from_secs(secs))
}

/// Cache key prefixes a write to `path` makes stale.
pub fn invalidated_by(path: &str) -> Vec<String> {
    let p = path.split('?').next().unwrap_or(path);
    if p.starts_with("/me/library") {
        return ["/me/tracks", "/me/albums", "/me/following", "/me/library/contains"].map(String::from).to_vec();
    }
    if p.starts_with("/me/playlists") {
        return vec!["/me/playlists".into()];
    }
    if let Some(rest) = p.strip_prefix("/playlists/") {
        let id = rest.split('/').next().unwrap_or("");
        return vec![format!("/playlists/{id}"), "/me/playlists".into()];
    }
    vec![]
}

/// Stable key: path + sorted query.
pub fn cache_key(path: &str, query: Option<&[(String, String)]>) -> String {
    let mut q: Vec<String> = query.unwrap_or(&[]).iter().map(|(k, v)| format!("{k}={v}")).collect();
    q.sort();
    if q.is_empty() { path.to_string() } else { format!("{path}?{}", q.join("&")) }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub struct WebCache {
    conn: Mutex<Option<Connection>>,
}

impl WebCache {
    pub fn open(path: &Path) -> Self {
        let conn = (|| -> Result<Connection> {
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d)?;
            }
            let c = Connection::open(path)?;
            c.execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
                 CREATE TABLE IF NOT EXISTS responses(key TEXT PRIMARY KEY, body TEXT NOT NULL, fetched_at INTEGER NOT NULL);",
            )?;
            Ok(c)
        })()
        .map_err(|e| log::warn!("Web API cache disabled: {e}"))
        .ok();
        let me = Self { conn: Mutex::new(conn) };
        me.prune();
        me
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn in_memory() -> Self {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE responses(key TEXT PRIMARY KEY, body TEXT NOT NULL, fetched_at INTEGER NOT NULL);").unwrap();
        Self { conn: Mutex::new(Some(c)) }
    }

    /// Cached body and its age.
    pub fn get(&self, key: &str) -> Option<(Value, Duration)> {
        let g = self.conn.lock();
        let c = g.as_ref()?;
        let row: Option<(String, i64)> = c
            .query_row("SELECT body, fetched_at FROM responses WHERE key=?1", [key], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()
            .flatten();
        let (body, at) = row?;
        let v = serde_json::from_str(&body).ok()?;
        Some((v, Duration::from_secs(now().saturating_sub(at as u64))))
    }

    pub fn put(&self, key: &str, v: &Value) {
        if let Some(c) = self.conn.lock().as_ref() {
            let _ = c.execute("INSERT OR REPLACE INTO responses(key, body, fetched_at) VALUES(?1, ?2, ?3)", params![key, v.to_string(), now() as i64]);
        }
    }

    /// Drops one answer (exactly `key`).
    pub fn forget(&self, key: &str) {
        if let Some(c) = self.conn.lock().as_ref() {
            let _ = c.execute("DELETE FROM responses WHERE key = ?1", [key]);
        }
    }

    pub fn invalidate(&self, prefixes: &[String]) {
        if let Some(c) = self.conn.lock().as_ref() {
            for p in prefixes {
                let like = format!("{}%", p.replace('%', "\\%").replace('_', "\\_"));
                let _ = c.execute("DELETE FROM responses WHERE key LIKE ?1 ESCAPE '\\'", [like]);
            }
        }
    }

    /// Wipe everything (logout: cached data belongs to that account).
    pub fn clear(&self) {
        if let Some(c) = self.conn.lock().as_ref() {
            let _ = c.execute("DELETE FROM responses", []);
        }
    }

    /// Drop copies too old to be worth showing (startup housekeeping).
    fn prune(&self) {
        if let Some(c) = self.conn.lock().as_ref() {
            let _ = c.execute("DELETE FROM responses WHERE fetched_at < ?1", [now().saturating_sub(30 * DAY) as i64]);
        }
    }

    #[cfg(test)]
    pub fn with_conn<R>(&self, f: impl FnOnce(&Connection) -> R) -> Option<R> {
        self.conn.lock().as_ref().map(f)
    }
}

pub fn human_wait(d: Duration) -> String {
    let s = d.as_secs();
    if s < 90 {
        format!("{s} s")
    } else if s < 2 * 3600 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{} h", s.div_ceil(3600))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ttls() {
        assert_eq!(ttl_for("/me/player/queue"), None);
        assert_eq!(ttl_for("/me/player"), None);
        assert_eq!(ttl_for("/me/player/recently-played"), Some(Duration::from_secs(180)));
        assert_eq!(ttl_for("/albums/x"), Some(Duration::from_secs(7 * DAY)));
        assert_eq!(ttl_for("/me"), Some(Duration::from_secs(6 * HOUR)));
        assert_eq!(ttl_for("/me/tracks"), Some(Duration::from_secs(600)));
        assert_eq!(ttl_for("/search?q=x"), Some(Duration::from_secs(HOUR)));
    }

    #[test]
    fn writes_invalidate_what_they_change() {
        let c = WebCache::in_memory();
        for k in ["/me/tracks?limit=50&offset=0", "/me/library/contains?uris=a", "/playlists/P1/items?offset=0", "/playlists/P2", "/me/playlists?limit=50", "/albums/A"] {
            c.put(k, &json!({"k": k}));
        }
        c.invalidate(&invalidated_by("/me/library"));
        assert!(c.get("/me/tracks?limit=50&offset=0").is_none());
        assert!(c.get("/me/library/contains?uris=a").is_none());
        assert!(c.get("/albums/A").is_some());
        c.invalidate(&invalidated_by("/playlists/P1/items"));
        assert!(c.get("/playlists/P1/items?offset=0").is_none());
        assert!(c.get("/me/playlists?limit=50").is_none());
        assert!(c.get("/playlists/P2").is_some(), "other playlists stay cached");
        c.clear();
        assert!(c.get("/albums/A").is_none());
    }

    #[test]
    fn keys_ignore_query_order() {
        let a = cache_key("/search", Some(&[("q".into(), "x".into()), ("type".into(), "track".into())]));
        let b = cache_key("/search", Some(&[("type".into(), "track".into()), ("q".into(), "x".into())]));
        assert_eq!(a, b);
        assert_eq!(cache_key("/me", None), "/me");
    }

    #[test]
    fn human_waits() {
        assert_eq!(human_wait(Duration::from_secs(30)), "30 s");
        assert_eq!(human_wait(Duration::from_secs(600)), "10 min");
        assert_eq!(human_wait(Duration::from_secs(4 * 3600)), "4 h");
    }
}
