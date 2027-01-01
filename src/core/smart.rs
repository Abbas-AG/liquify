//! Playlists that keep themselves: what's played most, what came in last, and favourites not
//! heard for a while. Made from the history and the library each time they're opened; to the
//! rest of Liquify they're local playlists with an ID below zero.

use super::library::Library;
use super::model::{Art, Track};
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// Each one's ID, name, and what's in it.
pub const LISTS: [(i64, &str, &str); 3] = [
    (-1, "Most played", "What you played most in the last twelve months"),
    (-2, "Recently added", "The newest songs on this device and in your likes"),
    (-3, "Not heard for a while", "Songs you used to play, two months or longer ago"),
];
const MOST: usize = 100;
const DAY: i64 = 86_400;

struct Song {
    track: Track,
    plays: u32,
    last: i64,
}

// shortcut: reads the whole history, 0.3 s at its limit of 200,000 plays; keep a table of counts
// if that's ever felt.
/// Every song of the history, and how often it was heard (not skipped) since `since`.
fn heard(l: &Library, since: i64) -> Result<Vec<Song>> {
    let mut st = l.conn.prepare(
        "SELECT target, title, artist, album, album_uri, art, duration_ms, main_artist, artist_uri,
                SUM(played_at >= ?1 AND (ms >= 30000 OR (duration_ms > 0 AND ms * 2 >= duration_ms))), MAX(played_at)
         FROM history WHERE target != '' GROUP BY target",
    )?;
    // (Columns beside MAX(played_at) are of that row: the song as it was last.)
    let rows = st.query_map([since], |r| {
        let (target, artist, main): (String, String, String) = (r.get(0)?, r.get(2)?, r.get(7)?);
        let page: String = r.get(8)?;
        let (album_uri, art): (String, String) = (r.get(4)?, r.get(5)?);
        // The first artist has a page; the rest are names.
        let mut artists = vec![];
        if !main.is_empty() && artist.starts_with(&main) {
            artists.push((main.clone(), page.rsplit(':').next().unwrap_or_default().to_string()));
            artists.extend(artist[main.len()..].split(", ").filter(|a| !a.is_empty()).map(|a| (a.to_string(), String::new())));
        } else if !artist.is_empty() {
            artists.push((artist, String::new()));
        }
        let track = Track {
            id: target.rsplit(':').next().unwrap_or_default().to_string(),
            uri: target,
            title: r.get(1)?,
            artists,
            album: r.get(3)?,
            album_id: album_uri.rsplit(':').next().unwrap_or_default().to_string(),
            album_uri,
            duration_ms: r.get::<_, i64>(6)?.max(0) as u64,
            art: if art.is_empty() { Art::default() } else { Art::Url(art) },
            playable: true,
            ..Default::default()
        };
        Ok(Song { track, plays: r.get::<_, Option<i64>>(9)?.unwrap_or(0) as u32, last: r.get(10)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The list's songs now. Files that left the library are left out.
pub fn songs(l: &Library, id: i64) -> Result<Vec<Track>> {
    let now: i64 = l.conn.query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |r| r.get(0))?;
    let files: HashMap<String, Track> = l.tracks(None)?.iter().map(|t| (t.path.clone(), t.to_track())).collect();
    // A song of the history as it can be played: a file by its path.
    let here = |t: Track| if t.uri.contains(':') && !t.uri.starts_with(['/', '\\']) && !is_path(&t.uri) { Some(t) } else { files.get(&t.uri).cloned() };
    Ok(match id {
        -1 => {
            let mut all = heard(l, now - 365 * DAY)?;
            all.retain(|s| s.plays > 1);
            all.sort_by_key(|s| (std::cmp::Reverse(s.plays), std::cmp::Reverse(s.last)));
            all.into_iter().filter_map(|s| here(s.track)).take(MOST).collect()
        }
        -2 => {
            let mut all: Vec<(Track, i64)> = l.device_likes()?;
            all.extend(l.account_likes()?);
            let added = l.conn.prepare("SELECT path, added_at FROM tracks")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            all.extend(added.into_iter().filter_map(|(p, at)| Some((files.get(&p)?.clone(), at))));
            // (An account's likes from before Liquify knew it have no date.)
            all.retain(|(t, at)| *at > 0 && t.playable);
            all.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
            let mut seen = HashSet::new();
            all.into_iter().filter(|(t, _)| seen.insert(t.target().to_string())).map(|(t, _)| t).take(MOST).collect()
        }
        -3 => {
            let mut all = heard(l, 0)?;
            all.retain(|s| s.plays > 2 && s.last < now - 60 * DAY);
            all.sort_by_key(|s| (std::cmp::Reverse(s.plays), s.last));
            all.into_iter().filter_map(|s| here(s.track)).take(MOST).collect()
        }
        _ => vec![],
    })
}

/// (`C:\Music\…` has a colon too.)
fn is_path(s: &str) -> bool {
    s.as_bytes().get(1) == Some(&b':') && matches!(s.as_bytes().get(2), Some(b'\\' | b'/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::library::{LocalTrack, Play};

    fn play(l: &Library, target: &str, days_ago: i64, heard: u64) {
        let artist = "A, B".to_string();
        l.history_add(&Play { source: "youtube".into(), title: target.into(), artist, main_artist: "A".into(), artist_uri: "yt:artist:1".into(), target: target.into(), duration_ms: 200_000, ..Default::default() }).unwrap();
        l.history_heard(heard).unwrap();
        l.conn.execute("UPDATE history SET played_at = strftime('%s','now') - ?1 WHERE id = (SELECT MAX(id) FROM history)", [days_ago * DAY]).unwrap();
    }
    fn of(l: &Library, id: i64) -> Vec<String> {
        l.playlist(id).unwrap().iter().map(|t| t.target().to_string()).collect()
    }

    #[test]
    fn the_lists_follow_what_was_heard() {
        let l = Library::open_in_memory().unwrap();
        for f in ["/m/a.flac", "C:\\m\\b.flac"] {
            l.upsert(&LocalTrack { path: f.into(), title: f.into(), artist: "A".into(), codec: "FLAC".into(), ..Default::default() }, 1).unwrap();
        }
        for (t, days, times) in [("yt:old", 90, 3), ("yt:twice", 3, 2), ("/m/a.flac", 2, 3), ("yt:once", 1, 1), ("/m/gone.flac", 1, 5), ("C:\\m\\b.flac", 400, 4)] {
            (0..times).for_each(|_| play(&l, t, days, 100_000));
        }
        (0..9).for_each(|_| play(&l, "yt:skipped", 1, 5_000));
        assert_eq!(of(&l, -1), ["/m/a.flac", "yt:old", "yt:twice"], "by plays, the later first; no skips, nothing once, nothing gone or from last year");
        assert_eq!(of(&l, -3), ["C:\\m\\b.flac", "yt:old"]);
        let t = l.playlist(-1).unwrap().into_iter().find(|t| t.uri == "yt:twice").unwrap();
        assert_eq!(t.artists, [("A".to_string(), "1".to_string()), ("B".into(), String::new())]);
        l.conn.execute("UPDATE tracks SET added_at = 5", []).unwrap();
        l.put_device_like("yt:new", &serde_json::to_string(&Track { uri: "yt:new".into(), playable: true, ..Default::default() }).unwrap(), 9).unwrap();
        assert_eq!(of(&l, -2)[0], "yt:new");
        assert_eq!(of(&l, -2).len(), 3);
        assert!(of(&l, -9).is_empty());
    }
}
