//! Typed Spotify catalog/library calls on top of [`Spotify::request`].
//! Everything returns domain types from [`crate::core::model`].

use super::model::{self, Card, Track};
use super::native;
use super::writes::Edit;
use super::spotify_api::Spotify;
use anyhow::Result;
use serde_json::{Value, json};

fn q(pairs: &[(&str, &str)]) -> Option<Vec<(String, String)>> {
    Some(pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect())
}

#[derive(Debug, Clone, Default)]
pub struct Me {
    pub id: String,
    pub name: String,
    pub product: String,
    /// The account's profile picture (none when it has no picture).
    pub avatar: model::Art,
}

#[derive(Debug, Clone, Default)]
pub struct Header {
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub meta: String,
    pub art: model::Art,
    pub uri: String,
    /// Playlist owned by the user (editable).
    pub own: bool,
    pub snapshot: String,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    /// The best match, when it's an artist, album or playlist (YouTube Music says).
    pub top: Option<Card>,
    pub tracks: Vec<Track>,
    pub artists: Vec<Card>,
    pub albums: Vec<Card>,
    pub playlists: Vec<Card>,
}

pub async fn me(sp: &Spotify) -> Result<Me> {
    let v = sp.request("GET", "/me", None, None).await?;
    Ok(Me {
        id: v["id"].as_str().unwrap_or("").into(),
        name: v["display_name"].as_str().or(v["id"].as_str()).unwrap_or("").into(),
        product: v["product"].as_str().unwrap_or("").into(),
        avatar: model::pick_image(&v["images"], 64),
    })
}

/// Follow `next` links until `max` items or the end.
async fn collect(sp: &Spotify, first: Value, key: Option<&str>, max: usize) -> Result<Vec<Value>> {
    let page = |v: &Value| -> Value { key.map(|k| v[k].clone()).unwrap_or_else(|| v.clone()) };
    let mut p = page(&first);
    let mut out: Vec<Value> = p["items"].as_array().cloned().unwrap_or_default();
    while out.len() < max {
        let Some(next) = p["next"].as_str().map(str::to_string) else { break };
        let v = sp.request("GET", &next, None, None).await?;
        p = page(&v);
        let items = p["items"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            break;
        }
        out.extend(items);
    }
    Ok(out)
}

/// The user's playlists, up to `max` (home uses one page; the library all).
pub async fn my_playlists(sp: &Spotify, max: usize) -> Result<Vec<(Card, String)>> {
    let first = sp.request("GET", "/me/playlists", q(&[("limit", "50")]), None).await?;
    let all = collect(sp, first, None, max).await?;
    Ok(all.iter().filter_map(|p| Some((model::playlist_card(p)?, p["owner"]["id"].as_str().unwrap_or("").to_string()))).collect())
}

pub async fn recently_played(sp: &Spotify) -> Result<Vec<Track>> {
    let v = sp.request("GET", "/me/player/recently-played", q(&[("limit", "30")]), None).await?;
    let mut seen = std::collections::HashSet::new();
    Ok(v["items"]
        .as_array()
        .map(|a| a.iter().filter_map(|e| model::track(&e["track"], None)).filter(|t| seen.insert(t.uri.clone())).collect())
        .unwrap_or_default())
}

/// Home's track shelf: Spotify's short-term top tracks ("On repeat"), or
/// the native stand-in, which names itself in `liquify_title`.
pub async fn top_tracks(sp: &Spotify) -> Result<(String, Vec<Track>)> {
    let v = sp.request("GET", "/me/top/tracks", q(&[("limit", "20"), ("time_range", "short_term")]), None).await?;
    let title = v["liquify_title"].as_str().unwrap_or("On repeat").to_string();
    Ok((title, v["items"].as_array().map(|a| a.iter().filter_map(|t| model::track(t, None)).collect()).unwrap_or_default()))
}

/// Home's artist shelf, titled like [`top_tracks`].
pub async fn top_artists(sp: &Spotify) -> Result<(String, Vec<Card>)> {
    let v = sp.request("GET", "/me/top/artists", q(&[("limit", "12"), ("time_range", "medium_term")]), None).await?;
    let title = v["liquify_title"].as_str().unwrap_or("Your top artists").to_string();
    Ok((title, v["items"].as_array().map(|a| a.iter().filter_map(model::artist_card).collect()).unwrap_or_default()))
}

