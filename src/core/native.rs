//! Native Spotify browsing over Spotify's own client protocol.
//!
//! The public Web API rate-limits per client ID, and the desktop client ID
//! that setup-free logins use is shared by every librespot-based app. That
//! shared quota is what made Liquify show "Spotify is busy". This module reads
//! the same data the way Spotify's apps (and librespot) do: an access-point
//! session plus spclient (metadata, playlists, collection, recently played),
//! whose limits apply to the signed-in user instead of the shared quota.
//!
//! The session is **browse-only** (`SessionConfig::metadata_only`, a patch
//! in `vendor/librespot-core`): it stays up for Free accounts and refuses
//! audio keys, audio storage and audio files, so it can never be used to
//! play Spotify audio a plan doesn't include.
//!
//! [`Browse::get`] answers Web API paths with Web-API-shaped JSON, so the
//! catalog, cache and UI layers stay unchanged. It returns `None` for paths it
//! doesn't serve (search, the Premium player endpoints, writes).

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{StreamExt, stream};
use librespot_core::{
    FileId, SpotifyId,
    apresolve::NEAREST,
    authentication::Credentials,
    cache::Cache,
    config::SessionConfig,
    session::Session,
};
use librespot_protocol::extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery};
use librespot_protocol::extension_kind::ExtensionKind;
use librespot_protocol::metadata as pb;
use librespot_protocol::playlist4_external::{self as pl4, SelectedListContent};
use protobuf::{EnumOrUnknown, Message};
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use super::metastore::{self, PlaylistSnap, Store};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Entities per extended-metadata request (Spotify's apps batch similarly).
const BATCH: usize = 100;
/// Batches in flight at once.
const PARALLEL: usize = 3;
/// How long the Liked Songs / saved albums / followed artists lists are reused.
const COLLECTION_TTL: Duration = Duration::from_secs(120);
/// Entity JSON kept in memory (cleared when full).
const ENTITY_CACHE_MAX: usize = 20_000;

#[derive(Default)]
struct Collection {
    /// Newest first, as Spotify's apps list them. Spotify's collection
    /// service returns items in no particular order, so they are sorted by
    /// the date they were added (see [`sort_newest_first`]).
    tracks: Vec<String>,
    albums: Vec<String>,
    artists: Vec<String>,
}

impl Collection {
    fn from_sets(saved: Vec<(String, i64)>, artists: Vec<(String, i64)>) -> Self {
        let mut c = Collection::default();
        for (u, _) in sort_newest_first(saved) {
            if u.starts_with("spotify:track:") {
                c.tracks.push(u);
            } else if u.starts_with("spotify:album:") {
                c.albums.push(u);
            }
        }
        c.artists = sort_newest_first(artists).into_iter().map(|(u, _)| u).filter(|u| u.starts_with("spotify:artist:")).collect();
        c
    }
}

/// Liked Songs as stored by an earlier read (newest first), without a
/// session. `None` if never read.
pub fn stored_liked(store: &Store) -> Option<Vec<String>> {
    let (saved, _) = store.collection("collection")?;
    Some(Collection::from_sets(saved, vec![]).tracks)
}

/// Newest first by added-at; items added at the same second keep Spotify's
/// relative order (stable sort).
pub fn sort_newest_first(mut items: Vec<(String, i64)>) -> Vec<(String, i64)> {
    items.sort_by_key(|x| std::cmp::Reverse(x.1));
    items
}

pub struct Browse {
    session: Session,
    username: String,
    /// (fetched at, generation, lists)
    collection: tokio::sync::Mutex<Option<(Instant, u64, Arc<Collection>)>>,
    collection_gen: AtomicU64,
    entities: parking_lot::Mutex<HashMap<String, Value>>,
    owners: parking_lot::Mutex<HashMap<String, String>>,
    /// Persistent metadata (entities, playlist snapshots, collections).
    store: Option<Arc<Store>>,
    /// Playlist snapshots read this session; pages of one playlist are
    /// always cut from the same snapshot.
    snapshots: parking_lot::Mutex<HashMap<String, Arc<PlaylistSnap>>>,
}

fn region_file() -> std::path::PathBuf {
    super::config::cache_dir().join("spotify-region")
}

/// Spotify names a few regions for its servers, the nearest first by its own reckoning:
/// one 420 ms away has come before one at 180. So those it named are timed,
/// once a day, and from the next session on one that's clearly quicker goes first.
async fn nearest() {
    if region_file().metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age < Duration::from_secs(24 * 3600))) {
        return;
    }
    // (Not while the app starts.)
    tokio::time::sleep(Duration::from_secs(20)).await;
    let named = NEAREST.lock().map(|n| n.1.clone()).unwrap_or_default();
    let mut took = vec![];
    for host in &named {
        let mut best = Duration::MAX;
        // (The first one opens the connection.)
        for i in 0..4 {
            let t = Instant::now();
            let r = super::net::client().1.get(format!("https://{host}/")).timeout(Duration::from_secs(5)).send().await;
            if i > 0 && r.is_ok() {
                best = best.min(t.elapsed());
            }
        }
        took.push(best);
    }
    let at = quickest(&named, &took);
    log::info!("Spotify's servers answer in {took:?}: {} first", if at.is_empty() { "its own choice" } else { at });
    let _ = std::fs::write(region_file(), at);
}

/// The region to ask first, by how long each of `named` took: "" is Spotify's own first.
fn quickest<'a>(named: &'a [String], took: &[Duration]) -> &'a str {
    match (0..took.len()).min_by_key(|i| took[*i]) {
        Some(i) if took[0].saturating_sub(took[i]) > Duration::from_millis(100) => named[i].split('-').next().unwrap_or(""),
        _ => "",
    }
}

