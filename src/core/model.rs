//! Domain types shared by the UI and playback layers, plus parsing of
//! Spotify Web API JSON into them. Parsing is defensive: Spotify omits or
//! nulls fields freely (local files in playlists, unavailable tracks,
//! podcasts), so every accessor tolerates missing data.

use serde_json::Value;

/// Where a piece of artwork comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum Art {
    #[default]
    None,
    /// Remote image (Spotify CDN).
    Url(String),
    /// Embedded/folder art of a local audio file.
    File(String),
}

impl Art {
    pub fn is_none(&self) -> bool {
        matches!(self, Art::None)
    }
    pub fn key(&self) -> String {
        match self {
            Art::None => String::new(),
            Art::Url(u) => u.clone(),
            Art::File(p) => format!("file:{p}"),
        }
    }

    /// The same picture, fetched sharp enough to cover `px` physical pixels
    /// where Spotify has a larger version (never a smaller one). Lists pick
    /// an image for where they're first shown, a 42 px row say, and the same
    /// art can end up on a 200 px card or in Now Playing.
    pub fn for_px(&self, px: u32) -> Art {
        match self {
            Art::Url(u) => Art::Url(sharper_url(u, px)),
            a => a.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CardKind {
    #[default]
    Album,
    Playlist,
    Artist,
    LocalAlbum,
    LocalPlaylist,
    Liked,
    Track,
}

impl CardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CardKind::Album => "album",
            CardKind::Playlist => "playlist",
            CardKind::Artist => "artist",
            CardKind::LocalAlbum => "local-album",
            CardKind::LocalPlaylist => "local-playlist",
            CardKind::Liked => "liked",
            CardKind::Track => "track",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "album" => CardKind::Album,
            "playlist" => CardKind::Playlist,
            "artist" => CardKind::Artist,
            "local-album" => CardKind::LocalAlbum,
            "local-playlist" => CardKind::LocalPlaylist,
            "liked" => CardKind::Liked,
            "track" => CardKind::Track,
            _ => return None,
        })
    }
}

/// A tile in a grid or carousel (album, playlist, artist …).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Card {
    pub kind: CardKind,
    /// Spotify ID, local album key or local playlist id.
    pub id: String,
    /// Spotify URI (empty for local items).
    pub uri: String,
    pub title: String,
    pub subtitle: String,
    pub art: Art,
}

/// A playable track row (Spotify, YouTube Music or a local file).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Track {
    pub id: String,
    /// Spotify URI, or empty for local files.
    pub uri: String,
    /// Local file path (empty for Spotify).
    pub path: String,
    pub title: String,
    pub artists: Vec<(String, String)>, // (name, spotify id)
    pub album: String,
    pub album_id: String,
    pub album_uri: String,
    pub duration_ms: u64,
    pub explicit: bool,
    pub playable: bool,
    pub number: Option<u32>,
    pub art: Art,
    /// Local only: e.g. "FLAC · 24-bit / 96 kHz".
    pub quality: String,
    /// Position in the playlist it was listed from (playlists only). Lets
    /// playback start at this row even when the song appears twice.
    pub position: Option<u32>,
    /// Relinked versions Spotify plays in its place where this one isn't
    /// available (its players show their IDs then).
    pub linked: Vec<String>,
}

impl Track {
    pub fn artist_names(&self) -> String {
        self.artists.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
    }
    pub fn is_local(&self) -> bool {
        !self.path.is_empty()
    }
    /// The key that identifies this track in "now playing" comparisons.
    pub fn target(&self) -> &str {
        if self.is_local() { &self.path } else { &self.uri }
    }
    /// Whether this is the song playing as `target` (a relinked one plays under its other version's ID).
    pub fn plays_as(&self, target: &str) -> bool {
        !target.is_empty() && (self.target() == target || self.linked.iter().any(|l| l == target))
    }
}