pub async fn saved_albums(sp: &Spotify, max: usize) -> Result<Vec<Card>> {
    let first = sp.request("GET", "/me/albums", q(&[("limit", "50")]), None).await?;
    let all = collect(sp, first, None, max).await?;
    Ok(all.iter().filter_map(|e| model::album_card(&e["album"])).collect())
}

pub async fn followed_artists(sp: &Spotify) -> Result<Vec<Card>> {
    let first = sp.request("GET", "/me/following", q(&[("type", "artist"), ("limit", "50")]), None).await?;
    let all = collect(sp, first, Some("artists"), 500).await?;
    Ok(all.iter().filter_map(model::artist_card).collect())
}

/// Liked Songs from the previous visit (newest first), without the network:
/// the stored order and every song's stored details. `None` unless all of
/// the first `max` songs are known.
pub fn liked_cached(sp: &Spotify, max: usize) -> Option<(Vec<Track>, u64)> {
    let uris = native::stored_liked(&sp.meta)?;
    let head: Vec<String> = uris.iter().take(max).cloned().collect();
    let known = sp.meta.tracks(&head);
    let songs: Vec<Track> = head.iter().filter_map(|u| known.get(u).cloned()).collect();
    (songs.len() == head.len()).then_some((songs, uris.len() as u64))
}

/// The Liked Songs whose details are on disk (any order).
pub fn liked_known(sp: &Spotify) -> Vec<Track> {
    let uris = native::stored_liked(&sp.meta).unwrap_or_default();
    sp.meta.tracks(&uris).into_values().collect()
}

/// One page of Liked Songs. Returns (tracks, total, has_more). Natively the
/// pages are 200 songs, cut from one sorted list; otherwise Web API pages
/// of 50.
pub async fn liked_page(sp: &Spotify, offset: usize) -> Result<(Vec<Track>, u64, bool)> {
    let off = offset.to_string();
    if let Some(b) = sp.browse().await
        && let Some(Ok(v)) = b.get(&format!("/me/tracks?offset={offset}&limit=200"), None).await
    {
        let tracks: Vec<Track> = v["items"].as_array().map(|a| a.iter().filter_map(|e| model::track(&e["track"], None)).collect()).unwrap_or_default();
        return Ok((tracks, v["total"].as_u64().unwrap_or(0), v["next"].is_string()));
    }
    let v = sp.request("GET", "/me/tracks", q(&[("limit", "50"), ("offset", &off)]), None).await?;
    let tracks: Vec<Track> = v["items"].as_array().map(|a| a.iter().filter_map(|e| model::track(&e["track"], None)).collect()).unwrap_or_default();
    Ok((tracks, v["total"].as_u64().unwrap_or(0), v["next"].is_string()))
}

/// Instant search over what Liquify already has on disk, no network:
/// `library` = matches in Liked Songs, saved albums and followed artists;
/// `browsed` = other songs seen while browsing (shown when Spotify's own
/// search can't answer).
#[derive(Debug, Clone, Default)]
pub struct SavedSearch {
    pub library: SearchResults,
    pub browsed: Vec<Track>,
    /// Songs Spotify keeps from this country that Liquify has seen (in any list opened):
    /// Spotify's search leaves them out, so they're added to its songs.
    pub hidden: Vec<Track>,
}

