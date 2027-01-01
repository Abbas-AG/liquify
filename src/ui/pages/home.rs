//! Home, in the source chosen: Spotify, YouTube Music, SoundCloud, or the music on this device.

use super::*;

pub(super) const HOME_SLOTS: usize = 5;

pub(super) fn render_home(c: &mut Ctx) {
    let mut secs: Vec<UiSection> = if streamed_source(c) { c.home_youtube.clone() } else { c.home_spotify.iter().flatten().cloned().collect() };
    secs.extend(c.home_local.iter().cloned());
    // (Sections compare by their lists' models: the same lists again are the same models.)
    if secs == c.home_shown {
        return;
    }
    c.home_shown = secs.clone();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_home_sections(crate::ui::sections(secs));
    }
}

/// (Slint's empty model: equal to every other, so sections that are the same compare equal,
/// see `render_home`.)
pub(super) fn empty_rows() -> ModelRc<crate::ui::slint_ui::Row> {
    ModelRc::default()
}

pub(super) fn empty_cards() -> ModelRc<crate::ui::slint_ui::Card> {
    ModelRc::default()
}

/// Unique albums of a track list, as cards (recently played → albums).
pub(super) fn album_cards_of(tracks: &[Track]) -> Vec<Card> {
    let mut seen = std::collections::HashSet::new();
    tracks
        .iter()
        .filter(|t| !t.album_id.is_empty() && seen.insert(t.album_id.clone()))
        .map(|t| Card {
            kind: CardKind::Album,
            id: t.album_id.clone(),
            uri: t.album_uri.clone(),
            title: t.album.clone(),
            subtitle: t.artist_names(),
            art: match &t.art {
                Art::Url(u) => Art::Url(u.clone()),
                other => other.clone(),
            },
        })
        .collect()
}

pub(super) fn home(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_greeting(ts(crate::ui::home_greeting()));
    s.set_date_text(ss(crate::ui::date_text()));
    let logged_in = !not_logged_in(c);
    s.set_spotify_loading(logged_in && c.home_spotify.iter().all(|x| x.is_none()));
    s.set_loading(false);
    home_local(c);
    if streamed_source(c) {
        home_youtube(c);
        return;
    }
    if !logged_in {
        c.home_spotify = Default::default();
        render_home(c);
        return;
    }
    home_spotify(c);
}

/// Somebody is back. Left on Home for hours (in the tray, in a phone's background), it still had
/// yesterday's date and greeting: another part of the day is a new Home.
pub(crate) fn home_again(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if c.page == Page::Home && (s.get_greeting() != crate::ui::home_greeting() || s.get_date_text() != crate::ui::date_text()) {
        home(c);
    }
}

/// Local sections of Home: instant, no network.
pub(super) fn home_local(c: &mut Ctx) {
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                let hist: Vec<Track> = l
                    .history_recent(12)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|h| h.source == "local")
                    .filter_map(|h| l.track_by_path(&h.target).ok().flatten())
                    .map(|t| local_track(&t))
                    .take(6)
                    .collect();
                (hist, local_albums(&l.tracks(None).unwrap_or_default()))
            })
            .await
            .unwrap_or_default()
        },
        |c, (hist, albums)| {
            c.home_local.clear();
            if !hist.is_empty() {
                let m = c.set_rows("home:history", hist, None);
                c.home_local.push(UiSection { over: ss(""), title: ts("Played on Liquify"), list: ss("home:history"), style: ss("rows"), cards: empty_cards(), rows: m });
            }
            if !albums.is_empty() {
                let m = c.set_cards("home:local", albums.into_iter().take(20).collect());
                c.home_local.push(UiSection { over: ss(""), title: ts(if cfg!(target_os = "android") { "On this phone" } else { "On this computer" }), list: ss("home:local"), style: ss("cards"), cards: m, rows: empty_rows() });
            }
            render_home(c);
        },
    );
}

