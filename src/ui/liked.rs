//! Liked Songs: everything liked as one list, or one place's likes (its tabs).

use super::hearts::signed;
use super::pages::clear_detail;
use super::slint_ui::State;
use super::{Ctx, Page, liked_cover, ss, ts};
use crate::core::library::Library;
use crate::core::likes::{self, Likes, Merged, Place, Places};
use crate::core::model::{self, Card, CardKind, Track};
use crate::core::spotify_api::Spotify;
use crate::core::{catalog, metastore};
use parking_lot::Mutex;
use slint::ComponentHandle;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    All,
    Only(Place),
}

impl Shelf {
    pub fn name(self) -> &'static str {
        match self {
            Shelf::All => "all",
            Shelf::Only(Place::Spotify) => "spotify",
            Shelf::Only(Place::YouTube) => "youtube",
            Shelf::Only(Place::SoundCloud) => "soundcloud",
            Shelf::Only(Place::Device) => "device",
        }
    }
    pub fn parse(s: &str) -> Shelf {
        Place::ALL.into_iter().map(Shelf::Only).find(|x| x.name() == s).unwrap_or(Shelf::All)
    }
}

/// Everything liked, by place: each with when it was liked (0 = its account doesn't say).
struct Lists {
    spotify: Vec<(Track, i64)>,
    youtube: Vec<(Track, i64)>,
    soundcloud: Vec<(Track, i64)>,
    device: Vec<(Track, i64)>,
    /// Songs in Spotify's list whose names haven't been read yet.
    unread: usize,
}

/// What a list of likes was made from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Made {
    shelf: Shelf,
    stored: u64,
    library: u64,
    likes: u64,
    /// (The songs the Web API gave: only their number, they're read whole.)
    web: usize,
    signed: Places,
    narrow: bool,
}

/// ... if it were made now. None: the library is busy, so who knows.
fn made(c: &Ctx, shelf: Shelf) -> Option<Made> {
    Some(Made {
        shelf,
        stored: c.svc.spotify.meta.changes(),
        library: c.svc.library.try_lock()?.changes(),
        likes: c.likes.stamp(),
        web: c.hearts.spotify.len(),
        signed: signed(c),
        narrow: c.ui()?.global::<State>().get_width_class() == 0,
    })
}

/// Reads them from disk (off the UI thread), with the changes not sent yet.
fn read(sp: &Spotify, lib: &Mutex<Library>, likes: &Likes) -> Lists {
    let (device, mut account, queue) = {
        let l = lib.lock();
        (l.device_likes().unwrap_or_default(), l.account_likes().unwrap_or_default(), l.like_queue().unwrap_or_default())
    };
    let now = metastore::now();
    let waiting = sp.writes.waiting();
    let mut dated = sp.meta.collection("collection").map(|(v, _)| v).unwrap_or_default();
    dated.retain(|(u, _)| u.starts_with("spotify:track:") && !waiting.iter().any(|(w, _)| w == u));
    dated.extend(waiting.into_iter().filter(|(u, on)| *on && u.starts_with("spotify:track:")).map(|(u, _)| (u, now)));
    dated.sort_by_key(|x| std::cmp::Reverse(x.1));
    let uris: Vec<String> = dated.iter().map(|(u, _)| u.clone()).collect();
    let mut known = sp.meta.tracks(&uris);
    let spotify: Vec<_> = dated.iter().filter_map(|(u, at)| Some((known.remove(u)?, *at))).collect();
    account.retain(|(t, _)| likes.in_account(&t.uri) && !queue.iter().any(|(q, _)| q.uri == t.uri));
    account.splice(0..0, queue.into_iter().rev().filter(|(_, on)| *on).map(|(t, _)| (t, now)));
    let (soundcloud, youtube) = account.into_iter().partition(|(t, _)| Place::account_of(&t.uri) == Some(Place::SoundCloud));
    Lists { unread: dated.len() - spotify.len(), spotify, youtube, soundcloud, device }
}

