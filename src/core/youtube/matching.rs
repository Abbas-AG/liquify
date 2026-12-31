//! Which YouTube Music (or SoundCloud) song is this one? Matches found are remembered on disk.

use super::*;

/// Spotify songs found on YouTube Music: Spotify URI → (video ID, "" when it has none; when
/// that was looked up). Kept on disk: a song is looked for once.
pub(super) static MATCHES: std::sync::LazyLock<Mutex<HashMap<String, (String, u64)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::fs::read(dir().join("matches.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()));

/// A song YouTube Music didn't have is looked for again after this long.
pub(super) const NO_MATCH_SECS: u64 = 3 * 24 * 3600;

/// Songs not found before the search last got better (0.7: it asks twice; 0.4: also with the other
/// artists' names) are looked for again at once.
pub(super) const MATCHER_SINCE: u64 = 1798447220;

pub(super) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether a Spotify song was looked for already (found or not).
pub fn looked_up(uri: &str) -> bool {
    known_match(uri).is_some()
}

/// The match known for a Spotify song: None = not looked for yet (or long ago).
pub(super) fn known_match(uri: &str) -> Option<Option<String>> {
    if let Some(id) = KEPT.lock().iter().find(|(_, t)| t.uri == uri).map(|(id, _)| id.clone()) {
        return Some(Some(id));
    }
    let (id, at) = MATCHES.lock().get(uri).cloned()?;
    match id.is_empty() {
        false => Some(Some(id)),
        true => (at >= MATCHER_SINCE && unix_now().saturating_sub(at) < NO_MATCH_SECS).then_some(None),
    }
}

/// shortcut: the whole list is written for each new match (~70 bytes a song); fine into the
/// tens of thousands of songs, a table after that.
pub(super) fn remember_match(uri: &str, id: &str) {
    MATCHES.lock().insert(uri.to_string(), (id.to_string(), unix_now()));
    tokio::task::spawn_blocking(|| {
        static WRITING: Mutex<()> = Mutex::new(());
        // (As it is at this one's turn: an older list written last lost the newest match.)
        let _one = WRITING.lock();
        let data = serde_json::to_vec(&*MATCHES.lock()).unwrap_or_default();
        let (file, tmp) = (dir().join("matches.json"), dir().join("matches.tmp"));
        let _ = std::fs::create_dir_all(dir());
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    });
}

/// The video a song's audio comes from: a YouTube Music song's own, or the match found for
/// a Spotify one (see [`YouTube::match_song`]), or for one whose own video went away.
pub fn id_of(t: &Track) -> Option<String> {
    known_match(&t.uri).flatten().or_else(|| video_id(&t.uri).map(str::to_string))
}

impl YouTube {
    /// The best match for a song from elsewhere (a Spotify song not available here): the
    /// same title (release notes aside), an artist in common, nearly the same length.
    pub async fn find_song(&self, t: &Track) -> Result<Option<Track>> {
        let q = format!("{} {}", t.title, t.artists.first().map(|a| a.0.as_str()).unwrap_or(""));
        let v = self.call(&WEB_REMIX, "search", json!({"query": q.trim(), "params": FILTER_SONGS})).await?;
        let want = crate::core::native::core_title(&t.title);
        let artists: Vec<String> = t.artists.iter().map(|a| a.0.to_lowercase()).collect();
        Ok(items(&v).into_iter().filter_map(Item::track).enumerate().find(|(i, c)| {
            let near = |ms: u64| t.duration_ms == 0 || c.duration_ms == 0 || c.duration_ms.abs_diff(t.duration_ms) <= ms;
            let artist = c.artists.iter().any(|(n, _)| artists.iter().any(|a| n.to_lowercase() == *a));
            let theirs = crate::core::native::core_title(&c.title);
            let title = !want.is_empty() && (theirs == want || letters(&theirs) == letters(&want));
            // A name spelled another way ("Wa Dallaa", "w Dalaa"): the same artist and the
            // same length to the second, among the first answers.
            let spelled = *i < 3 && t.duration_ms > 0 && near(1500);
            c.playable && artist && near(4000) && (title || spelled)
        }).map(|(_, c)| c))
    }

    /// The video a song plays from (see [`id_of`]), looked for when it isn't known yet:
    /// among YouTube Music's songs, then everything it has (videos, uploads). None: not there.
    pub async fn match_song(&self, t: &Track) -> Result<Option<String>> {
        // (SoundCloud has only a preview of it: it's looked for like one from elsewhere, now and
        // not once it's refused.)
        let preview = id_of(t).filter(|id| soundcloud::is_preview(id));
        if let Some(id) = id_of(t).filter(|_| preview.is_none()) {
            return Ok(Some(id));
        }
        if let Some(known) = known_match(&t.uri) {
            return Ok(known);
        }
        // Its row was pointed at, its list opened, and now it's wanted: one search for all.
        let looking = {
            let mut g = LOOKING.lock();
            g.retain(|_, l| Arc::strong_count(l) > 1);
            g.entry(t.uri.clone()).or_default().clone()
        };
        let _one = looking.lock().await;
        if let Some(known) = known_match(&t.uri) {
            return Ok(known);
        }
        if let Some(id) = preview {
            // (One question answers it mostly, the other way asks two.)
            let Some(found) = self.find_song(t).await?.filter(|c| same_recording(t, c)) else { return self.match_another(t, &[id]).await };
            let id = video_id(&found.uri).map(str::to_string);
            id.iter().for_each(|id| remember_match(&t.uri, id));
            return Ok(id);
        }
        let found = match self.find_song(t).await? {
            Some(c) => Some(c),
            None => match self.find_anywhere(t, false).await? {
                // One "not there" proves nothing: the same search has a song and leaves it out
                // by turns ("See You Again" by Tyler, The Creator: in half of them).
                None => self.find_anywhere(t, true).await?,
                c => c,
            },
        };
        let id = found.as_ref().and_then(|c| video_id(&c.uri)).unwrap_or_default().to_string();
        remember_match(&t.uri, &id);
        Ok((!id.is_empty()).then_some(id))
    }

    /// Another video for a song whose matches so far (`gone`) YouTube Music doesn't play (taken
    /// down, blocked here), remembered in their place. None: nothing else is that song.
    pub(super) async fn match_another(&self, t: &Track, gone: &[String]) -> Result<Option<String>> {
        let r = self.search_as(&crate::playback::elsewhere::song_query(t), false).await?;
        let id = r.tracks.iter().filter(|c| if soundcloud::is_soundcloud(&t.uri) { same_recording(t, c) } else { same_song(t, c, 12_000) }).filter_map(|c| video_id(&c.uri)).find(|id| !gone.iter().any(|g| g == id)).unwrap_or_default().to_string();
        if !id.is_empty() || !is_streamed(&t.uri) {
            remember_match(&t.uri, &id);
        }
        Ok((!id.is_empty()).then_some(id))
    }

    /// Whether YouTube Music can be reached: a question with an empty answer.
    pub async fn reachable(&self) -> bool {
        net::send(self.0.http.get("https://music.youtube.com/generate_204").timeout(Duration::from_secs(6))).await.is_ok()
    }

    /// `t` as YouTube Music or else SoundCloud has it, to play where Spotify can't.
    pub async fn stand_in(&self, t: &Track) -> Result<Option<Track>> {
        let id = match self.match_song(t).await {
            Ok(Some(id)) => id,
            r => match soundcloud::find(&self.0.http, t).await {
                Ok(Some(id)) => {
                    remember_match(&t.uri, &id);
                    id
                }
                _ => return r.map(|_| None),
            },
        };
        Ok(Some(Track { uri: uri_of(&id), ..t.clone() }))
    }

    /// [`YouTube::find_song`] for songs YouTube Music lists only as videos, or under other
    /// spellings: its whole search, a looser look at the names, a closer one at the length.
    /// `again`: not from the answers kept.
    pub(super) async fn find_anywhere(&self, t: &Track, again: bool) -> Result<Option<Track>> {
        let named = |c: &Track| crate::core::native::core_title(&c.title) == crate::core::native::core_title(&t.title);
        // The title with its first artist, then with each other one: a song the region
        // doesn't have may still be up as a video, named after the duet ("See You Again" by
        // Tyler, The Creator was found only with Kali Uchis).
        let first = crate::playback::elsewhere::song_query(t);
        let core = first.strip_suffix(t.artists.first().map_or("", |a| a.0.as_str())).unwrap_or(&first).trim().to_string();
        let queries = std::iter::once(first.clone()).chain(t.artists.iter().skip(1).take(2).map(|(a, _)| format!("{core} {a}")));
        for q in queries {
            let r = if again { self.search_now(&q, false, false).await? } else { self.search_as(&q, false).await? };
            // (Last, the same song in another edit: a shorter or longer one beats none.)
            // (A cover, a remix, a censored one: only when there's still nothing the second time.)
            let itself = |c: &Track| again || !other_take(t, c);
            let own = |c: &Track| !other_take(t, c) && same_song(t, c, 12_000);
            let at = r.tracks.iter().position(own).or_else(|| r.tracks.iter().position(|c| itself(c) && (same_song(t, c, 12_000) || (named(c) && same_song(t, c, 75_000)))));
            if let Some(i) = at {
                return Ok(Some(r.tracks[i].clone()));
            }
            // Last: the same title to the letter and the same length to 2 s, whoever uploaded
            // it (songs up only on someone's channel, under another spelling of the artist),
            // never a cover, a remix or a sped-up copy the song itself isn't.
            if let Some(c) = r.tracks.iter().take(6).find(|c| same_upload(t, c)) {
                return Ok(Some(c.clone()));
            }
        }
        Ok(None)
    }
}

/// Letters and digits only, lower case ("Beyoncé – Halo" ~ "beyoncéhalo").
pub(super) fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Whether the YouTube Music result `c` (often a video: "Artist - Title (Official Video)")
/// is the song `t`: the title in its name, an artist of it among its credits or in its
/// name (or its artist in the song's), and no more than `off` ms longer or shorter.
/// See [`YouTube::find_anywhere`]'s last pass.
pub(super) fn same_upload(t: &Track, c: &Track) -> bool {
    let core = letters(&crate::core::native::core_title(&t.title));
    core.chars().count() >= 3
        && letters(&crate::core::native::core_title(&c.title)) == core
        && t.duration_ms > 0
        && c.duration_ms.abs_diff(t.duration_ms) <= 2_000
        && !other_take(t, c)
}

/// `c`'s name says it's another take of the song, which `t`'s doesn't.
pub(super) fn other_take(t: &Track, c: &Track) -> bool {
    const OTHER: [&str; 15] = ["(clean", "clean version", "cover", "karaoke", "instrumental", "remix", "sped up", "slowed", "nightcore", "8d", "reverb", "live", "remake", "bootleg", "mashup"];
    let (want, theirs) = (t.title.to_lowercase(), c.title.to_lowercase());
    OTHER.iter().any(|w| theirs.contains(w) && !want.contains(w))
}

/// `c` (a SoundCloud upload) is the song `t` itself, with nothing else in its name but the
/// artist's: SoundCloud is full of remixes and covers called after the song.
pub fn same_recording(t: &Track, c: &Track) -> bool {
    let title = letters(&crate::core::native::core_title(&t.title));
    let mut theirs = letters(&crate::core::native::core_title(&c.title));
    for a in t.artists.iter().map(|a| letters(&a.0)).filter(|a| !a.is_empty()) {
        if theirs != title {
            theirs = theirs.replacen(&a, "", 1);
        }
    }
    theirs == title && !other_take(t, c) && !other_take(c, t) && same_song(t, c, 3_000)
}

pub(super) fn same_song(t: &Track, c: &Track, off: u64) -> bool {
    let title = letters(&crate::core::native::core_title(&t.title));
    let theirs = letters(&c.title);
    let credits = letters(&c.artist_names());
    let artist = t.artists.iter().map(|a| letters(&a.0)).any(|a| !a.is_empty() && (credits.contains(&a) || theirs.contains(&a) || (credits.len() > 3 && a.contains(&credits))))
        || (credits.len() > 3 && letters(&t.title).contains(&credits));
    let near = t.duration_ms > 0 && c.duration_ms.abs_diff(t.duration_ms) <= off;
    !title.is_empty() && theirs.contains(&title) && artist && near
}
