//! Lyrics from LRCLIB (a free community lyrics database with a public API),
//! plus LRC parsing for synced (karaoke-style) display, and what the lines mean in another language.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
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

// ---------------------------------------------------------------- translation

/// What lyrics can be translated into: Google's code for the language, and its name.
pub const LANGUAGES: [(&str, &str); 31] = [
    ("ar", "Arabic"), ("bn", "Bengali"), ("zh-CN", "Chinese (Simplified)"), ("zh-TW", "Chinese (Traditional)"), ("cs", "Czech"),
    ("da", "Danish"), ("nl", "Dutch"), ("en", "English"), ("fi", "Finnish"), ("fr", "French"), ("de", "German"), ("el", "Greek"),
    ("iw", "Hebrew"), ("hi", "Hindi"), ("hu", "Hungarian"), ("id", "Indonesian"), ("it", "Italian"), ("ja", "Japanese"),
    ("ko", "Korean"), ("fa", "Persian"), ("pl", "Polish"), ("pt", "Portuguese"), ("ro", "Romanian"), ("ru", "Russian"),
    ("es", "Spanish"), ("sv", "Swedish"), ("th", "Thai"), ("tr", "Turkish"), ("uk", "Ukrainian"), ("ur", "Urdu"), ("vi", "Vietnamese"),
];

/// The one of [`LANGUAGES`] a system set to `locale` ("pt_BR.UTF-8", "zh-Hant-HK") reads; English when it's none of them.
pub fn language_of(locale: &str) -> &'static str {
    let parts: Vec<String> = locale.split(['-', '_', '.', '@']).map(str::to_lowercase).collect();
    let code = match parts[0].as_str() {
        "zh" if parts.iter().any(|p| matches!(p.as_str(), "hant" | "tw" | "hk" | "mo")) => "zh-TW",
        "zh" => "zh-CN",
        "he" => "iw",
        "in" => "id",
        l => l,
    };
    LANGUAGES.iter().find(|(c, _)| *c == code).map_or("en", |(c, _)| c)
}

/// What each of `lines` means in the language `to`, by its words ("": nothing to add, it's in
/// that language or the same there). Each line by itself: songs mix languages.
// shortcut: Google's free translation, without a key and without a promise. If it starts to refuse, another service goes here.
pub async fn translate(http: &reqwest::Client, lines: &[Line], to: &str) -> Result<HashMap<String, String>> {
    let ask: Vec<&str> = wordy(lines).collect::<BTreeSet<_>>().into_iter().collect();
    let mut out = HashMap::new();
    for part in ask.chunks(100) {
        let r = http
            .post("https://translate.googleapis.com/translate_a/t")
            .query(&[("client", "gtx"), ("sl", "auto"), ("tl", to), ("format", "text")])
            .form(&part.iter().map(|l| ("q", *l)).collect::<Vec<_>>())
            .timeout(Duration::from_secs(10))
            .send()
            .await?
            .error_for_status()?;
        let got = r.json::<Value>().await?;
        let got = got.as_array().filter(|a| a.len() == part.len()).context("the translation has other lines")?;
        out.extend(part.iter().zip(got).map(|(l, t)| (l.to_string(), meaning(l, t, to))));
    }
    Ok(out)
}

/// The lines with words in them.
pub fn wordy(lines: &[Line]) -> impl Iterator<Item = &str> {
    lines.iter().map(|l| l.text.as_str()).filter(|t| t.chars().any(char::is_alphabetic))
}

/// One line's answer: `["I regret nothing", "fr"]`.
fn meaning(line: &str, answer: &Value, to: &str) -> String {
    let said = answer[0].as_str().unwrap_or("").trim();
    if answer[1] == to || said.to_lowercase() == line.trim().to_lowercase() { String::new() } else { said.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translation_is_shown_only_where_it_says_something_new() {
        let m = |line: &str, answer: Value| meaning(line, &answer, "en");
        assert_eq!(m("Je ne regrette rien", serde_json::json!(["I don't regret anything", "fr"])), "I don't regret anything");
        assert_eq!(m("La la la", serde_json::json!(["La La La", "es"])), "");
        assert_eq!(m("Gonna go", serde_json::json!(["Going to go", "en"])), "");
        assert_eq!(m("Hm", Value::Null), "");
        let lines = [("♪", 0), ("Oui", 1), ("", 2), ("123 !", 3)].map(|(t, ms)| Line { ms, text: t.into() });
        assert_eq!(wordy(&lines).collect::<Vec<_>>(), ["Oui"]);
    }

    #[test]
    fn the_systems_language_is_found() {
        for (locale, code) in [("de_DE.UTF-8", "de"), ("pt-BR", "pt"), ("zh-Hant-HK", "zh-TW"), ("zh_CN", "zh-CN"), ("he-IL", "iw"), ("ar", "ar"), ("C", "en"), ("", "en"), ("xx-YY", "en")] {
            assert_eq!(language_of(locale), code, "{locale}");
        }
    }

    /// Google's translation as it answers today, with made-up lines.
    #[tokio::test]
    #[ignore = "network"]
    async fn lines_are_translated_each_by_itself() {
        let mut lines: Vec<Line> = ["Nous marchons sous la pluie", "مرحبا بك يا صديقي", "We walk in the rain", "♪", "Nous marchons sous la pluie"].map(|t| Line { ms: 0, text: t.into() }).into();
        lines.extend((0..120).map(|i| Line { ms: 0, text: format!("Ich habe {i} Äpfel & Birnen") }));
        let got = translate(&reqwest::Client::new(), &lines, "en").await.unwrap();
        assert_eq!(got.len(), 123);
        assert!(got["Nous marchons sous la pluie"].contains("rain") && got["مرحبا بك يا صديقي"].contains("friend"), "{got:?}");
        assert_eq!(got["We walk in the rain"], "");
        assert!(got["Ich habe 119 Äpfel & Birnen"].contains("119 apples & pears"), "{}", got["Ich habe 119 Äpfel & Birnen"]);
        let hebrew = translate(&reqwest::Client::new(), &[Line { ms: 0, text: "שלום חבר שלי".into() }], "iw").await.unwrap();
        assert_eq!(hebrew["שלום חבר שלי"], "", "told apart under the same code");
    }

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