pub fn search_saved(sp: &Spotify, text: &str) -> SavedSearch {
    let q = text.trim();
    if q.chars().count() < 2 {
        return SavedSearch::default();
    }
    let saved: std::collections::HashSet<String> = sp.meta.collection("collection").map(|(v, _)| v.into_iter().map(|(u, _)| u).collect()).unwrap_or_default();
    let followed: std::collections::HashSet<String> = sp.meta.collection("artist").map(|(v, _)| v.into_iter().map(|(u, _)| u).collect()).unwrap_or_default();
    let ql = q.to_lowercase();
    // Names starting with the query first, then by name.
    let rank = |v: &Value| -> (bool, String) {
        let n = v["name"].as_str().unwrap_or("").to_lowercase();
        (!n.starts_with(&ql), n)
    };
    let mut tracks = sp.meta.search("track", q, 400);
    tracks.sort_by_key(|(_, v)| rank(v));
    let (lib, other): (Vec<_>, Vec<_>) = tracks.into_iter().partition(|(u, _)| saved.contains(u));
    let mut albums: Vec<(String, Value)> = sp.meta.search("album", q, 200).into_iter().filter(|(u, _)| saved.contains(u)).collect();
    albums.sort_by_key(|(_, v)| rank(v));
    let mut artists: Vec<(String, Value)> = sp.meta.search("artist", q, 200).into_iter().filter(|(u, v)| followed.contains(u) && v["name"].as_str().is_some_and(|n| n.to_lowercase().contains(&ql))).collect();
    artists.sort_by_key(|(_, v)| rank(v));
    SavedSearch {
        library: SearchResults {
            top: None,
            tracks: lib.iter().filter_map(|(_, v)| model::track(v, None)).take(8).collect(),
            albums: albums.iter().filter_map(|(_, v)| model::album_card(v)).take(12).collect(),
            artists: artists.iter().filter_map(|(_, v)| model::artist_card(v)).take(12).collect(),
            playlists: vec![],
        },
        browsed: other.iter().filter_map(|(_, v)| model::track(v, None)).filter(|t| t.playable).take(10).collect(),
        hidden: {
            let mut seen = std::collections::HashSet::new();
            let mut h: Vec<Track> = sp.meta.search_unplayable(q, 40).iter().filter_map(|(_, v)| model::track(v, None)).filter(|t| seen.insert((t.title.to_lowercase(), t.artist_names().to_lowercase()))).collect();
            // The closest names first.
            h.sort_by_key(|t| (!t.title.to_lowercase().starts_with(&ql), t.title.len()));
            h.truncate(5);
            h
        },
    }
}

pub async fn search(sp: &Spotify, text: &str) -> Result<SearchResults> {
    // Interactive: don't sit in a long cooldown; the page shows library
    // matches meanwhile and searches again when Spotify answers.
    let v = sp.request_within(std::time::Duration::from_secs(2), "GET", "/search", q(&[("q", text), ("type", "track,album,artist,playlist"), ("limit", "10")]), None).await?;
    let items = |k: &str| v[k]["items"].as_array().cloned().unwrap_or_default();
    Ok(SearchResults {
        top: None,
        tracks: items("tracks").iter().filter_map(|t| model::track(t, None)).collect(),
        artists: items("artists").iter().filter_map(model::artist_card).collect(),
        albums: items("albums").iter().filter_map(model::album_card).collect(),
        playlists: items("playlists").iter().filter_map(model::playlist_card).collect(),
    })
}

/// Spotify's own copy of a song from elsewhere (YouTube Music, SoundCloud, a file). Unsure
/// is no.
pub async fn find_song(sp: &Spotify, t: &Track) -> Result<Option<Track>> {
    let want = Track { title: song_title(&t.title), ..t.clone() };
    let by = want.artists.first().map_or("", |a| a.0.as_str());
    let found = songs_for(sp, &format!("{} {by}", want.title)).await?.into_iter().find(|f| is_song(&want, f));
    // (An upload's title names the artist itself; the uploader's name only misleads.)
    if found.is_some() || !want.title.contains(" - ") {
        return Ok(found);
    }
    Ok(songs_for(sp, &want.title).await?.into_iter().find(|f| is_song(&want, f)))
}

/// Songs for a search, from the listener's own session; the Web API without one.
async fn songs_for(sp: &Spotify, text: &str) -> Result<Vec<Track>> {
    if let Some(b) = sp.browse().await {
        match b.search_songs(text).await {
            Ok(v) if !v.is_empty() => return Ok(v.iter().filter_map(|t| model::track(t, None)).collect()),
            Ok(_) => log::info!("Spotify's session found no songs; trying the Web API"),
            Err(e) => log::info!("Spotify's session didn't search ({e:#}); trying the Web API"),
        }
    }
    Ok(search(sp, text).await?.tracks)
}

fn is_song(want: &Track, found: &Track) -> bool {
    super::likes::same_song(want, found) || super::youtube::same_recording(found, want)
}

