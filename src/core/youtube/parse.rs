//! Reading YouTube Music's answers (deeply nested JSON) into songs, cards and shelves.

use super::*;

/// `)]}'` + JSON: the visitorData (`Cg…`) and the country YouTube sees.
pub(super) fn parse_sw_data(s: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(s.trim_start_matches(")]}'").trim()).ok()?;
    let country = v[0][2][0][0][1].as_str().filter(|c| c.len() == 2).unwrap_or("").to_string();
    let mut strings = vec![];
    find_strings(&v, &mut strings);
    let visitor = strings.into_iter().find(|s| s.starts_with("Cg") && s.len() > 16)?.to_string();
    Some((visitor, country))
}

pub(super) fn find_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|x| find_strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| find_strings(x, out)),
        _ => {}
    }
}

pub(super) enum Item {
    Track(Track),
    Card(Card),
}

impl Item {
    pub(super) fn track(self) -> Option<Track> {
        match self {
            Item::Track(t) => Some(t),
            Item::Card(_) => None,
        }
    }

    pub(super) fn card(self) -> Option<Card> {
        match self {
            Item::Card(c) => Some(c),
            Item::Track(t) => Some(Card { kind: CardKind::Track, id: t.uri.clone(), uri: t.uri, title: t.title, subtitle: t.artists.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(", "), art: t.art }),
        }
    }
}

pub(super) fn runs(v: &Value) -> &[Value] {
    v["runs"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub(super) fn text(v: &Value) -> String {
    match v["runs"].as_array() {
        Some(r) => r.iter().filter_map(|x| x["text"].as_str()).collect(),
        None => v["simpleText"].as_str().unwrap_or("").to_string(),
    }
}

/// The first object under `key`, depth first.
pub(super) fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(o) => o.get(key).or_else(|| o.values().find_map(|x| find(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find(x, key)),
        _ => None,
    }
}

/// Every object under `key` (not looking inside the ones found).
pub(super) fn find_all<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if k == key {
                    out.push(x);
                } else {
                    find_all(x, key, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| find_all(x, key, out)),
        _ => {}
    }
}

pub(super) fn continuation(v: &Value) -> Option<String> {
    find(v, "continuationCommand").and_then(|c| c["token"].as_str()).or_else(|| find(v, "nextContinuationData").and_then(|c| c["continuation"].as_str())).map(str::to_string)
}

/// Whether YouTube answered as the account (it says so with every answer).
pub(super) fn logged_in(v: &Value) -> bool {
    let mut params = vec![];
    find_all(&v["responseContext"]["serviceTrackingParams"], "params", &mut params);
    !params.iter().filter_map(|p| p.as_array()).flatten().any(|p| p["key"] == "logged_in" && p["value"] == "0")
}

/// The playlists in an add-to-playlist answer a song can be put into. (Liked Music, its first,
/// takes likes instead.)
pub(super) fn addable(v: &Value) -> Vec<Card> {
    let mut all = vec![];
    find_all(v, "playlistAddToOptionRenderer", &mut all);
    let card = |p: &&Value| {
        let id = p["playlistId"].as_str().filter(|_| p["addToPlaylistServiceEndpoint"]["playlistEditEndpoint"].is_object())?;
        let uri = format!("ytmusic:playlist:{id}");
        Some(Card { kind: CardKind::Playlist, id: uri.clone(), uri, title: text(&p["title"]), subtitle: text(&p["shortBylineText"]), art: thumb(&p["thumbnailRenderer"]) })
    };
    all.iter().filter_map(card).collect()
}

/// How putting a song into a playlist went. False: it's in there already (YouTube Music asks
/// whether to add it once more, and isn't answered).
pub(super) fn added(v: &Value) -> Result<bool> {
    match v["status"].as_str() {
        Some("STATUS_SUCCEEDED") => Ok(true),
        _ if find(v, "confirmDialogRenderer").is_some() => Ok(false),
        s => bail!("YouTube Music didn't add the song ({})", s.unwrap_or("no reason given")),
    }
}

/// The largest picture of a thumbnail (YouTube lists them smallest first).
pub(super) fn thumb(v: &Value) -> Art {
    find(v, "thumbnails").and_then(|t| t.as_array()).and_then(|a| a.last()).and_then(|t| t["url"].as_str()).map(|u| Art::Url(if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })).unwrap_or_default()
}

pub(super) fn page_type(nav: &Value) -> &str {
    nav["browseEndpoint"]["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"].as_str().unwrap_or("")
}

