//! ListenBrainz: what's listened to is counted in the listener's open profile there, with the
//! token from their own settings page (no key of Liquify's is in between).
//!
//! What's sent is read from the history, which knows how long each song was really heard: so
//! plays without a connection go out with a later one, and none goes twice. Sent is the time
//! of the last play that went ([`SENT`]); nothing from before the sign-in does.

use super::config;
use super::library::{Library, Play};
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// The history's time up to which plays were sent.
const SENT: &str = "listens_sent";
/// ListenBrainz takes 1000 in one go; fewer keep each request small.
const AT_ONCE: usize = 200;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Account {
    token: String,
    pub name: String,
    /// ListenBrainz took the token no more.
    pub ended: bool,
}

static ACCOUNT: LazyLock<Mutex<Option<Account>>> = LazyLock::new(|| Mutex::new(std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok())));
static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| crate::http_client_builder().connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(25)).build().unwrap_or_default());
/// One at a time: two would send the same plays.
static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn file() -> std::path::PathBuf {
    config::config_dir().join("listenbrainz-account.json")
}
fn base() -> String {
    // (Tests have a server of their own.)
    std::env::var("LIQUIFY_LISTENS").unwrap_or_else(|_| "https://api.listenbrainz.org".into())
}

pub fn current() -> Option<Account> {
    ACCOUNT.lock().clone()
}
fn keep(a: Option<Account>) -> Result<()> {
    let r = match &a {
        Some(a) => config::write_private(&file(), &serde_json::to_vec(a)?, 0o600),
        None => std::fs::remove_file(file()).or(Ok(())),
    };
    *ACCOUNT.lock() = a;
    r
}

/// Asks ListenBrainz whose token this is, and keeps it. Plays count from now on.
pub async fn sign_in(lib: Arc<Mutex<Library>>, token: &str) -> Result<String> {
    let token = token.trim().to_string();
    // (It goes into a header: a token is letters, digits and dashes.)
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        bail!("That isn't a ListenBrainz token. Copy it from listenbrainz.org/settings");
    }
    let r = HTTP.get(format!("{}/1/validate-token", base())).header("Authorization", format!("Token {token}")).send().await.context("ListenBrainz can't be reached right now")?;
    let v: Value = r.json().await.context("ListenBrainz gave no answer Liquify understands")?;
    if v["valid"] != true {
        bail!("ListenBrainz doesn't know this token. Copy it again from listenbrainz.org/settings");
    }
    let name = v["user_name"].as_str().unwrap_or_default().to_string();
    // The same one again, after its token changed, goes on where it was.
    let again = current().is_some_and(|a| a.name == name);
    tokio::task::spawn_blocking(move || {
        let l = lib.lock();
        if again && l.kv_get(SENT)?.is_some() { Ok(()) } else { start_now(&l) }
    })
    .await??;
    keep(Some(Account { token, name: name.clone(), ended: false }))?;
    Ok(name)
}

pub fn sign_out() -> Result<()> {
    keep(None)
}

fn start_now(l: &Library) -> Result<()> {
    l.conn.execute("INSERT OR REPLACE INTO kv(key, value) VALUES(?1, strftime('%s','now'))", [SENT])?;
    Ok(())
}

/// Plays to send, oldest first, and the time up to which that is all of them. A song counts
/// once half of it was heard, or four minutes (ListenBrainz's own rule); `playing`: the last
/// one is still on.
fn waiting(l: &Library, playing: bool) -> Result<(Vec<Value>, Option<i64>)> {
    let from: i64 = l.kv_get(SENT)?.and_then(|v| v.parse().ok()).unwrap_or(i64::MAX);
    let mut st = l.conn.prepare(
        "SELECT played_at, title, artist, album, source, target, duration_ms, ms FROM history
         WHERE played_at > ?1 AND (?2 = 0 OR id < (SELECT MAX(id) FROM history)) ORDER BY played_at, id LIMIT ?3",
    )?;
    let rows = st.query_map(params![from, playing, AT_ONCE as i64], |r| {
        let (at, title, artist, album): (i64, String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
        let (source, target): (String, String) = (r.get(4)?, r.get(5)?);
        let (length, heard): (i64, i64) = (r.get(6)?, r.get(7)?);
        let counts = !title.is_empty() && !artist.is_empty() && heard >= 30_000.min(length.max(1)) && heard >= (length / 2).min(240_000);
        Ok((at, counts.then(|| json!({ "listened_at": at, "track_metadata": song(&title, &artist, &album, &source, &target, length) }))))
    })?;
    let all = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let upto = all.last().map(|(at, _)| *at);
    Ok((all.into_iter().filter_map(|(_, v)| v).collect(), upto))
}

fn song(title: &str, artist: &str, album: &str, source: &str, target: &str, length_ms: i64) -> Value {
    let mut info = json!({ "media_player": "Liquify", "submission_client": "Liquify", "submission_client_version": env!("CARGO_PKG_VERSION") });
    if length_ms > 0 {
        info["duration_ms"] = length_ms.into();
    }
    // (Of a file on this device nothing but its tags: no path leaves it.)
    if let Some(s) = match source {
        "spotify" => Some("spotify.com"),
        "youtube" => Some("music.youtube.com"),
        "soundcloud" => Some("soundcloud.com"),
        _ => None,
    } {
        info["music_service"] = s.into();
        if let Some(link) = super::model::share_link(target) {
            info["origin_url"] = link.into();
        }
    }
    let mut m = json!({ "artist_name": artist, "track_name": title, "additional_info": info });
    if !album.is_empty() {
        m["release_name"] = album.into();
    }
    m
}

async fn post(a: &Account, kind: &str, payload: Vec<Value>) -> Result<()> {
    let r = HTTP
        .post(format!("{}/1/submit-listens", base()))
        .header("Authorization", format!("Token {}", a.token))
        .json(&json!({ "listen_type": kind, "payload": payload }))
        .send()
        .await?;
    let status = r.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        // (Unless another was signed in meanwhile.)
        let now = current().filter(|now| now.token == a.token);
        if let Some(now) = now {
            keep(Some(Account { ended: true, ..now }))?;
        }
    }
    if status == reqwest::StatusCode::BAD_REQUEST {
        // (It never takes them, however often they come: the next ones must not wait for these.)
        log::warn!("listens: ListenBrainz refused {kind}");
        return Ok(());
    }
    if !status.is_success() {
        bail!("ListenBrainz answered {status}");
    }
    Ok(())
}

