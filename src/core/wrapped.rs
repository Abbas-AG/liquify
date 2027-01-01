//! Wrapped: what was listened to on Liquify over a year (or a month, or ever), from
//! Liquify's own history: Spotify's songs wherever their sound came from, YouTube Music's
//! and local files alike. Spotify's own Wrapped only knows what its player played.

use super::library::{Library, Play};
use super::model::{self, Art};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A play from the history: the song, the time listened, when (local time).
#[derive(Debug, Clone, Default)]
pub struct Heard {
    pub play: Play,
    pub ms: u64,
    /// `2026-12-17`
    pub date: String,
    pub hour: u32,
    /// The day's number (consecutive days follow each other).
    pub day: i64,
}

/// One entry of a top list: a play that stands for it, how often, how long.
#[derive(Debug, Clone, Default)]
pub struct Top {
    pub name: String,
    pub play: Play,
    pub plays: u32,
    pub ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Wrapped {
    pub ms: u64,
    pub plays: u32,
    pub songs: usize,
    pub artists: usize,
    pub top_songs: Vec<Top>,
    pub top_artists: Vec<Top>,
    pub top_albums: Vec<Top>,
    /// Minutes listened by month (January first) and by hour of the day.
    pub months: [u32; 12],
    pub hours: [u32; 24],
    /// The day with the most listening, and its minutes.
    pub best_day: (String, u32),
    /// The most days in a row with music.
    pub streak: u32,
    pub first: Option<Play>,
}

/// Spotify counts a play from 30 seconds on; a shorter song, when half of it was heard.
fn counts(h: &Heard) -> bool {
    h.ms >= 30_000 || (h.play.duration_ms > 0 && h.play.duration_ms < 60_000 && h.ms * 2 >= h.play.duration_ms)
}

/// The first artist of an entry from before 0.3, which only has all their names in one
/// line: the shortest start of it that is an artist on its own elsewhere ("Tyler, The
/// Creator, Kali Uchis" is Tyler, The Creator's), else the first name.
fn first_artist<'a>(line: &'a str, known: &HashSet<String>) -> &'a str {
    let ends = line.match_indices(", ").map(|(i, _)| i).chain([line.len()]);
    ends.map(|i| &line[..i]).find(|a| *a != line && known.contains(&a.to_lowercase())).unwrap_or_else(|| {
        if known.contains(&line.to_lowercase()) { line } else { line.split(", ").next().unwrap_or(line) }
    })
}

fn rank(tops: HashMap<String, Top>, n: usize) -> Vec<Top> {
    let mut v: Vec<Top> = tops.into_values().filter(|t| t.plays > 0).collect();
    v.sort_by(|a, b| b.plays.cmp(&a.plays).then(b.ms.cmp(&a.ms)).then(a.name.cmp(&b.name)));
    v.truncate(n);
    v
}

pub fn wrap(heard: &[Heard]) -> Wrapped {
    let mut w = Wrapped::default();
    let known: HashSet<String> = heard
        .iter()
        .flat_map(|h| [h.play.main_artist.to_lowercase(), if h.play.main_artist.is_empty() && !h.play.artist.contains(", ") { h.play.artist.to_lowercase() } else { String::new() }])
        .filter(|a| !a.is_empty())
        .collect();
    let (mut songs, mut artists, mut albums) = (HashMap::<String, Top>::new(), HashMap::<String, Top>::new(), HashMap::<String, Top>::new());
    let mut days: HashMap<&str, u64> = HashMap::new();
    let (mut months, mut hours) = ([0u64; 12], [0u64; 24]);
    let (mut last_day, mut run) = (i64::MIN, 0u32);
    for h in heard {
        let (p, n) = (&h.play, counts(h) as u32);
        w.ms += h.ms;
        w.plays += n;
        *days.entry(&h.date).or_default() += h.ms;
        if let Some(m) = h.date.get(5..7).and_then(|m| m.parse::<usize>().ok()).filter(|m| (1..=12).contains(m)) {
            months[m - 1] += h.ms;
        }
        hours[h.hour.min(23) as usize] += h.ms;
        if n == 1 {
            if w.first.is_none() {
                w.first = Some(p.clone());
            }
            if h.day != last_day {
                run = if h.day == last_day + 1 { run + 1 } else { 1 };
                last_day = h.day;
                w.streak = w.streak.max(run);
            }
        }
        let artist = if p.main_artist.is_empty() { first_artist(&p.artist, &known) } else { &p.main_artist };
        let by = artist.to_lowercase();
        let add = |tops: &mut HashMap<String, Top>, key: String, name: &str| {
            let t = tops.entry(key).or_default();
            // (The newest play stands for it; its cover and pages, once known, stay.)
            let old = std::mem::replace(&mut t.play, p.clone());
            for (new, old) in [(&mut t.play.art, old.art), (&mut t.play.artist_uri, old.artist_uri), (&mut t.play.album_uri, old.album_uri)] {
                if new.is_empty() {
                    *new = old;
                }
            }
            t.name = name.to_string();
            t.plays += n;
            t.ms += h.ms;
        };
        add(&mut songs, format!("{}\n{by}", p.title.to_lowercase()), &p.title);
        if !artist.is_empty() {
            add(&mut artists, by.clone(), artist);
        }
        if !p.album.is_empty() {
            add(&mut albums, format!("{}\n{by}", p.album.to_lowercase()), &p.album);
        }
    }
    let mins = |ms: u64| (ms / 60_000) as u32;
    w.months = months.map(mins);
    w.hours = hours.map(mins);
    w.songs = songs.values().filter(|t| t.plays > 0).count();
    w.artists = artists.values().filter(|t| t.plays > 0).count();
    w.best_day = days.into_iter().max_by_key(|(d, ms)| (*ms, *d)).map(|(d, ms)| (d.to_string(), mins(ms))).unwrap_or_default();
    w.top_songs = rank(songs, 50);
    w.top_artists = rank(artists, 10);
    w.top_albums = rank(albums, 10);
    w
}