/// A title without what only says how it was uploaded: "(Official Video)", "[Lyrics]".
fn song_title(title: &str) -> String {
    let (mut out, mut rest) = (String::new(), title);
    while let Some(open) = rest.find(['(', '[']) {
        let close = rest[open..].find([')', ']']).map_or(rest.len(), |c| open + c + 1);
        let note = rest[open..close].to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| note.contains(w));
        let upload = has(&["official", "video", "audio", "lyric", "visuali"]) && !has(&["live", "remix", "slowed", "sped", "cover", "acoustic"]);
        out.push_str(&rest[..if upload { open } else { close }]);
        rest = &rest[close..];
    }
    (out + rest).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Results read from Spotify's own search page (web player, Free route):
/// see bridge.js `R.search`. Images are swapped for sharp renditions.
pub fn from_web_search(v: &Value) -> SearchResults {
    let sv = |x: &Value| x.as_str().unwrap_or("").to_string();
    let id_of = |uri: &str| uri.rsplit(':').next().unwrap_or("").to_string();
    let img = |x: &Value, px: u32| x.as_str().filter(|u| u.starts_with("https://")).map(|u| model::Art::Url(model::sharper_url(u, px))).unwrap_or_default();
    let tracks = v["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let uri = t["uri"].as_str().filter(|u| u.starts_with("spotify:track:"))?;
            let album_uri = sv(&t["album"]["uri"]);
            Some(Track {
                id: id_of(uri),
                uri: uri.to_string(),
                title: sv(&t["title"]),
                artists: t["artists"].as_array().into_iter().flatten().map(|a| (sv(&a["name"]), id_of(a["uri"].as_str().unwrap_or("")))).filter(|(n, _)| !n.is_empty()).collect(),
                album: sv(&t["album"]["name"]),
                album_id: id_of(&album_uri),
                album_uri,
                duration_ms: t["duration"].as_f64().map(|d| (d * 1000.0) as u64).unwrap_or(0),
                explicit: t["explicit"].as_bool().unwrap_or(false),
                playable: true,
                art: img(&t["image"], 96),
                ..Default::default()
            })
        })
        .collect();
    let cards = |k: &str, kind: model::CardKind| -> Vec<Card> {
        v[k].as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let uri = c["uri"].as_str()?;
                Some(Card { kind, id: id_of(uri), uri: uri.to_string(), title: sv(&c["title"]), subtitle: sv(&c["subtitle"]), art: img(&c["image"], 400) })
            })
            .filter(|c| !c.id.is_empty() && !c.title.is_empty())
            .collect()
    };
    SearchResults {
        top: None,
        tracks,
        artists: cards("artists", model::CardKind::Artist),
        albums: cards("albums", model::CardKind::Album),
        playlists: cards("playlists", model::CardKind::Playlist),
    }
}

/// Every song of a Spotify list (album, playlist, artist's popular songs, Liked Songs) or
/// the one song `uri` names.
pub async fn tracks_of(sp: &Spotify, uri: &str) -> Result<Vec<Track>> {
    if uri.ends_with(":collection") {
        let mut all = vec![];
        loop {
            let (page, _, more) = liked_page(sp, all.len()).await?;
            let n = page.len();
            all.extend(page);
            if !more || n == 0 || all.len() >= 5000 {
                return Ok(all);
            }
        }
    }
    match model::split_uri(uri) {
        Some(("album", id)) => Ok(album(sp, id).await?.1),
        Some(("playlist", id)) => Ok(playlist(sp, id, "").await?.1),
        Some(("artist", id)) => Ok(artist(sp, id).await?.1),
        Some(("track", id)) => Ok(model::track(&sp.request("GET", &format!("/tracks/{id}"), None, None).await?, None).into_iter().collect()),
        _ => Err(anyhow::anyhow!("Liquify can't play this link")),
    }
}

