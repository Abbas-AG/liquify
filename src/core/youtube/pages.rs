//! YouTube Music's pages: Home, search, albums, playlists, artists, the library, radio and lyrics.

use super::*;

impl YouTube {
    /// The listener's library: "playlists" (Liked Music first), "albums" or "artists".
    pub async fn library(&self, tab: &str) -> Result<Vec<Card>> {
        if self.account().is_none() {
            bail!("Not signed in to YouTube Music");
        }
        let ids: &[&str] = match tab {
            "albums" => &["FEmusic_liked_albums"],
            // (The ones subscribed to, then the ones of saved songs.)
            "artists" => &["FEmusic_library_corpus_artists", "FEmusic_library_corpus_track_artists"],
            _ => &["FEmusic_liked_playlists"],
        };
        let lists = futures_util::future::join_all(ids.iter().map(|id| self.library_list(id))).await;
        let mut out: Vec<Card> = vec![];
        let mut failed = None;
        for l in lists {
            match l {
                Ok(l) => out.extend(l.into_iter().filter(|c| c.kind != CardKind::Track)),
                Err(e) => failed = Some(e),
            }
        }
        if let Some(e) = failed.filter(|_| out.is_empty()) {
            return Err(e);
        }
        let mut seen = std::collections::HashSet::new();
        // (Episodes for Later is podcasts'.)
        out.retain(|c| !c.uri.ends_with(":VLSE") && seen.insert(c.uri.clone()));
        Ok(out)
    }

    /// Every card of one of the library's lists, page by page.
    pub(super) async fn library_list(&self, id: &str) -> Result<Vec<Card>> {
        let v = self.browse(id).await?;
        // Signed out meanwhile, YouTube Music shows a page that asks to sign in.
        if !logged_in(&v) {
            bail!(SESSION_ENDED);
        }
        let mut out: Vec<Card> = items(&v["contents"]).into_iter().filter_map(Item::card).collect();
        let mut token = continuation(&v["contents"]);
        for _ in 0..20 {
            let Some(t) = token.take() else { break };
            let Ok(v) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            let got: Vec<Card> = items(&v).into_iter().filter_map(Item::card).collect();
            if got.is_empty() {
                break;
            }
            out.extend(got);
            token = continuation(&v);
        }
        Ok(out)
    }

    /// The account's liked songs, newest first: all of them (up to ~5000), or an error. A
    /// list cut short would read as songs no longer liked.
    pub async fn liked(&self) -> Result<Vec<Track>> {
        let v = self.browse(browse_id(LIKED_MUSIC)).await?;
        if !logged_in(&v) {
            bail!(SESSION_ENDED);
        }
        let shelf = &v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"];
        let mut out: Vec<Track> = rows_in(shelf).into_iter().filter_map(Item::track).collect();
        let mut token = continuation(shelf);
        for _ in 0..50 {
            let Some(t) = token.take() else { break };
            let more = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await?;
            let got: Vec<Track> = rows_in(&more).into_iter().filter_map(Item::track).collect();
            if got.is_empty() {
                break;
            }
            out.extend(got);
            token = continuation(&more);
        }
        Ok(out)
    }

    /// Likes a song on the account, or takes the like back.
    pub async fn like(&self, video_id: &str, on: bool) -> Result<()> {
        self.call(&WEB_REMIX, if on { "like/like" } else { "like/removelike" }, json!({"target": {"videoId": video_id}})).await?;
        self.0.pages.lock().remove(LIKED_MUSIC);
        Ok(())
    }

    /// The account's own playlists, for a song to go into.
    pub async fn own_playlists(&self, video_id: &str) -> Result<Vec<Card>> {
        let v = self.call(&WEB_REMIX, "playlist/get_add_to_playlist", json!({"videoIds": [video_id], "excludeWatchLater": true})).await?;
        if !logged_in(&v) {
            bail!(SESSION_ENDED);
        }
        Ok(addable(&v))
    }

    /// Puts a song into one of the account's playlists. False: it's in there already.
    pub async fn add_to_playlist(&self, uri: &str, video_id: &str) -> Result<bool> {
        let list = browse_id(uri);
        let action = json!({"action": "ACTION_ADD_VIDEO", "addedVideoId": video_id, "dedupeOption": "DEDUPE_OPTION_CHECK"});
        let new = added(&self.call(&WEB_REMIX, "browse/edit_playlist", json!({"playlistId": list, "actions": [action]})).await?)?;
        // (Read anew when it's opened.)
        self.0.pages.lock().retain(|k, _| !same_list(k, uri));
        Ok(new)
    }