impl Browse {
    /// Open a browse-only session with librespot's stored credentials (in
    /// `creds_dir`), or with a Web API access token when none are stored yet.
    /// The reusable credentials Spotify returns are saved, exactly as the
    /// playback engine does.
    /// `config`: the session's (Liquify's: `spotify_api::session_config(true)`).
    pub async fn connect(creds_dir: &Path, access_token: Option<String>, store: Option<Arc<Store>>, config: SessionConfig) -> Result<Self> {
        let cache = Cache::new(Some(creds_dir), None, None, None).map_err(|e| anyhow!("credential cache: {e}"))?;
        let creds = match cache.credentials() {
            Some(c) => c,
            None => Credentials::with_access_token(access_token.ok_or_else(|| anyhow!("no Spotify login"))?),
        };
        if let (Ok(at), Ok(mut near)) = (std::fs::read_to_string(region_file()), NEAREST.lock()) {
            near.0 = at;
        }
        tokio::spawn(nearest());
        let session = Session::new(config, Some(cache));
        session.connect(creds, true).await.map_err(|e| anyhow!("Spotify session: {e}"))?;
        // The account attributes (plan, country) arrive right after login.
        for _ in 0..30 {
            if session.get_user_attribute("type").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let username = session.username();
        log::info!("browse session ready ({} account)", session.get_user_attribute("type").unwrap_or_default());
        Ok(Self {
            session,
            username,
            collection: tokio::sync::Mutex::new(None),
            collection_gen: AtomicU64::new(0),
            entities: parking_lot::Mutex::new(HashMap::new()),
            owners: parking_lot::Mutex::new(HashMap::new()),
            store,
            snapshots: parking_lot::Mutex::new(HashMap::new()),
        })
    }

    pub fn is_alive(&self) -> bool {
        !self.session.is_invalid()
    }

    pub fn shutdown(&self) {
        self.session.shutdown();
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// Plan as Spotify reports it ("free", "premium", …).
    pub fn product(&self) -> Option<String> {
        self.session.get_user_attribute("type")
    }

    /// The account's country and catalogue (for availability), once the
    /// session knows them.
    pub fn market(&self) -> Option<Market> {
        let country = self.session.country();
        if country.len() != 2 {
            return None;
        }
        let catalogue = self.session.get_user_attribute("catalogue").or_else(|| self.product()).unwrap_or_else(|| "premium".into());
        Some(Market { country, catalogue, today: Market::today() })
    }

    /// Raw track metadata (diagnostics).
    pub async fn raw_tracks(&self, uris: &[String]) -> Result<Vec<pb::Track>> {
        let raw = self.batch(ExtensionKind::TRACK_V4, uris).await?;
        Ok(uris.iter().filter_map(|u| raw.get(u)).filter_map(|b| pb::Track::parse_from_bytes(b).ok()).collect())
    }

    /// Another release of the song `uri` that plays for this account here, where Spotify
    /// keeps `uri` itself from this country (see [`unavailable`]). Looked for in: its
    /// relinked versions; `extra` (search results); the artist's releases in every regional
    /// version Spotify lists (a song left out of one album is often on a single, a deluxe
    /// edition, a compilation or another country's version). Only the same recording
    /// ([`same_recording`]), the same ISRC first. None when no release plays here.
    pub async fn stand_in(&self, uri: &str, extra: &[String]) -> Result<Option<String>> {
        let m = self.market().ok_or_else(|| anyhow!("the account's country isn't known yet"))?;
        let orig = self.raw_tracks(&[uri.to_string()]).await?.into_iter().next().ok_or_else(|| anyhow!("song not found"))?;
        if let Some(alt) = orig.alternative.iter().find(|a| blocked(a, &m).is_none()) {
            return Ok(gid_uri("track", alt.gid()));
        }
        let mut cands: Vec<String> = extra.iter().filter(|u| u.as_str() != uri && u.starts_with("spotify:track:")).cloned().collect();
        match self.release_candidates(&orig).await {
            Ok(more) => cands.extend(more),
            Err(e) => log::info!("another version: the artist's releases weren't read ({e:#})"),
        }
        self.pick(uri, &orig, &m, cands).await
    }

    /// [`Browse::stand_in`] among `cands` only (search results; nothing else is read).
    pub async fn stand_in_among(&self, uri: &str, cands: &[String]) -> Result<Option<String>> {
        let m = self.market().ok_or_else(|| anyhow!("the account's country isn't known yet"))?;
        let cands: Vec<String> = cands.iter().filter(|u| u.as_str() != uri && u.starts_with("spotify:track:")).cloned().collect();
        if cands.is_empty() {
            return Ok(None);
        }
        let orig = self.raw_tracks(&[uri.to_string()]).await?.into_iter().next().ok_or_else(|| anyhow!("song not found"))?;
        self.pick(uri, &orig, &m, cands).await
    }

    /// The best of `cands` that is `orig`'s recording and plays here.
    async fn pick(&self, uri: &str, orig: &pb::Track, m: &Market, mut cands: Vec<String>) -> Result<Option<String>> {
        let mut seen = std::collections::HashSet::new();
        cands.retain(|u| u != uri && seen.insert(u.clone()));
        cands.truncate(300);
        if cands.is_empty() {
            return Ok(None);
        }
        let tracks = self.raw_tracks(&cands).await?;
        Ok(tracks
            .iter()
            .filter_map(|t| Some((same_recording(orig, t), playable_as(t, m)?)))
            .filter(|(score, _)| *score > 0)
            .max_by_key(|(score, _)| *score)
            .map(|(_, u)| u))
    }

    /// Songs on its artists' releases (all regional versions) titled as `orig` is.
    async fn release_candidates(&self, orig: &pb::Track) -> Result<Vec<String>> {
        let want = core_title(orig.name());
        if want.is_empty() {
            return Ok(vec![]);
        }
        let mut albums: Vec<String> = vec![];
        // The credited artists at once (each is a round trip).
        let ids: Vec<String> = orig.artist.iter().take(3).filter_map(|a| SpotifyId::from_raw(a.gid()).ok()).map(|a| a.to_base62()).collect();
        let protos = futures_util::future::join_all(ids.iter().map(|id| self.artist_proto(id))).await;
        for a in protos.into_iter().flatten() {
            albums.extend(
                [&a.album_group, &a.single_group, &a.compilation_group, &a.appears_on_group]
                    .into_iter()
                    .flat_map(|groups| groups.iter().flat_map(|g| g.album.iter()))
                    .filter_map(|al| gid_uri("album", al.gid())),
            );
        }
        let mut seen = std::collections::HashSet::new();
        albums.retain(|u| seen.insert(u.clone()));
        albums.truncate(500);
        if albums.is_empty() {
            return Ok(vec![]);
        }
        let raw = self.batch(ExtensionKind::ALBUM_V4, &albums).await?;
        let mut out = vec![];
        for b in raw.values() {
            let Ok(al) = pb::Album::parse_from_bytes(b) else { continue };
            let single = core_title(al.name()) == want;
            for t in al.disc.iter().flat_map(|d| d.track.iter()) {
                // Album listings may name their songs or not: unnamed ones count on a
                // release named as the song (a single).
                if (t.name().is_empty() && single) || (!t.name().is_empty() && core_title(t.name()) == want) {
                    out.extend(gid_uri("track", t.gid()));
                }
            }
        }
        Ok(out)
    }

    /// Forget the cached collection (after the user saves or removes something).
    /// A raw spclient JSON request (probes and the recommendation calls).
    pub async fn spclient_json(&self, method: &str, ep: &str, body: Option<&str>) -> Result<Value> {
        let m = Method::from_bytes(method.as_bytes()).map_err(|_| anyhow!("bad method"))?;
        let mut h = reqwest::header::HeaderMap::new();
        if body.is_some() {
            h.insert("content-type", "application/json".parse().unwrap());
        }
        let b = self.session.spclient().request_as_json(&m, ep, Some(h), body).await?;
        Ok(serde_json::from_slice(&b)?)
    }

    /// The songs Spotify finds for `text`, best first, as the list its apps play from a search.
    /// (The Web API's search counts every app with this login together and is often busy.)
    pub async fn search_songs(&self, text: &str) -> Result<Vec<Value>> {
        let found = self.session.spclient().get_context(&search_uri(text)).await?;
        let mut seen = HashSet::new();
        let uris: Vec<String> = found.pages.iter().flat_map(|p| &p.tracks).map(|t| t.uri().to_string()).filter(|u| u.starts_with("spotify:track:") && seen.insert(u.clone())).take(20).collect();
        self.tracks(&uris).await
    }

    /// Songs Spotify recommends for a list, as its apps show them under a
    /// playlist ("Recommended songs") and mix into Smart Shuffle: its
    /// playlist extender, given the playlist or (Liked Songs, albums, any
    /// list) up to 50 of its songs as `seeds`; radio for the first seed when
    /// that has nothing. Songs in `skip` (the list itself, picks already
    /// shown) are left out. Web-API-shaped track JSON, in Spotify's order.
    pub async fn recommended(&self, context_uri: &str, seeds: &[String], skip: &[String], n: usize) -> Result<Vec<Value>> {
        let id = |u: &str| u.rsplit(':').next().unwrap_or("").to_string();
        let skip_set: HashSet<&str> = skip.iter().map(String::as_str).collect();
        let skip_ids: Vec<String> = skip.iter().filter(|u| u.starts_with("spotify:track:")).map(|u| id(u)).take(800).collect();
        let mut body = json!({"trackSkipIDs": skip_ids, "numResults": n.clamp(1, 50)});
        if context_uri.starts_with("spotify:playlist:") {
            body["playlistURI"] = json!(context_uri);
        } else {
            let ids: Vec<String> = seeds.iter().filter(|u| u.starts_with("spotify:track:")).map(|u| id(u)).take(50).collect();
            if ids.is_empty() {
                return Ok(vec![]);
            }
            body["trackIDs"] = json!(ids);
        }
        let mut uris: Vec<String> = match self.spclient_json("POST", "/playlistextender/extendp/", Some(&body.to_string())).await {
            Ok(v) => v["recommendedTracks"].as_array().into_iter().flatten().filter_map(|t| t["id"].as_str()).map(|i| format!("spotify:track:{i}")).collect(),
            Err(e) => {
                log::info!("recommendations: playlist extender unavailable ({e:#})");
                vec![]
            }
        };
        if uris.is_empty()
            && let Some(seed) = seeds.iter().find(|u| u.starts_with("spotify:track:"))
        {
            let ep = format!("/radio-apollo/v3/tracks/{seed}?autoplay=true&count={}", (n + 10).min(50));
            let v = self.spclient_json("GET", &ep, None).await?;
            uris = v["tracks"].as_array().into_iter().flatten().filter_map(|t| t["uri"].as_str()).map(str::to_string).collect();
        }
        let mut seen = HashSet::new();
        uris.retain(|u| u.starts_with("spotify:track:") && !skip_set.contains(u.as_str()) && seen.insert(u.clone()));
        uris.truncate(n);
        self.tracks(&uris).await
    }

    pub fn invalidate_collection(&self) {
        self.collection_gen.fetch_add(1, Ordering::Relaxed);
    }

    /// Forget a playlist snapshot (after an edit), so the next read is fresh.
    pub fn invalidate_playlist(&self, id: &str) {
        self.snapshots.lock().remove(id);
    }

    /// Serve a Web API GET natively. `None` = not handled here.
    ///
    /// List endpoints honour `offset` (they return everything from there on,
    /// with no `next`), so a page cached from the Web API followed by a
    /// native page never repeats or skips items.
    pub async fn get(&self, rel: &str, query: Option<&[(String, String)]>) -> Option<Result<Value>> {
        let (path, mut q) = split_rel(rel);
        if let Some(extra) = query {
            q.extend(extra.iter().cloned());
        }
        let arg = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let num = |k: &str, d: usize| arg(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let offset = num("offset", 0);
        let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
        let r = match segs.as_slice() {
            ["me"] => self.me().await,
            ["me", "playlists"] => self.my_playlists().await,
            ["me", "player", "recently-played"] => self.recently_played(num("limit", 30)).await,
            ["me", "top", "tracks"] => self.recent_likes(num("limit", 20)).await,
            ["me", "top", "artists"] => self.liked_artists(num("limit", 12)).await,
            ["me", "albums"] => self.saved_albums().await,
            ["me", "following"] if arg("type").as_deref() == Some("artist") => self.followed_artists().await,
            ["me", "tracks"] => return Some(self.liked(offset, num("limit", 50).clamp(1, 200)).await),
            ["me", "library", "contains"] => return Some(self.contains(&arg("uris").unwrap_or_default()).await),
            ["tracks", id] => self.tracks(&[format!("spotify:track:{id}")]).await.and_then(|mut v| v.pop().ok_or_else(|| anyhow!("Spotify doesn't know this song"))),
            ["albums", id] => self.album(id).await,
            ["playlists", id] => self.playlist_header(id).await,
            ["playlists", id, "items"] | ["playlists", id, "tracks"] => match self.playlist_snapshot(id).await {
                Ok(snap) => {
                    let total = snap.uris.len();
                    self.playlist_rows(&snap, 0, total).await.map(|items| json!({"items": items, "total": total, "next": null}))
                }
                Err(e) => Err(e),
            },
            ["artists", id] => self.artist(id).await,
            ["artists", id, "top-tracks"] => self.artist_top(id).await,
            ["artists", id, "albums"] => self.artist_albums(id).await,
            _ => return None,
        };
        Some(r.map(|v| from_offset(v, offset)))
    }

    // ------------------------------------------------------------ account

    async fn me(&self) -> Result<Value> {
        let profile = self.profile(&self.username).await.unwrap_or(Value::Null);
        let mut images = vec![];
        if let Some(u) = profile["image_url"].as_str().filter(|u| !u.is_empty()) {
            images.push(json!({"url": u, "width": 300, "height": 300}));
        }
        Ok(json!({
            "id": self.username,
            "uri": format!("spotify:user:{}", self.username),
            "display_name": profile["name"].as_str().unwrap_or(&self.username),
            "product": self.product().unwrap_or_default(),
            "country": self.session.country(),
            "images": images,
        }))
    }

    async fn profile(&self, user: &str) -> Result<Value> {
        let b = self.session.spclient().get_user_profile(user, Some(0), Some(0)).await?;
        Ok(serde_json::from_slice(&b)?)
    }

    /// Display name for a playlist owner (cached; Spotify's own playlists
    /// and failures fall back to the username).
    async fn owner_name(&self, user: &str) -> String {
        if user == "spotify" {
            // Cached too: the lists read the names from the cache afterwards.
            self.owners.lock().insert(user.to_string(), "Spotify".into());
            return "Spotify".into();
        }
        if let Some(n) = self.owners.lock().get(user) {
            return n.clone();
        }
        let name = self.profile(user).await.ok().and_then(|p| p["name"].as_str().map(str::to_string)).filter(|n| !n.is_empty()).unwrap_or_else(|| user.to_string());
        self.owners.lock().insert(user.to_string(), name.clone());
        name
    }

    // ------------------------------------------------------------ playlists

    async fn my_playlists(&self) -> Result<Value> {
        let t0 = Instant::now();
        let sp = self.session.spclient();
        let mut items = vec![];
        let mut from = 0usize;
        loop {
            let b = sp.get_rootlist(from, Some(200)).await.context("playlists")?;
            let c = SelectedListContent::parse_from_bytes(&b)?;
            let n = c.contents.items.len();
            for (i, it) in c.contents.items.iter().enumerate() {
                let uri = it.uri();
                if !uri.starts_with("spotify:playlist:") {
                    continue; // folder markers
                }
                let meta = c.contents.meta_items.get(i);
                items.push((uri.to_string(), meta.cloned()));
            }
            from += n;
            if n == 0 || from >= c.length().max(0) as usize || from >= 2000 {
                break;
            }
        }
        // Owners' display names, rootlist entries without metadata, and the
        // first songs of cover-less playlists (for their mosaic), all at once.
        let owners: HashSet<String> = items.iter().filter_map(|(_, m)| m.as_ref().map(|m| m.owner_username().to_string())).filter(|o| !o.is_empty()).collect();
        let id_of = |uri: &str| uri.rsplit(':').next().unwrap_or("").to_string();
        let missing: Vec<String> = items.iter().filter(|(_, m)| m.as_ref().is_none_or(|m| m.attributes.name().is_empty())).map(|(u, _)| id_of(u)).collect();
        let coverless: Vec<String> = items
            .iter()
            .filter(|(_, m)| m.as_ref().is_some_and(|m| !m.attributes.name().is_empty() && list_images(&m.attributes).as_array().is_none_or(|a| a.is_empty())))
            .map(|(u, _)| id_of(u))
            .take(60)
            .collect();
        let (_, found, firsts) = futures_util::join!(
            stream::iter(owners.into_iter().take(30)).map(|o| async move { self.owner_name(&o).await }).buffer_unordered(6).collect::<Vec<String>>(),
            // Deleted playlists answer 404 and are left out, as in Spotify's apps.
            stream::iter(missing).map(|id| async move { self.playlist_header(&id).await.ok().map(|v| (id, v)) }).buffered(6).collect::<Vec<Option<(String, Value)>>>(),
            stream::iter(coverless.clone()).map(|id| async move { self.first_uris(&id).await }).buffered(8).collect::<Vec<Vec<String>>>(),
        );
        // One metadata batch for every mosaic.
        let all: Vec<String> = firsts.iter().flatten().cloned().collect();
        let _ = self.tracks(&all).await;
        let mut mosaics = HashMap::new();
        for (id, uris) in coverless.into_iter().zip(firsts) {
            let tracks = self.tracks(&uris).await.unwrap_or_default(); // from memory now
            mosaics.insert(id, mosaic_of(&tracks));
        }
        let mut out = Vec::with_capacity(items.len());
        let mut found: HashMap<String, Value> = found.into_iter().flatten().collect();
        for (uri, meta) in items {
            let id = id_of(&uri);
            let Some(m) = meta.filter(|m| !m.attributes.name().is_empty()) else {
                // Read separately; keeps its rootlist position.
                if let Some(v) = found.remove(&id) {
                    out.push(v);
                }
                continue;
            };
            let owner = m.owner_username().to_string();
            let owner_name = self.owners.lock().get(&owner).cloned().unwrap_or_else(|| if owner == "spotify" { "Spotify".into() } else { owner.clone() });
            let images = mosaics.remove(&id).unwrap_or_else(|| list_images(&m.attributes));
            out.push(json!({
                "id": id, "uri": uri,
                "name": m.attributes.name(),
                "description": m.attributes.description(),
                "owner": {"id": owner, "display_name": owner_name},
                "images": images,
                "items": {"total": m.length()},
            }));
        }
        log::debug!("playlists: {} in {:?}", out.len(), t0.elapsed());
        Ok(json!({"items": out, "total": out.len(), "next": null}))
    }

    /// The first few item URIs of a playlist (for its mosaic), from a
    /// snapshot read this session or stored earlier, else from Spotify.
    async fn first_uris(&self, id: &str) -> Vec<String> {
        if let Some(s) = self.cached_snapshot(id) {
            return s.uris.iter().take(12).cloned().collect();
        }
        self.playlist_snapshot(id).await.map(|s| s.uris.iter().take(12).cloned().collect()).unwrap_or_default()
    }

    /// One page of a playlist (`/playlist/v2/playlist/{id}?from&length`).
    async fn playlist_window(&self, id: &str, from: usize) -> Result<SelectedListContent> {
        let ep = if from == 0 { format!("/playlist/v2/playlist/{id}") } else { format!("/playlist/v2/playlist/{id}?from={from}&length={PLAYLIST_PAGE}") };
        let b = self.session.spclient().request(&Method::GET, &ep, None, None).await.context("playlist")?;
        Ok(SelectedListContent::parse_from_bytes(&b)?)
    }

    /// Read a playlist as Spotify holds it now: every page from the **same
    /// revision** (if the list changes while it's being read, reading starts
    /// over), item URIs in order, duplicates included. Stored for next time.
    pub async fn playlist_snapshot(&self, id: &str) -> Result<Arc<PlaylistSnap>> {
        SpotifyId::from_base62(id).map_err(|_| anyhow!("bad playlist id"))?;
        let mut attempt = 0;
        let (first, uris) = loop {
            attempt += 1;
            let first = self.playlist_window(id, 0).await?;
            let total = first.length().max(0) as usize;
            let pages = assemble_pages(first.revision(), first.contents.items.iter().map(|i| i.uri().to_string()).collect(), total, |from| async move {
                let w = self.playlist_window(id, from).await?;
                Ok((w.revision().to_vec(), w.contents.items.iter().map(|i| i.uri().to_string()).collect()))
            })
            .await;
            match pages {
                Ok(uris) => break (first, uris),
                Err(e) if attempt < 3 && e.to_string().contains(REVISION_CHANGED) => continue,
                Err(e) => return Err(e),
            }
        };
        let owner = first.owner_username().to_string();
        // Owner name and the first rows' metadata (needed for the mosaic
        // and for the first screen anyway) at the same time.
        let head: Vec<String> = uris.iter().take(PLAYLIST_FIRST_ROWS).cloned().collect();
        let (owner_name, head_tracks) = futures_util::join!(self.owner_name(&owner), self.tracks(&head));
        let mut images = list_images(&first.attributes);
        if images.as_array().is_none_or(|a| a.is_empty()) {
            images = mosaic_of(&head_tracks.unwrap_or_default().into_iter().take(12).collect::<Vec<_>>());
        }
        let header = json!({
            "id": id, "uri": format!("spotify:playlist:{id}"),
            "name": first.attributes.name(),
            "description": first.attributes.description(),
            "owner": {"id": owner, "display_name": owner_name},
            "images": images,
            "snapshot_id": hex(first.revision()),
            "items": {"total": uris.len()},
            "tracks": {"total": uris.len()},
        });
        let snap = Arc::new(PlaylistSnap { id: id.to_string(), revision: hex(first.revision()), header, uris, fetched_at: metastore::now() });
        if let Some(st) = &self.store {
            st.put_playlist(&snap);
        }
        self.snapshots.lock().insert(id.to_string(), snap.clone());
        Ok(snap)
    }

    /// A snapshot read this session, or the one stored by an earlier run.
    pub fn cached_snapshot(&self, id: &str) -> Option<Arc<PlaylistSnap>> {
        if let Some(s) = self.snapshots.lock().get(id) {
            return Some(s.clone());
        }
        self.store.as_ref()?.playlist(id).map(Arc::new)
    }

    /// The snapshot of this session for `id` if its revision is `revision`.
    pub fn snapshot_at(&self, id: &str, revision: &str) -> Option<Arc<PlaylistSnap>> {
        self.snapshots.lock().get(id).filter(|s| s.revision == revision).cloned()
    }

    async fn playlist_header(&self, id: &str) -> Result<Value> {
        let known = self.snapshots.lock().get(id).cloned();
        let snap = match known {
            Some(s) => s,
            None => self.playlist_snapshot(id).await?,
        };
        Ok(snap.header.clone())
    }

    /// Rows `offset..offset+limit` of a snapshot, in playlist order, each
    /// `{"item": track, "position": n}`. Songs Spotify has no metadata for
    /// (removed from the catalogue), local files and episodes stay in place
    /// as unplayable rows, so row n is always playlist position n.
    pub async fn playlist_rows(&self, snap: &PlaylistSnap, offset: usize, limit: usize) -> Result<Vec<Value>> {
        let end = (offset + limit).min(snap.uris.len());
        let slice = &snap.uris[offset.min(end)..end];
        let tracks: Vec<String> = slice.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
        self.tracks(&tracks).await?;
        let mem = self.entities.lock();
        Ok(rows_from(&snap.uris, offset, limit, |u| mem.get(u)))
    }

    /// Like [`Self::playlist_rows`], from memory and the store only: `None`
    /// if any song in the range was never fetched.
    pub fn playlist_rows_cached(&self, snap: &PlaylistSnap, offset: usize, limit: usize) -> Option<Vec<Value>> {
        let end = (offset + limit).min(snap.uris.len());
        let slice = &snap.uris[offset.min(end)..end];
        let wanted: Vec<String> = slice.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
        self.load_stored(&wanted);
        let mem = self.entities.lock();
        if wanted.iter().any(|u| !mem.contains_key(u)) {
            return None;
        }
        Some(rows_from(&snap.uris, offset, limit, |u| mem.get(u)))
    }

    /// Spotify's item order for a playlist (diagnostics).
    pub async fn raw_playlist_uris(&self, id: &str) -> Result<Vec<String>> {
        Ok(self.playlist_snapshot(id).await?.uris.clone())
    }

    // ------------------------------------------------------------ collection

    async fn collection(&self) -> Result<Arc<Collection>> {
        let mut guard = self.collection.lock().await;
        let generation = self.collection_gen.load(Ordering::Relaxed);
        if let Some((at, g, c)) = guard.as_ref()
            && at.elapsed() < COLLECTION_TTL
            && *g == generation
        {
            return Ok(c.clone());
        }
        let saved = self.collection_items("collection").await?;
        let artists = self.collection_items("artist").await?;
        if let Some(st) = &self.store {
            st.put_collection("collection", &saved);
            st.put_collection("artist", &artists);
        }
        let col = Arc::new(Collection::from_sets(saved, artists));
        *guard = Some((Instant::now(), generation, col.clone()));
        Ok(col)
    }

    /// Every item of one collection set with its added-at time, following
    /// page tokens.
    async fn collection_items(&self, set: &str) -> Result<Vec<(String, i64)>> {
        let mut out = vec![];
        let mut token = String::new();
        for _ in 0..50 {
            let body = proto::page_request(&self.username, set, &token, 500);
            let mut h = reqwest::header::HeaderMap::new();
            h.insert("content-type", "application/vnd.collection-v2.spotify.proto".parse()?);
            let b = self.session.spclient().request(&Method::POST, "/collection/v2/paging", Some(h), Some(&body)).await.with_context(|| format!("collection {set}"))?;
            out.extend(proto::page_items(&b));
            let (_, next) = proto::page_response(&b);
            if next.is_empty() {
                break;
            }
            token = next;
        }
        Ok(out)
    }

    /// Saves or removes one song, album or artist the way Spotify's own apps do (a
    /// collection write), not through the Web API: seen live (Dec 2026), the Web API's
    /// `PUT /me/library` answered 429 with Retry-After 86400 for the client ID Liquify
    /// shares, so a like waited a day. `None` for what the collection doesn't hold
    /// (shows, episodes): those go through the Web API. A playlist goes into or out of the
    /// account's list of playlists.
    pub async fn collection_write(&self, uri: &str, saved: bool) -> Option<Result<()>> {
        let set = match uri.split(':').nth(1) {
            Some("track" | "album") => "collection",
            Some("artist") => "artist",
            // A playlist "in the library" is one in the account's list of playlists.
            Some("playlist") => return Some(if saved { self.rootlist_add(uri).await } else { self.rootlist_remove(uri).await }),
            _ => return None,
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let update: String = (0..16).map(|_| format!("{:02x}", rand::random::<u8>())).collect();
        let body = proto::write_request(&self.username, set, uri, !saved, now, &update);
        let r = async {
            let mut h = reqwest::header::HeaderMap::new();
            h.insert("content-type", "application/vnd.collection-v2.spotify.proto".parse()?);
            self.session.spclient().request(&Method::POST, "/collection/v2/write", Some(h), Some(&body)).await.context("collection write")?;
            self.invalidate_collection();
            // The stored copy too: the hearts of the next start come from it (Android showed
            // liked songs unliked after a restart until Spotify answered, often never: 429).
            if let Some(st) = &self.store
                && let Some((mut items, _)) = st.collection(set)
            {
                items.retain(|(u, _)| u != uri);
                if saved {
                    items.push((uri.to_string(), now));
                }
                st.put_collection(set, &items);
            }
            Ok(())
        }
        .await;
        Some(r)
    }

    // ------------------------------------------------------------ playlist edits
    //
    // Through Spotify's own playlist protocol: a change ("delta") against the list's
    // current revision, as Spotify's apps send it, not the Web API, whose per-app limits
    // made edits wait for hours (seen Dec 2026: 429 with Retry-After 86400 for Liquify's
    // shared client ID).

    async fn send_changes(&self, ep: &str, base: &[u8], ops: Vec<pl4::Op>) -> Result<SelectedListContent> {
        let mut info = pl4::ChangeInfo::new();
        info.set_user(self.username.clone());
        info.set_timestamp(now_ms());
        let mut delta = pl4::Delta::new();
        delta.set_base_version(base.to_vec());
        delta.ops = ops;
        delta.info = protobuf::MessageField::some(info);
        let mut changes = pl4::ListChanges::new();
        changes.set_base_revision(base.to_vec());
        changes.deltas.push(delta);
        changes.set_want_resulting_revisions(true);
        changes.nonces.push(rand::random::<i64>() & i64::MAX);
        let body = changes.write_to_bytes()?;
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("content-type", "application/x-protobuf".parse()?);
        let b = self.session.spclient().request(&Method::POST, ep, Some(h), Some(&body)).await.context("playlist change")?;
        Ok(SelectedListContent::parse_from_bytes(&b).unwrap_or_default())
    }

    fn item(uri: &str) -> pl4::Item {
        let mut it = pl4::Item::new();
        it.set_uri(uri.to_string());
        it
    }

    fn op(kind: pl4::op::Kind) -> pl4::Op {
        let mut o = pl4::Op::new();
        o.set_kind(kind);
        o
    }

    /// Adds songs at the end of a playlist.
    pub async fn playlist_add(&self, id: &str, uris: &[String]) -> Result<()> {
        let head = self.playlist_window(id, 0).await?;
        let mut add = pl4::Add::new();
        add.set_add_last(true);
        add.items = uris
            .iter()
            .map(|u| {
                let mut it = Self::item(u);
                let mut a = pl4::ItemAttributes::new();
                a.set_timestamp(now_ms());
                it.attributes = protobuf::MessageField::some(a);
                it
            })
            .collect();
        let mut o = Self::op(pl4::op::Kind::ADD);
        o.add = protobuf::MessageField::some(add);
        self.send_changes(&format!("/playlist/v2/playlist/{id}/changes"), head.revision(), vec![o]).await?;
        self.invalidate_playlist(id);
        Ok(())
    }

    /// Removes one copy of a song from a playlist: the first one, at its position.
    pub async fn playlist_remove(&self, id: &str, uri: &str) -> Result<()> {
        self.invalidate_playlist(id);
        let snap = self.playlist_snapshot(id).await?;
        let index = snap.uris.iter().position(|u| u == uri).ok_or_else(|| anyhow!("that song isn't in the playlist any more"))?;
        let mut rem = pl4::Rem::new();
        rem.set_from_index(index as i32);
        rem.set_length(1);
        rem.items.push(Self::item(uri));
        let mut o = Self::op(pl4::op::Kind::REM);
        o.rem = protobuf::MessageField::some(rem);
        self.send_changes(&format!("/playlist/v2/playlist/{id}/changes"), &unhex(&snap.revision), vec![o]).await?;
        self.invalidate_playlist(id);
        Ok(())
    }

    pub async fn playlist_rename(&self, id: &str, name: &str) -> Result<()> {
        let head = self.playlist_window(id, 0).await?;
        let mut attrs = pl4::ListAttributes::new();
        attrs.set_name(name.to_string());
        let mut state = pl4::ListAttributesPartialState::new();
        state.values = protobuf::MessageField::some(attrs);
        let mut up = pl4::UpdateListAttributes::new();
        up.new_attributes = protobuf::MessageField::some(state);
        let mut o = Self::op(pl4::op::Kind::UPDATE_LIST_ATTRIBUTES);
        o.update_list_attributes = protobuf::MessageField::some(up);
        self.send_changes(&format!("/playlist/v2/playlist/{id}/changes"), head.revision(), vec![o]).await?;
        self.invalidate_playlist(id);
        Ok(())
    }

    /// A new, empty playlist (at the top of the account's list, as Spotify's apps put one).
    /// Returns its URI.
    pub async fn playlist_create(&self, name: &str) -> Result<String> {
        let mut attrs = pl4::ListAttributes::new();
        attrs.set_name(name.to_string());
        let mut info = pl4::ChangeInfo::new();
        info.set_user(self.username.clone());
        info.set_timestamp(now_ms());
        let mut req = pl4::ListUpdateRequest::new();
        req.attributes = protobuf::MessageField::some(attrs);
        req.info = protobuf::MessageField::some(info);
        let body = req.write_to_bytes()?;
        let mut h = reqwest::header::HeaderMap::new();
        h.insert("content-type", "application/x-protobuf".parse()?);
        let b = self.session.spclient().request(&Method::POST, "/playlist/v2/playlist", Some(h), Some(&body)).await.context("new playlist")?;
        let reply = pl4::CreateListReply::parse_from_bytes(&b)?;
        let uri = reply.uri().to_string();
        if !uri.starts_with("spotify:playlist:") {
            bail!("Spotify didn't return the new playlist");
        }
        self.rootlist_add(&uri).await?;
        Ok(uri)
    }

    async fn rootlist(&self) -> Result<SelectedListContent> {
        let b = self.session.spclient().get_rootlist(0, Some(2000)).await.context("playlists")?;
        Ok(SelectedListContent::parse_from_bytes(&b)?)
    }

    /// A playlist into the account's list (following someone's, or a new one of its own).
    pub async fn rootlist_add(&self, uri: &str) -> Result<()> {
        let root = self.rootlist().await?;
        if root.contents.items.iter().any(|i| i.uri() == uri) {
            return Ok(());
        }
        let mut add = pl4::Add::new();
        add.set_add_first(true);
        add.items.push(Self::item(uri));
        let mut o = Self::op(pl4::op::Kind::ADD);
        o.add = protobuf::MessageField::some(add);
        self.send_changes(&format!("/playlist/v2/user/{}/rootlist/changes", self.username), root.revision(), vec![o]).await?;
        Ok(())
    }

    /// A playlist out of the account's list (unfollowing it; for its own, that's
    /// Spotify's "delete").
    pub async fn rootlist_remove(&self, uri: &str) -> Result<()> {
        let root = self.rootlist().await?;
        let Some(index) = root.contents.items.iter().position(|i| i.uri() == uri) else { return Ok(()) };
        let mut rem = pl4::Rem::new();
        rem.set_from_index(index as i32);
        rem.set_length(1);
        rem.items.push(Self::item(uri));
        let mut o = Self::op(pl4::op::Kind::REM);
        o.rem = protobuf::MessageField::some(rem);
        self.send_changes(&format!("/playlist/v2/user/{}/rootlist/changes", self.username), root.revision(), vec![o]).await?;
        Ok(())
    }

    /// Collection items with their added-at times, in Spotify's order (diagnostics).
    pub async fn raw_collection(&self, set: &str) -> Result<Vec<(String, i64)>> {
        self.collection_items(set).await
    }

    async fn liked(&self, offset: usize, limit: usize) -> Result<Value> {
        let col = self.collection().await?;
        let page: Vec<String> = col.tracks.iter().skip(offset).take(limit).cloned().collect();
        let tracks = self.tracks(&page).await?;
        let more = offset + limit < col.tracks.len();
        Ok(json!({
            "items": tracks.into_iter().map(|t| json!({"track": t})).collect::<Vec<_>>(),
            "total": col.tracks.len(), "offset": offset, "limit": limit,
            "next": if more { json!(format!("/me/tracks?offset={}&limit={limit}", offset + limit)) } else { Value::Null },
        }))
    }

    async fn saved_albums(&self) -> Result<Value> {
        let col = self.collection().await?;
        let albums = self.albums(&col.albums).await?;
        Ok(json!({"items": albums.into_iter().map(|a| json!({"album": a})).collect::<Vec<_>>(), "next": null}))
    }

    async fn followed_artists(&self) -> Result<Value> {
        let col = self.collection().await?;
        let artists = self.artists(&col.artists).await?;
        Ok(json!({"artists": {"items": artists, "next": null}}))
    }

    async fn contains(&self, uris: &str) -> Result<Value> {
        let col = self.collection().await?;
        let wanted: Vec<&str> = uris.split(',').filter(|u| !u.is_empty()).collect();
        let need_playlists = wanted.iter().any(|u| u.starts_with("spotify:playlist:"));
        let playlists: HashSet<String> = if need_playlists {
            let b = self.session.spclient().get_rootlist(0, Some(2000)).await?;
            SelectedListContent::parse_from_bytes(&b)?.contents.items.iter().map(|i| i.uri().to_string()).collect()
        } else {
            HashSet::new()
        };
        let set: HashSet<&str> = col.tracks.iter().chain(&col.albums).chain(&col.artists).map(String::as_str).collect();
        Ok(Value::Array(wanted.iter().map(|u| json!(set.contains(u) || playlists.contains(*u))).collect()))
    }

    // ------------------------------------------------------------ home

    async fn recently_played(&self, limit: usize) -> Result<Value> {
        let ep = format!(
            "/recently-played/v3/user/{}/recently-played?format=json&offset=0&limit=50&filter=default,collection-new-episodes",
            self.username
        );
        let b = self.session.spclient().request_as_json(&Method::GET, &ep, None, None).await.context("recently played")?;
        let v: Value = serde_json::from_slice(&b)?;
        let mut seen = HashSet::new();
        let uris: Vec<String> = v["playContexts"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c["lastPlayedTrackUri"].as_str()).filter(|u| u.starts_with("spotify:track:")).filter(|u| seen.insert(u.to_string())).map(str::to_string).take(limit).collect())
            .unwrap_or_default();
        let tracks = self.tracks(&uris).await?;
        Ok(json!({"items": tracks.into_iter().map(|t| json!({"track": t})).collect::<Vec<_>>()}))
    }

    /// Stand-in for "top tracks" (an internal ranking Spotify only serves to
    /// its own apps): the songs most recently added to Liked Songs.
    async fn recent_likes(&self, limit: usize) -> Result<Value> {
        let col = self.collection().await?;
        let page: Vec<String> = col.tracks.iter().take(limit).cloned().collect();
        Ok(json!({"items": self.tracks(&page).await?, "liquify_title": "Recently liked"}))
    }

    /// Stand-in for "top artists": the artists that appear most in the
    /// latest Liked Songs, then followed artists.
    async fn liked_artists(&self, limit: usize) -> Result<Value> {
        let col = self.collection().await?;
        let recent: Vec<String> = col.tracks.iter().take(200).cloned().collect();
        let tracks = self.tracks(&recent).await?;
        let mut count: HashMap<String, (usize, usize)> = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            for a in t["artists"].as_array().into_iter().flatten() {
                if let Some(u) = a["uri"].as_str() {
                    let e = count.entry(u.to_string()).or_insert((0, i));
                    e.0 += 1;
                }
            }
        }
        let mut ranked: Vec<(String, (usize, usize))> = count.into_iter().collect();
        ranked.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.1.1.cmp(&b.1.1)));
        let mut uris: Vec<String> = ranked.into_iter().map(|(u, _)| u).collect();
        for a in &col.artists {
            if !uris.contains(a) {
                uris.push(a.clone());
            }
        }
        uris.truncate(limit);
        Ok(json!({"items": self.artists(&uris).await?, "liquify_title": "Artists you like"}))
    }