pub async fn album(sp: &Spotify, id: &str) -> Result<(Header, Vec<Track>)> {
    let v = sp.request("GET", &format!("/albums/{id}"), None, None).await?;
    let mut items = v["tracks"]["items"].as_array().cloned().unwrap_or_default();
    if v["tracks"]["next"].is_string() {
        items = collect(sp, v["tracks"].clone(), None, 1000).await.unwrap_or(items);
    }
    let tracks: Vec<Track> = items.iter().filter_map(|t| model::track(t, Some(&v))).collect();
    let total: u64 = tracks.iter().map(|t| t.duration_ms).sum();
    let card = model::album_card(&v).unwrap_or_default();
    let kind = match v["album_type"].as_str() {
        Some("single") => "Single",
        Some("compilation") => "Compilation",
        _ => "Album",
    };
    Ok((
        Header {
            kind: kind.into(),
            title: card.title,
            subtitle: card.subtitle,
            meta: format!("{} · {}", crate::core::model::songs(tracks.len()), model::fmt_total(total)),
            art: model::pick_image(&v["images"], 600),
            uri: card.uri,
            own: false,
            snapshot: String::new(),
        },
        tracks,
    ))
}

/// A playlist as shown: its header, the revision the rows belong to, and
/// rows starting at `offset` (row n = playlist position n).
#[derive(Debug, Clone, Default)]
pub struct PlaylistView {
    pub header: Header,
    pub revision: String,
    pub total: usize,
    pub tracks: Vec<Track>,
}

/// Rows in the first answer, so the page fills after one metadata batch.
pub const PLAYLIST_FIRST: usize = 100;
/// Rows per follow-up step (three metadata batches in parallel).
pub const PLAYLIST_STEP: usize = 300;
/// Songs on one of Home's shelves (a phone has four under each other, the rest beside them).
pub const SHELF_SONGS: usize = if cfg!(target_os = "android") { 12 } else { 6 };

fn playlist_header(v: &Value, my_id: &str, total_ms: Option<u64>, count: usize) -> Header {
    let owner = v["owner"]["display_name"].as_str().or(v["owner"]["id"].as_str()).unwrap_or("");
    let desc = v["description"].as_str().unwrap_or("");
    Header {
        kind: "Playlist".into(),
        title: v["name"].as_str().unwrap_or("").into(),
        subtitle: if desc.is_empty() { owner.to_string() } else { format!("{owner} · {}", strip_tags(desc)) },
        meta: match total_ms {
            Some(ms) => format!("{} · {}", crate::core::model::songs(count), model::fmt_total(ms)),
            None => crate::core::model::songs(count),
        },
        art: model::pick_image(&v["images"], 600),
        uri: v["uri"].as_str().unwrap_or("").into(),
        own: !my_id.is_empty() && v["owner"]["id"].as_str() == Some(my_id),
        snapshot: v["snapshot_id"].as_str().unwrap_or("").into(),
    }
}

/// The playlist as the previous visit left it, from disk only (no network,
/// no session): instant. Rows are included only if every song is known.
pub fn playlist_cached(sp: &Spotify, id: &str, my_id: &str) -> Option<PlaylistView> {
    let snap = sp.meta.playlist(id)?;
    let songs: Vec<String> = snap.uris.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
    let known = sp.meta.tracks(&songs);
    let complete = songs.iter().all(|u| known.contains_key(u));
    let row = |(i, u): (usize, &String)| match known.get(u) {
        Some(t) => Some(Track { position: Some(i as u32), ..t.clone() }),
        None => model::entry_track(&native::playlist_entry(i, u, None)),
    };
    let tracks: Vec<Track> = if complete { snap.uris.iter().enumerate().filter_map(row).collect() } else { vec![] };
    let total_ms = complete.then(|| tracks.iter().map(|t| t.duration_ms).sum());
    Some(PlaylistView { header: playlist_header(&snap.header, my_id, total_ms, snap.uris.len()), revision: snap.revision.clone(), total: snap.uris.len(), tracks })
}

/// The playlist as Spotify holds it now: a fresh snapshot (one request for
/// most playlists) and its first [`PLAYLIST_FIRST`] rows. Without the
/// native session, the whole list comes from the Web API at once.
pub async fn playlist_open(sp: &Spotify, id: &str, my_id: &str) -> Result<PlaylistView> {
    if let Some(b) = sp.browse().await {
        match b.playlist_snapshot(id).await {
            Ok(snap) => {
                let rows = b.playlist_rows(&snap, 0, PLAYLIST_FIRST).await?;
                let tracks: Vec<Track> = rows.iter().filter_map(model::entry_track).collect();
                let total = snap.uris.len();
                let total_ms = (tracks.len() == total).then(|| tracks.iter().map(|t| t.duration_ms).sum());
                return Ok(PlaylistView { header: playlist_header(&snap.header, my_id, total_ms, total), revision: snap.revision.clone(), total, tracks });
            }
            Err(e) => log::info!("playlist {id}: native read failed ({e:#}); using the Web API"),
        }
    }
    let (header, tracks) = playlist(sp, id, my_id).await?;
    Ok(PlaylistView { revision: header.snapshot.clone(), total: tracks.len(), header, tracks })
}