/// `3:07`, `1:02:03`.
pub fn fmt_duration(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// `1 song`, `12 songs`.
pub fn songs<N: std::fmt::Display + PartialEq + From<u8>>(n: N) -> String {
    if n == N::from(1) { "1 song".into() } else { format!("{n} songs") }
}

/// `1,234,567`
pub fn thousands(n: u64) -> String {
    let d = n.to_string();
    d.bytes().enumerate().flat_map(|(i, b)| [(i > 0 && (d.len() - i) % 3 == 0).then_some(','), Some(b as char)]).flatten().collect()
}

/// `1 hr 4 min`, `38 min`.
pub fn fmt_total(ms: u64) -> String {
    let min = (ms + 30_000) / 60_000;
    if min >= 60 { format!("{} hr {} min", min / 60, min % 60) } else { format!("{min} min") }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// The window's scale factor ×100, so images are picked for the pixels
/// they'll actually cover (set by the UI; 100 until it knows).
static DISPLAY_SCALE_X100: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

pub fn set_display_scale(scale: f32) {
    DISPLAY_SCALE_X100.store((scale.clamp(0.5, 4.0) * 100.0).round() as u32, std::sync::atomic::Ordering::Relaxed);
}

fn physical(logical: u32) -> u32 {
    logical * DISPLAY_SCALE_X100.load(std::sync::atomic::Ordering::Relaxed) / 100
}

/// The same picture's other renditions, the sharper ones first (one of them may be at hand).
pub fn other_sizes(url: &str) -> Vec<String> {
    const FAMILIES: [(&str, [&str; 3]); 2] = [("ab67616d0000", ["b273", "1e02", "4851"]), ("ab6761610000", ["e5eb", "5174", "f178"])];
    for (prefix, codes) in FAMILIES {
        if let Some(at) = url.find(prefix)
            && let Some(rest) = url.get(at + 16..)
        {
            return codes.iter().map(|c| format!("{}{c}{rest}", &url[..at + 12])).filter(|u| u != url).collect();
        }
    }
    if url.contains(".googleusercontent.com/")
        && let Some(eq) = url.rfind('=')
    {
        let tail: String = url[eq + 1..].split('-').skip(2).map(|p| format!("-{p}")).collect();
        return [544, 360, 226, 120, 60].iter().map(|s| format!("{}=w{s}-h{s}{tail}", &url[..eq])).filter(|u| u != url).collect();
    }
    if let Some((base, size, ext)) = soundcloud_size(url) {
        return SOUNDCLOUD.iter().filter(|s| s.0 != size).map(|s| format!("{base}-{}.{ext}", s.0)).collect();
    }
    vec![]
}

/// The sizes SoundCloud keeps its pictures in, the sharpest first.
const SOUNDCLOUD: [(&str, u32); 3] = [("t500x500", 500), ("t300x300", 300), ("large", 100)];

/// `https://i1.sndcdn.com/artworks-…-large.jpg` → (before the size, the size, the extension).
fn soundcloud_size(url: &str) -> Option<(&str, &str, &str)> {
    let (base, tail) = url.starts_with("https://i1.sndcdn.com/").then(|| url.rsplit_once('-'))??;
    let (size, ext) = tail.split_once('.')?;
    SOUNDCLOUD.iter().any(|s| s.0 == size).then_some((base, size, ext))
}

/// A sharper rendition of a Spotify CDN image when one is known: the same
/// picture's 300 or 640 px version for `min_px` physical pixels (Spotify
/// encodes the size in the image ID; other URLs are returned unchanged).
pub fn sharper_url(url: &str, min_px: u32) -> String {
    // Image IDs are a 12-character family prefix, a 4-character size code
    // and the picture's hash. (family, its renditions smallest first). A
    // size code not listed is a small one (Spotify's lists use several).
    const FAMILIES: [(&str, &[(&str, u32)]); 2] = [
        ("ab67616d0000", &[("4851", 64), ("1e02", 300), ("b273", 640)]),
        ("ab6761610000", &[("f178", 160), ("5174", 320), ("e5eb", 640)]),
    ];
    for (prefix, sizes) in FAMILIES {
        if let Some(at) = url.find(prefix)
            && let Some(code) = url.get(at + 12..at + 16)
            && code.chars().all(|c| c.is_ascii_hexdigit())
        {
            let cur = sizes.iter().find(|(c, _)| *c == code).map(|(_, px)| *px).unwrap_or(64);
            let want = sizes.iter().find(|(_, px)| *px >= min_px).unwrap_or(sizes.last().unwrap());
            if want.1 > cur {
                return format!("{}{}{}", &url[..at + 12], want.0, &url[at + 16..]);
            }
            return url.to_string();
        }
    }
    // YouTube Music's pictures carry their size after the last '=': `=w60-h60-l90-rj`. A
    // square one is asked for smaller too: Home's 48 px rows each loaded a 544 px picture.
    if url.contains(".googleusercontent.com/")
        && let Some(eq) = url.rfind('=')
    {
        let mut parts = url[eq + 1..].split('-');
        let num = |p: Option<&str>, k: char| p.and_then(|p| p.strip_prefix(k)).and_then(|n| n.parse::<u32>().ok());
        if let (Some(w), Some(h)) = (num(parts.next(), 'w'), num(parts.next(), 'h')) {
            let want = [120, 226, 360, 544, 800, 1200].into_iter().find(|s| *s >= min_px).unwrap_or(1200);
            if w > 0 && (w < want || (w == h && w > want)) {
                let rest: Vec<&str> = parts.collect();
                let tail = if rest.is_empty() { String::new() } else { format!("-{}", rest.join("-")) };
                return format!("{}=w{want}-h{}{tail}", &url[..eq], h * want / w);
            }
        }
        return url.to_string();
    }
    // SoundCloud's carry theirs before the extension: `-large.jpg` is 100 px.
    if let Some((base, size, ext)) = soundcloud_size(url) {
        let px = |n: &str| SOUNDCLOUD.iter().find(|s| s.0 == n).map_or(0, |s| s.1);
        let want = SOUNDCLOUD.iter().rev().find(|s| s.1 >= min_px).unwrap_or(&SOUNDCLOUD[0]);
        return if want.1 > px(size) { format!("{base}-{}.{ext}", want.0) } else { url.to_string() };
    }
    // Mosaics carry their size in the path: mosaic.scdn.co/<size>/…
    if let Some(rest) = url.strip_prefix("https://mosaic.scdn.co/")
        && let Some((size, tail)) = rest.split_once('/')
        && size.parse::<u32>().is_ok_and(|s| s < min_px.min(640))
    {
        return format!("https://mosaic.scdn.co/{}/{tail}", if min_px > 300 { 640 } else { 300 });
    }
    url.to_string()
}

/// Smallest image at least `min` logical px wide at the window's scale
/// (falls back to the largest).
pub fn pick_image(images: &Value, min: u32) -> Art {
    let Some(arr) = images.as_array() else { return Art::None };
    pick_of(arr.iter().filter_map(|i| Some((i["width"].as_u64().unwrap_or(640) as u32, i["url"].as_str()?))).collect(), min)
}

fn pick_of(mut v: Vec<(u32, &str)>, min: u32) -> Art {
    let min = physical(min);
    if v.is_empty() {
        return Art::None;
    }
    v.sort_by_key(|(w, _)| *w);
    let url = v.iter().find(|(w, _)| *w >= min).unwrap_or(v.last().unwrap()).1;
    Art::Url(url.to_string())
}

fn artists_of(v: &Value) -> Vec<(String, String)> {
    v["artists"]
        .as_array()
        .map(|a| a.iter().map(|x| (s(x, "name"), s(x, "id"))).filter(|(n, _)| !n.is_empty()).collect())
        .unwrap_or_default()
}

/// Web API track object → Track. `album_fallback` supplies album data for
/// album pages (whose track objects omit `album`).
pub fn track(v: &Value, album_fallback: Option<&Value>) -> Option<Track> {
    let uri = v["uri"].as_str()?;
    // `spotify:local:` rows are local files listed in a Spotify playlist:
    // shown in place, not playable from Spotify.
    if !uri.starts_with("spotify:track:") && !uri.starts_with("spotify:episode:") && !uri.starts_with("spotify:local:") {
        return None;
    }
    let album = if v["album"].is_object() { &v["album"] } else { album_fallback.unwrap_or(&Value::Null) };
    let mut artists = artists_of(v);
    if artists.is_empty() {
        // Episodes: show name stands in for the artist.
        let show = s(&v["show"], "name");
        if !show.is_empty() {
            artists.push((show, String::new()));
        }
    }
    Some(Track {
        id: s(v, "id"),
        uri: uri.to_string(),
        path: String::new(),
        title: s(v, "name"),
        artists,
        album: s(album, "name"),
        album_id: s(album, "id"),
        album_uri: s(album, "uri"),
        duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
        explicit: v["explicit"].as_bool().unwrap_or(false),
        playable: v["is_playable"].as_bool().unwrap_or(true) && !v["is_local"].as_bool().unwrap_or(false),
        number: v["track_number"].as_u64().map(|n| n as u32),
        art: pick_image(if album.is_object() { &album["images"] } else { &v["images"] }, 48),
        quality: String::new(),
        position: None,
        linked: v["linked"].as_array().map(|a| a.iter().filter_map(|u| u.as_str()).filter(|u| u.starts_with("spotify:track:")).map(str::to_string).collect()).unwrap_or_default(),
    })
}

/// [`track`] of an object still in text, without building its JSON first: a tenth of the time.
pub fn track_from_json(json: &str) -> Option<Track> {
    use std::borrow::Cow;
    #[derive(serde::Deserialize)]
    struct Named<'a> {
        #[serde(borrow, default)]
        name: Cow<'a, str>,
        #[serde(borrow, default)]
        id: Cow<'a, str>,
    }
    #[derive(serde::Deserialize)]
    struct Image<'a> {
        #[serde(borrow)]
        url: Cow<'a, str>,
        width: Option<u32>,
    }
    #[derive(serde::Deserialize)]
    struct Album<'a> {
        #[serde(borrow, default)]
        name: Cow<'a, str>,
        #[serde(borrow, default)]
        id: Cow<'a, str>,
        #[serde(borrow, default)]
        uri: Cow<'a, str>,
        #[serde(borrow, default)]
        images: Vec<Image<'a>>,
    }
    #[derive(serde::Deserialize)]
    struct Song<'a> {
        #[serde(borrow, default)]
        id: Cow<'a, str>,
        #[serde(borrow)]
        uri: Cow<'a, str>,
        #[serde(borrow, default)]
        name: Cow<'a, str>,
        #[serde(borrow)]
        artists: Vec<Named<'a>>,
        #[serde(borrow)]
        album: Album<'a>,
        duration_ms: u64,
        #[serde(default)]
        explicit: bool,
        is_playable: Option<bool>,
        #[serde(default)]
        is_local: bool,
        track_number: Option<u32>,
        #[serde(default)]
        linked: Vec<String>,
    }
    match serde_json::from_str::<Song>(json) {
        Ok(v) if v.uri.starts_with("spotify:track:") && !v.artists.is_empty() => Some(Track {
            id: v.id.into(),
            title: v.name.into(),
            artists: v.artists.into_iter().filter(|a| !a.name.is_empty()).map(|a| (a.name.into(), a.id.into())).collect(),
            album: v.album.name.into(),
            album_id: v.album.id.into(),
            album_uri: v.album.uri.into(),
            duration_ms: v.duration_ms,
            explicit: v.explicit,
            playable: v.is_playable.unwrap_or(true) && !v.is_local,
            number: v.track_number,
            art: pick_of(v.album.images.iter().map(|i| (i.width.unwrap_or(640), &*i.url)).collect(), 48),
            linked: v.linked.into_iter().filter(|u| u.starts_with("spotify:track:")).collect(),
            uri: v.uri.into(),
            ..Default::default()
        }),
        // Anything out of the ordinary: the careful way.
        _ => track(&serde_json::from_str(json).ok()?, None),
    }
}

