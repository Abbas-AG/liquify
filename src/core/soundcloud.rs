//! SoundCloud, as its own web app reads it: search, home, artists, sets, the radio after a
//! song, and the songs' audio. No account and no key of Liquify's: the web app's public
//! client ID stands in soundcloud.com's own page.
//!
//! The audio comes as HLS (a header and ~10 s pieces of one fragmented MP4), written one
//! after the other into the song's file, which plays while it grows like YouTube Music's (see
//! core/youtube, which keeps both: a SoundCloud song's ID there is `sc.<number>`, and no
//! YouTube ID has a dot). Songs SoundCloud only hands out encrypted play in its own player
//! (player/sc.js); of songs behind SoundCloud Go there's only a preview, which isn't played.

use super::catalog::{Header, SearchResults};
use super::model::{Art, Card, CardKind, Track};
use super::youtube::Shelf;
use anyhow::{Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const API: &str = "https://api-v2.soundcloud.com";
const PREFIX: &str = "soundcloud:";
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
/// An audio address looked up ahead is good for this long. (SoundCloud's last about 2 h, and one
/// refused is asked for anew.)
const FRESH: Duration = Duration::from_secs(60 * 60);

pub fn is_soundcloud(uri: &str) -> bool {
    uri.starts_with(PREFIX)
}

/// The number in a song's ID here (`sc.123`): None for YouTube's.
pub fn number(id: &str) -> Option<&str> {
    id.strip_prefix("sc.").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The part of `soundcloud:<kind>:<part>` that names it.
fn part(uri: &str) -> &str {
    uri.splitn(3, ':').nth(2).unwrap_or("")
}

/// Songs seen to come only encrypted: SoundCloud's own player has to play them.
static PROTECTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

pub fn is_protected(id: &str) -> bool {
    PROTECTED.lock().contains(id)
}

/// A song's audio: its header, its pieces in order.
#[derive(Clone, Debug)]
pub struct Audio {
    pub init: String,
    pub pieces: Vec<String>,
    /// Where each piece starts in the song (ms).
    pub starts: Vec<u64>,
    pub duration_ms: u64,
}

/// Songs seen in an answer lately, as it described them (what `audio` needs of it): asking
/// for each once more before it plays took 0.3 s.
static SEEN: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(Default::default);
const SEEN_MAX: usize = 3000;

static AHEAD: LazyLock<Mutex<HashMap<String, (Instant, Audio)>>> = LazyLock::new(Default::default);
static CLIENT: tokio::sync::Mutex<Option<String>> = tokio::sync::Mutex::const_new(None);

fn away(e: reqwest::Error) -> anyhow::Error {
    // (Worded as core/youtube `offline` knows it.)
    anyhow!("Couldn't reach SoundCloud ({})", e.without_url())
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<reqwest::Response> {
    let ask = || super::net::send(http.get(url).header("user-agent", UA).timeout(Duration::from_secs(10)));
    match ask().await {
        Ok(r) if !r.status().is_server_error() => Ok(r),
        // (Once more: a connection kept too long, a server that stumbled.)
        _ => ask().await.map_err(away),
    }
}

/// The web app's client ID, from its page (kept on disk; `anew`: SoundCloud refused it).
async fn client_id(http: &reqwest::Client, anew: Option<&str>) -> Result<String> {
    let file = super::config::cache_dir().join("soundcloud-id");
    let mut g = CLIENT.lock().await;
    let known = g.clone().or_else(|| std::fs::read_to_string(&file).ok().filter(|s| s.len() == 32));
    if let Some(id) = known.filter(|id| anew != Some(id.as_str())) {
        *g = Some(id.clone());
        return Ok(id);
    }
    let page = fetch(http, "https://soundcloud.com/").await?.text().await.map_err(away)?;
    let id = client_in(&page).ok_or_else(|| anyhow!("SoundCloud's page has changed: Liquify can't read it"))?;
    let _ = std::fs::write(&file, &id);
    *g = Some(id.clone());
    Ok(id)
}

fn client_in(page: &str) -> Option<String> {
    let at = page.find(r#""hydratable":"apiClient""#)?;
    let id: String = page[at..].split_once(r#""id":""#)?.1.chars().take_while(char::is_ascii_alphanumeric).collect();
    (id.len() == 32).then_some(id)
}

async fn get(http: &reqwest::Client, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let mut id = client_id(http, None).await?;
    let base = if path.starts_with("https://") { path.to_string() } else { format!("{API}{path}") };
    for again in [false, true] {
        let mut u = url::Url::parse(&base)?;
        u.query_pairs_mut().extend_pairs(query).append_pair("client_id", &id);
        let r = fetch(http, u.as_str()).await?;
        match r.status().as_u16() {
            200 => return r.json().await.map_err(away),
            401 | 403 if !again => id = client_id(http, Some(&id)).await?,
            404 => bail!("SoundCloud won't play this here (it's gone)"),
            n => bail!("SoundCloud answered {n}"),
        }
    }
    bail!("SoundCloud refused Liquify")
}

// ------------------------------------------------------------ reading its answers

fn art(v: &Value) -> Art {
    let u = v["artwork_url"].as_str().or(v["avatar_url"].as_str()).or(v["calculated_artwork_url"].as_str()).or(v["user"]["avatar_url"].as_str());
    u.map_or(Art::None, |u| Art::Url(u.to_string()))
}

fn track(v: &Value) -> Option<Track> {
    let id = v["id"].as_u64()?;
    let title = v["title"].as_str().filter(|t| !t.is_empty())?;
    let who = v["publisher_metadata"]["artist"].as_str().filter(|a| !a.is_empty()).or(v["user"]["username"].as_str()).unwrap_or("");
    let page = v["user"]["id"].as_u64().map(|u| format!("{PREFIX}artist:{u}")).unwrap_or_default();
    if v["media"].is_object() {
        let mut seen = SEEN.lock();
        if seen.len() >= SEEN_MAX {
            seen.clear();
        }
        let of = |k: &str| (k.to_string(), v[k].clone());
        seen.insert(format!("sc.{id}"), Value::Object(["policy", "media", "track_authorization", "full_duration", "duration"].map(of).into_iter().collect()));
    }
    Some(Track {
        id: format!("sc.{id}"),
        uri: format!("{PREFIX}track:sc.{id}"),
        title: title.to_string(),
        artists: vec![(who.to_string(), page)],
        album: v["publisher_metadata"]["album_title"].as_str().unwrap_or("").to_string(),
        duration_ms: v["full_duration"].as_u64().or(v["duration"].as_u64()).unwrap_or(0),
        explicit: v["publisher_metadata"]["explicit"] == true,
        playable: v["policy"] != "BLOCK",
        art: art(v),
        quality: "SoundCloud".into(),
        ..Default::default()
    })
}

fn tracks(v: &Value) -> Vec<Track> {
    v.as_array().into_iter().flatten().filter_map(track).collect()
}

fn card(v: &Value) -> Option<Card> {
    let (kind, id, title, subtitle) = match v["kind"].as_str()? {
        "user" => (CardKind::Artist, v["id"].as_u64()?.to_string(), v["username"].as_str()?, "Artist".to_string()),
        "playlist" => {
            let album = v["is_album"] == true;
            (if album { CardKind::Album } else { CardKind::Playlist }, v["id"].as_u64()?.to_string(), v["title"].as_str()?, v["user"]["username"].as_str().unwrap_or("SoundCloud").to_string())
        }
        "system-playlist" => (CardKind::Playlist, v["urn"].as_str()?.to_string(), v["title"].as_str()?, "SoundCloud".to_string()),
        _ => return None,
    };
    let word = match kind {
        CardKind::Artist => "artist",
        CardKind::Album => "album",
        _ => "playlist",
    };
    let uri = format!("{PREFIX}{word}:{id}");
    Some(Card { kind, id: uri.clone(), uri, title: title.to_string(), subtitle, art: art(v) })
}

fn cards(v: &Value) -> Vec<Card> {
    v["collection"].as_array().into_iter().flatten().filter_map(card).collect()
}

/// Plays whole and without a key: what Liquify's own engine can play.
fn open(v: &Value) -> bool {
    !cut(v) && pick(&v["media"]["transcodings"]).is_some()
}

/// Its best unencrypted AAC in MP4 (what the engine reads): 160 kbps, else the lower one.
fn pick(all: &Value) -> Option<&str> {
    let plain = |t: &&Value| t["format"]["protocol"] == "hls" && t["snipped"] != true && t["format"]["mime_type"].as_str().is_some_and(|m| m.starts_with("audio/mp4"));
    let all: Vec<&Value> = all.as_array()?.iter().filter(plain).collect();
    all.iter().find(|t| t["quality"] == "sq").or(all.first())?["url"].as_str()
}

// ------------------------------------------------------------ pages

pub async fn search(http: &reqwest::Client, q: &str) -> Result<SearchResults> {
    let of = |what: &'static str, limit: &'static str| async move { get(http, &format!("/search/{what}"), &[("q", q), ("limit", limit)]).await };
    let (songs, users, albums, lists) = tokio::join!(of("tracks", "30"), of("users", "12"), of("albums", "12"), of("playlists_without_albums", "12"));
    let some = |v: Result<Value>| v.map(|v| cards(&v)).unwrap_or_default();
    Ok(SearchResults { top: None, tracks: tracks(&songs?["collection"]), artists: some(users), albums: some(albums), playlists: some(lists) })
}

/// Home: the radio of the song played last (when it's SoundCloud's), what's trending, then
/// SoundCloud's own shelves.
pub async fn home(http: &reqwest::Client, seed: Option<Track>) -> Result<Vec<Shelf>> {
    let radio = async {
        let t = seed?;
        let id = t.uri.strip_prefix("soundcloud:track:")?;
        Some((format!("More like {}", t.title), radio(http, id).await.ok()?))
    };
    let (radio, v) = tokio::join!(radio, get(http, "/mixed-selections", &[("limit", "12")]));
    let mut out: Vec<Shelf> = vec![];
    if let Some((title, songs)) = radio.filter(|(_, s)| !s.is_empty()) {
        out.push((title, "rows".into(), vec![], songs.into_iter().take(super::catalog::SHELF_SONGS).collect()));
    }
    let shelves: Vec<Shelf> = v?["collection"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (s["title"].as_str().unwrap_or("").to_string(), "cards".to_string(), cards(&s["items"]), vec![]))
        .filter(|s| !s.2.is_empty())
        .collect();
    let trending = shelves.iter().find(|s| s.0.starts_with("Trending")).and_then(|s| s.2.first().cloned());
    if let Some(c) = trending
        && let Ok((h, songs)) = playlist(http, &c.uri).await
        && !songs.is_empty()
    {
        out.push((format!("Trending now: {}", h.title), "rows".into(), vec![], songs.into_iter().take(super::catalog::SHELF_SONGS).collect()));
    }
    out.extend(shelves);
    Ok(out)
}

/// A set (a playlist, an album, one of SoundCloud's own), every song of it.
pub async fn playlist(http: &reqwest::Client, uri: &str) -> Result<(Header, Vec<Track>)> {
    let id = part(uri);
    let v = get(http, &if id.starts_with(PREFIX) { format!("/system-playlists/{id}") } else { format!("/playlists/{id}") }, &[]).await?;
    // Past the first few it only names the songs: asked for 50 at a time, a few at once.
    let all = v["tracks"].as_array().cloned().unwrap_or_default();
    let missing: Vec<String> = all.iter().filter(|t| t["title"].is_null()).filter_map(|t| t["id"].as_u64()).map(|n| n.to_string()).collect();
    use futures_util::StreamExt;
    let asked: Vec<String> = missing.chunks(50).map(|c| c.join(",")).collect();
    let got: Vec<Result<Value>> = futures_util::stream::iter(asked.into_iter().map(|ids| async move { get(http, "/tracks", &[("ids", &ids)]).await })).buffered(4).collect().await;
    let mut rest: HashMap<u64, Value> = HashMap::new();
    for v in got {
        for t in v?.as_array().into_iter().flatten() {
            rest.insert(t["id"].as_u64().unwrap_or(0), t.clone());
        }
    }
    let songs: Vec<Track> = all.iter().filter_map(|t| track(if t["title"].is_null() { rest.get(&t["id"].as_u64()?)? } else { t })).collect();
    let ms: u64 = songs.iter().map(|t| t.duration_ms).sum();
    let h = Header {
        kind: if v["is_album"] == true { "Album" } else { "Playlist" }.into(),
        title: v["title"].as_str().unwrap_or("").into(),
        subtitle: v["user"]["username"].as_str().unwrap_or("SoundCloud").into(),
        meta: format!("{} songs · {}", songs.len(), super::model::fmt_total(ms)),
        art: match art(&v) {
            Art::None => songs.first().map(|t| t.art.clone()).unwrap_or_default(),
            a => a,
        },
        uri: uri.to_string(),
        ..Default::default()
    };
    Ok((h, songs))
}

pub async fn artist(http: &reqwest::Client, uri: &str) -> Result<(Header, Vec<Track>, Vec<Card>)> {
    let id = part(uri);
    let of = |what: &'static str| async move { get(http, &format!("/users/{id}{what}"), &[("limit", "30")]).await };
    let (who, top, new, sets) = tokio::join!(of(""), of("/toptracks"), of("/tracks"), of("/playlists"));
    let who = who?;
    let mut songs = top.map(|v| tracks(&v["collection"])).unwrap_or_default();
    for t in new.map(|v| tracks(&v["collection"])).unwrap_or_default() {
        if !songs.iter().any(|s| s.uri == t.uri) {
            songs.push(t);
        }
    }
    let h = Header {
        kind: "Artist".into(),
        title: who["username"].as_str().unwrap_or("").into(),
        meta: who["followers_count"].as_u64().map(|n| format!("{} followers", super::model::thousands(n))).unwrap_or_default(),
        art: art(&who),
        uri: uri.to_string(),
        ..Default::default()
    };
    Ok((h, songs, sets.map(|v| cards(&v)).unwrap_or_default()))
}

/// The songs SoundCloud plays after `id`, the song itself first.
pub async fn radio(http: &reqwest::Client, id: &str) -> Result<Vec<Track>> {
    let n = number(id).ok_or_else(|| anyhow!("Not a SoundCloud song"))?;
    let (own, path) = (format!("/tracks/{n}"), format!("/tracks/{n}/related"));
    let (own, more) = tokio::join!(get(http, &own, &[]), get(http, &path, &[("limit", "40")]));
    let mut out: Vec<Track> = own.ok().as_ref().and_then(track).into_iter().collect();
    out.extend(tracks(&more?["collection"]).into_iter().filter(|t| t.id != id && t.playable));
    Ok(out)
}

/// What a soundcloud.com link pasted into Search leads to.
pub async fn link(http: &reqwest::Client, url: &str) -> Result<SearchResults> {
    // (The app's short links lead to the real address.)
    let to = if url.contains("://on.soundcloud.com/") { fetch(http, url).await?.url().to_string() } else { url.to_string() };
    let v = get(http, "/resolve", &[("url", to.split('?').next().unwrap_or(&to))]).await?;
    Ok(SearchResults { tracks: track(&v).filter(|_| v["kind"] == "track").into_iter().collect(), top: card(&v), ..Default::default() })
}

pub fn is_link(q: &str) -> bool {
    ["https://soundcloud.com/", "https://on.soundcloud.com/", "https://m.soundcloud.com/", "https://www.soundcloud.com/"].iter().any(|h| q.starts_with(h)) && !q.contains(char::is_whitespace)
}

// ------------------------------------------------------------ audio

/// `t` on SoundCloud, when the very recording is there in full: its ID here. Never a remix, a
/// cover or a sped-up copy the song itself isn't; its artist's own upload first.
pub async fn find(http: &reqwest::Client, t: &Track) -> Result<Option<String>> {
    let v = get(http, "/search/tracks", &[("q", &crate::playback::elsewhere::song_query(t)), ("limit", "20")]).await?;
    let mut fits: Vec<(bool, String)> = v["collection"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| open(v))
        .filter_map(|v| track(v).map(|c| (v["user"]["verified"] != true, c)))
        .filter(|(_, c)| super::youtube::same_recording(t, c))
        .map(|(other, c)| (other, c.id))
        .collect();
    fits.sort_by_key(|f| f.0);
    Ok(fits.into_iter().next().map(|f| f.1))
}

/// Where `id`'s audio is. (What was kept of it is over then: asked again, it's looked up anew.)
pub async fn audio(http: &reqwest::Client, id: &str) -> Result<Audio> {
    AHEAD.lock().remove(id);
    // (That it's only a preview stays known.)
    let seen = if is_preview(id) { SEEN.lock().get(id).cloned() } else { SEEN.lock().remove(id) };
    if let Some(v) = seen {
        match audio_in(http, id, &v).await {
            Err(e) if !super::youtube::refused(&e) => log::info!("SoundCloud: {e:#}; asking about the song again"),
            r => return r,
        }
    }
    let n = number(id).ok_or_else(|| anyhow!("Not a SoundCloud song"))?;
    let v = get(http, &format!("/tracks/{n}"), &[]).await?;
    audio_in(http, id, &v).await
}

/// Not played whole here, by what SoundCloud says of it.
fn cut(v: &Value) -> bool {
    v["policy"] == "SNIP" || v["policy"] == "BLOCK"
}

/// `id` (seen in a list or a search) is one SoundCloud plays only a preview of: in an artist's
/// songs that's often most of them.
pub fn is_preview(id: &str) -> bool {
    SEEN.lock().get(id).is_some_and(cut)
}

/// The audio of the song `v` describes.
async fn audio_in(http: &reqwest::Client, id: &str, v: &Value) -> Result<Audio> {
    if cut(v) {
        bail!("SoundCloud won't play this here (only a preview without SoundCloud Go)");
    }
    let Some(at) = pick(&v["media"]["transcodings"]) else {
        PROTECTED.lock().insert(id.to_string());
        bail!("SoundCloud won't play this here (only in its own player)");
    };
    let v2 = get(http, at, &[("track_authorization", v["track_authorization"].as_str().unwrap_or(""))]).await?;
    let list = v2["url"].as_str().ok_or_else(|| anyhow!("SoundCloud sent no audio address"))?;
    let r = fetch(http, list).await?;
    if !r.status().is_success() {
        bail!("SoundCloud's audio answered {}", r.status());
    }
    let (init, pieces, starts) = playlist_of(list, &r.text().await.map_err(away)?).ok_or_else(|| anyhow!("SoundCloud sent audio Liquify can't read"))?;
    Ok(Audio { init, pieces, starts, duration_ms: v["full_duration"].as_u64().or(v["duration"].as_u64()).unwrap_or(0) })
}

/// [`audio`], kept for a while: for a click that's likely, for the next jump in the song.
pub async fn audio_kept(http: &reqwest::Client, id: &str) -> Result<Audio> {
    if let Some((_, a)) = AHEAD.lock().get(id).filter(|(at, _)| at.elapsed() < FRESH) {
        return Ok(a.clone());
    }
    let a = audio(http, id).await?;
    let mut g = AHEAD.lock();
    g.retain(|_, (at, _)| at.elapsed() < FRESH);
    g.insert(id.to_string(), (Instant::now(), a.clone()));
    Ok(a)
}

/// An HLS list's header and pieces, as whole addresses.
fn playlist_of(base: &str, m3u8: &str) -> Option<(String, Vec<String>, Vec<u64>)> {
    let base = url::Url::parse(base).ok()?;
    let full = |u: &str| base.join(u).ok().map(String::from);
    // (A key would mean encrypted pieces, whatever the list was said to be.)
    if m3u8.contains("#EXT-X-KEY") {
        return None;
    }
    let init = m3u8.lines().find_map(|l| l.strip_prefix("#EXT-X-MAP:")?.split_once("URI=\"")?.1.split('"').next())?;
    let pieces: Vec<String> = m3u8.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).filter_map(full).collect();
    let mut at = 0.0;
    let mut starts = vec![];
    for secs in m3u8.lines().filter_map(|l| l.strip_prefix("#EXTINF:")?.split(',').next()?.trim().parse::<f64>().ok()) {
        starts.push((at * 1000.0) as u64);
        at += secs;
    }
    // (Not said for each: it's only played from its start.)
    if starts.len() != pieces.len() {
        starts = vec![0; pieces.len()];
    }
    (!pieces.is_empty()).then_some((full(init)?, pieces, starts))
}

/// One piece of a song's audio, whole.
pub async fn piece(http: &reqwest::Client, url: &str) -> Result<reqwest::Response> {
    let r = super::net::send(http.get(url).header("user-agent", UA).timeout(Duration::from_secs(120))).await.map_err(away)?;
    if !r.status().is_success() {
        bail!("SoundCloud's audio answered {}", r.status());
    }
    Ok(r)
}

/// Writes the song's length into its header (a fragmented MP4's says 0, and the song showed
/// none and counted as cut off).
pub fn set_length(init: &mut [u8], ms: u64) {
    fn walk(b: &mut [u8], ms: u64) {
        let mut at = 0;
        while at + 8 <= b.len() {
            let len = u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize;
            if len < 8 || at + len > b.len() {
                return;
            }
            let kind: [u8; 4] = b[at + 4..at + 8].try_into().unwrap();
            let body = &mut b[at + 8..at + len];
            match &kind {
                b"moov" | b"trak" | b"mdia" => walk(body, ms),
                // version 0: flags, created, modified (4 each), timescale, duration
                b"mdhd" if body.len() >= 20 && body[0] == 0 => {
                    let scale = u32::from_be_bytes(body[12..16].try_into().unwrap()) as u64;
                    body[16..20].copy_from_slice(&u32::try_from(ms * scale / 1000).unwrap_or(0).to_be_bytes());
                }
                // version 1: the dates and the duration take 8
                b"mdhd" if body.len() >= 32 && body[0] == 1 => {
                    let scale = u32::from_be_bytes(body[20..24].try_into().unwrap()) as u64;
                    body[24..32].copy_from_slice(&(ms * scale / 1000).to_be_bytes());
                }
                _ => {}
            }
            at += len;
        }
    }
    walk(init, ms);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_song_and_the_ways_it_comes() {
        let mp4 = |protocol: &str, quality: &str| json!({"url": format!("https://x/{protocol}/{quality}"), "quality": quality, "snipped": false, "format": {"protocol": protocol, "mime_type": "audio/mp4; codecs=\"mp4a.40.2\""}});
        let song = |policy: &str, t: Vec<Value>| json!({"id": 7, "title": "Sky", "policy": policy, "full_duration": 193280, "duration": 30000, "user": {"id": 9, "username": "playboicarti"}, "media": {"transcodings": t}});
        let v = song("ALLOW", vec![mp4("hls", "lq"), mp4("hls", "sq")]);
        let t = track(&v).unwrap();
        assert_eq!((t.uri.as_str(), t.duration_ms, t.artists[0].clone()), ("soundcloud:track:sc.7", 193280, ("playboicarti".into(), "soundcloud:artist:9".into())));
        assert_eq!(super::super::youtube::video_id(&t.uri), Some("sc.7"));
        assert!(open(&v) && pick(&v["media"]["transcodings"]) == Some("https://x/hls/sq"));
        // Only encrypted, or only a preview: not for Liquify's own engine.
        assert!(!open(&song("ALLOW", vec![mp4("ctr-encrypted-hls", "sq")])));
        assert!(!open(&song("SNIP", vec![mp4("hls", "sq")])));
    }

    #[test]
    fn ids_links_and_the_client() {
        assert_eq!((number("sc.12"), number("dQw4w9WgXcQ"), number("sc.1/2")), (Some("12"), None, None));
        assert!(is_link("https://soundcloud.com/a/b?si=1") && !is_link("soundcloud phonk") && !is_link("https://soundcloud.com.evil.example/"));
        let page = format!(r#"[{{"hydratable":"apiClient","data":{{"id":"{}","isExpiring":false}}}}]"#, "a1".repeat(16));
        assert_eq!(client_in(&page), Some("a1".repeat(16)));
        assert_eq!(part("soundcloud:playlist:soundcloud:system-playlists:x:y"), "soundcloud:system-playlists:x:y");
    }

    #[tokio::test]
    async fn a_preview_stays_known_as_one() {
        let song = |id: u64, policy: &str| track(&json!({"id": id, "title": "x", "policy": policy, "media": {"transcodings": []}})).unwrap().id;
        let (whole, cut) = (song(900_001, "ALLOW"), song(900_002, "SNIP"));
        assert!(is_preview(&cut) && !is_preview(&whole) && !is_preview("sc.900003"));
        // (Refused without a word to SoundCloud, each time.)
        for _ in 0..2 {
            assert!(audio(&reqwest::Client::new(), &cut).await.unwrap_err().to_string().contains("only a preview"));
        }
        assert!(is_preview(&cut));
    }

    #[test]
    fn a_playlist_is_its_header_and_pieces() {
        let m = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?a=1\"\n#EXTINF:10.0,\nhttps://c.example/1\n#EXTINF:3.0,\n2.m4s\n";
        let (init, p, starts) = playlist_of("https://b.example/x/list.m3u8", m).unwrap();
        assert_eq!(starts, [0, 10_000]);
        assert_eq!((init.as_str(), p), ("https://b.example/x/init.mp4?a=1", vec!["https://c.example/1".to_string(), "https://b.example/x/2.m4s".into()]));
        assert!(playlist_of("https://b.example/", "#EXT-X-KEY:METHOD=SAMPLE-AES\n#EXT-X-MAP:URI=\"i\"\n1").is_none());
    }

    #[test]
    fn the_length_goes_into_the_header() {
        let boxed = |kind: &[u8], body: Vec<u8>| [&(body.len() as u32 + 8).to_be_bytes()[..], kind, &body].concat();
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&44100u32.to_be_bytes());
        let mut b = [boxed(b"ftyp", vec![1, 2]), boxed(b"moov", boxed(b"trak", boxed(b"mdia", boxed(b"mdhd", mdhd))))].concat();
        let n = b.len();
        set_length(&mut b, 2000);
        assert_eq!(b[n - 8..n - 4], 88200u32.to_be_bytes());
        set_length(&mut [0, 0, 0, 200, b'm', b'o', b'o', b'v'], 5); // cut off: left alone
    }

    /// Against SoundCloud itself: `cargo test soundcloud_live -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "network"]
    async fn soundcloud_live() {
        let http = reqwest::Client::new();
        let r = search(&http, "phonk").await.unwrap();
        println!("search: {} songs, {} artists, {} albums, {} playlists", r.tracks.len(), r.artists.len(), r.albums.len(), r.playlists.len());
        assert!(r.tracks.len() > 10 && !r.artists.is_empty() && !r.playlists.is_empty());
        let h = home(&http, r.tracks.first().cloned()).await.unwrap();
        println!("home: {:?}", h.iter().map(|s| (&s.0, s.2.len(), s.3.len())).collect::<Vec<_>>());
        assert!(h.len() >= 3);
        let (h, songs) = playlist(&http, &r.playlists[0].uri).await.unwrap();
        println!("playlist: {} · {} · {}", h.title, h.meta, songs.len());
        assert!(!songs.is_empty());
        let (h, songs, sets) = artist(&http, &r.artists[0].uri).await.unwrap();
        println!("artist: {} · {} · {} songs, {} sets", h.title, h.meta, songs.len(), sets.len());
        let l = link(&http, "https://soundcloud.com/phonkvibesbr-978139927/vocenamira-slowed?si=x").await.unwrap();
        assert_eq!(l.tracks[0].id, "sc.2117755392");
        let t = Track { title: "Midnight City".into(), artists: vec![("M83".into(), String::new())], duration_ms: 243_960, ..Default::default() };
        println!("Midnight City: {:?}", find(&http, &t).await.unwrap());
    }
}