/// A browse target as a card kind and its URI.
pub(super) fn browse_target(nav: &Value) -> Option<(CardKind, String)> {
    let id = nav["browseEndpoint"]["browseId"].as_str().filter(|s| !s.is_empty())?;
    let kind = match page_type(nav) {
        "MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK" => CardKind::Album,
        "MUSIC_PAGE_TYPE_PLAYLIST" => CardKind::Playlist,
        "MUSIC_PAGE_TYPE_ARTIST" => CardKind::Artist,
        // (An artist of the library: the same one behind a prefix.)
        "MUSIC_PAGE_TYPE_LIBRARY_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" if id.trim_start_matches("MPLA").starts_with("UC") => {
            return Some((CardKind::Artist, format!("{PREFIX}artist:{}", id.trim_start_matches("MPLA"))));
        }
        "" if id.starts_with("MPRE") => CardKind::Album,
        "" if id.starts_with("UC") => CardKind::Artist,
        "" if id.starts_with("VL") || id.starts_with("PL") || id.starts_with("RD") || id.starts_with("OLAK") => CardKind::Playlist,
        _ => return None,
    };
    Some((kind, format!("{PREFIX}{}:{id}", kind.as_str())))
}

/// `3:20` or `1:02:03` in milliseconds.
pub(super) fn duration_of(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(parts.iter().fold(0u64, |acc, p| acc * 60 + p.parse::<u64>().unwrap_or(0)) * 1000)
}

pub(super) const LABELS: [&str; 14] = ["Song", "Video", "Album", "Single", "EP", "Artist", "Artists", "Playlist", "Episode", "Podcast", "Profile", "Station", "Audiobook", "Community playlist"];

#[derive(Default)]
pub(super) struct Credits {
    pub(super) artists: Vec<(String, String)>,
    pub(super) album: Option<(String, String)>,
    pub(super) duration_ms: u64,
    /// Plain words: an artist without a link, the year, a count…
    pub(super) plain: Vec<String>,
}

pub(super) fn credits(runs: &[Value]) -> Credits {
    let mut c = Credits::default();
    for (i, r) in runs.iter().enumerate() {
        let t = r["text"].as_str().unwrap_or("").trim();
        if t.is_empty() || t == "•" || t == "&" || t == "," || (i == 0 && LABELS.contains(&t)) {
            continue;
        }
        let nav = &r["navigationEndpoint"];
        match browse_target(nav) {
            Some((CardKind::Artist, uri)) => c.artists.push((t.to_string(), uri)),
            Some((CardKind::Album, uri)) => c.album = Some((t.to_string(), uri)),
            _ => match duration_of(t) {
                Some(ms) => c.duration_ms = ms,
                None => c.plain.push(t.to_string()),
            },
        }
    }
    c
}

/// Plain words that name an artist (not counts, years or dates).
pub(super) fn plain_artist(plain: &[String]) -> Option<String> {
    plain
        .iter()
        .find(|p| {
            let l = p.to_lowercase();
            !(l.ends_with(" plays") || l.ends_with(" views") || l.contains("subscriber") || l.contains("monthly") || l.contains(" ago") || (p.len() == 4 && p.parse::<u32>().is_ok()) || l.ends_with(" songs"))
        })
        .cloned()
}

pub(super) fn watch_id(v: &Value) -> Option<&str> {
    find(v, "watchEndpoint").and_then(|w| w["videoId"].as_str())
}

pub(super) fn track_from(video_id: &str, title: String, c: Credits, art: Art) -> Track {
    let artists = if c.artists.is_empty() { plain_artist(&c.plain).map(|a| vec![(a, String::new())]).unwrap_or_default() } else { c.artists };
    let (album, album_uri) = c.album.unwrap_or_default();
    Track {
        id: video_id.to_string(),
        uri: format!("{PREFIX}track:{video_id}"),
        title,
        artists,
        album,
        album_id: album_uri.clone(),
        album_uri,
        duration_ms: c.duration_ms,
        playable: true,
        art,
        quality: "YouTube Music".into(),
        ..Default::default()
    }
}

/// A list row (search results, albums, playlists, the artist's songs).
pub(super) fn row(r: &Value) -> Option<Item> {
    let cols: Vec<&Value> = r["flexColumns"].as_array()?.iter().map(|c| &c["musicResponsiveListItemFlexColumnRenderer"]["text"]).collect();
    let title = text(cols.first()?);
    if title.is_empty() {
        return None;
    }
    let mut rs: Vec<Value> = cols.iter().skip(1).flat_map(|c| runs(c).to_vec()).collect();
    for f in r["fixedColumns"].as_array().into_iter().flatten() {
        rs.extend(runs(&f["musicResponsiveListItemFixedColumnRenderer"]["text"]).to_vec());
    }
    let label = rs.first().and_then(|x| x["text"].as_str()).unwrap_or("").to_string();
    if let Some((kind, uri)) = browse_target(&r["navigationEndpoint"]) {
        let c = credits(&rs);
        let mut sub: Vec<String> = c.artists.iter().map(|a| a.0.clone()).collect();
        sub.extend(c.plain.iter().filter(|p| !LABELS.contains(&p.as_str())).cloned());
        // ("416M monthly audience" doesn't fit under an artist's picture.)
        let subtitle = sub.join(" • ").replace(" monthly audience", " monthly");
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art: thumb(&r["thumbnail"]) }));
    }
    let vid = r["playlistItemData"]["videoId"].as_str().or_else(|| watch_id(&r["overlay"])).or_else(|| watch_id(cols[0]))?;
    if matches!(label.as_str(), "Episode" | "Podcast") {
        return None;
    }
    let mut t = track_from(vid, title, credits(&rs), thumb(&r["thumbnail"]));
    t.explicit = r["badges"].to_string().contains("MUSIC_EXPLICIT_BADGE");
    t.number = r["index"]["runs"][0]["text"].as_str().and_then(|n| n.parse().ok());
    t.playable = r["musicItemRendererDisplayPolicy"] != "MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT";
    Some(Item::Track(t))
}