/// Playlist entries use `item` since Feb 2026 (`track` is a deprecated alias).
pub fn entry_track(e: &Value) -> Option<Track> {
    let t = if e["item"].is_object() { &e["item"] } else { &e["track"] };
    let mut tr = track(t, None)?;
    tr.position = e["position"].as_u64().map(|p| p as u32);
    Some(tr)
}

pub fn album_card(v: &Value) -> Option<Card> {
    let id = v["id"].as_str()?;
    let year = v["release_date"].as_str().and_then(|d| d.get(..4)).unwrap_or("");
    let artists = artists_of(v).into_iter().map(|(n, _)| n).collect::<Vec<_>>().join(", ");
    let kind = match v["album_type"].as_str() {
        Some("single") => "Single",
        Some("compilation") => "Compilation",
        _ => "Album",
    };
    let subtitle = match (year.is_empty(), artists.is_empty()) {
        (false, false) => format!("{year} · {artists}"),
        (true, false) => artists,
        (false, true) => format!("{year} · {kind}"),
        _ => kind.to_string(),
    };
    Some(Card { kind: CardKind::Album, id: id.into(), uri: s(v, "uri"), title: s(v, "name"), subtitle, art: pick_image(&v["images"], 220) })
}

pub fn playlist_card(v: &Value) -> Option<Card> {
    let id = v["id"].as_str()?;
    let owner = v["owner"]["display_name"].as_str().or(v["owner"]["id"].as_str()).unwrap_or("");
    let total = playlist_total(v);
    let subtitle = match (owner.is_empty(), total) {
        (false, Some(n)) => format!("{owner} · {}", songs(n)),
        (false, None) => owner.to_string(),
        (true, Some(n)) => songs(n),
        (true, None) => "Playlist".into(),
    };
    Some(Card { kind: CardKind::Playlist, id: id.into(), uri: s(v, "uri"), title: s(v, "name"), subtitle, art: pick_image(&v["images"], 220) })
}