    // ------------------------------------------------------------ catalog

    async fn album(&self, id: &str) -> Result<Value> {
        let uri = format!("spotify:album:{id}");
        let raw = self.batch(ExtensionKind::ALBUM_V4, std::slice::from_ref(&uri)).await?;
        let a = pb::Album::parse_from_bytes(raw.get(&uri).ok_or_else(|| anyhow!("album not found"))?)?;
        let mut v = album_json(&a);
        let track_uris: Vec<String> = a.disc.iter().flat_map(|d| d.track.iter()).filter_map(|t| gid_uri("track", t.gid())).collect();
        let tracks = self.tracks(&track_uris).await?;
        v["tracks"] = json!({"items": tracks, "next": null, "total": track_uris.len()});
        v["label"] = json!(a.label());
        Ok(v)
    }

    async fn artist_proto(&self, id: &str) -> Result<pb::Artist> {
        let uri = format!("spotify:artist:{id}");
        let raw = self.batch(ExtensionKind::ARTIST_V4, std::slice::from_ref(&uri)).await?;
        Ok(pb::Artist::parse_from_bytes(raw.get(&uri).ok_or_else(|| anyhow!("artist not found"))?)?)
    }

    async fn artist(&self, id: &str) -> Result<Value> {
        Ok(artist_json(&self.artist_proto(id).await?))
    }