/// The songs of `shelf`, as they play and show.
async fn songs(sp: Arc<Spotify>, lib: Arc<Mutex<Library>>, likes: Likes, web: Vec<Track>, shelf: Shelf) -> (Vec<Merged>, String, usize) {
    tokio::task::spawn_blocking(move || {
        let mut l = read(&sp, &lib, &likes);
        // (No list on disk: the one the Web API gave.)
        if l.spotify.is_empty() {
            l.spotify = web.into_iter().map(|t| (t, 0)).collect();
        }
        let one = |v: Vec<(Track, i64)>| v.into_iter().map(|(track, _)| Merged { track, others: vec![] }).collect::<Vec<_>>();
        let unread = l.unread;
        match shelf {
            Shelf::Only(Place::Spotify) => (one(l.spotify), String::new(), unread),
            Shelf::Only(Place::YouTube) => (one(l.youtube), String::new(), 0),
            Shelf::Only(Place::SoundCloud) => (one(l.soundcloud), String::new(), 0),
            Shelf::Only(Place::Device) => (one(l.device), String::new(), 0),
            Shelf::All => {
                let n = [l.spotify.len(), l.youtube.len(), l.soundcloud.len(), l.device.len()];
                let all = likes::merge([l.spotify, l.youtube, l.soundcloud, l.device], &likes);
                let counts = count_text(n, all.len());
                (all, counts, unread)
            }
        }
    })
    .await
    .unwrap_or_default()
}

/// "280 on Spotify · 40 on YouTube Music · 12 on this device · 9 in more than one place".
fn count_text(n: [usize; 4], rows: usize) -> String {
    let mut out: Vec<String> = n.iter().zip(["{} on Spotify", "{} on YouTube Music", "{} on SoundCloud", "{} on this device"]).filter(|(n, _)| **n > 0).map(|(n, p)| crate::core::lang::with(p, &[&n.to_string()])).collect();
    let twice = n.iter().sum::<usize>().saturating_sub(rows);
    if twice > 0 {
        out.push(format!("{twice} in more than one place"));
    }
    out.join(" · ")
}

/// Everything liked, in the order shown, to play.
pub(crate) fn tracks(c: &Ctx) -> impl Future<Output = Vec<Track>> + Send + 'static {
    let all = songs(c.svc.spotify.clone(), c.svc.library.clone(), c.likes.clone(), c.hearts.spotify.clone(), Shelf::All);
    async move { all.await.0.into_iter().map(|m| m.track).collect() }
}

/// The same song liked in two places is one song in every list, not only in this one: its
/// heart shows both wherever it is.
pub(crate) fn link(c: &mut Ctx) {
    if !c.likes.any_on_device() && !c.likes.any_of(Place::YouTube) && !c.likes.any_of(Place::SoundCloud) {
        return;
    }
    let all = songs(c.svc.spotify.clone(), c.svc.library.clone(), c.likes.clone(), c.hearts.spotify.clone(), Shelf::All);
    c.spawn(all, |c, (rows, ..)| {
        pair(c, &rows);
        c.refresh_rows();
    });
}

fn pair(c: &mut Ctx, rows: &[Merged]) {
    for r in rows {
        r.others.iter().for_each(|o| c.likes.pair(r.track.target(), o));
    }
}

/// The card that opens Liked Songs (Library, Home).
pub(crate) fn card() -> Card {
    Card { kind: CardKind::Liked, id: "liked".into(), title: "Liked Songs".into(), subtitle: "Everything you've liked".into(), ..Default::default() }
}

/// Nothing is liked anywhere but in Spotify.
pub(crate) fn only_spotify(c: &Ctx) -> bool {
    !c.likes.any_on_device() && !c.likes.any_of(Place::YouTube) && !c.likes.any_of(Place::SoundCloud) && signed(c).has(Place::Spotify)
}

/// The page, on `shelf`'s tab.
pub(crate) fn open(c: &mut Ctx, shelf: Shelf) {
    let signed = signed(c);
    // Spotify's list as Spotify has it (its own playback, Smart Shuffle, recommendations),
    // also while everything liked is there.
    let as_spotify = signed.has(Place::Spotify) && (shelf == Shelf::Only(Place::Spotify) || (shelf == Shelf::All && only_spotify(c)));
    if as_spotify {
        super::pages::liked(c);
    } else if c.hearts.shown.is_some() && c.hearts.shown == made(c, shelf) {
        // Back on it, and nothing changed since: it's all still here.
        if let Some(ui) = c.ui() {
            let s = ui.global::<State>();
            s.set_d_gen(s.get_d_gen().wrapping_add(1));
            s.set_loading(false);
        }
        c.refresh_rows();
    } else {
        clear_detail(c, "Playlist", "");
        show(c, shelf, true);
    }
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let account = |name: slint::SharedString| if name.is_empty() { String::new() } else { format!(" ({name})") };
    s.set_d_liked(ss(shelf.name()));
    s.set_d_title(ts("Liked Songs"));
    s.set_d_image(liked_cover());
    s.set_d_has_image(true);
    s.set_d_tint(slint::Color::from_rgb_u8(150, 40, 60));
    s.set_d_subtitle(ts(match shelf {
        Shelf::All => "Everything you've liked, wherever it's kept".to_string(),
        Shelf::Only(Place::Spotify) => format!("In your Spotify account{}", account(s.get_user_name())),
        Shelf::Only(Place::YouTube) => format!("In your YouTube Music account{}", account(s.get_yt_name())),
        Shelf::Only(Place::SoundCloud) => format!("In your SoundCloud account{}", account(s.get_sc_name())),
        Shelf::Only(Place::Device) => "Kept in Liquify on this device, no account needed".to_string(),
    }));
    // Read again, for what was liked elsewhere: what's shown now stays meanwhile.
    for p in [Place::YouTube, Place::SoundCloud] {
        if shelf == Shelf::All || shelf == Shelf::Only(p) {
            super::hearts::load_account(c, p);
        }
    }
    if shelf == Shelf::All && signed.has(Place::Spotify) && !as_spotify {
        read_spotify(c, vec![]);
    }
}