/// YouTube Music's sections of Home (or SoundCloud's, the same way): radio from the song played last, YouTube Music's own
/// shelves, new releases, top artists (one round of requests at once; the last sections
/// show meanwhile).
pub(super) fn home_youtube(c: &mut Ctx) {
    // At start: Home as last seen, until YouTube Music answers.
    let (sc, radio) = (soundcloud_source(c), radio_source(c));
    if c.home_youtube_shelves.is_empty()
        && !sc
        && !radio
        && let Some(saved) = youtube::home_saved()
    {
        c.home_youtube_shelves = saved;
    }
    // (The saved songs' tile follows the hearts as they are now.)
    let shelves = c.home_youtube_shelves.clone();
    c.home_youtube = youtube_sections(c, shelves);
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_spotify_loading(c.home_youtube.is_empty());
    }
    render_home(c);
    // Asked again at most every 5 minutes (each answer is a few MB to read).
    if c.home_youtube_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(300)) {
        return;
    }
    let yt = c.svc.player.youtube.clone();
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            if radio {
                return crate::core::radio::home(crate::core::radio::country()).await;
            }
            let last = tokio::task::spawn_blocking(move || lib.lock().history_recent(1).ok().and_then(|h| h.into_iter().next())).await.ok().flatten();
            let seed = last.map(|h| Track {
                uri: if youtube::is_streamed(&h.target) { h.target } else { String::new() },
                title: h.title,
                artists: h.artist.split(", ").filter(|a| !a.is_empty()).map(|a| (a.to_string(), String::new())).collect(),
                ..Default::default()
            });
            if sc { yt.home_soundcloud(seed).await } else { yt.home(seed).await }
        },
        move |c, r| {
            // (The source was switched meanwhile.)
            if (sc, radio) != (soundcloud_source(c), radio_source(c)) {
                return;
            }
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_spotify_loading(false);
            }
            match r {
                Ok(shelves) => {
                    c.home_youtube_at = Some(std::time::Instant::now());
                    let shelves = keep_places(&c.home_youtube_shelves, shelves);
                    c.home_youtube_shelves = shelves.clone();
                    c.home_youtube = youtube_sections(c, shelves);
                    set_error(c, "");
                    render_home(c);
                }
                Err(e) if c.home_youtube.is_empty() => set_error(c, &e.to_string()),
                Err(e) => {
                    log::info!("YouTube Music home: showing the last one ({e:#})");
                    if youtube::offline(&e) {
                        c.page_failed = true;
                        crate::ui::net::lost(c);
                    }
                }
            }
        },
    );
}

/// Fresh shelves where the ones on screen are, their songs and cards too: what's under a
/// finger stays there when the answer comes. What's new in a shelf comes after what stays.
pub(super) fn keep_places(old: &[youtube::Shelf], mut new: Vec<youtube::Shelf>) -> Vec<youtube::Shelf> {
    const RADIO: &str = "Because you played ";
    let place = |s: &youtube::Shelf| old.iter().position(|o| o.0 == s.0 || (o.0.starts_with(RADIO) && s.0.starts_with(RADIO)));
    for shelf in &mut new {
        if let Some(was) = place(shelf).map(|i| &old[i]) {
            shelf.2.sort_by_key(|c| was.2.iter().position(|o| o.uri == c.uri).unwrap_or(usize::MAX));
            shelf.3.sort_by_key(|t| was.3.iter().position(|o| o.uri == t.uri).unwrap_or(usize::MAX));
        }
    }
    // The shelves that stay share their places among themselves, in the order they had.
    let slots: Vec<usize> = (0..new.len()).filter(|&i| place(&new[i]).is_some()).collect();
    let mut order = slots.clone();
    order.sort_by_key(|&i| place(&new[i]));
    let mut out: Vec<Option<youtube::Shelf>> = new.into_iter().map(Some).collect();
    let stay: Vec<_> = order.into_iter().map(|i| out[i].take()).collect();
    for (slot, shelf) in slots.into_iter().zip(stay) {
        out[slot] = shelf;
    }
    out.into_iter().flatten().collect()
}

/// What comes before a song's title in a shelf's, and the rest: a phone has a line for each.
pub(super) fn over(title: &str) -> (&str, &str) {
    ["Because you played", "More like", "Trending now:"].iter().find_map(|o| Some((*o, title.strip_prefix(o)?.trim_start()))).unwrap_or(("", title))
}

/// The stations with a heart (kept on this device), the last one first.
pub(super) fn liked_stations(l: &crate::core::library::Library) -> Vec<Track> {
    l.device_likes().unwrap_or_default().into_iter().map(|(t, _)| t).filter(|t| crate::core::radio::is_radio(&t.uri)).collect()
}

/// Home's YouTube Music sections, with the account's likes and the saved songs' tiles first.
pub(super) fn youtube_sections(c: &mut Ctx, shelves: Vec<youtube::Shelf>) -> Vec<UiSection> {
    let mut secs = vec![];
    let mut quick = vec![];
    if radio_source(c) {
        let mine = liked_stations(&c.svc.library.lock());
        if !mine.is_empty() {
            let m = c.set_rows("home:stations", mine, None);
            secs.push(UiSection { over: ss(""), title: ts("Your stations"), list: ss("home:stations"), style: ss("rows"), cards: empty_cards(), rows: m });
        }
    } else if c.svc.player.youtube.account().is_some() || c.likes.any_on_device() {
        quick.push(crate::ui::liked::card());
    }
    if !quick.is_empty() {
        let m = c.set_cards("home:yt-quick", quick);
        secs.push(UiSection { over: ss(""), title: ts("Your music"), list: ss("home:yt-quick"), style: ss("quick"), cards: m, rows: empty_rows() });
    }
    for (i, (title, style, cards, rows)) in shelves.into_iter().enumerate() {
        let list = format!("home:yt{i}");
        let (over, title) = over(&title);
        secs.push(if style == "rows" {
            let m = c.set_rows(&list, rows, None);
            UiSection { over: ts(over), title: ts(title), list: ss(&list), style: ss(&style), cards: empty_cards(), rows: m }
        } else {
            let m = c.set_cards(&list, cards);
            UiSection { over: ts(over), title: ts(title), list: ss(&list), style: ss(&style), cards: m, rows: empty_rows() }
        });
    }
    secs
}