    async fn artist_top(&self, id: &str) -> Result<Value> {
        let a = self.artist_proto(id).await?;
        let country = self.session.country();
        let group = a.top_track.iter().find(|t| t.country() == country).or_else(|| a.top_track.first());
        let uris: Vec<String> = group.map(|g| g.track.iter().filter_map(|t| gid_uri("track", t.gid())).take(10).collect()).unwrap_or_default();
        Ok(json!({"tracks": self.tracks(&uris).await?}))
    }

    async fn artist_albums(&self, id: &str) -> Result<Value> {
        let a = self.artist_proto(id).await?;
        // Each group lists regional versions of one release; the first is enough.
        let first = |groups: &[pb::AlbumGroup]| -> Vec<String> { groups.iter().filter_map(|g| g.album.first()).filter_map(|al| gid_uri("album", al.gid())).collect() };
        let mut uris = first(&a.album_group);
        uris.extend(first(&a.single_group));
        uris.extend(first(&a.compilation_group));
        uris.truncate(200);
        Ok(json!({"items": self.albums(&uris).await?, "next": null}))
    }

    // ------------------------------------------------------------ entities

    async fn tracks(&self, uris: &[String]) -> Result<Vec<Value>> {
        let m = self.market();
        self.entities_of(ExtensionKind::TRACK_V4, uris, |b| pb::Track::parse_from_bytes(b).ok().map(|t| track_json_in(&t, m.as_ref()))).await
    }

