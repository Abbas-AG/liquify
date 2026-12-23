//! Lyrics from LRCLIB (a free community lyrics database with a public API),
//! plus LRC parsing for synced (karaoke-style) display.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

// ---------------------------------------------------------------- lyrics

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Lyrics {
    pub found: bool,
    pub instrumental: bool,
    pub synced: Option<String>,
    pub plain: Option<String>,
    pub source: String,
}

pub fn lyrics_key(title: &str, artist: &str, album: &str, duration_s: u64) -> String {
    format!("{}|{}|{}|{}", title.to_lowercase(), artist.to_lowercase(), album.to_lowercase(), duration_s)
}

fn from_lrclib(v: &Value) -> Lyrics {
    let s = |k: &str| v[k].as_str().filter(|x| !x.trim().is_empty()).map(str::to_string);
    let synced = s("syncedLyrics");
    let plain = s("plainLyrics");
    let instrumental = v["instrumental"].as_bool().unwrap_or(false);
    Lyrics { found: synced.is_some() || plain.is_some() || instrumental, instrumental, synced, plain, source: "LRCLIB".into() }
}

pub async fn fetch_lyrics(http: &reqwest::Client, title: &str, artist: &str, album: &str, duration_s: u64) -> Result<Lyrics> {
    let ua = concat!("Liquify/", env!("CARGO_PKG_VERSION"), " (desktop music player)");
    let mut q = vec![("track_name", title.to_string()), ("artist_name", artist.to_string())];
    if !album.is_empty() {
        q.push(("album_name", album.to_string()));
    }
    if duration_s > 0 {
        q.push(("duration", duration_s.to_string()));
    }
    let r = http.get("https://lrclib.net/api/get").header("User-Agent", ua).query(&q).timeout(Duration::from_secs(10)).send().await?;
    if r.status().is_success() {
        let l = from_lrclib(&r.json::<Value>().await?);
        if l.found {
            return Ok(l);
        }
    }
    // Fuzzy fallback: search and pick the closest duration.
    let r = http
        .get("https://lrclib.net/api/search")
        .header("User-Agent", ua)
        .query(&[("track_name", title), ("artist_name", artist)])
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        // (Busy or broken isn't "no lyrics": the caller asks again.)
        .error_for_status()?;
    let arr = r.json::<Value>().await?;
    Ok(arr.as_array().and_then(|a| closest(a, duration_s)).map(from_lrclib).unwrap_or_default())
}

/// The search result nearest in length (within 4 s), timed ones first.
fn closest(found: &[Value], duration_s: u64) -> Option<&Value> {
    let off = |v: &Value| if duration_s == 0 { 0.0 } else { (v["duration"].as_f64().unwrap_or(0.0) - duration_s as f64).abs() };
    found.iter().filter(|v| off(v) <= 4.0).min_by(|a, b| {
        let timed = |v: &Value| v["syncedLyrics"].is_string();
        timed(b).cmp(&timed(a)).then(off(a).total_cmp(&off(b)))
    })
}


/// One synced lyric line.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub ms: u64,
    pub text: String,
}

/// Parse LRC text (`[mm:ss.xx] words`, several stamps per line allowed).
/// Metadata tags like `[ar:...]` are skipped. Output is sorted by time.
pub fn parse_lrc(lrc: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let tag = &stripped[..end];
            if let Some(ms) = parse_stamp(tag) {
                stamps.push(ms);
            } else if stamps.is_empty() {
                // metadata tag
                rest = "";
                break;
            }
            rest = stripped[end + 1..].trim_start();
        }
        let text = strip_word_stamps(rest);
        for ms in stamps {
            out.push(Line { ms, text: text.clone() });
        }
    }
    out.sort_by_key(|l| l.ms);
    out
}

/// Remove enhanced-LRC word timings (`<00:18.89>We're <00:19.25>no`).
fn strip_word_stamps(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('<') {
        match rest[start..].find('>') {
            Some(end) if parse_stamp(&rest[start + 1..start + end]).is_some() => {
                out.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            _ => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_stamp(tag: &str) -> Option<u64> {
    let (m, s) = tag.split_once(':')?;
    let m: u64 = m.trim().parse().ok()?;
    let (sec, frac) = match s.split_once(['.', ':']) {
        Some((a, b)) => (a, b),
        None => (s, "0"),
    };
    let sec: u64 = sec.trim().parse().ok()?;
    let frac_digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
    let frac_ms = match frac_digits.len() {
        0 => 0,
        1 => frac_digits.parse::<u64>().ok()? * 100,
        2 => frac_digits.parse::<u64>().ok()? * 10,
        _ => frac_digits.parse::<u64>().ok()?,
    };
    Some(m * 60_000 + sec * 1000 + frac_ms)
}

/// Index of the line being sung at `pos_ms` (None before the first line).
pub fn current_line(lines: &[Line], pos_ms: u64) -> Option<usize> {
    match lines.partition_point(|l| l.ms <= pos_ms) {
        0 => None,
        n => Some(n - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrclib_mapping() {
        let v: Value = serde_json::from_str(r#"{"plainLyrics":"a\nb","syncedLyrics":"[00:01.00] a","instrumental":false}"#).unwrap();
        let l = from_lrclib(&v);
        assert!(l.found && l.synced.is_some());
        let v: Value = serde_json::from_str(r#"{"plainLyrics":"","syncedLyrics":null,"instrumental":false}"#).unwrap();
        assert!(!from_lrclib(&v).found);
    }

    #[test]
    fn the_search_result_closest_in_length_wins() {
        let v = |id: u64, duration: f64, synced: Option<&str>| serde_json::json!({"id": id, "duration": duration, "syncedLyrics": synced});
        let found = [v(1, 200.0, None), v(2, 201.0, Some("a")), v(3, 203.5, Some("b")), v(4, 230.0, Some("c"))];
        assert_eq!(closest(&found, 200).unwrap()["id"], 2);
        assert_eq!(closest(&found[..1], 200).unwrap()["id"], 1, "without timing, better than nothing");
        assert!(closest(&found, 300).is_none());
    }

    #[test]
    fn enhanced_lrc_word_stamps_are_removed() {
        let l = parse_lrc("[00:18.89] <00:18.89>We're <00:19.25>no <00:19.53>strangers <3 a<b");
        assert_eq!(l[0].text, "We're no strangers <3 a<b");
        assert_eq!(l[0].ms, 18_890);
    }

    #[test]
    fn lrc_parsing() {
        let l = parse_lrc("[ar:Someone]\n[00:01.50] Hello\n[00:03.00][00:10.250]Again\n[00:05] Five\nnot a line");
        assert_eq!(l.iter().map(|x| x.ms).collect::<Vec<_>>(), [1500, 3000, 5000, 10250]);
        assert_eq!(l[0].text, "Hello");
        assert_eq!(l[1].text, "Again");
        assert_eq!(current_line(&l, 0), None);
        assert_eq!(current_line(&l, 1500), Some(0));
        assert_eq!(current_line(&l, 4999), Some(1));
        assert_eq!(current_line(&l, 99999), Some(3));
    }
}