/// The next rows of the same snapshot, from `offset`. Fails if this
/// session no longer holds that revision (the caller reopens the list).
pub async fn playlist_more(sp: &Spotify, id: &str, revision: &str, offset: usize) -> Result<Vec<Track>> {
    let b = sp.browse().await.ok_or_else(|| anyhow::anyhow!("Spotify session unavailable"))?;
    let snap = b.snapshot_at(id, revision).ok_or_else(|| anyhow::anyhow!("the playlist changed"))?;
    let rows = b.playlist_rows(&snap, offset, PLAYLIST_STEP).await?;
    Ok(rows.iter().filter_map(model::entry_track).collect())
}

/// The whole playlist from the Web API (fallback without the native session).
pub async fn playlist(sp: &Spotify, id: &str, my_id: &str) -> Result<(Header, Vec<Track>)> {
    let v = sp.request("GET", &format!("/playlists/{id}"), q(&[("fields", "id,uri,name,description,images,owner,snapshot_id,items(total),tracks(total)")]), None).await?;
    let first = sp.request("GET", &format!("/playlists/{id}/items"), q(&[("limit", "50"), ("additional_types", "track,episode")]), None).await?;
    let all = collect(sp, first, None, 2000).await?;
    let tracks: Vec<Track> = all.iter().filter_map(model::entry_track).collect();
    let total: u64 = tracks.iter().map(|t| t.duration_ms).sum();
    let owner = v["owner"]["display_name"].as_str().or(v["owner"]["id"].as_str()).unwrap_or("");
    let desc = v["description"].as_str().unwrap_or("");
    Ok((
        Header {
            kind: "Playlist".into(),
            title: v["name"].as_str().unwrap_or("").into(),
            subtitle: if desc.is_empty() { owner.to_string() } else { format!("{owner} · {}", strip_tags(desc)) },
            meta: format!("{} · {}", crate::core::model::songs(tracks.len()), model::fmt_total(total)),
            art: model::pick_image(&v["images"], 600),
            uri: v["uri"].as_str().unwrap_or("").into(),
            own: !my_id.is_empty() && v["owner"]["id"].as_str() == Some(my_id),
            snapshot: v["snapshot_id"].as_str().unwrap_or("").into(),
        },
        tracks,
    ))
}