    async fn albums(&self, uris: &[String]) -> Result<Vec<Value>> {
        self.entities_of(ExtensionKind::ALBUM_V4, uris, |b| pb::Album::parse_from_bytes(b).ok().map(|a| album_json(&a))).await
    }

    async fn artists(&self, uris: &[String]) -> Result<Vec<Value>> {
        self.entities_of(ExtensionKind::ARTIST_V4, uris, |b| pb::Artist::parse_from_bytes(b).ok().map(|a| artist_json(&a))).await
    }

    /// Move stored entities for `uris` into memory.
    fn load_stored(&self, uris: &[String]) {
        let Some(st) = &self.store else { return };
        let need: Vec<String> = {
            let mem = self.entities.lock();
            uris.iter().filter(|u| !mem.contains_key(*u)).cloned().collect()
        };
        if need.is_empty() {
            return;
        }
        let mut found = st.entities(&need);
        found.retain(|u, v| !u.starts_with("spotify:track:") || v["avail"] == 2);
        let mut mem = self.entities.lock();
        if mem.len() + found.len() > ENTITY_CACHE_MAX {
            mem.clear();
        }
        mem.extend(found);
    }

    /// Entity JSON for `uris` in order: from memory, then the store, then
    /// batched requests (saved to the store). Entities Spotify has no data
    /// for are skipped.
    async fn entities_of(&self, kind: ExtensionKind, uris: &[String], parse: impl Fn(&[u8]) -> Option<Value>) -> Result<Vec<Value>> {
        let prefix = match kind {
            ExtensionKind::TRACK_V4 => "spotify:track:",
            ExtensionKind::ALBUM_V4 => "spotify:album:",
            _ => "spotify:artist:",
        };
        let wanted: Vec<String> = uris.iter().filter(|u| u.starts_with(prefix)).cloned().collect();
        self.load_stored(&wanted);
        let missing: Vec<String> = {
            let cache = self.entities.lock();
            let mut seen = HashSet::new();
            wanted.iter().filter(|u| !cache.contains_key(*u) && seen.insert(u.to_string())).cloned().collect()
        };
        if !missing.is_empty() {
            let raw = self.batch(kind, &missing).await?;
            let parsed: Vec<(String, Value)> = raw.into_iter().filter_map(|(u, b)| parse(&b).map(|v| (u, v))).collect();
            if let Some(st) = &self.store {
                st.put_entities(&parsed);
            }
            let mut cache = self.entities.lock();
            if cache.len() + parsed.len() > ENTITY_CACHE_MAX {
                cache.clear();
            }
            cache.extend(parsed);
        }
        let cache = self.entities.lock();
        Ok(uris.iter().filter_map(|u| cache.get(u).cloned()).collect())
    }