    /// A new playlist on the account, only for its owner to see, with a song in it.
    pub async fn create_playlist(&self, title: &str, video_id: &str) -> Result<()> {
        let v = self.call(&WEB_REMIX, "playlist/create", json!({"title": title, "privacyStatus": "PRIVATE", "videoIds": [video_id]})).await?;
        if v["playlistId"].as_str().is_none() {
            bail!("YouTube Music didn't make the playlist");
        }
        Ok(())
    }

    /// An album, playlist or artist page: from the last minutes' pages, or read now.
    /// SoundCloud's search, or what a link of its leads to.
    pub async fn search_soundcloud(&self, q: &str) -> Result<SearchResults> {
        if soundcloud::is_link(q) { soundcloud::link(&self.0.http, q).await } else { soundcloud::search(&self.0.http, q).await }
    }

    pub async fn home_soundcloud(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        soundcloud::home(&self.0.http, seed).await
    }

    pub(super) async fn page(&self, uri: &str) -> Result<Page> {
        if let Some((at, p)) = self.0.pages.lock().get(uri)
            && at.elapsed() < PAGE_FRESH
        {
            return Ok(p.clone());
        }
        let (sc, http) = (soundcloud::is_soundcloud(uri), &self.0.http);
        let p = match uri.split(':').nth(1) {
            Some("artist") if sc => soundcloud::artist(http, uri).await?,
            _ if sc => soundcloud::playlist(http, uri).await.map(|(h, t)| (h, t, vec![]))?,
            Some("artist") => self.artist_now(uri).await?,
            Some("playlist") => self.playlist_now(uri, 9).await.map(|(h, t)| (h, t, vec![]))?,
            _ => self.album_now(uri).await.map(|(h, t)| (h, t, vec![]))?,
        };
        let mut pages = self.0.pages.lock();
        pages.retain(|_, (at, _)| at.elapsed() < PAGE_FRESH);
        pages.insert(uri.to_string(), (std::time::Instant::now(), p.clone()));
        Ok(p)
    }

    pub async fn album(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        self.page(uri).await.map(|(h, t, _)| (h, t))
    }

    pub async fn playlist(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        self.page(uri).await.map(|(h, t, _)| (h, t))
    }

    /// Header, popular songs and the discography.
    pub async fn artist(&self, uri: &str) -> Result<Page> {
        self.page(uri).await
    }

    /// Songs first (the song search), then the top result, artists, albums and playlists
    /// (the mixed search), both asked at once.
    pub async fn search(&self, q: &str) -> Result<SearchResults> {
        self.search_as(q, true).await
    }

    /// Without `albums`: only its songs count (a match for one), a request less.
    pub(super) async fn search_as(&self, q: &str, albums: bool) -> Result<SearchResults> {
        let key = format!("{}{}", if albums { "" } else { "songs:" }, q.trim().to_lowercase());
        if let Some((at, r)) = self.0.searches.lock().get(&key)
            && at.elapsed() < Duration::from_secs(300)
        {
            return Ok(r.clone());
        }
        let r = self.search_now(q, true, albums).await?;
        let mut searches = self.0.searches.lock();
        searches.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
        searches.insert(key, (std::time::Instant::now(), r.clone()));
        Ok(r)
    }