pub(super) fn home_spotify(c: &mut Ctx) {
    // Spotify sections: five requests (one page each, all cached), each
    // section appears as soon as its data does. Through the request gate
    // they're paced, shared and paused together on a rate limit.
    c.home_pending = HOME_SLOTS;
    c.home_failures.clear();
    let sp = c.svc.spotify.clone();
    let done = |c: &mut Ctx, slot: usize, sec: Option<UiSection>, err: Option<String>| {
        if let Some(sec) = sec {
            c.home_spotify[slot] = Some(sec);
        }
        if let Some(e) = err {
            c.home_failures.push(e);
        }
        c.home_pending = c.home_pending.saturating_sub(1);
        render_home(c);
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_spotify_loading(c.home_pending > 0 && c.home_spotify.iter().all(|x| x.is_none()));
        }
        if c.home_pending == 0 {
            let all_failed = c.home_spotify.iter().all(|x| x.is_none());
            let msg = if all_failed { c.home_failures.first().cloned().unwrap_or_default() } else { String::new() };
            set_error(c, &msg);
            if !all_failed && !c.home_failures.is_empty() {
                c.page_failed = true; // fill in the missing sections later
            }
        }
    };

    let sp1 = sp.clone();
    c.spawn_page(async move { catalog::my_playlists(&sp1, 50).await }, move |c, r| match r {
        Ok(pl) => {
            c.my_playlists = pl.clone();
            let mut quick = vec![crate::ui::liked::card()];
            quick.extend(pl.iter().take(5).map(|(c, _)| c.clone()));
            let m = c.set_cards("home:quick", quick);
            // Shelves from the same list (no extra requests): Spotify's own
            // playlists in the library, then everyone else's.
            let (made, others): (Vec<_>, Vec<_>) = pl.iter().partition(|(_, owner)| owner == "spotify");
            let made: Vec<Card> = made.into_iter().map(|(c, _)| c.clone()).take(20).collect();
            let others: Vec<Card> = others.into_iter().map(|(c, _)| c.clone()).take(20).collect();
            c.home_spotify[2] = (!made.is_empty()).then(|| {
                let m = c.set_cards("home:made", made);
                UiSection { over: ss(""), title: ts("Made for you"), list: ss("home:made"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            c.home_spotify[4] = (!others.is_empty()).then(|| {
                let m = c.set_cards("home:playlists", others);
                UiSection { over: ss(""), title: ts("Playlists"), list: ss("home:playlists"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            done(c, 0, Some(UiSection { over: ss(""), title: ts("Jump back in"), list: ss("home:quick"), style: ss("quick"), cards: m, rows: empty_rows() }), None);
        }
        Err(e) => done(c, 0, None, Some(e.to_string())),
    });
    let sp2 = sp.clone();
    c.spawn_page(async move { catalog::recently_played(&sp2).await }, move |c, r| match r {
        Ok(t) => {
            let cards = album_cards_of(&t);
            let sec = (!cards.is_empty()).then(|| {
                let m = c.set_cards("home:recent", cards.into_iter().take(14).collect());
                UiSection { over: ss(""), title: ts("Recently played"), list: ss("home:recent"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            done(c, 1, sec, None);
        }
        Err(e) => done(c, 1, None, Some(e.to_string())),
    });
    let sp3 = sp.clone();
    c.spawn_page(async move { catalog::top_tracks(&sp3).await }, move |c, r| match r {
        Ok((title, t)) => {
            let sec = (!t.is_empty()).then(|| {
                let m = c.set_rows("home:repeat", t.into_iter().take(catalog::SHELF_SONGS).collect(), None);
                UiSection { over: ss(""), title: ts(&title), list: ss("home:repeat"), style: ss("rows"), cards: empty_cards(), rows: m }
            });
            if sec.is_some() {
                c.load_liked_flags("home:repeat", None);
            }
            done(c, 3, sec, None);
        }
        Err(e) => done(c, 3, None, Some(e.to_string())),
    });
    let sp4 = sp.clone();
    c.spawn_page(async move { catalog::top_artists(&sp4).await }, move |c, r| match r {
        Ok((title, a)) => {
            let sec = (!a.is_empty()).then(|| {
                let m = c.set_cards("home:artists", a);
                UiSection { over: ss(""), title: ts(&title), list: ss("home:artists"), style: ss("artists"), cards: m, rows: empty_rows() }
            });
            done(c, 5, sec, None);
        }
        Err(e) => done(c, 5, None, Some(e.to_string())),
    });
    c.spawn_page(async move { catalog::saved_albums(&sp, 50).await }, move |c, r| match r {
        Ok(a) => {
            let sec = (!a.is_empty()).then(|| {
                let m = c.set_cards("home:albums", a.into_iter().take(20).collect());
                UiSection { over: ss(""), title: ts("Saved albums"), list: ss("home:albums"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            done(c, 6, sec, None);
        }
        Err(e) => done(c, 6, None, Some(e.to_string())),
    });
}