    /// Raw protobuf per URI via extended metadata, `BATCH` per request,
    /// `PARALLEL` requests at a time. The result is keyed by URI, so the
    /// order in which batches finish can't affect anyone's order.
    async fn batch(&self, kind: ExtensionKind, uris: &[String]) -> Result<HashMap<String, Vec<u8>>> {
        let chunks: Vec<Vec<String>> = uris.chunks(BATCH).map(|c| c.to_vec()).collect();
        let results: Vec<Result<HashMap<String, Vec<u8>>>> = stream::iter(chunks)
            .map(|chunk| async move {
                let req = BatchedEntityRequest {
                    entity_request: chunk
                        .iter()
                        .map(|u| EntityRequest {
                            entity_uri: u.clone(),
                            query: vec![ExtensionQuery { extension_kind: EnumOrUnknown::new(kind), ..Default::default() }],
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                };
                let res = self.session.spclient().get_extended_metadata(req).await.map_err(|e| anyhow!("metadata: {e}"))?;
                let mut out = HashMap::new();
                for arr in res.extended_metadata {
                    for d in arr.extension_data {
                        if let Some(any) = d.extension_data.into_option() {
                            out.insert(d.entity_uri, any.value);
                        }
                    }
                }
                Ok(out)
            })
            .buffer_unordered(PARALLEL)
            .collect()
            .await;
        let mut all = HashMap::new();
        for r in results {
            all.extend(r?);
        }
        if all.is_empty() && !uris.is_empty() {
            bail!("Spotify returned no metadata");
        }
        Ok(all)
    }
}

const REVISION_CHANGED: &str = "playlist changed while it was being read";
/// Rows whose metadata is fetched together with a playlist's snapshot
/// (the first screen); matches `catalog::PLAYLIST_FIRST`.
const PLAYLIST_FIRST_ROWS: usize = 100;
/// Items per playlist page after the first.
const PLAYLIST_PAGE: usize = 1000;

/// Join a playlist's pages into one ordered list. `first_*` is the first
/// page; `fetch(from)` returns `(revision, uris)` of the page starting at
/// `from`. Every page must carry the first page's revision, otherwise the
/// list changed in between and mixing the pages could repeat, drop or
/// reorder songs: that's an error ([`REVISION_CHANGED`]) and the caller
/// reads again.
pub async fn assemble_pages<F, Fut>(first_revision: &[u8], first_uris: Vec<String>, total: usize, fetch: F) -> Result<Vec<String>>
where
    F: Fn(usize) -> Fut,
    Fut: std::future::Future<Output = Result<(Vec<u8>, Vec<String>)>>,
{
    let mut uris = first_uris;
    while uris.len() < total.min(MAX_PLAYLIST) {
        let (rev, page) = fetch(uris.len()).await?;
        if rev != first_revision {
            bail!(REVISION_CHANGED);
        }
        if page.is_empty() {
            break;
        }
        uris.extend(page);
    }
    Ok(uris)
}

/// Spotify's own limit for a playlist.
const MAX_PLAYLIST: usize = 10_000;

/// Rows `offset..offset+limit` of a playlist's ordered URIs. Row n is
/// playlist position n: nothing is sorted, skipped or de-duplicated.
pub fn rows_from<'a>(uris: &[String], offset: usize, limit: usize, lookup: impl Fn(&str) -> Option<&'a Value>) -> Vec<Value> {
    let end = offset.saturating_add(limit).min(uris.len());
    let start = offset.min(end);
    uris[start..end].iter().enumerate().map(|(i, u)| playlist_entry(start + i, u, lookup(u))).collect()
}

/// One playlist row: the track at `position`, or an unplayable stand-in.
pub fn playlist_entry(position: usize, uri: &str, track: Option<&Value>) -> Value {
    let item = match track {
        Some(t) => t.clone(),
        None => placeholder(uri),
    };
    json!({"item": item, "position": position})
}

/// A row for an item Spotify has no song metadata for. Local files carry
/// their artist, album, title and length in the URI
/// (`spotify:local:Artist:Album:Title:Seconds`, `+` for spaces).
pub fn placeholder(uri: &str) -> Value {
    if let Some(rest) = uri.strip_prefix("spotify:local:") {
        let parts: Vec<String> = rest.splitn(4, ':').map(|p| url::form_urlencoded::parse(format!("x={p}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default()).collect();
        let get = |i: usize| parts.get(i).cloned().unwrap_or_default();
        let secs: u64 = get(3).parse().unwrap_or(0);
        return json!({
            "uri": uri, "name": get(2), "is_local": true, "is_playable": false, "duration_ms": secs * 1000,
            "artists": if get(0).is_empty() { json!([]) } else { json!([{"name": get(0)}]) },
            "album": {"name": get(1)},
        });
    }
    let name = if uri.starts_with("spotify:episode:") { "Podcast episode" } else { "Unavailable song" };
    json!({"uri": uri, "name": name, "is_playable": false, "artists": []})
}

/// Drop the first `offset` items of a list response (Web API shapes) and
/// clear `next`: the native answer always runs to the end of the list.
fn from_offset(mut v: Value, offset: usize) -> Value {
    if offset == 0 {
        return v;
    }
    let list = if v["items"].is_array() {
        &mut v
    } else if v["artists"]["items"].is_array() {
        &mut v["artists"]
    } else {
        return v;
    };
    if let Some(items) = list["items"].as_array_mut() {
        let n = offset.min(items.len());
        items.drain(..n);
    }
    list["next"] = Value::Null;
    v
}

// ---------------------------------------------------------------- JSON shapes

fn split_rel(rel: &str) -> (String, Vec<(String, String)>) {
    let (path, query) = rel.split_once('?').unwrap_or((rel, ""));
    let q = url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    (path.to_string(), q)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()).collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn gid_uri(kind: &str, gid: &[u8]) -> Option<String> {
    let id = SpotifyId::from_raw(gid).ok()?.to_base62();
    Some(format!("spotify:{kind}:{id}"))
}

fn image_url(file_id: &[u8]) -> String {
    format!("https://i.scdn.co/image/{}", FileId::from_raw(file_id).to_base16())
}

fn images(list: &[pb::Image]) -> Value {
    Value::Array(
        list.iter()
            .filter(|i| !i.file_id().is_empty())
            .map(|i| {
                let w = if i.width() > 0 {
                    i.width()
                } else {
                    match i.size() {
                        pb::image::Size::SMALL => 64,
                        pb::image::Size::LARGE => 640,
                        pb::image::Size::XLARGE => 1280,
                        _ => 300,
                    }
                };
                json!({"url": image_url(i.file_id()), "width": w, "height": w})
            })
            .collect(),
    )
}

fn album_images(a: &pb::Album) -> Value {
    if a.cover_group.image.is_empty() { images(&a.cover) } else { images(&a.cover_group.image) }
}

fn list_images(a: &librespot_protocol::playlist4_external::ListAttributes) -> Value {
    if !a.picture_size.is_empty() {
        return Value::Array(
            a.picture_size
                .iter()
                .filter(|p| !p.url().is_empty())
                .map(|p| {
                    let w = match p.target_name() {
                        "small" => 60,
                        "large" => 640,
                        "xlarge" => 1000,
                        _ => 300,
                    };
                    json!({"url": p.url(), "width": w, "height": w})
                })
                .collect(),
        );
    }
    if !a.picture().is_empty() {
        return json!([{"url": image_url(a.picture()), "width": 640, "height": 640}]);
    }
    Value::Array(vec![])
}

/// Spotify's playlist mosaic from the first four distinct album covers
/// (the same image the Web API returns for playlists without a cover).
fn mosaic_of(tracks: &[Value]) -> Value {
    let mut ids = vec![];
    for t in tracks {
        let large = t["album"]["images"].as_array().and_then(|a| a.iter().find(|i| i["width"].as_i64() == Some(640)).or(a.last())).and_then(|i| i["url"].as_str());
        if let Some(id) = large.and_then(|u| u.rsplit('/').next())
            && !ids.contains(&id.to_string())
        {
            ids.push(id.to_string());
        }
        if ids.len() == 4 {
            break;
        }
    }
    match ids.len() {
        0 => json!([]),
        4 => json!([{"url": format!("https://mosaic.scdn.co/640/{}", ids.concat()), "width": 640, "height": 640}]),
        _ => json!([{"url": format!("https://i.scdn.co/image/{}", ids[0]), "width": 640, "height": 640}]),
    }
}

fn artist_ref(a: &pb::Artist) -> Option<Value> {
    let uri = gid_uri("artist", a.gid())?;
    Some(json!({"id": uri.rsplit(':').next(), "uri": uri, "name": a.name()}))
}

fn release_date(d: &pb::Date) -> String {
    match (d.year(), d.month(), d.day()) {
        (0, _, _) => String::new(),
        (y, 0, _) => format!("{y:04}"),
        (y, m, 0) => format!("{y:04}-{m:02}"),
        (y, m, dd) => format!("{y:04}-{m:02}-{dd:02}"),
    }
}

fn album_type(a: &pb::Album) -> &'static str {
    match a.type_() {
        pb::album::Type::SINGLE | pb::album::Type::EP => "single",
        pb::album::Type::COMPILATION => "compilation",
        _ => "album",
    }
}

fn album_json(a: &pb::Album) -> Value {
    let uri = gid_uri("album", a.gid()).unwrap_or_default();
    json!({
        "id": uri.rsplit(':').next(),
        "uri": uri,
        "name": a.name(),
        "album_type": album_type(a),
        "release_date": release_date(&a.date),
        "artists": a.artist.iter().filter_map(artist_ref).collect::<Vec<_>>(),
        "images": album_images(a),
    })
}

/// Where and for whom a track plays: the account's country and catalogue
/// ("free", "premium") and today's date.
#[derive(Clone, Debug, PartialEq)]
pub struct Market {
    pub country: String,
    pub catalogue: String,
    pub today: (i32, i32, i32),
}

impl Market {
    pub fn today() -> (i32, i32, i32) {
        let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0) as i64;
        // Days since 1970-01-01 → civil date (Howard Hinnant's algorithm).
        let z = d + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        (year as i32, month as i32, day as i32)
    }
}

/// Why Spotify won't play `t` for this account here, or None when it will:
/// librespot's own rules (metadata/src/audio/item.rs), i.e. a release date
/// still ahead, or a restriction for the account's catalogue that leaves its
/// country out. A track that's out still plays when one of its relinked
/// alternatives is in: Spotify plays that one instead, as its apps do.
pub fn unavailable(t: &pb::Track, m: &Market) -> Option<&'static str> {
    let own = blocked(t, m)?;
    if t.alternative.iter().any(|a| blocked(a, m).is_none()) {
        return None;
    }
    Some(own)
}

fn search_uri(text: &str) -> String {
    format!("spotify:search:{}", url::form_urlencoded::byte_serialize(text.trim().as_bytes()).collect::<String>())
}

/// A song's title as the releases of one recording share it: lowercase letters and digits,
/// without the notes that differ between releases ("(feat. …)", "- Remastered 2011",
/// "[Single Version]"). Notes that name another recording (a remix, a live take) stay.
pub fn core_title(t: &str) -> String {
    const RELEASE_NOTES: [&str; 16] =
        ["feat", "ft.", "with ", "remaster", "version", "mono", "stereo", "explicit", "clean", "single", "album", "bonus", "deluxe", "edition", "original mix", "radio edit"];
    let lower = t.to_lowercase();
    let about_release = |note: &str| RELEASE_NOTES.iter().any(|w| note.contains(w)) && !note.contains("remix") && !note.contains("live");
    let dashes = lower.replace(" – ", " - ").replace(" — ", " - ");
    let mut s = dashes.as_str();
    if let Some(i) = s.find(" - ")
        && about_release(&s[i..])
    {
        s = &s[..i];
    }
    // Bracketed notes: dropped when they are about the release.
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find(['(', '[']) {
        out.push_str(&rest[..open]);
        let close = rest[open..].find([')', ']']).map(|c| open + c + 1).unwrap_or(rest.len());
        let note = &rest[open..close];
        if !about_release(note) {
            out.push_str(note);
        }
        rest = &rest[close..];
    }
    out.push_str(rest);
    out.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Whether `c` is the recording `orig` is (on another release): 2 = the same ISRC (the
/// recording's own code), 1 = the same title, an artist in common and nearly the same
/// length (3 s), 0 = not.
pub fn same_recording(orig: &pb::Track, c: &pb::Track) -> u8 {
    let isrc = |t: &pb::Track| t.external_id.iter().find(|e| e.type_().eq_ignore_ascii_case("isrc")).map(|e| e.id().to_ascii_uppercase()).filter(|i| !i.is_empty());
    if let (Some(a), Some(b)) = (isrc(orig), isrc(c))
        && a == b
    {
        return 2;
    }
    let title = core_title(orig.name());
    let near = (orig.duration() - c.duration()).abs() <= 3000;
    let artist = orig.artist.iter().any(|a| c.artist.iter().any(|b| (!a.gid().is_empty() && a.gid() == b.gid()) || (!a.name().is_empty() && a.name().eq_ignore_ascii_case(b.name()))));
    u8::from(near && artist && !title.is_empty() && title == core_title(c.name()))
}

/// The ID `t` plays under here: its own, or a relinked version's; None when it doesn't.
fn playable_as(t: &pb::Track, m: &Market) -> Option<String> {
    if blocked(t, m).is_none() {
        return gid_uri("track", t.gid());
    }
    t.alternative.iter().find(|a| blocked(a, m).is_none()).and_then(|a| gid_uri("track", a.gid()))
}

fn blocked(t: &pb::Track, m: &Market) -> Option<&'static str> {
    if !t.availability.is_empty()
        && !t.availability.iter().any(|a| {
            let d = &a.start;
            (d.year(), d.month().max(1), d.day().max(1)) <= m.today
        })
    {
        return Some("isn't released yet");
    }
    let has = |codes: &str| codes.as_bytes().chunks(2).any(|c| c == m.country.as_bytes());
    // Which restrictions concern this account. Seen live (Nov 2026): most
    // name no catalogue at all, which means everyone (librespot only looks
    // at catalogue names, so it took every such song for available); some
    // use the older catalogue codes (AD = Free, SUBSCRIPTION = Premium).
    let ours = |r: &&pb::Restriction| {
        let code = if m.catalogue == "premium" { pb::restriction::Catalogue::SUBSCRIPTION } else { pb::restriction::Catalogue::AD };
        (r.catalogue_str.is_empty() && r.catalogue.is_empty())
            || r.catalogue_str.iter().any(|c| *c == m.catalogue)
            || r.catalogue.iter().any(|c| matches!(c.enum_value(), Ok(e) if e == code || e == pb::restriction::Catalogue::CATALOGUE_ALL))
    };
    for r in t.restriction.iter().filter(ours) {
        if r.has_countries_allowed() {
            return (!has(r.countries_allowed())).then_some("isn't available in your country");
        }
        if r.has_countries_forbidden() {
            return has(r.countries_forbidden()).then_some("isn't available in your country");
        }
    }
    None
}

fn track_json_in(t: &pb::Track, m: Option<&Market>) -> Value {
    let mut v = track_json(t);
    // Marks entities made with the availability rules (older stored ones
    // lack it and are fetched again).
    v["avail"] = json!(2);
    if let Some(why) = m.and_then(|m| unavailable(t, m)) {
        v["is_playable"] = json!(false);
        v["unplayable_reason"] = json!(why);
    }
    // The relinked versions Spotify plays in place of this one where it
    // isn't available: its players show (and report) their IDs.
    let alts: Vec<String> = t.alternative.iter().filter_map(|a| gid_uri("track", a.gid())).collect();
    if !alts.is_empty() {
        v["linked"] = json!(alts);
    }
    v
}

fn track_json(t: &pb::Track) -> Value {
    let uri = gid_uri("track", t.gid()).unwrap_or_default();
    json!({
        "id": uri.rsplit(':').next(),
        "uri": uri,
        "name": t.name(),
        "duration_ms": t.duration().max(0),
        "explicit": t.explicit(),
        "track_number": t.number(),
        "disc_number": t.disc_number(),
        "artists": t.artist.iter().filter_map(artist_ref).collect::<Vec<_>>(),
        "album": album_json(&t.album),
    })
}

fn artist_json(a: &pb::Artist) -> Value {
    let uri = gid_uri("artist", a.gid()).unwrap_or_default();
    let imgs = if a.portrait_group.image.is_empty() { images(&a.portrait) } else { images(&a.portrait_group.image) };
    json!({
        "id": uri.rsplit(':').next(),
        "uri": uri,
        "name": a.name(),
        "images": imgs,
        "genres": [],
    })
}

/// The two collection2 messages Liquify needs (not compiled into
/// librespot-protocol), encoded by hand.
mod proto {
    fn varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    fn string(out: &mut Vec<u8>, field: u64, s: &str) {
        if s.is_empty() {
            return;
        }
        varint(out, (field << 3) | 2);
        varint(out, s.len() as u64);
        out.extend_from_slice(s.as_bytes());
    }

    /// `WriteRequest { username = 1; set = 2; repeated CollectionItem items = 3;
    /// client_update_id = 4 }` with one `CollectionItem { uri = 1; added_at = 2;
    /// is_removed = 3 }`.
    pub fn write_request(user: &str, set: &str, uri: &str, removed: bool, added_at: i64, update_id: &str) -> Vec<u8> {
        let mut item = vec![];
        string(&mut item, 1, uri);
        varint(&mut item, 2 << 3);
        varint(&mut item, added_at.max(0) as u64);
        if removed {
            varint(&mut item, 3 << 3);
            varint(&mut item, 1);
        }
        let mut o = vec![];
        string(&mut o, 1, user);
        string(&mut o, 2, set);
        varint(&mut o, (3 << 3) | 2);
        varint(&mut o, item.len() as u64);
        o.extend_from_slice(&item);
        string(&mut o, 4, update_id);
        o
    }

    /// `PageRequest { username = 1; set = 2; pagination_token = 3; limit = 4 }`
    pub fn page_request(user: &str, set: &str, token: &str, limit: u64) -> Vec<u8> {
        let mut o = vec![];
        string(&mut o, 1, user);
        string(&mut o, 2, set);
        string(&mut o, 3, token);
        varint(&mut o, 4 << 3);
        varint(&mut o, limit);
        o
    }

    fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let x = *b.get(*i)?;
            *i += 1;
            v |= u64::from(x & 0x7f) << shift;
            if x < 0x80 {
                return Some(v);
            }
        }
        None
    }