/// Spotify's list and its songs' details, page by page, into the store the page reads.
fn read_spotify(c: &mut Ctx, mut all: Vec<Track>) {
    let sp = c.svc.spotify.clone();
    let offset = all.len();
    c.spawn_page(async move { catalog::liked_page(&sp, offset).await }, move |c, r| match r {
        Ok((tracks, _, more)) => {
            for t in &tracks {
                c.likes.heard(&t.uri, true);
            }
            let more = more && !tracks.is_empty();
            all.extend(tracks);
            if more {
                return read_spotify(c, all);
            }
            c.hearts.spotify = all;
            show(c, Shelf::All, false);
        }
        Err(e) => {
            log::info!("Spotify's liked songs: {e:#}");
            if all.len() > c.hearts.spotify.len() {
                c.hearts.spotify = all; // (as far as they came)
            }
            show(c, Shelf::All, false);
        }
    });
}

/// The likes of `place`'s account were read again.
pub(crate) fn account_read(c: &mut Ctx, place: Place) {
    match c.page {
        // (It links the songs, too.)
        Page::Liked(Shelf::All) if !only_spotify(c) => return show(c, Shelf::All, false),
        Page::Liked(Shelf::Only(p)) if p == place => show(c, Shelf::Only(p), false),
        _ => {}
    }
    link(c);
}

/// ... or couldn't be: what was read before stays, and with nothing to show, that's said.
pub(crate) fn account_failed(c: &mut Ctx, place: Place, why: &str) {
    if c.page == Page::Liked(Shelf::All) && !signed(c).has(Place::Spotify) {
        return show(c, Shelf::All, false);
    }
    if c.page == Page::Liked(Shelf::Only(place)) && c.rows("detail").is_none_or(|(r, _)| r.is_empty()) {
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_loading(false);
        }
        super::pages::set_error(c, why);
    }
}

/// `shelf`'s songs from disk into the open page. `first`: Spotify may still be read.
fn show(c: &mut Ctx, shelf: Shelf, first: bool) {
    let before = made(c, shelf);
    if before.is_some() && before == c.hearts.shown {
        return;
    }
    let list = songs(c.svc.spotify.clone(), c.svc.library.clone(), c.likes.clone(), c.hearts.spotify.clone(), shelf);
    let signed = signed(c);
    c.spawn_page(list, move |c, (rows, counts, unread)| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        let reads = match shelf {
            Shelf::All => signed.any(),
            Shelf::Only(p) => matches!(p, Place::YouTube | Place::SoundCloud) && signed.has(p),
        };
        let wait = first && reads && (rows.is_empty() || unread > 0);
        s.set_loading(wait && rows.is_empty());
        // (Something changed while it was read: made again next time.)
        let settled = !wait && before.is_some() && before == made(c, shelf);
        pair(c, &rows);
        c.hearts.merged = rows.iter().filter(|r| !r.others.is_empty()).map(|r| (r.track.target().to_string(), r.others.clone())).collect();
        let ms: u64 = rows.iter().map(|r| r.track.duration_ms).sum();
        let mut meta = if rows.is_empty() && !wait { empty_text(shelf, signed).to_string() } else { format!("{} · {}", model::songs(rows.len()), model::fmt_total(ms)) };
        if !counts.is_empty() && !rows.is_empty() {
            // (A phone has room for the counts alone.)
            meta = if s.get_width_class() == 0 { counts.split(" · ").filter(|x| !x.contains("more than")).map(|x| x.replacen(" on ", " ", 1)).collect::<Vec<_>>().join(" · ") } else { format!("{} · {counts}", model::songs(rows.len())) };
        }
        if unread > 0 && !wait {
            meta.push_str(&format!(" · {unread} more when Spotify answers"));
        }
        s.set_d_meta(ts(meta));
        s.set_d_can_download(!rows.is_empty());
        // What has a page of its own to be downloaded from; else its rows are (detail_jobs).
        c.detail.uri = String::new();
        if c.rows("detail").is_none_or(|(old, _)| !old.iter().eq(rows.iter().map(|r| &r.track))) {
            let m = c.set_rows("detail", rows.into_iter().map(|r| r.track).collect(), None);
            s.set_d_rows(m);
        }
        c.hearts.shown = if settled { made(c, shelf) } else { None };
        c.refresh_rows();
    });
}