pub fn playlist_total(v: &Value) -> Option<u64> {
    v["items"]["total"].as_u64().or(v["tracks"]["total"].as_u64())
}

pub fn artist_card(v: &Value) -> Option<Card> {
    let id = v["id"].as_str()?;
    let genres = v["genres"].as_array().map(|g| g.iter().filter_map(|x| x.as_str()).take(2).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    Some(Card {
        kind: CardKind::Artist,
        id: id.into(),
        uri: s(v, "uri"),
        title: s(v, "name"),
        subtitle: if genres.is_empty() { "Artist".into() } else { genres },
        art: pick_image(&v["images"], 220),
    })
}

/// Spotify `spotify:<kind>:<id>` → (kind, id).
pub fn split_uri(uri: &str) -> Option<(&str, &str)> {
    let mut it = uri.split(':');
    if it.next()? != "spotify" {
        return None;
    }
    let kind = it.next()?;
    let id = it.next()?;
    Some((kind, id))
}

/// The web address of a song, album, playlist or artist, to send to someone. (A file has
/// none, and SoundCloud's addresses go by names Liquify doesn't know.)
pub fn share_link(uri: &str) -> Option<String> {
    if let Some((kind, id)) = split_uri(uri) {
        return ["track", "album", "playlist", "artist"].contains(&kind).then(|| format!("https://open.spotify.com/{kind}/{id}"));
    }
    let (kind, id) = uri.strip_prefix("ytmusic:")?.split_once(':')?;
    let path = match kind {
        "track" => format!("watch?v={id}"),
        "album" => format!("browse/{id}"),
        "artist" => format!("channel/{id}"),
        "playlist" => format!("playlist?list={}", id.strip_prefix("VL").unwrap_or(id)),
        _ => return None,
    };
    Some(format!("https://music.youtube.com/{path}"))
}

/// `spotify:album:ID` or `https://open.spotify.com/album/ID?si=…` →
/// canonical `spotify:<kind>:<id>` for playable kinds.
#[cfg_attr(target_os = "android", allow(dead_code))] // Android: links from intents, later
pub fn parse_spotify_link(s: &str) -> Option<String> {
    // An invitation to a Jam: Liquify's (liquify://jam?c=…) or Spotify's.
    if s.starts_with("liquify://jam?") {
        return Some(s.into()); // (ui/jam.rs reads the code)
    }
    if let Some((_, t)) = s.strip_prefix("https://open.spotify.com/").and_then(|p| p.split_once("socialsession/")) {
        let t: String = t.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
        return (t.len() >= 10).then(|| format!("https://open.spotify.com/socialsession/{t}"));
    }
    // Liked Songs: spotify:collection[:tracks], spotify:user:<id>:collection,
    // open.spotify.com/collection/tracks
    if s == "spotify:collection" || s.starts_with("spotify:collection:") || (s.starts_with("spotify:user:") && s.ends_with(":collection")) {
        return Some("spotify:collection".into());
    }
    if let Ok(u) = url::Url::parse(s)
        && u.host_str() == Some("open.spotify.com")
        && u.path().trim_end_matches('/').ends_with("/collection/tracks")
    {
        return Some("spotify:collection".into());
    }
    let (kind, id) = if let Some(rest) = s.strip_prefix("spotify:") {
        let mut it = rest.split(':');
        (it.next()?.to_string(), it.next()?.to_string())
    } else {
        let u = url::Url::parse(s).ok()?;
        if u.host_str() != Some("open.spotify.com") {
            return None;
        }
        let segs: Vec<&str> = u.path_segments()?.filter(|p| !p.is_empty() && !p.starts_with("intl-")).collect();
        (segs.first()?.to_string(), segs.get(1)?.to_string())
    };
    let valid = id.len() == 22 && id.chars().all(|c| c.is_ascii_alphanumeric());
    matches!(kind.as_str(), "track" | "album" | "playlist" | "artist" | "episode").then_some(()).filter(|_| valid)?;
    Some(format!("spotify:{kind}:{id}"))
}

/// "Good morning" etc. for the local hour.
/// Home's greeting with Liquify Frozen's winter look: the season's on its days.
pub fn winter_greeting(month: u32, day: u32, hour: u32) -> &'static str {
    match (month, day) {
        (12, 24..=26) => "Merry Christmas",
        (12, 31) => "Happy New Year's Eve",
        (1, 1) => "Happy New Year",
        (12, _) => "Happy holidays",
        _ => greeting(hour),
    }
}