    /// Length-delimited fields as (number, bytes); other wire types skipped.
    fn fields(b: &[u8]) -> Vec<(u64, &[u8])> {
        let mut out = vec![];
        let mut i = 0;
        while i < b.len() {
            let Some(key) = read_varint(b, &mut i) else { break };
            match key & 7 {
                0 => {
                    if read_varint(b, &mut i).is_none() {
                        break;
                    }
                }
                1 => i += 8,
                2 => {
                    let Some(n) = read_varint(b, &mut i) else { break };
                    let end = i.saturating_add(n as usize);
                    if end > b.len() {
                        break;
                    }
                    out.push((key >> 3, &b[i..end]));
                    i = end;
                }
                5 => i += 4,
                _ => break,
            }
        }
        out
    }

    fn removed(item: &[u8]) -> bool {
        // CollectionItem.is_removed = 3 (varint)
        let mut i = 0;
        while i < item.len() {
            let Some(key) = read_varint(item, &mut i) else { return false };
            match key & 7 {
                0 => {
                    let Some(v) = read_varint(item, &mut i) else { return false };
                    if key >> 3 == 3 {
                        return v != 0;
                    }
                }
                2 => {
                    let Some(n) = read_varint(item, &mut i) else { return false };
                    i += n as usize;
                }
                1 => i += 8,
                5 => i += 4,
                _ => return false,
            }
        }
        false
    }

    /// (uri, added_at) of every live item in a page.
    pub fn page_items(b: &[u8]) -> Vec<(String, i64)> {
        let mut out = vec![];
        for (f, v) in fields(b) {
            if f != 1 || removed(v) {
                continue;
            }
            let uri = fields(v).into_iter().find(|(n, _)| *n == 1).map(|(_, u)| String::from_utf8_lossy(u).into_owned()).unwrap_or_default();
            out.push((uri, added_at(v)));
        }
        out
    }

    fn added_at(item: &[u8]) -> i64 {
        let mut i = 0;
        while i < item.len() {
            let Some(key) = read_varint(item, &mut i) else { break };
            match key & 7 {
                0 => {
                    let Some(v) = read_varint(item, &mut i) else { break };
                    if key >> 3 == 2 {
                        return v as i64;
                    }
                }
                2 => {
                    let Some(n) = read_varint(item, &mut i) else { break };
                    i += n as usize;
                }
                1 => i += 8,
                5 => i += 4,
                _ => break,
            }
        }
        0
    }