fn empty_text(shelf: Shelf, signed: Places) -> &'static str {
    match shelf {
        Shelf::Only(Place::Spotify) if !signed.has(Place::Spotify) => "Sign in with Spotify to see its liked songs",
        Shelf::Only(Place::YouTube) if !signed.has(Place::YouTube) => "Sign in to YouTube Music in Settings to see its liked songs",
        Shelf::Only(Place::SoundCloud) if !signed.has(Place::SoundCloud) => "Sign in to SoundCloud in Settings to see its liked songs",
        Shelf::Only(Place::Device) => "Songs whose heart goes to this device are kept here",
        _ => "Press a song's heart to keep it here",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_like_is_listed_once_also_those_still_on_their_way() {
        let sp = Spotify::in_memory();
        let lib = Mutex::new(Library::open_in_memory().unwrap());
        let entity = |id: &str| {
            let uri = format!("spotify:track:{id}");
            (uri.clone(), serde_json::json!({"id": id, "uri": uri, "name": format!("Song {id}"), "duration_ms": 200_000, "artists": [{"name": "A", "id": "x"}], "album": {"name": "Al", "id": "y"}}))
        };
        sp.meta.put_entities(&[entity("a"), entity("b"), entity("new")]);
        sp.meta.put_collection("collection", &[("spotify:track:a".into(), 30), ("spotify:track:b".into(), 20), ("spotify:track:unread".into(), 10), ("spotify:album:z".into(), 5)]);
        // Taken out of Spotify and liked there while it can't be reached.
        sp.writes.enqueue(crate::core::writes::Edit::Library { uri: "spotify:track:b".into(), saved: false });
        sp.writes.enqueue(crate::core::writes::Edit::Library { uri: "spotify:track:new".into(), saved: true });
        let y = |id: &str, title: &str| Track { uri: format!("ytmusic:track:{id}"), title: title.into(), artists: vec![("A".into(), String::new())], duration_ms: 201_000, ..Default::default() };
        let mut likes = Likes::default();
        {
            let l = lib.lock();
            l.put_account_likes("ytmusic:", &[(y("v", "Song a"), 0), (y("w", "Other"), 0), (y("gone", "Gone"), 0)]).unwrap();
            let s = Track { uri: "soundcloud:track:sc.1".into(), title: "Mix".into(), artists: vec![("DJ".into(), String::new())], duration_ms: 9_000_000, ..Default::default() };
            l.put_account_likes("soundcloud:", &[(s, 25)]).unwrap();
            l.queue_like(&y("q", "Queued"), Some(true)).unwrap();
            l.queue_like(&y("gone", "Gone"), Some(false)).unwrap();
            l.like_on_device(&y("w", "Other")).unwrap();
            let (sc, yt): (Vec<_>, Vec<_>) = l.account_like_keys().unwrap().into_iter().partition(|k| k.starts_with("soundcloud:"));
            likes.account_read(Place::YouTube, &yt);
            likes.account_read(Place::SoundCloud, &sc);
        }
        let l = read(&sp, &lib, &likes);
        assert_eq!(l.unread, 1, "said, not silently missing");
        let n = [l.spotify.len(), l.youtube.len(), l.soundcloud.len(), l.device.len()];
        assert_eq!(n, [2, 3, 1, 1]);
        let all = likes::merge([l.spotify, l.youtube, l.soundcloud, l.device], &likes);
        let mut titles: Vec<&str> = all.iter().map(|m| m.track.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["Mix", "Other", "Queued", "Song a", "Song new"]);
        assert_eq!(count_text(n, all.len()), "2 on Spotify · 3 on YouTube Music · 1 on SoundCloud · 1 on this device · 2 in more than one place");
        assert_eq!(all.iter().find(|m| m.track.title == "Song a").unwrap().others, ["ytmusic:track:v"]);
    }

    #[test]
    fn a_tab_is_found_by_its_name() {
        for s in Place::ALL.into_iter().map(Shelf::Only).chain([Shelf::All]) {
            assert_eq!(Shelf::parse(s.name()), s);
        }
    }
}