/// The periods there's something to show for: (id, label), the first one first.
pub fn periods(lib: &Library) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = lib.history_years().unwrap_or_default().into_iter().take(4).map(|y| (y.to_string(), y.to_string())).collect();
    out.push(("month".into(), "Last 30 days".into()));
    out.push(("all".into(), "All time".into()));
    out
}

/// What to show at first: the newest year, or the one before while that has nothing yet (on the
/// first of January everyone's was empty).
pub fn newest(periods: &[(String, String)], of: impl Fn(&str) -> Wrapped) -> (String, Wrapped) {
    let mut all = periods.iter().take(2).map(|(p, _)| (p.clone(), of(p)));
    let first = all.next().unwrap_or_default();
    if first.1.plays > 0 { first } else { all.find(|(_, w)| w.plays > 0).unwrap_or(first) }
}

/// `known`: what Liquify has stored about Spotify's songs and artists, by URI (plays from
/// before 0.3 have no cover, length or pages of their own).
pub fn of_period(lib: &Library, period: &str, known: impl Fn(&[String]) -> HashMap<String, Value>) -> Result<Wrapped> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (from, to) = match period.parse::<i32>() {
        Ok(y) => (lib.year_start(y), lib.year_start(y + 1)),
        Err(_) if period == "month" => (now - 30 * 86400, i64::MAX),
        Err(_) => (0, i64::MAX),
    };
    let mut heard = lib.history_between(from, to)?;
    let bare: HashSet<String> = heard.iter().filter(|h| h.play.art.is_empty() && h.play.target.starts_with("spotify:track:")).map(|h| h.play.target.clone()).collect();
    let songs = known(&bare.into_iter().collect::<Vec<_>>());
    for p in heard.iter_mut().map(|h| &mut h.play) {
        if let Some(t) = songs.get(&p.target).and_then(|v| model::track(v, None)) {
            if let Art::Url(u) = &t.art {
                p.art = u.clone();
            }
            if let Some((name, id)) = t.artists.first().filter(|_| p.main_artist.is_empty()) {
                p.main_artist = name.clone();
                p.artist_uri = format!("spotify:artist:{id}");
            }
            p.album_uri = t.album_uri;
            p.duration_ms = t.duration_ms;
        } else if p.source == "local"
            && p.duration_ms == 0
            && let Ok(Some(t)) = lib.track_by_path(&p.target)
        {
            p.duration_ms = t.duration_ms;
        }
    }
    let mut w = wrap(&heard);
    // The artists' own pictures, where Liquify has seen them (else a cover of theirs).
    let faces = known(&w.top_artists.iter().map(|a| a.play.artist_uri.clone()).filter(|u| u.starts_with("spotify:artist:")).collect::<Vec<_>>());
    for a in &mut w.top_artists {
        if let Some(Art::Url(u)) = faces.get(&a.play.artist_uri).and_then(model::artist_card).map(|c| c.art) {
            a.play.art = u;
            a.play.source = "spotify".into();
        }
    }
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(title: &str, artist: &str, main: &str, ms: u64, day: i64, hour: u32) -> Heard {
        let play = Play { title: title.into(), artist: artist.into(), main_artist: main.into(), album: "Al".into(), duration_ms: 200_000, ..Default::default() };
        Heard { play, ms, date: format!("2026-01-{:02}", day), hour, day }
    }

    #[test]
    fn a_year_that_has_just_begun_waits_for_its_first_song() {
        let years = |y: &[&str]| y.iter().map(|y| (y.to_string(), y.to_string())).collect::<Vec<_>>();
        let of = |played: &'static str| move |p: &str| Wrapped { plays: (p == played) as u32, ..Default::default() };
        assert_eq!(newest(&years(&["2027", "2026", "month"]), of("2026")).0, "2026");
        assert_eq!(newest(&years(&["2027", "2026", "month"]), of("2027")).0, "2027");
        assert_eq!(newest(&years(&["2027", "month"]), of("")).0, "2027", "nothing at all: as it was");
    }

    #[test]
    fn a_year_is_wrapped() {
        let mut list = vec![
            h("See You Again", "Tyler, The Creator, Kali Uchis", "", 180_000, 1, 9),
            h("EARFQUAKE", "Tyler, The Creator", "Tyler, The Creator", 190_000, 2, 9),
            h("see you again", "Tyler, The Creator, Kali Uchis", "Tyler, The Creator", 180_000, 3, 22),
            h("Halo", "Beyoncé", "Beyoncé", 200_000, 5, 22),
            h("Skipped", "Beyoncé", "Beyoncé", 8_000, 6, 22),
        ];
        list[2].play.art = "https://i/x".into();
        let w = wrap(&list);
        assert_eq!((w.plays, w.songs, w.artists, w.ms), (4, 3, 2, 758_000));
        assert_eq!((w.top_songs[0].name.as_str(), w.top_songs[0].plays, w.top_songs[0].play.art.as_str()), ("see you again", 2, "https://i/x"));
        assert_eq!((w.top_artists[0].name.as_str(), w.top_artists[0].plays), ("Tyler, The Creator", 3));
        assert_eq!(w.streak, 3, "a skipped song's day doesn't count");
        assert_eq!(w.best_day.0, "2026-01-05");
        assert_eq!((w.months[0], w.hours[9], w.hours[22]), (12, 6, 6));
        assert_eq!(w.first.unwrap().title, "See You Again");
        assert!(wrap(&[]).top_songs.is_empty());
    }
}