/// A tile in a carousel.
pub(super) fn two_row(r: &Value) -> Option<Item> {
    let title = text(&r["title"]);
    if title.is_empty() {
        return None;
    }
    let art = thumb(&r["thumbnailRenderer"]);
    let sub = runs(&r["subtitle"]);
    if let Some((kind, uri)) = browse_target(&r["navigationEndpoint"]) {
        let subtitle = sub.iter().filter_map(|x| x["text"].as_str()).collect::<String>();
        let subtitle = LABELS.iter().find_map(|l| subtitle.strip_prefix(&format!("{l} • "))).map(str::to_string).unwrap_or(subtitle);
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art }));
    }
    let vid = r["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str()?;
    Some(Item::Track(track_from(vid, title, credits(sub), art)))
}

/// The top result of a mixed search.
pub(super) fn top_result(r: &Value) -> Option<Item> {
    let title = text(&r["title"]);
    let nav = &runs(&r["title"]).first()?["navigationEndpoint"];
    let art = thumb(&r["thumbnail"]);
    if let Some((kind, uri)) = browse_target(nav) {
        let subtitle = text(&r["subtitle"]);
        let subtitle = LABELS.iter().find_map(|l| subtitle.strip_prefix(&format!("{l} • "))).map(str::to_string).unwrap_or(subtitle);
        return Some(Item::Card(Card { kind, id: uri.clone(), uri, title, subtitle, art }));
    }
    let vid = nav["watchEndpoint"]["videoId"].as_str()?;
    Some(Item::Track(track_from(vid, title, credits(runs(&r["subtitle"])), art)))
}

/// A row of the radio ("Up next").
pub(super) fn panel_track(r: &Value) -> Option<Track> {
    let vid = r["videoId"].as_str()?;
    let mut c = credits(runs(&r["longBylineText"]));
    c.duration_ms = duration_of(&text(&r["lengthText"])).unwrap_or(0);
    Some(track_from(vid, text(&r["title"]), c, thumb(&r["thumbnail"])))
}

pub(super) fn rows_in(v: &Value) -> Vec<Item> {
    let mut out = vec![];
    find_all(v, "musicResponsiveListItemRenderer", &mut out);
    out.into_iter().filter_map(row).collect()
}

/// Every result of a search page, in order (the top result first).
pub(super) fn items(v: &Value) -> Vec<Item> {
    let mut out = vec![];
    collect_items(v, &mut out);
    out
}

pub(super) fn collect_items(v: &Value, out: &mut Vec<Item>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match k.as_str() {
                    "musicResponsiveListItemRenderer" => out.extend(row(x)),
                    "musicTwoRowItemRenderer" => out.extend(two_row(x)),
                    "musicCardShelfRenderer" => {
                        // The top result; songs under an artist's leave the artist out.
                        let top = top_result(x);
                        let by = match &top {
                            Some(Item::Card(c)) if c.kind == CardKind::Artist => Some((c.title.clone(), c.uri.clone())),
                            _ => None,
                        };
                        out.extend(top);
                        let mut under = vec![];
                        collect_items(&x["contents"], &mut under);
                        for it in &mut under {
                            if let (Item::Track(t), Some(by)) = (it, &by)
                                && t.artists.is_empty()
                            {
                                t.artists = vec![by.clone()];
                            }
                        }
                        out.extend(under);
                    }
                    _ => collect_items(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_items(x, out)),
        _ => {}
    }
}

/// A browse page's carousels: (title, cards, rows).
pub(super) fn shelves_of(v: &Value) -> Vec<(String, Vec<Card>, Vec<Track>)> {
    let mut found = vec![];
    find_all(v, "musicCarouselShelfRenderer", &mut found);
    found
        .into_iter()
        .map(|s| {
            let title = text(&s["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
            let mut cards = vec![];
            let mut rows = vec![];
            for item in items(&s["contents"]) {
                match item {
                    Item::Track(t) if s["contents"][0].get("musicResponsiveListItemRenderer").is_some() => rows.push(t),
                    other => cards.extend(other.card()),
                }
            }
            (title, cards, rows)
        })
        .filter(|s| !s.0.is_empty())
        .collect()
}

/// `2011 · 9 songs · 49 min`.
pub(super) fn meta(year: &str, rows: &[Track]) -> String {
    let total: u64 = rows.iter().map(|t| t.duration_ms).sum();
    let mut parts = vec![];
    if !year.is_empty() {
        parts.push(year.to_string());
    }
    parts.push(crate::core::model::songs(rows.len()));
    if total > 0 {
        parts.push(crate::core::model::fmt_total(total));
    }
    parts.join(" · ")
}