/// A song began, and the history has it (None: Liquify starts, nothing plays yet): what was
/// heard before it goes out, and what's playing now shows in the profile.
pub async fn tell(lib: Arc<Mutex<Library>>, now: Option<Play>) {
    let Some(a) = current().filter(|a| !a.ended) else { return };
    let playing = now.is_some();
    if let Some(p) = now.filter(|p| !p.title.is_empty() && !p.artist.is_empty()) {
        let m = song(&p.title, &p.artist, &p.album, &p.source, &p.target, p.duration_ms as i64);
        if let Err(e) = post(&a, "playing_now", vec![json!({ "track_metadata": m })]).await {
            log::info!("listens: {e:#}");
            return; // (What waits goes with a later song.)
        }
    }
    let _one = SENDING.lock().await;
    // (A month without a connection in a few requests; the rest with the next song.)
    for _ in 0..5 {
        let l = lib.clone();
        let (plays, upto) = match tokio::task::spawn_blocking(move || waiting(&l.lock(), playing)).await {
            Ok(Ok(w)) => w,
            Ok(Err(e)) => return log::warn!("listens: {e:#}"),
            Err(_) => return,
        };
        let Some(upto) = upto else { return };
        if !plays.is_empty() {
            let kind = if plays.len() == 1 { "single" } else { "import" };
            if let Err(e) = post(&a, kind, plays).await {
                return log::info!("listens: {e:#}");
            }
        }
        let l = lib.clone();
        if !matches!(tokio::task::spawn_blocking(move || l.lock().kv_put(SENT, &upto.to_string())).await, Ok(Ok(()))) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn played(l: &Library, at: i64, title: &str, length: u64, heard: u64) {
        l.history_add(&Play { source: "youtube".into(), title: title.into(), artist: "A".into(), target: format!("yt:{title}"), duration_ms: length, ..Default::default() }).unwrap();
        l.history_heard(heard).unwrap();
        l.conn.execute("UPDATE history SET played_at = ?1 WHERE id = (SELECT MAX(id) FROM history)", [at]).unwrap();
    }
    fn names(v: &[Value]) -> Vec<&str> {
        v.iter().map(|p| p["track_metadata"]["track_name"].as_str().unwrap()).collect()
    }

    #[test]
    fn plays_count_by_what_was_heard_and_go_once() {
        let l = Library::open_in_memory().unwrap();
        played(&l, 100, "before", 200_000, 200_000);
        assert!(waiting(&l, false).unwrap().1.is_none(), "not signed in: nothing waits");
        l.kv_put(SENT, "100").unwrap();
        played(&l, 200, "half", 200_000, 100_000);
        played(&l, 300, "skipped", 200_000, 40_000);
        played(&l, 400, "a mix", 3_600_000, 240_000);
        played(&l, 500, "on now", 200_000, 150_000);
        let (plays, upto) = waiting(&l, true).unwrap();
        assert_eq!((names(&plays), upto), (vec!["half", "a mix"], Some(400)), "the one playing waits");
        l.kv_put(SENT, "400").unwrap();
        let (plays, upto) = waiting(&l, false).unwrap();
        assert_eq!((names(&plays), upto), (vec!["on now"], Some(500)));
        l.kv_put(SENT, "500").unwrap();
        assert_eq!(waiting(&l, false).unwrap(), (vec![], None));
    }

    #[test]
    fn a_files_path_never_leaves() {
        let m = song("T", "A", "", "local", "/home/me/Music/t.flac", 1000).to_string();
        assert!(!m.contains("/home") && !m.contains("release_name") && !m.contains("origin_url"), "{m}");
    }
}