    pub(super) async fn search_now(&self, q: &str, with_songs: bool, with_albums: bool) -> Result<SearchResults> {
        let (songs, albums, all) = tokio::join!(
            async { if with_songs { self.call(&WEB_REMIX, "search", json!({"query": q, "params": FILTER_SONGS})).await } else { Ok(Value::Null) } },
            async { if with_albums { self.call(&WEB_REMIX, "search", json!({"query": q, "params": FILTER_ALBUMS})).await } else { Ok(Value::Null) } },
            self.call(&WEB_REMIX, "search", json!({"query": q})),
        );
        let all = all?;
        let mut out = SearchResults::default();
        let mut seen = std::collections::HashSet::new();
        let mut top_tracks = vec![];
        for item in items(&all) {
            match item {
                Item::Track(t) => top_tracks.push(t),
                Item::Card(c) => match c.kind {
                    CardKind::Artist => out.artists.push(c),
                    CardKind::Album => out.albums.push(c),
                    CardKind::Playlist => out.playlists.push(c),
                    _ => {}
                },
            }
        }
        // (The mixed search has only a few albums.)
        for item in albums.map(|v| items(&v)).unwrap_or_default() {
            if let Item::Card(c) = item
                && c.kind == CardKind::Album
                && !out.albums.iter().any(|a| a.id == c.id)
            {
                out.albums.push(c);
            }
        }
        let songs: Vec<Track> = songs.map(|v| items(&v).into_iter().filter_map(Item::track).collect()).unwrap_or_default();
        // A song as the top result leads, then the song search, then the mix's others (videos).
        let top = find(&all, "musicCardShelfRenderer").and_then(top_result);
        let lead = match top {
            Some(Item::Card(c)) => {
                out.top = Some(c);
                None
            }
            Some(Item::Track(t)) => Some(t),
            None => None,
        };
        for t in lead.into_iter().chain(songs).chain(top_tracks) {
            if seen.insert(t.uri.clone()) {
                out.tracks.push(t);
            }
        }
        out.tracks.truncate(20);
        Ok(out)
    }

    /// Home: radio from the song played last (when there is one), YouTube Music's own
    /// shelves, new releases and the top artists, asked at once. Kept on disk: the next
    /// start shows it at once (see [`home_saved`]).
    /// (title, style, cards, rows); style as Home's sections ("rows", "cards", "artists").
    pub async fn home(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        let home = self.home_now(seed).await?;
        if let Ok(b) = serde_json::to_vec(&home) {
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(dir().join("home.json"), b);
        }
        Ok(home)
    }

    pub(super) async fn home_now(&self, seed: Option<Track>) -> Result<Vec<Shelf>> {
        let radio = async {
            let seed = seed?;
            let id = match video_id(&seed.uri) {
                Some(id) => id.to_string(),
                None => video_id(&self.find_song(&seed).await.ok()??.uri)?.to_string(),
            };
            let mut r = self.radio(&id).await.ok()?;
            r.retain(|t| t.uri != seed.uri && video_id(&t.uri) != Some(&id));
            r.truncate(12);
            Some((format!("Because you played {}", seed.title), r))
        };
        let (radio, home, explore, charts) = tokio::join!(radio, self.browse("FEmusic_home"), self.browse("FEmusic_explore"), self.browse("FEmusic_charts"));
        let mut out = vec![];
        if let Some((title, rows)) = radio.filter(|r| !r.1.is_empty()) {
            out.push((title, "rows".into(), vec![], rows));
        }
        let home = home?;
        let mut shelves = shelves_of(&home);
        // Signed in, Home goes on with the listener's own shelves (mixes, listen again).
        let mut token = if self.account().is_some() { continuation(&home["contents"]) } else { None };
        for _ in 0..2 {
            let Some(t) = token.take() else { break };
            let Ok(v) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            shelves.extend(shelves_of(&v));
            token = continuation(&v);
        }
        if let Ok(e) = &explore {
            shelves.extend(shelves_of(e).into_iter().filter(|s| s.0.starts_with("New albums")));
        }
        if let Ok(c) = &charts {
            shelves.extend(shelves_of(c).into_iter().filter(|s| s.0.contains("artists")));
        }
        for (title, cards, rows) in shelves {
            if !rows.is_empty() {
                out.push((title, "rows".into(), vec![], rows.into_iter().take(12).collect()));
            } else if !cards.is_empty() {
                let style = if cards.iter().all(|c| c.kind == CardKind::Artist) { "artists" } else { "cards" };
                out.push((title, style.into(), cards, vec![]));
            }
        }
        Ok(out)
    }