    /// `PageResponse { repeated CollectionItem items = 1; next_page_token = 2 }`
    /// → (item URIs, next token).
    pub fn page_response(b: &[u8]) -> (Vec<String>, String) {
        let mut uris = vec![];
        let mut next = String::new();
        for (f, v) in fields(b) {
            match f {
                1 if !removed(v) => {
                    if let Some((_, u)) = fields(v).into_iter().find(|(n, _)| *n == 1) {
                        uris.push(String::from_utf8_lossy(u).into_owned());
                    }
                }
                2 => next = String::from_utf8_lossy(v).into_owned(),
                _ => {}
            }
        }
        (uris, next)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn write_request_holds_one_item() {
            // A like: user, set, the item (uri, added_at, not removed), the update id.
            let w = write_request("u", "collection", "spotify:track:x", false, 1_700_000_000, "id1");
            let f = fields(&w);
            assert_eq!(f.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [1, 2, 3, 4]);
            assert_eq!((f[0].1, f[1].1, f[3].1), (&b"u"[..], &b"collection"[..], &b"id1"[..]));
            // Read back as a page item: the same uri and time, live.
            let mut page = vec![];
            varint(&mut page, (1 << 3) | 2);
            varint(&mut page, f[2].1.len() as u64);
            page.extend_from_slice(f[2].1);
            assert_eq!(page_items(&page), [("spotify:track:x".to_string(), 1_700_000_000)]);
            // An unlike: the item says removed.
            let w = write_request("u", "collection", "spotify:track:x", true, 1, "id2");
            assert!(removed(fields(&w)[2].1));
        }

        #[test]
        fn roundtrip() {
            let req = page_request("u", "collection", "", 50);
            assert_eq!(req, [10, 1, b'u', 18, 10, b'c', b'o', b'l', b'l', b'e', b'c', b't', b'i', b'o', b'n', 32, 50]);
            // items: {uri "a"}, {uri "b", is_removed true}; next "t"
            let mut resp = vec![];
            for (u, rm) in [("a", false), ("b", true)] {
                let mut item = vec![];
                string(&mut item, 1, u);
                if rm {
                    item.extend([24, 1]);
                }
                varint(&mut resp, 10);
                varint(&mut resp, item.len() as u64);
                resp.extend(item);
            }
            string(&mut resp, 2, "t");
            assert_eq!(page_response(&resp), (vec!["a".to_string()], "t".to_string()));
            assert_eq!(page_response(&[0xff]), (vec![], String::new()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clearly_quicker_region_goes_first() {
        let named: Vec<String> = ["gae2-spclient.spotify.com", "guc3-spclient.spotify.com", "gew4-spclient.spotify.com"].map(String::from).into();
        let ms = |t: [u64; 3]| t.map(Duration::from_millis);
        assert_eq!(quickest(&named, &ms([420, 270, 180])), "gew4");
        assert_eq!(quickest(&named, &ms([240, 270, 180])), "", "not worth leaving Spotify's own choice");
        assert_eq!(quickest(&[], &[]), "");
        // One that didn't answer.
        assert_eq!(quickest(&named, &[Duration::MAX, Duration::MAX, Duration::from_millis(180)]), "gew4");
        assert_eq!(quickest(&named, &[Duration::MAX; 3]), "");
    }

    #[test]
    fn release_notes_are_left_out_of_a_songs_title() {
        assert_eq!(core_title("See You Again (feat. Kali Uchis)"), "seeyouagain");
        assert_eq!(core_title("Heroes - 2017 Remaster"), "heroes");
        assert_eq!(core_title("Cupid – Twin Ver. (FIFTY FIFTY) – Sped Up Version"), core_title("Cupid – Twin Ver. (FIFTY FIFTY) - Sped Up Version"));
        assert_eq!(core_title("Blue Hair [Single Version]"), "bluehair");
        // Another recording isn't the same song.
        assert_ne!(core_title("Automatic Driver - Tyler, The Creator Remix"), core_title("Automatic Driver"));
        assert_ne!(core_title("Creep (Live)"), core_title("Creep"));
        assert_eq!(core_title("Amnesty (I)"), "amnestyi");
        assert_eq!(search_uri("AC/DC & Co é "), "spotify:search:AC%2FDC+%26+Co+%C3%A9");
    }

    #[test]
    fn another_release_counts_only_for_the_same_recording() {
        let track = |name: &str, ms: i32, artist: &[u8], isrc: &str| {
            let mut t = pb::Track::new();
            t.set_name(name.into());
            t.set_duration(ms);
            let mut a = pb::Artist::new();
            a.set_gid(artist.to_vec());
            t.artist.push(a);
            if !isrc.is_empty() {
                let mut e = pb::ExternalId::new();
                e.set_type("isrc".into());
                e.set_id(isrc.into());
                t.external_id.push(e);
            }
            t
        };
        let orig = track("See You Again (feat. Kali Uchis)", 180_386, b"tyler", "USQX91701275");
        assert_eq!(same_recording(&orig, &track("Anything", 1, b"x", "usqx91701275")), 2, "same ISRC");
        assert_eq!(same_recording(&orig, &track("See You Again", 181_000, b"tyler", "")), 1, "same title, artist, length");
        assert_eq!(same_recording(&orig, &track("See You Again", 200_000, b"tyler", "")), 0, "another length");
        assert_eq!(same_recording(&orig, &track("See You Again", 180_386, b"other", "")), 0, "another artist");
    }

    /// A playlist fixture: `n` rows where every 7th row repeats an earlier
    /// song, every 11th is a song Spotify has no data for, every 13th a
    /// local file, and every 5th song has no artwork.
    fn fixture(n: usize) -> (Vec<String>, HashMap<String, Value>) {
        let mut uris: Vec<String> = vec![];
        let mut meta = HashMap::new();
        for i in 0..n {
            let uri = if i % 7 == 6 {
                uris[i / 2].clone() // duplicate of an earlier row
            } else if i % 11 == 10 {
                format!("spotify:track:gone{i:05}")
            } else if i % 13 == 12 {
                format!("spotify:local:Artist+{i}:Album:Title+{i}:{}", 100 + i)
            } else {
                let u = format!("spotify:track:t{i:05}");
                let images = if i % 5 == 0 { json!([]) } else { json!([{"url": format!("https://i.scdn.co/image/{i}"), "width": 640}]) };
                meta.insert(u.clone(), json!({"uri": u, "name": format!("Song {i}"), "album": {"images": images}}));
                u
            };
            uris.push(uri);
        }
        (uris, meta)
    }

    #[test]
    fn playlist_rows_keep_exact_order_duplicates_and_gaps() {
        for n in [10, 100, 256, 500, 1000] {
            let (uris, meta) = fixture(n);
            let rows = rows_from(&uris, 0, usize::MAX, |u| meta.get(u));
            assert_eq!(rows.len(), n, "every row kept ({n})");
            for (i, r) in rows.iter().enumerate() {
                assert_eq!(r["position"], i, "row {i} is position {i} ({n})");
                assert_eq!(r["item"]["uri"], uris[i].as_str(), "row {i} is Spotify's item {i} ({n})");
            }
            // Duplicates stay duplicated, at their own positions.
            let dups = uris.len() - uris.iter().collect::<HashSet<_>>().len();
            assert!(dups > 0 || n < 7);
            // Unavailable and local rows are present and unplayable.
            if n > 12 {
                assert_eq!(rows[10]["item"]["is_playable"], false);
                assert_eq!(rows[10]["item"]["name"], "Unavailable song");
                assert_eq!(rows[12]["item"]["is_local"], true);
                assert_eq!(rows[12]["item"]["name"], "Title 12");
            }
            // Reading in pages (any size) gives exactly the same rows.
            for page in [1, 50, 100, 333] {
                let mut joined = vec![];
                let mut off = 0;
                while off < n {
                    joined.extend(rows_from(&uris, off, page, |u| meta.get(u)));
                    off += page;
                }
                assert_eq!(joined, rows, "paged by {page} ({n})");
            }
        }
        assert!(rows_from(&["a".into()], 5, 10, |_| None).is_empty());
    }

    #[tokio::test]
    async fn pages_join_in_order_and_only_from_one_revision() {
        let (uris, _) = fixture(1000);
        let all = uris.clone();
        // Spotify sends 100 first, then pages of up to 300 from `from`.
        let fetch = |from: usize| {
            let all = all.clone();
            async move { Ok((b"r1".to_vec(), all[from..(from + 300).min(all.len())].to_vec())) }
        };
        let got = assemble_pages(b"r1", uris[..100].to_vec(), 1000, fetch).await.unwrap();
        assert_eq!(got, uris);
        // Delayed pages can't reorder anything: each page is appended at
        // the position it was asked for, and its revision is checked.
        let changed = |from: usize| {
            let all = all.clone();
            async move { Ok((if from >= 400 { b"r2".to_vec() } else { b"r1".to_vec() }, all[from..(from + 300).min(all.len())].to_vec())) }
        };
        let e = assemble_pages(b"r1", uris[..100].to_vec(), 1000, changed).await.unwrap_err();
        assert!(e.to_string().contains(REVISION_CHANGED));
        // A short list from Spotify ends the read instead of looping.
        let empty = |_from: usize| async move { Ok((b"r1".to_vec(), vec![])) };
        assert_eq!(assemble_pages(b"r1", uris[..100].to_vec(), 1000, empty).await.unwrap().len(), 100);
    }

    #[test]
    fn liked_songs_are_newest_first_and_stable() {
        // Spotify's collection service order (shuffled), as seen live.
        let raw = vec![("spotify:track:b".to_string(), 200), ("spotify:album:x".into(), 300), ("spotify:track:a".into(), 100), ("spotify:track:c".into(), 400), ("spotify:track:d".into(), 200)];
        let c = Collection::from_sets(raw, vec![("spotify:artist:1".into(), 1), ("spotify:artist:2".into(), 2)]);
        assert_eq!(c.tracks, ["spotify:track:c", "spotify:track:b", "spotify:track:d", "spotify:track:a"]);
        assert_eq!(c.albums, ["spotify:album:x"]);
        assert_eq!(c.artists, ["spotify:artist:2", "spotify:artist:1"]);
    }

    #[test]
    fn local_files_and_offsets() {
        let v = placeholder("spotify:local:The+Band:Some+Album:A+Song%21:215");
        assert_eq!(v["name"], "A Song!");
        assert_eq!(v["artists"][0]["name"], "The Band");
        assert_eq!(v["album"]["name"], "Some Album");
        assert_eq!(v["duration_ms"], 215_000);
        assert_eq!(placeholder("spotify:episode:e")["name"], "Podcast episode");
        let list = json!({"items": [1, 2, 3, 4], "next": "x"});
        assert_eq!(from_offset(list.clone(), 0), list);
        assert_eq!(from_offset(list, 3), json!({"items": [4], "next": null}));
        assert_eq!(from_offset(json!({"artists": {"items": [1, 2]}}), 1), json!({"artists": {"items": [2], "next": null}}));
    }

    #[test]
    fn paths_and_ids() {
        let (p, q) = split_rel("/me/tracks?offset=50&limit=50");
        assert_eq!(p, "/me/tracks");
        assert_eq!(q, vec![("offset".into(), "50".into()), ("limit".into(), "50".into())]);
        let gid = SpotifyId::from_base62("4uLU6hMCjMI75M1A2tKUQC").unwrap();
        let raw = u128::to_be_bytes(gid.id);
        assert_eq!(gid_uri("track", &raw).as_deref(), Some("spotify:track:4uLU6hMCjMI75M1A2tKUQC"));
        assert_eq!(hex(&[0, 255, 16]), "00ff10");
    }

    #[test]
    fn mosaic_needs_four_covers() {
        let t = |id: &str| json!({"album": {"images": [{"url": format!("https://i.scdn.co/image/{id}"), "width": 640}]}});
        assert_eq!(mosaic_of(&[]), json!([]));
        assert_eq!(mosaic_of(&[t("a"), t("a")])[0]["url"], "https://i.scdn.co/image/a");
        assert_eq!(mosaic_of(&[t("a"), t("b"), t("a"), t("c"), t("d")])[0]["url"], "https://mosaic.scdn.co/640/abcd");
    }

    #[test]
    fn dates() {
        let mut d = pb::Date::new();
        assert_eq!(release_date(&d), "");
        d.set_year(1999);
        assert_eq!(release_date(&d), "1999");
        d.set_month(3);
        d.set_day(7);
        assert_eq!(release_date(&d), "1999-03-07");
    }

    /// A connection that's dead without a word (a phone slept, the network changed): what's
    /// asked on it is asked again on a new one, and a change to a list isn't made twice.
    #[tokio::test]
    async fn a_dead_connection_doesnt_hold_a_request_up() {
        crate::install_crypto_provider();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let asked = Arc::new(AtomicU64::new(0));
        let n = asked.clone();
        tokio::spawn(async move {
            let mut dead = vec![];
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 2048]).await;
                // (The first connection never answers.)
                if n.fetch_add(1, Ordering::Relaxed) > 0 {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok").await;
                }
                dead.push(s);
            }
        });
        let http = librespot_core::http_client::HttpClient::new(None);
        let ask = |m: Method, path: &str| http.request_body(tokio_tungstenite::tungstenite::http::Request::builder().method(m).uri(format!("http://{at}{path}")).body(Default::default()).unwrap());
        let t0 = Instant::now();
        assert_eq!(&ask(Method::GET, "/x").await.unwrap()[..], b"ok");
        assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        asked.store(0, Ordering::Relaxed);
        let _ = tokio::time::timeout(Duration::from_secs(4), ask(Method::POST, "/playlist/v2/playlist/x/changes")).await;
        assert_eq!(asked.load(Ordering::Relaxed), 1);
    }
}