pub fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_relinked_song_is_the_one_playing_under_either_id() {
        let t = super::Track { uri: "spotify:track:A".into(), linked: vec!["spotify:track:B".into()], ..Default::default() };
        assert!(t.plays_as("spotify:track:A") && t.plays_as("spotify:track:B"));
        assert!(!t.plays_as("spotify:track:C") && !super::Track::default().plays_as(""));
    }

    #[test]
    fn youtube_pictures_are_fetched_at_the_size_drawn() {
        let u = "https://yt3.googleusercontent.com/abc=w60-h60-l90-rj";
        assert_eq!(super::sharper_url(u, 400), "https://yt3.googleusercontent.com/abc=w544-h544-l90-rj");
        let link = |uri| super::share_link(uri).unwrap_or_default();
        assert_eq!(link("ytmusic:track:dQw4w9WgXcQ"), "https://music.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(link("ytmusic:playlist:VLPLabc"), "https://music.youtube.com/playlist?list=PLabc");
        assert_eq!(link("ytmusic:album:MPREb_x"), "https://music.youtube.com/browse/MPREb_x");
        assert_eq!(link("spotify:album:4aawyAB9vmqN3uQ7FjRGTy"), "https://open.spotify.com/album/4aawyAB9vmqN3uQ7FjRGTy");
        assert_eq!((link("spotify:collection:tracks"), link("soundcloud:track:sc.1"), link("file:///a.mp3")), Default::default());
        assert_eq!(super::sharper_url("https://lh3.googleusercontent.com/x=w1500-h625-p-l90-rj", 400), "https://lh3.googleusercontent.com/x=w1500-h625-p-l90-rj");
        assert_eq!(super::sharper_url("https://lh3.googleusercontent.com/x=w544-h544-l90-rj", 96), "https://lh3.googleusercontent.com/x=w120-h120-l90-rj");
        assert_eq!(super::sharper_url("https://lh3.googleusercontent.com/x=w120-h50-p", 200), "https://lh3.googleusercontent.com/x=w226-h94-p");
    }

    #[test]
    fn winter_greetings_follow_the_season() {
        use super::winter_greeting as g;
        assert_eq!(g(12, 25, 9), "Merry Christmas");
        assert_eq!(g(12, 2, 15), "Happy holidays");
        assert_eq!(g(1, 1, 0), "Happy New Year");
        assert_eq!(g(3, 4, 9), "Good morning");
    }

    #[test]
    fn sharper_images() {
        let small = "https://i.scdn.co/image/ab67616d000048511e81bff9807a9e629fce5ade";
        assert_eq!(sharper_url(small, 96), "https://i.scdn.co/image/ab67616d00001e021e81bff9807a9e629fce5ade");
        assert_eq!(sharper_url(small, 500), "https://i.scdn.co/image/ab67616d0000b2731e81bff9807a9e629fce5ade");
        // Never downgraded; unknown URLs untouched.
        let big = "https://i.scdn.co/image/ab67616d0000b2731e81bff9807a9e629fce5ade";
        assert_eq!(sharper_url(big, 64), big);
        let artist = "https://i.scdn.co/image/ab67616100005174d3aa7cc0e419b6c459b08e8e";
        assert_eq!(sharper_url(artist, 400), "https://i.scdn.co/image/ab6761610000e5ebd3aa7cc0e419b6c459b08e8e");
        assert_eq!(sharper_url("https://mosaic.scdn.co/300/abc", 600), "https://mosaic.scdn.co/640/abc");
        assert_eq!(sharper_url("https://example.com/x.jpg", 600), "https://example.com/x.jpg");
        let sc = |s: &str| format!("https://i1.sndcdn.com/artworks-gNN7-Fr7suQ-{s}.jpg");
        assert_eq!((sharper_url(&sc("large"), 84), sharper_url(&sc("large"), 200), sharper_url(&sc("large"), 900)), (sc("large"), sc("t300x300"), sc("t500x500")));
        assert_eq!(sharper_url(&sc("t500x500"), 84), sc("t500x500"));
        assert_eq!(other_sizes(&sc("t500x500")), [sc("t300x300"), sc("large")]);
        assert_eq!(other_sizes("https://i.scdn.co/image/ab67616d0000b2734c4af9f49f2c276dca687ced"), ["https://i.scdn.co/image/ab67616d00001e024c4af9f49f2c276dca687ced", "https://i.scdn.co/image/ab67616d000048514c4af9f49f2c276dca687ced"]);
        // Size codes of Spotify's newer lists (72 px rows, 100 px artists).
        assert_eq!(sharper_url("https://i.scdn.co/image/ab67616d0000e1a34c4af9f49f2c276dca687ced", 96), "https://i.scdn.co/image/ab67616d00001e024c4af9f49f2c276dca687ced");
        assert_eq!(sharper_url("https://i.scdn.co/image/ab6761610000101fe412a782245eb20d9626c601", 400), "https://i.scdn.co/image/ab6761610000e5ebe412a782245eb20d9626c601");
    }

    use super::*;

    #[test]
    fn a_stored_song_reads_the_same_from_text() {
        let full = serde_json::json!({"id": "a", "uri": "spotify:track:a", "name": "Say \"hi\" مرحبا", "duration_ms": 200_000, "explicit": true, "track_number": 3, "disc_number": 1, "avail": 2,
            "artists": [{"name": "A \\ B", "id": "x", "uri": "spotify:artist:x"}, {"name": "", "id": "y"}, {"id": "z"}],
            "album": {"name": "Al", "id": "y", "uri": "spotify:album:y", "images": [{"url": "big", "width": 640, "height": 640}, {"url": "small", "width": 64}, {"url": "none"}]},
            "linked": ["spotify:track:b", "junk"]});
        let mut all = vec![full.clone()];
        for (k, v) in [("uri", serde_json::json!("spotify:album:a")), ("uri", Value::Null), ("name", Value::Null), ("artists", Value::Null), ("artists", serde_json::json!([])), ("album", Value::Null), ("duration_ms", serde_json::json!(-1)), ("is_playable", serde_json::json!(false)), ("is_playable", Value::Null), ("is_local", serde_json::json!(true)), ("track_number", Value::Null), ("linked", Value::Null), ("explicit", Value::Null)] {
            let mut o = full.clone();
            o[k] = v;
            all.push(o);
            let mut o = full.clone();
            o.as_object_mut().unwrap().remove(k);
            all.push(o);
        }
        for v in all {
            assert_eq!(track_from_json(&v.to_string()), track(&v, None), "{v}");
        }
        assert_eq!(track_from_json("{"), None);
        let text = full.to_string();
        let time = |f: &dyn Fn() -> Option<Track>| { let t = std::time::Instant::now(); (0..3000).for_each(|_| drop(std::hint::black_box(f()))); t.elapsed() };
        println!("3,000 stored songs: {:?}, was {:?}", time(&|| track_from_json(&text)), time(&|| track(&serde_json::from_str(&text).ok()?, None)));
    }
    use serde_json::json;

    #[test]
    fn durations() {
        assert_eq!(fmt_duration(187_000), "3:07");
        assert_eq!(fmt_duration(3_723_000), "1:02:03");
        assert_eq!(fmt_total(38 * 60_000), "38 min");
        assert_eq!(fmt_total(64 * 60_000), "1 hr 4 min");
    }

    #[test]
    fn picks_smallest_sufficient_image() {
        let imgs = json!([{"url":"big","width":640},{"url":"small","width":64},{"url":"mid","width":300}]);
        assert_eq!(pick_image(&imgs, 200), Art::Url("mid".into()));
        assert_eq!(pick_image(&imgs, 1000), Art::Url("big".into()));
        assert_eq!(pick_image(&json!(null), 10), Art::None);
        // width null (user-uploaded playlist covers) counts as large
        assert_eq!(pick_image(&json!([{"url":"x","width":null}]), 300), Art::Url("x".into()));
    }

    #[test]
    fn parses_track_with_and_without_album() {
        let t = json!({"id":"t1","uri":"spotify:track:t1","name":"Song","duration_ms":200000,"explicit":true,
            "artists":[{"name":"A","id":"a1"},{"name":"B","id":"b1"}],
            "album":{"id":"al","uri":"spotify:album:al","name":"Alb","images":[{"url":"u","width":64}]}});
        let tr = track(&t, None).unwrap();
        assert_eq!(tr.artist_names(), "A, B");
        assert_eq!(tr.album_uri, "spotify:album:al");
        assert!(tr.explicit && tr.playable);
        assert_eq!(tr.art, Art::Url("u".into()));
        // album page tracks have no album → fallback
        let bare = json!({"id":"t2","uri":"spotify:track:t2","name":"S2","artists":[]});
        let fb = json!({"id":"x","uri":"spotify:album:x","name":"X","images":[]});
        assert_eq!(track(&bare, Some(&fb)).unwrap().album, "X");
        // local files inside playlists stay in place as unplayable rows; junk is rejected
        let local = track(&json!({"uri":"spotify:local:a:b:c:1","name":"c","is_local":true}), None).unwrap();
        assert!(!local.playable);
        assert_eq!(local.title, "c");
        assert!(track(&json!({"uri":"spotify:album:x"}), None).is_none());
        assert!(track(&json!(null), None).is_none());
    }

    #[test]
    fn entry_prefers_item() {
        let e = json!({"item":{"uri":"spotify:track:new","name":"N"},"track":{"uri":"spotify:track:old","name":"O"}});
        assert_eq!(entry_track(&e).unwrap().title, "N");
        let e = json!({"track":{"uri":"spotify:track:old","name":"O"}});
        assert_eq!(entry_track(&e).unwrap().title, "O");
    }

    #[test]
    fn cards() {
        let a = album_card(&json!({"id":"1","uri":"spotify:album:1","name":"N","release_date":"2019-05-01","album_type":"single","artists":[{"name":"Z","id":"z"}]})).unwrap();
        assert_eq!(a.subtitle, "2019 · Z");
        let p = playlist_card(&json!({"id":"p","name":"Mix","owner":{"display_name":"Me"},"items":{"total":12}})).unwrap();
        assert_eq!(p.subtitle, "Me · 12 songs");
        let ar = artist_card(&json!({"id":"r","name":"R","genres":["pop","rock","jazz"]})).unwrap();
        assert_eq!(ar.subtitle, "pop, rock");
        assert!(album_card(&json!({"name":"no id"})).is_none());
    }

    #[test]
    fn liked_songs_links() {
        for l in ["spotify:collection", "spotify:collection:tracks", "spotify:user:abc:collection", "https://open.spotify.com/collection/tracks"] {
            assert_eq!(parse_spotify_link(l).as_deref(), Some("spotify:collection"), "{l}");
        }
    }

    #[test]
    fn spotify_links() {
        assert_eq!(parse_spotify_link("spotify:track:4uLU6hMCjMI75M1A2tKUQC").as_deref(), Some("spotify:track:4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(parse_spotify_link("https://open.spotify.com/intl-de/album/4aawyAB9vmqN3uQ7FjRGTy?si=x").as_deref(), Some("spotify:album:4aawyAB9vmqN3uQ7FjRGTy"));
        assert_eq!(parse_spotify_link("https://evil.com/album/4aawyAB9vmqN3uQ7FjRGTy"), None);
        assert_eq!(parse_spotify_link("spotify:album:../../x"), None);
        assert_eq!(parse_spotify_link("spotify:user:x:collection").as_deref(), Some("spotify:collection"));
        assert_eq!(parse_spotify_link("spotify:user:x:playlist"), None);
    }

    #[test]
    fn uri_split_and_greeting() {
        assert_eq!(split_uri("spotify:album:abc"), Some(("album", "abc")));
        assert_eq!(split_uri("http://x"), None);
        assert_eq!(greeting(8), "Good morning");
        assert_eq!(greeting(13), "Good afternoon");
        assert_eq!(greeting(23), "Good evening");
    }
}