    pub(super) async fn album_now(&self, uri: &str) -> Result<(Header, Vec<Track>)> {
        let v = self.browse(browse_id(uri)).await?;
        let h = find(&v, "musicResponsiveHeaderRenderer").ok_or_else(|| anyhow!("YouTube Music has no album here"))?;
        let artists = credits(runs(&h["straplineTextOne"])).artists;
        let art = thumb(&h["thumbnail"]);
        let title = text(&h["title"]);
        let mut rows: Vec<Track> = rows_in(&v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"]).into_iter().filter_map(Item::track).collect();
        for (i, t) in rows.iter_mut().enumerate() {
            if t.artists.is_empty() {
                t.artists = artists.clone();
            }
            t.album = title.clone();
            t.album_id = uri.to_string();
            t.album_uri = uri.to_string();
            t.number = t.number.or(Some(i as u32 + 1));
            if t.art.is_none() {
                t.art = art.clone();
            }
        }
        let year = runs(&h["subtitle"]).iter().filter_map(|r| r["text"].as_str()).find(|s| s.len() == 4 && s.parse::<u32>().is_ok()).unwrap_or("").to_string();
        let kind = runs(&h["subtitle"]).first().and_then(|r| r["text"].as_str()).unwrap_or("Album").to_string();
        Ok((
            Header {
                kind,
                title,
                subtitle: artists.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(", "),
                meta: meta(&year, &rows),
                art,
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            rows,
        ))
    }

    /// A playlist, with up to `more` pages after the first (~100 songs each).
    pub(super) async fn playlist_now(&self, uri: &str, more: usize) -> Result<(Header, Vec<Track>)> {
        let id = browse_id(uri);
        let id = if id.starts_with("VL") { id.to_string() } else { format!("VL{id}") };
        let v = self.browse(&id).await?;
        let h = find(&v, "musicResponsiveHeaderRenderer").or_else(|| find(&v, "musicDetailHeaderRenderer"));
        let shelf = &v["contents"]["twoColumnBrowseResultsRenderer"]["secondaryContents"];
        let mut rows: Vec<Track> = rows_in(shelf).into_iter().filter_map(Item::track).collect();
        // Long playlists come in pages of ~100.
        let mut token = continuation(shelf);
        let mut pages = 0;
        while let Some(t) = token.take()
            && pages < more
        {
            pages += 1;
            let Ok(more) = self.call(&WEB_REMIX, "browse", json!({"continuation": t})).await else { break };
            let got: Vec<Track> = rows_in(&more).into_iter().filter_map(Item::track).collect();
            if got.is_empty() {
                break;
            }
            rows.extend(got);
            token = continuation(&more);
        }
        let (title, by, art) = match h {
            Some(h) => (text(&h["title"]), text(&h["straplineTextOne"]), thumb(&h["thumbnail"])),
            None => (String::new(), String::new(), Art::None),
        };
        Ok((
            Header {
                kind: "Playlist".into(),
                title,
                subtitle: if by.is_empty() { "YouTube Music".into() } else { by },
                meta: meta("", &rows),
                art: if art.is_none() { rows.first().map(|t| t.art.clone()).unwrap_or_default() } else { art },
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            rows,
        ))
    }

    pub(super) async fn artist_now(&self, uri: &str) -> Result<Page> {
        let v = self.browse(browse_id(uri)).await?;
        let h = &v["header"];
        let h = if h["musicImmersiveHeaderRenderer"].is_object() { &h["musicImmersiveHeaderRenderer"] } else { &h["musicVisualHeaderRenderer"] };
        let mut top: Vec<Track> = vec![];
        let mut all_songs = None;
        let mut cards = vec![];
        for s in v["contents"]["singleColumnBrowseResultsRenderer"]["tabs"][0]["tabRenderer"]["content"]["sectionListRenderer"]["contents"].as_array().into_iter().flatten() {
            if let Some(shelf) = s.get("musicShelfRenderer") {
                top = rows_in(shelf).into_iter().filter_map(Item::track).collect();
                all_songs = shelf["bottomEndpoint"]["browseEndpoint"]["browseId"].as_str().map(str::to_string);
            } else if let Some(c) = s.get("musicCarouselShelfRenderer") {
                let title = text(&c["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]);
                if title.starts_with("Albums") || title.starts_with("Singles") || title == "EPs" {
                    cards.extend(items(c).into_iter().filter_map(Item::card).filter(|c| c.kind == CardKind::Album));
                }
            }
        }
        // The popular songs on the page are five; their playlist has the rest.
        if let Some(id) = all_songs
            && let Ok(Ok((_, more))) = tokio::time::timeout(Duration::from_secs(4), self.playlist_now(&format!("ytmusic:playlist:{id}"), 0)).await
            && more.len() > top.len()
        {
            top = more.into_iter().take(50).collect();
        }
        let listeners = text(&h["monthlyListenerCount"]);
        let subs = text(&h["subscriptionButton"]["subscribeButtonRenderer"]["subscriberCountText"]);
        Ok((
            Header {
                kind: "Artist".into(),
                title: text(&h["title"]),
                subtitle: "YouTube Music".into(),
                meta: if !listeners.is_empty() { listeners } else if !subs.is_empty() { format!("{subs} subscribers") } else { String::new() },
                art: thumb(&h["thumbnail"]),
                uri: uri.to_string(),
                own: false,
                snapshot: String::new(),
            },
            top,
            cards,
        ))
    }

    /// YouTube Music's radio from a song (its "Up next"), the song itself first.
    pub async fn radio(&self, video_id: &str) -> Result<Vec<Track>> {
        if soundcloud::number(video_id).is_some() {
            return soundcloud::radio(&self.0.http, video_id).await;
        }
        let v = self
            .call(&WEB_REMIX, "next", json!({"videoId": video_id, "playlistId": format!("RDAMVM{video_id}"), "isAudioOnly": true, "enablePersistentPlaylistPanel": true, "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"}))
            .await?;
        let mut out = vec![];
        find_all(&v, "playlistPanelVideoRenderer", &mut out);
        Ok(out.into_iter().filter_map(panel_track).collect())
    }

    /// A song's lyrics as YouTube Music shows them (Musixmatch's, mostly): timed when it
    /// has them (as LRC), else plain. None when it has none.
    pub async fn lyrics(&self, video_id: &str) -> Result<Option<crate::core::lyrics::Lyrics>> {
        if soundcloud::number(video_id).is_some() {
            return Ok(None);
        }
        let next = self.call(&WEB_REMIX, "next", json!({"videoId": video_id, "isAudioOnly": true})).await?;
        let mut tabs = vec![];
        find_all(&next, "tabRenderer", &mut tabs);
        let Some(id) = tabs.iter().filter_map(|t| t["endpoint"]["browseEndpoint"]["browseId"].as_str()).find(|b| b.starts_with("MPLY")).map(str::to_string) else {
            return Ok(None);
        };
        let timed = self.call(&IOS_MUSIC, "browse", json!({"browseId": id})).await.ok();
        let source = |v: &Value| find(v, "footer").map(text).map(|f| f.trim_start_matches("Source: ").to_string()).filter(|s| !s.is_empty());
        if let Some(lrc) = timed.as_ref().and_then(|v| find(v, "timedLyricsData")).and_then(timed_lrc) {
            let by = timed.as_ref().and_then(source).unwrap_or_else(|| "YouTube Music".into());
            return Ok(Some(crate::core::lyrics::Lyrics { found: true, synced: Some(lrc), source: by, ..Default::default() }));
        }
        let plain = self.browse(&id).await?;
        let Some(d) = find(&plain, "musicDescriptionShelfRenderer") else { return Ok(None) };
        let words = text(&d["description"]);
        Ok((!words.trim().is_empty()).then(|| crate::core::lyrics::Lyrics { found: true, plain: Some(words), source: source(d).unwrap_or_else(|| "YouTube Music".into()), ..Default::default() }))
    }

    /// The tracks a card plays (album, playlist, artist's popular songs, a song's radio).
    pub async fn tracks_of(&self, uri: &str) -> Result<Vec<Track>> {
        match uri.split(':').nth(1) {
            Some("album") => Ok(self.album(uri).await?.1),
            Some("playlist") => Ok(self.playlist(uri).await?.1),
            Some("artist") => Ok(self.artist(uri).await?.1),
            Some("track") => self.radio(video_id(uri).unwrap_or("")).await,
            _ => bail!("Not a YouTube Music link"),
        }
    }
}

/// Timed lyrics lines as LRC (`[mm:ss.cc]line`).
pub(super) fn timed_lrc(lines: &Value) -> Option<String> {
    let mut out = String::new();
    for l in lines.as_array()? {
        let ms: u64 = l["cueRange"]["startTimeMilliseconds"].as_str()?.parse().ok()?;
        let words = l["lyricLine"].as_str().unwrap_or("");
        out.push_str(&format!("[{:02}:{:02}.{:02}]{}\n", ms / 60_000, (ms / 1000) % 60, (ms % 1000) / 10, if words == "♪" { "" } else { words }));
    }
    (!out.is_empty()).then_some(out)
}