/// Artist header, top tracks (may be unavailable) and discography.
pub async fn artist(sp: &Spotify, id: &str) -> Result<(Header, Vec<Track>, Vec<Card>)> {
    let v = sp.request("GET", &format!("/artists/{id}"), None, None).await?;
    let top = match sp.request("GET", &format!("/artists/{id}/top-tracks"), q(&[("market", "from_token")]), None).await {
        Ok(t) => t["tracks"].as_array().map(|a| a.iter().filter_map(|x| model::track(x, None)).collect()).unwrap_or_default(),
        Err(e) => {
            log::info!("artist top tracks unavailable: {e}");
            vec![]
        }
    };
    let first = sp.request("GET", &format!("/artists/{id}/albums"), q(&[("include_groups", "album,single,compilation"), ("limit", "50")]), None).await?;
    let albums = collect(sp, first, None, 200).await?;
    let cards: Vec<Card> = albums.iter().filter_map(model::album_card).collect();
    let followers = v["followers"]["total"].as_u64();
    let genres = v["genres"].as_array().map(|g| g.iter().filter_map(|x| x.as_str()).take(3).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    Ok((
        Header {
            kind: "Artist".into(),
            title: v["name"].as_str().unwrap_or("").into(),
            subtitle: genres,
            meta: followers.map(|f| format!("{} followers", group_thousands(f))).unwrap_or_default(),
            art: model::pick_image(&v["images"], 600),
            uri: v["uri"].as_str().unwrap_or("").into(),
            own: false,
            snapshot: String::new(),
        },
        top,
        cards,
    ))
}

/// Saved-in-library flags for `uris` (tracks, albums, playlists may be
/// mixed). Natively every URI is answered from the collection in memory;
/// the Web API takes the first 40 in one request. Edits still waiting in
/// the queue win over what Spotify reports.
pub async fn library_contains(sp: &Spotify, uris: &[String]) -> Result<Vec<bool>> {
    if uris.is_empty() {
        return Ok(vec![]);
    }
    let flags: Vec<bool> = if let Some(b) = sp.browse().await
        && let Some(Ok(v)) = b.get(&format!("/me/library/contains?uris={}", uris.join(",")), None).await
    {
        v.as_array().map(|a| a.iter().map(|b| b.as_bool().unwrap_or(false)).collect()).unwrap_or_default()
    } else {
        let joined = uris.iter().take(40).cloned().collect::<Vec<_>>().join(",");
        let v = sp.request("GET", "/me/library/contains", q(&[("uris", &joined)]), None).await?;
        v.as_array().map(|a| a.iter().map(|b| b.as_bool().unwrap_or(false)).collect()).unwrap_or_default()
    };
    Ok(uris.iter().zip(flags).map(|(u, f)| sp.writes.pending_saved(u).unwrap_or(f)).collect())
}

/// Save or remove an item. Queued: Spotify gets it as soon as it allows
/// (see `writes.rs`); the UI shows the change at once.
pub async fn library_set(sp: &Spotify, uri: &str, saved: bool) -> Result<()> {
    sp.writes.enqueue(Edit::Library { uri: uri.to_string(), saved });
    Ok(())
}

pub async fn playlist_add(sp: &Spotify, playlist_id: &str, uris: &[String]) -> Result<()> {
    sp.writes.enqueue(Edit::PlaylistAdd { playlist: playlist_id.to_string(), uris: uris.iter().take(100).cloned().collect() });
    Ok(())
}

/// Remove a song from a playlist. The Web API removes **every** copy of a
/// song, so callers only use this for songs that appear once.
pub async fn playlist_remove(sp: &Spotify, playlist_id: &str, uri: &str, snapshot: &str) -> Result<()> {
    sp.writes.enqueue(Edit::PlaylistRemove { playlist: playlist_id.to_string(), uri: uri.to_string(), snapshot: snapshot.to_string() });
    Ok(())
}

pub async fn create_playlist(sp: &Spotify, name: &str) -> Result<Card> {
    // The way Spotify's own apps make one (no Web API limits); the Web API as a fallback.
    if let Some(b) = sp.browse().await {
        match b.playlist_create(name).await {
            Ok(uri) => {
                let id = uri.rsplit(':').next().unwrap_or("").to_string();
                sp.edited(Some(&id), false).await;
                let v = json!({"id": id, "uri": uri, "name": name, "images": [], "owner": {"id": b.username()}, "items": {"total": 0}});
                return model::playlist_card(&v).ok_or_else(|| anyhow::anyhow!("Spotify didn't return the new playlist"));
            }
            Err(e) => log::info!("Spotify's playlists didn't take the new one ({e:#}); trying the Web API"),
        }
    }
    let v = sp.request("POST", "/me/playlists", None, Some(json!({"name": name, "public": false}))).await?;
    model::playlist_card(&v).ok_or_else(|| anyhow::anyhow!("Spotify didn't return the new playlist"))
}

pub async fn rename_playlist(sp: &Spotify, id: &str, name: &str) -> Result<()> {
    if let Some(b) = sp.browse().await {
        match b.playlist_rename(id, name).await {
            Ok(()) => {
                sp.edited(Some(id), false).await;
                return Ok(());
            }
            Err(e) => log::info!("Spotify's playlist didn't take the new name ({e:#}); trying the Web API"),
        }
    }
    sp.request("PUT", &format!("/playlists/{id}"), None, Some(json!({"name": name}))).await?;
    Ok(())
}

/// Songs Spotify recommends for a list (see [`crate::core::native::Browse::recommended`]):
/// `context_uri` the playlist, `seeds` songs of the list, `skip` songs not
/// to suggest. Needs the native session (empty without it). Unplayable
/// songs are left out.
pub async fn recommended(sp: &Spotify, context_uri: &str, seeds: &[String], skip: &[String], n: usize) -> Result<Vec<Track>> {
    let Some(b) = sp.browse().await else { return Ok(vec![]) };
    let items = b.recommended(context_uri, seeds, skip, n).await?;
    Ok(items.iter().filter_map(|x| model::track(x, None)).filter(|t| t.playable).collect())
}

/// Spotify Connect queue (Premium / librespot only).
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&#x27;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">")
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_from_elsewhere_is_only_its_own_recording_on_spotify() {
        assert_eq!(song_title("M83 - Midnight City (Official Video) [HD Audio]"), "M83 - Midnight City");
        assert_eq!(song_title("Hello (Live Video)"), "Hello (Live Video)");
        assert_eq!(song_title("Hello (Official Video"), "Hello");
        let song = |title: &str, by: &str, ms: u64| Track { title: song_title(title), artists: vec![(by.into(), String::new())], duration_ms: ms, ..Default::default() };
        let spotify = song("Midnight City", "M83", 243_960);
        assert!(is_song(&song("Midnight City", "M83", 244_500), &spotify));
        assert!(is_song(&song("M83 - Midnight City (Official Audio)", "steverobertson", 244_153), &spotify));
        assert!(!is_song(&song("M83 - Midnight City (Slowed)", "x", 243_960), &spotify));
        assert!(!is_song(&song("Midnight City", "Someone", 243_960), &spotify));
    }

    #[test]
    fn reads_spotify_search_page_results() {
        let v = serde_json::json!({
            "tracks": [
                {"uri": "spotify:track:2LD2gT7gwAurzdQDQtILds", "title": "Veridis Quo", "artists": [{"uri": "spotify:artist:4tZwfgrHOc3mvqYlEYSvVi", "name": "Daft Punk"}],
                 "album": {"uri": "spotify:album:2noRn2Aes5aoNVsU6iWThc", "name": "Discovery"}, "image": "https://i.scdn.co/image/ab67616d000048511e81bff9807a9e629fce5ade", "duration": 345, "explicit": false},
                {"uri": "spotify:episode:x", "title": "not a track"},
                {"uri": "spotify:track:69kOkLUCkxIZYexIgSG8rq", "title": "Get Lucky", "artists": [], "album": null, "image": null, "duration": null}
            ],
            "artists": [{"uri": "spotify:artist:4tZwfgrHOc3mvqYlEYSvVi", "title": "Daft Punk", "subtitle": "Artist", "image": "https://i.scdn.co/image/ab67616100005174d3aa7cc0e419b6c459b08e8e"}],
            "albums": [{"uri": "spotify:album:2noRn2Aes5aoNVsU6iWThc", "title": "Discovery", "subtitle": "2001 • Daft Punk", "image": "javascript:alert(1)"}],
            "playlists": [{"uri": "spotify:playlist:2jTy5QwqWJ1ZU", "title": "", "subtitle": "x"}]
        });
        let r = from_web_search(&v);
        assert_eq!(r.tracks.len(), 2);
        let t = &r.tracks[0];
        assert_eq!((t.id.as_str(), t.title.as_str(), t.album.as_str(), t.album_id.as_str(), t.duration_ms), ("2LD2gT7gwAurzdQDQtILds", "Veridis Quo", "Discovery", "2noRn2Aes5aoNVsU6iWThc", 345_000));
        assert_eq!(t.artists, vec![("Daft Punk".to_string(), "4tZwfgrHOc3mvqYlEYSvVi".to_string())]);
        assert!(matches!(&t.art, model::Art::Url(u) if u.contains("ab67616d00001e02")), "thumbnail upgraded: {:?}", t.art);
        assert_eq!(r.tracks[1].duration_ms, 0);
        assert!(matches!(&r.artists[0].art, model::Art::Url(u) if u.contains("ab6761610000e5eb")));
        assert!(r.albums[0].art.is_none(), "non-https images are dropped");
        assert!(r.playlists.is_empty(), "untitled cards are dropped");
    }

    use super::*;
    #[test]
    fn helpers() {
        assert_eq!(strip_tags("Hi <a href=x>there</a> &amp; you"), "Hi there & you");
        assert_eq!(group_thousands(1234567), "1,234,567");
        assert_eq!(group_thousands(12), "12");
    }
}
