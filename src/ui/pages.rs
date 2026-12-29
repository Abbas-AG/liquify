//! Page loaders: fetch data off the UI thread, then fill the UI models.

use super::slint_ui::{Section as UiSection, State};
use super::{Ctx, Page, ss, with};
use crate::core::catalog;
use crate::core::library::LocalTrack;
use crate::core::model::{self, Art, Card, CardKind, Track};
use crate::core::youtube;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

pub(crate) fn local_track(t: &LocalTrack) -> Track {
    t.to_track()
}

pub(crate) use crate::core::library::album_key;

/// Group local tracks into album cards, in the order of each album's first song.
pub(crate) fn local_albums(tracks: &[LocalTrack]) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    // (All those seen, not only the last: a blank album artist or a name written two ways mixes albums.)
    let mut seen = std::collections::HashSet::new();
    for t in tracks {
        let key = album_key(t);
        if seen.insert(key.clone()) {
            let artist = if t.album_artist.is_empty() { t.artist.clone() } else { t.album_artist.clone() };
            out.push(Card {
                kind: CardKind::LocalAlbum,
                id: key,
                uri: String::new(),
                title: if t.album.is_empty() { "Unknown album".into() } else { t.album.clone() },
                subtitle: match t.year {
                    Some(y) => format!("{y} · {artist}"),
                    None => artist,
                },
                art: Art::File(t.path.clone()),
            });
        }
    }
    out
}

pub(crate) fn load(c: &mut Ctx, page: Page) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_loading(true);
    // Spotify Free: the hidden web player opens the same list meanwhile, so
    // a song clicked here starts without waiting for Spotify's page to load.
    let ahead = match &page {
        Page::Album(id) => Some(format!("spotify:album:{id}")),
        Page::Playlist(id) => Some(format!("spotify:playlist:{id}")),
        Page::Liked(_) => Some("spotify:user:me:collection".to_string()),
        _ => None,
    };
    if let Some(uri) = ahead.filter(|u| !u.contains(youtube::PREFIX)) {
        let p = c.svc.player.clone();
        c.svc.rt.spawn(async move { p.web_prefetch(uri).await });
    }
    match page {
        Page::Home => home(c),
        Page::Search => {
            s.set_loading(false);
            let q = s.get_search_text().to_string();
            show_recent_searches(c);
            if !q.is_empty() {
                search(c, q);
            }
        }
        Page::Library => library(c),
        Page::Local => local(c),
        Page::Wrapped => wrapped(c, None),
        Page::Games => super::games::open(c),
        Page::Downloads => downloads(c),
        Page::Settings => {
            s.set_loading(false);
            super::actions::load_settings_into_ui_ctx(c);
        }
        Page::Album(id) => album(c, id),
        Page::Playlist(id) => playlist(c, id),
        Page::Liked(shelf) => super::liked::open(c, shelf),
        Page::Artist(id) => artist(c, id),
        Page::LocalAlbum(key) => local_album(c, key),
        Page::LocalPlaylist(id) => local_playlist(c, id),
    }
}

/// Home and Search take their music from YouTube Music (State.music-source).
pub(crate) fn youtube_source(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<State>().get_music_source() == "youtube")
}

pub(crate) fn soundcloud_source(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<State>().get_music_source() == "soundcloud")
}

/// They take it from a catalogue Liquify streams itself, no account needed.
pub(crate) fn streamed_source(c: &Ctx) -> bool {
    youtube_source(c) || soundcloud_source(c)
}

fn premium(c: &Ctx) -> bool {
    c.me.as_ref().is_some_and(|m| m.product == "premium")
}

pub(crate) fn not_logged_in(c: &Ctx) -> bool {
    !c.svc.spotify.has_refresh_token()
}

pub(crate) fn refresh_me(c: &mut Ctx) {
    if not_logged_in(c) {
        return;
    }
    let sp = c.svc.spotify.clone();
    let me = async move {
        sp.check_owner().await?;
        catalog::me(&sp).await
    };
    c.spawn(me, |c, r| {
        if not_logged_in(c) {
            return; // signed out meanwhile
        }
        if let Ok(me) = r {
            // Another account than the one shown so far: its likes aren't these.
            if c.me.as_ref().is_some_and(|m| !m.id.eq_ignore_ascii_case(&me.id)) {
                super::hearts::signed_out(c, crate::core::likes::Place::Spotify);
                super::hearts::load(c);
            }
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_user_name(ss(&me.name));
                s.set_logged_in(true);
                if me.avatar.is_none() {
                    s.set_has_user_avatar(false);
                }
                if !me.product.is_empty() && s.get_plan().is_empty() {
                    s.set_plan(ss(super::plan_label(&me.product)));
                }
            }
            let avatar = me.avatar.clone();
            let changed = c.me.as_ref().is_none_or(|m| m.avatar != avatar);
            c.me = Some(me);
            if changed {
                load_avatar(c, avatar);
            }
        }
    });
    follow_plan(c);
}

/// The profile picture, at the size it's drawn largest (40 px in Settings;
/// 32 px in the sidebar), from a Spotify rendition at least that large.
fn load_avatar(c: &mut Ctx, art: Art) {
    if art.is_none() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let size = super::px(&ui, 40.0);
    let cache = c.svc.art.clone();
    let a2 = art.for_px(size);
    c.spawn(async move { cache.load(&a2, size).await }, move |c, r| {
        // Still that account's picture (no sign-out or switch meanwhile).
        if c.me.as_ref().is_none_or(|m| m.avatar != art) {
            return;
        }
        match r {
            Ok(p) => {
                if let Some(ui) = c.ui() {
                    let s = ui.global::<State>();
                    s.set_user_avatar(super::to_image(&p));
                    s.set_has_user_avatar(true);
                }
            }
            Err(e) => log::debug!("profile picture: {e:#}"),
        }
    });
}

/// A plan that changed since Liquify last saw it (an upgrade to Premium, a
/// lapsed subscription): Spotify's player and the plan shown follow it
/// without a Re-check plan.
fn follow_plan(c: &mut Ctx) {
    let (sp, engine) = (c.svc.spotify.clone(), c.svc.player.engine.clone());
    c.spawn(
        async move {
            let plan = sp.plan_now().await?;
            let known = crate::core::config::load_settings().last_tier;
            if plan == known {
                return Ok(None);
            }
            log::info!("Spotify plan changed: {known:?} → {plan:?}");
            engine.start(None, Some(plan.clone())).await?;
            Ok::<_, anyhow::Error>(Some((plan, !known.is_empty())))
        },
        |c, r| match r {
            Ok(Some((plan, changed))) => {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_plan(ss(super::plan_label(&plan)));
                }
                if changed {
                    c.toast(format!("Your plan is now Spotify {}", super::plan_label(&plan)), false);
                }
            }
            Ok(None) => {}
            Err(e) => log::info!("couldn't check the Spotify plan: {e:#}"),
        },
    );
}

// ------------------------------------------------------------------ home

/// Classify a failure for the UI: "limited" (Spotify rate limit), "offline", or "other".
pub(crate) fn error_kind(msg: &str) -> &'static str {
    if msg.contains("busy for every app") || msg.contains("rate") {
        "limited"
    } else if ["Can't reach", "Couldn't reach", "connection", "cut off"].iter().any(|x| msg.contains(x)) {
        "offline"
    } else {
        "other"
    }
}

pub(crate) fn set_error(c: &mut Ctx, msg: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_error(ss(msg));
    s.set_error_kind(ss(if msg.is_empty() { "" } else { error_kind(msg) }));
    // Remember to reload this page automatically once Spotify answers again.
    c.page_failed = !msg.is_empty() && error_kind(msg) != "other";
    if !msg.is_empty() && error_kind(msg) == "offline" {
        super::net::lost(c);
    }
}

const HOME_SLOTS: usize = 5;

fn render_home(c: &mut Ctx) {
    let mut secs: Vec<UiSection> = if streamed_source(c) { c.home_youtube.clone() } else { c.home_spotify.iter().flatten().cloned().collect() };
    secs.extend(c.home_local.iter().cloned());
    // (Sections compare by their lists' models: the same lists again are the same models.)
    if secs == c.home_shown {
        return;
    }
    c.home_shown = secs.clone();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_home_sections(super::sections(secs));
    }
}

/// (Slint's empty model: equal to every other, so sections that are the same compare equal,
/// see `render_home`.)
fn empty_rows() -> ModelRc<super::slint_ui::Row> {
    ModelRc::default()
}
fn empty_cards() -> ModelRc<super::slint_ui::Card> {
    ModelRc::default()
}

/// Unique albums of a track list, as cards (recently played → albums).
fn album_cards_of(tracks: &[Track]) -> Vec<Card> {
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

fn home(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_greeting(ss(super::home_greeting()));
    s.set_date_text(ss(super::date_text()));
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

/// Local sections of Home: instant, no network.
fn home_local(c: &mut Ctx) {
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
                c.home_local.push(UiSection { over: ss(""), title: ss("Played on Liquify"), list: ss("home:history"), style: ss("rows"), cards: empty_cards(), rows: m });
            }
            if !albums.is_empty() {
                let m = c.set_cards("home:local", albums.into_iter().take(20).collect());
                c.home_local.push(UiSection { over: ss(""), title: ss(if cfg!(target_os = "android") { "On this phone" } else { "On this computer" }), list: ss("home:local"), style: ss("cards"), cards: m, rows: empty_rows() });
            }
            render_home(c);
        },
    );
}

/// YouTube Music's sections of Home (or SoundCloud's, the same way): radio from the song played last, YouTube Music's own
/// shelves, new releases, top artists (one round of requests at once; the last sections
/// show meanwhile).
fn home_youtube(c: &mut Ctx) {
    // At start: Home as last seen, until YouTube Music answers.
    let sc = soundcloud_source(c);
    if c.home_youtube_shelves.is_empty()
        && !sc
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
            if sc != soundcloud_source(c) {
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
                        super::net::lost(c);
                    }
                }
            }
        },
    );
}

/// Fresh shelves where the ones on screen are, their songs and cards too: what's under a
/// finger stays there when the answer comes. What's new in a shelf comes after what stays.
fn keep_places(old: &[youtube::Shelf], mut new: Vec<youtube::Shelf>) -> Vec<youtube::Shelf> {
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
fn over(title: &str) -> (&str, &str) {
    ["Because you played", "More like", "Trending now:"].iter().find_map(|o| Some((*o, title.strip_prefix(o)?.trim_start()))).unwrap_or(("", title))
}

/// Home's YouTube Music sections, with the account's likes and the saved songs' tiles first.
fn youtube_sections(c: &mut Ctx, shelves: Vec<youtube::Shelf>) -> Vec<UiSection> {
    let mut secs = vec![];
    let mut quick = vec![];
    if c.svc.player.youtube.account().is_some() || c.likes.any_on_device() {
        quick.push(super::liked::card());
    }
    if !quick.is_empty() {
        let m = c.set_cards("home:yt-quick", quick);
        secs.push(UiSection { over: ss(""), title: ss("Your music"), list: ss("home:yt-quick"), style: ss("quick"), cards: m, rows: empty_rows() });
    }
    for (i, (title, style, cards, rows)) in shelves.into_iter().enumerate() {
        let list = format!("home:yt{i}");
        let (over, title) = over(&title);
        secs.push(if style == "rows" {
            let m = c.set_rows(&list, rows, None);
            UiSection { over: ss(over), title: ss(title), list: ss(&list), style: ss(&style), cards: empty_cards(), rows: m }
        } else {
            let m = c.set_cards(&list, cards);
            UiSection { over: ss(over), title: ss(title), list: ss(&list), style: ss(&style), cards: m, rows: empty_rows() }
        });
    }
    secs
}

fn home_spotify(c: &mut Ctx) {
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
            let mut quick = vec![super::liked::card()];
            quick.extend(pl.iter().take(5).map(|(c, _)| c.clone()));
            let m = c.set_cards("home:quick", quick);
            // Shelves from the same list (no extra requests): Spotify's own
            // playlists in the library, then everyone else's.
            let (made, others): (Vec<_>, Vec<_>) = pl.iter().partition(|(_, owner)| owner == "spotify");
            let made: Vec<Card> = made.into_iter().map(|(c, _)| c.clone()).take(20).collect();
            let others: Vec<Card> = others.into_iter().map(|(c, _)| c.clone()).take(20).collect();
            c.home_spotify[2] = (!made.is_empty()).then(|| {
                let m = c.set_cards("home:made", made);
                UiSection { over: ss(""), title: ss("Made for you"), list: ss("home:made"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            c.home_spotify[4] = (!others.is_empty()).then(|| {
                let m = c.set_cards("home:playlists", others);
                UiSection { over: ss(""), title: ss("Playlists"), list: ss("home:playlists"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            done(c, 0, Some(UiSection { over: ss(""), title: ss("Jump back in"), list: ss("home:quick"), style: ss("quick"), cards: m, rows: empty_rows() }), None);
        }
        Err(e) => done(c, 0, None, Some(e.to_string())),
    });
    let sp2 = sp.clone();
    c.spawn_page(async move { catalog::recently_played(&sp2).await }, move |c, r| match r {
        Ok(t) => {
            let cards = album_cards_of(&t);
            let sec = (!cards.is_empty()).then(|| {
                let m = c.set_cards("home:recent", cards.into_iter().take(14).collect());
                UiSection { over: ss(""), title: ss("Recently played"), list: ss("home:recent"), style: ss("cards"), cards: m, rows: empty_rows() }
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
                UiSection { over: ss(""), title: ss(&title), list: ss("home:repeat"), style: ss("rows"), cards: empty_cards(), rows: m }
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
                UiSection { over: ss(""), title: ss(&title), list: ss("home:artists"), style: ss("artists"), cards: m, rows: empty_rows() }
            });
            done(c, 5, sec, None);
        }
        Err(e) => done(c, 5, None, Some(e.to_string())),
    });
    c.spawn_page(async move { catalog::saved_albums(&sp, 50).await }, move |c, r| match r {
        Ok(a) => {
            let sec = (!a.is_empty()).then(|| {
                let m = c.set_cards("home:albums", a.into_iter().take(20).collect());
                UiSection { over: ss(""), title: ss("Saved albums"), list: ss("home:albums"), style: ss("cards"), cards: m, rows: empty_rows() }
            });
            done(c, 6, sec, None);
        }
        Err(e) => done(c, 6, None, Some(e.to_string())),
    });
}

// ------------------------------------------------------------------ Wrapped

/// Wrapped for `period` (None: the one shown last, at first the newest year).
pub(crate) fn wrapped(c: &mut Ctx, period: Option<String>) {
    let Some(ui) = c.ui() else { return };
    let shown = ui.global::<State>().get_w_period().to_string();
    let period = period.or((!shown.is_empty()).then_some(shown));
    let (lib, sp) = (c.svc.library.clone(), c.svc.spotify.clone());
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                let periods = crate::core::wrapped::periods(&l);
                let period = period.filter(|p| periods.iter().any(|x| x.0 == *p)).unwrap_or_else(|| periods[0].0.clone());
                let w = crate::core::wrapped::of_period(&l, &period, |uris| sp.meta.entities(uris)).unwrap_or_default();
                (periods, period, w)
            })
            .await
        },
        |c, r| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            let Ok((periods, period, w)) = r else { return };
            let strings = |v: Vec<String>| ModelRc::new(VecModel::from(v.iter().map(ss).collect::<Vec<_>>()));
            s.set_w_period_labels(strings(periods.iter().map(|p| p.1.clone()).collect()));
            s.set_w_periods(strings(periods.into_iter().map(|p| p.0).collect()));
            s.set_w_period(ss(&period));
            s.set_w_empty(w.plays == 0);
            let minutes = w.ms / 60_000;
            s.set_w_minutes(ss(model::thousands(minutes)));
            let count = |n: usize, one: &str| format!("{} {one}{}", model::thousands(n as u64), if n == 1 { "" } else { "s" });
            let length = if minutes >= 120 { format!("{} hours · ", model::thousands(minutes / 60)) } else { String::new() };
            s.set_w_summary(ss(format!("{length}{} of {} by {}", count(w.plays as usize, "play"), count(w.songs, "song"), count(w.artists, "artist"))));
            let mut facts = vec![];
            let mut fact = |label: &str, value: String, note: String| facts.push(super::slint_ui::WrappedFact { label: ss(label), value: ss(value), note: ss(note) });
            if let Some(a) = w.top_artists.first() {
                fact("Top artist", a.name.clone(), format!("{} · {}", count(a.plays as usize, "play"), model::fmt_total(a.ms)));
            }
            if let Some(p) = &w.first {
                fact("It started with", p.title.clone(), p.artist.clone());
            }
            if w.streak > 1 {
                fact("Longest streak", count(w.streak as usize, "day"), "with music every day".into());
            }
            if w.best_day.1 > 0 {
                fact("Biggest day", super::day_text(&w.best_day.0), format!("{} minutes", model::thousands(w.best_day.1 as u64)));
            }
            if facts.len() < 4
                && let Some((h, m)) = w.hours.iter().enumerate().max_by_key(|(_, m)| **m).filter(|(_, m)| **m > 0)
            {
                facts.push(super::slint_ui::WrappedFact { label: ss("You listen most at"), value: ss(format!("{h}:00")), note: ss(format!("{} minutes", model::thousands(*m as u64))) });
            }
            s.set_w_facts(ModelRc::new(VecModel::from(facts)));
            let year = period.parse::<i32>().is_ok();
            s.set_w_months(ModelRc::new(VecModel::from(if year { w.months.iter().map(|m| *m as f32).collect::<Vec<_>>() } else { vec![] })));
            s.set_w_months_max(w.months.iter().copied().max().unwrap_or(0) as f32);
            let songs: Vec<Track> = w.top_songs.iter().map(heard_track).collect();
            let m = c.set_rows("wrapped:songs", songs, None);
            // (How often, where other lists have the album.)
            for (i, t) in w.top_songs.iter().enumerate() {
                if let Some(mut r) = m.row_data(i) {
                    r.album = ss(count(t.plays as usize, "play"));
                    if s.get_phone() {
                        r.subtitle = if r.subtitle.is_empty() { r.album.clone() } else { ss(format!("{} · {}", r.album, r.subtitle)) };
                    }
                    m.set_row_data(i, r);
                }
            }
            s.set_w_songs(m);
            c.load_liked_flags("wrapped:songs", None);
            let cards = |tops: &[crate::core::wrapped::Top], kind: CardKind| -> Vec<Card> {
                tops.iter()
                    .map(|t| {
                        let uri = if kind == CardKind::Artist { &t.play.artist_uri } else { &t.play.album_uri };
                        Card {
                            kind: if kind == CardKind::Album && t.play.source == "local" { CardKind::LocalAlbum } else { kind },
                            id: page_id(uri),
                            uri: uri.clone(),
                            title: t.name.clone(),
                            subtitle: format!("{} · {}", count(t.plays as usize, "play"), model::fmt_total(t.ms)),
                            art: heard_art(&t.play),
                        }
                    })
                    .collect()
            };
            let (artists, albums) = (cards(&w.top_artists, CardKind::Artist), cards(&w.top_albums, CardKind::Album));
            let m = c.set_cards("wrapped:artists", artists);
            s.set_w_artists(m);
            let m = c.set_cards("wrapped:albums", albums);
            s.set_w_albums(m);
        },
    );
}

/// A page's ID from its URI in the history: Spotify's is the last part, YouTube Music's
/// and a local album's are the whole ("" when it has none).
fn page_id(uri: &str) -> String {
    if uri.starts_with("spotify:") { uri.rsplit(':').next().unwrap_or("").to_string() } else { uri.to_string() }
}

fn heard_art(p: &crate::core::library::Play) -> Art {
    match p.source.as_str() {
        "local" => Art::File(p.target.clone()),
        _ if p.art.is_empty() => Art::None,
        _ => Art::Url(p.art.clone()),
    }
}

/// A song of the history as a row that plays.
fn heard_track(t: &crate::core::wrapped::Top) -> Track {
    let p = &t.play;
    let local = p.source == "local";
    Track {
        id: p.target.rsplit(':').next().unwrap_or("").to_string(),
        uri: if local { String::new() } else { p.target.clone() },
        path: if local { p.target.clone() } else { String::new() },
        title: p.title.clone(),
        artists: if p.main_artist.is_empty() || p.main_artist == p.artist { vec![(p.artist.clone(), page_id(&p.artist_uri))] } else {
            let rest = p.artist.strip_prefix(&p.main_artist).map(|r| r.trim_start_matches(", ")).unwrap_or(&p.artist);
            vec![(p.main_artist.clone(), page_id(&p.artist_uri)), (rest.to_string(), String::new())]
        },
        album: p.album.clone(),
        duration_ms: p.duration_ms,
        playable: true,
        art: heard_art(p),
        ..Default::default()
    }
}

// ------------------------------------------------------------------ search

/// Spotify's songs for a search, with the ones it keeps from this country that Liquify has
/// seen (`hidden`: Spotify's search leaves them out) first. They play from another release,
/// a copy in Local Music or YouTube Music, and can be liked and added to playlists.
fn with_hidden(hidden: &[Track], tracks: Vec<Track>) -> Vec<Track> {
    let mut out: Vec<Track> = hidden.to_vec();
    out.extend(tracks.into_iter().filter(|t| !hidden.iter().any(|h| h.uri == t.uri)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live (0.8): half a second after the start Home's songs changed places under the finger.
    #[test]
    fn a_fresh_home_leaves_what_stays_where_it_is() {
        let song = |id: &str| Track { uri: format!("youtube:{id}"), ..Default::default() };
        let shelf = |title: &str, ids: &str| (title.to_string(), "rows".to_string(), vec![], ids.split(' ').map(song).collect::<Vec<_>>());
        let old = [shelf("Because you played One", "a b c d"), shelf("Quick picks", "e f"), shelf("Gone", "g")];
        let new = vec![shelf("Quick picks", "f x e"), shelf("New", "n"), shelf("Because you played One", "c y a b")];
        let got = keep_places(&old, new.clone());
        let seen: Vec<String> = got.iter().map(|s| format!("{}: {}", s.0, s.3.iter().map(|t| t.uri.trim_start_matches("youtube:")).collect::<Vec<_>>().join(" "))).collect();
        assert_eq!(seen, ["Because you played One: a b c y", "New: n", "Quick picks: e f x"]);
        // Nothing on screen yet: as it came. Another song's radio takes the place of the last one's.
        assert_eq!(keep_places(&[], new.clone()).len(), 3);
        let got = keep_places(&old, vec![shelf("Quick picks", "e"), shelf("Because you played Two", "z")]);
        assert_eq!(got[0].0, "Because you played Two");
    }

    #[test]
    fn a_local_album_has_one_card_however_its_songs_are_sorted() {
        let lib = crate::core::library::Library::open_in_memory().unwrap();
        // A blank album artist; and one album's name written two ways.
        for (i, (artist, album_artist, album)) in [("A", "", "Mix"), ("B", "", "Mix"), ("A", "", "Mix"), ("C", "C", "Road"), ("C", "C", "road"), ("C", "C", "Road")].into_iter().enumerate() {
            let t = LocalTrack { path: format!("/m/{i}.mp3"), artist: artist.into(), album_artist: album_artist.into(), album: album.into(), track_no: Some(i as u32), ..Default::default() };
            lib.upsert(&t, 0).unwrap();
        }
        let ids: Vec<String> = local_albums(&lib.tracks(None).unwrap()).into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["A\u{1f}Mix", "B\u{1f}Mix", "C\u{1f}Road", "C\u{1f}road"]);
    }

    #[test]
    fn songs_spotify_hides_here_lead_the_search_once() {
        let t = |u: &str, playable: bool| Track { uri: format!("spotify:track:{u}"), playable, ..Default::default() };
        let hidden = vec![t("h", false)];
        let first = with_hidden(&hidden, vec![t("a", true), t("b", true)]);
        assert_eq!(first.iter().map(|x| x.uri.as_str()).collect::<Vec<_>>(), ["spotify:track:h", "spotify:track:a", "spotify:track:b"]);
        // Spotify's songs tab arrives with the rows shown so far: still once, still first.
        let mut more = vec![t("c", true)];
        more.extend(first);
        let again = with_hidden(&hidden, more);
        assert_eq!(again.iter().map(|x| x.uri.as_str()).collect::<Vec<_>>(), ["spotify:track:h", "spotify:track:c", "spotify:track:a", "spotify:track:b"]);
    }
}

pub(crate) fn search(c: &mut Ctx, q: String) {
    use std::sync::atomic::Ordering;
    let g = c.search_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let q = q.trim().to_string();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_search_note(ss(""));
    if q.is_empty() {
        for list in ["search:tracks", "search:local-tracks", "search:library-tracks", "search:browsed"] {
            let m = c.set_rows(list, vec![], None);
            match list {
                "search:tracks" => s.set_search_tracks(m),
                "search:local-tracks" => s.set_search_local_tracks(m),
                "search:library-tracks" => s.set_search_library_tracks(m),
                _ => s.set_search_browsed(m),
            }
        }
        for list in ["search:top", "search:artists", "search:albums", "search:playlists", "search:local", "search:library-albums", "search:library-artists"] {
            let m = c.set_cards(list, vec![]);
            match list {
                "search:top" => s.set_search_top(m),
                "search:artists" => s.set_search_artists(m),
                "search:albums" => s.set_search_albums(m),
                "search:playlists" => s.set_search_playlists(m),
                "search:local" => s.set_search_local(m),
                "search:library-albums" => s.set_search_library_albums(m),
                _ => s.set_search_library_artists(m),
            }
        }
        s.set_search_busy(false);
        show_recent_searches(c);
        return;
    }
    let yt = streamed_source(c);
    let sc = soundcloud_source(c) || crate::core::soundcloud::is_link(&q);
    let yt = yt || sc;
    // At once, from disk: matches in your library (no network, no waiting).
    let saved = if yt { Default::default() } else { catalog::search_saved(&c.svc.spotify, &q) };
    for t in &saved.library.tracks {
        c.likes.heard(&t.uri, true);
    }
    let m = c.set_rows("search:library-tracks", saved.library.tracks.clone(), None);
    s.set_search_library_tracks(m);
    let m = c.set_cards("search:library-albums", saved.library.albums.clone());
    s.set_search_library_albums(m);
    let m = c.set_cards("search:library-artists", saved.library.artists.clone());
    s.set_search_library_artists(m);
    let m = c.set_rows("search:browsed", vec![], None);
    s.set_search_browsed(m);
    s.set_search_busy(true);
    let sp = c.svc.spotify.clone();
    let lib = c.svc.library.clone();
    // Spotify is only asked once typing pauses, for queries of 2+ characters;
    // a newer keystroke cancels the request before it is sent.
    let remote_ok = (yt || !not_logged_in(c)) && q.chars().count() >= 2;
    // Free: Spotify's own search page in the web player answers (its
    // limits are the account's own; the public Web API's shared quota is
    // what kept answering "busy"). The Web API stays the fallback.
    // (Not when everything plays from YouTube Music: it would start that player, ~450 MB,
    // for the search alone.)
    let all_youtube = c.svc.player.youtube_all();
    let web = remote_ok && !yt && !all_youtube && c.svc.player.engine.is_webplayer();
    let player = c.svc.player.clone();
    let ytm = c.svc.player.youtube.clone();
    let current = c.search_gen.clone();
    let browsed = saved.browsed;
    let hidden = saved.hidden;
    c.spawn(
        async move {
            let q2 = q.clone();
            let local = tokio::task::spawn_blocking(move || lib.lock().tracks(Some(&q2)).unwrap_or_default()).await.unwrap_or_default();
            // The page answers in ~1 s, so it is asked sooner than the API was.
            // (YouTube Music's own search has no shared quota to spare: sooner still.)
            tokio::time::sleep(std::time::Duration::from_millis(if yt { 220 } else if web { 280 } else { 450 })).await;
            if current.load(Ordering::SeqCst) != g {
                return None; // superseded: nothing sent to Spotify
            }
            let mut more = None;
            let mut remote = None;
            if web {
                // Asked again once when Spotify's page answers nothing or shows nothing at all:
                // seen right after its page loads (its app didn't draw the search yet). The Web
                // API, the fallback after that, is often busy.
                for attempt in 0..2 {
                    if current.load(Ordering::SeqCst) != g {
                        return None;
                    }
                    match player.web_search(&q).await {
                        Ok(mut rx) => match tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await {
                            // (An empty overview still waits for the songs tab, which follows.)
                            Ok(Some(m)) if m["error"].is_null() => {
                                remote = Some(Ok(catalog::from_web_search(&m["results"])));
                                more = Some(rx);
                                break;
                            }
                            other => {
                                log::info!("web search gave no answer ({:?}){}", other.map(|m| m.map(|m| m["error"].clone())), if attempt == 0 { "; asking again" } else { "; trying the Web API" });
                                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            }
                        },
                        Err(e) => {
                            log::info!("web search unavailable ({e:#}); trying the Web API");
                            break;
                        }
                    }
                }
            }
            if remote_ok && yt {
                remote = Some(if sc { ytm.search_soundcloud(&q).await } else { ytm.search(&q).await });
            } else if remote_ok && remote.is_none() {
                let spotify = catalog::search(&sp, &q);
                remote = Some(if all_youtube { first_found(spotify, ytm.search(&q)).await } else { spotify.await });
            }
            Some((q, local, remote, more))
        },
        move |c, r| {
            let Some((q, local, remote, more)) = r else { return };
            if c.search_gen.load(Ordering::SeqCst) != g || c.page != Page::Search {
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_search_busy(false);
            let albums = local_albums(&local);
            let tracks: Vec<Track> = local.iter().take(10).map(local_track).collect();
            let m = c.set_rows("search:local-tracks", tracks, None);
            s.set_search_local_tracks(m);
            let m = c.set_cards("search:local", albums.into_iter().take(12).collect());
            s.set_search_local(m);
            match remote {
                Some(Ok(r)) => {
                    set_error(c, "");
                    if let Some(t) = r.tracks.first() {
                        c.svc.player.warm(t);
                    }
                    let m = c.set_rows("search:tracks", with_hidden(&hidden, r.tracks), None);
                    s.set_search_tracks(m);
                    c.load_liked_flags("search:tracks", None);
                    let m = c.set_cards("search:top", r.top.into_iter().collect());
                    s.set_search_top(m);
                    let m = c.set_cards("search:artists", r.artists);
                    s.set_search_artists(m);
                    let m = c.set_cards("search:albums", r.albums);
                    s.set_search_albums(m);
                    let m = c.set_cards("search:playlists", r.playlists);
                    s.set_search_playlists(m);
                    // The full songs tab follows the overview's first songs.
                    if let Some(mut rx) = more {
                        let hidden = hidden.clone();
                        c.spawn(
                            async move {
                                match tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await {
                                    Ok(Some(m)) if m["phase"] == 2 => Some(catalog::from_web_search(&m["results"]).tracks),
                                    _ => None,
                                }
                            },
                            move |c, tracks| {
                                let Some(tracks) = tracks.filter(|t| !t.is_empty()) else { return };
                                if c.search_gen.load(Ordering::SeqCst) != g {
                                    return;
                                }
                                let Some(ui) = c.ui() else { return };
                                // The songs tab (with albums) first, then the
                                // overview's other songs.
                                let mut tracks = tracks;
                                if let Some((shown, _)) = c.rows("search:tracks") {
                                    let have: std::collections::HashSet<String> = tracks.iter().map(|t| t.uri.clone()).collect();
                                    tracks.extend(shown.iter().filter(|t| !have.contains(&t.uri)).cloned());
                                }
                                let m = c.set_rows("search:tracks", with_hidden(&hidden, tracks), None);
                                ui.global::<State>().set_search_tracks(m);
                                c.load_liked_flags("search:tracks", None);
                            },
                        );
                    }
                    // A search whose results stayed on screen is worth remembering.
                    slint::Timer::single_shot(std::time::Duration::from_millis(2500), move || {
                        super::on(move |c| {
                            if c.search_gen.load(Ordering::SeqCst) == g {
                                remember_search(c, &q);
                            }
                        })
                    });
                }
                Some(Err(e)) => {
                    let msg = e.to_string();
                    let kind = error_kind(&msg);
                    if kind == "other" {
                        set_error(c, &msg);
                        return;
                    }
                    // Spotify can't answer right now: say so calmly, show what
                    // Liquify has, and search again by itself when Spotify is back.
                    let m = c.set_rows("search:browsed", browsed, None);
                    s.set_search_browsed(m);
                    c.load_liked_flags("search:browsed", None);
                    // (What the last words found isn't what these did.)
                    let m = c.set_rows("search:tracks", hidden.clone(), None);
                    s.set_search_tracks(m);
                    c.load_liked_flags("search:tracks", None);
                    s.set_search_top(c.set_cards("search:top", vec![]));
                    s.set_search_artists(c.set_cards("search:artists", vec![]));
                    s.set_search_albums(c.set_cards("search:albums", vec![]));
                    s.set_search_playlists(c.set_cards("search:playlists", vec![]));
                    let found = ["search:browsed", "search:tracks", "search:library-tracks", "search:local-tracks"].iter().any(|l| c.rows(l).is_some_and(|(r, _)| !r.is_empty()))
                        || ["search:local", "search:library-albums", "search:library-artists"].iter().any(|l| c.card(l, 0).is_some());
                    s.set_search_note(ss(match (kind, found) {
                        ("offline", true) => "You're offline. These are matches from your library and songs you've browsed.",
                        ("offline", false) => "You're offline, and nothing kept here matches. Liquify searches again when the connection is back.",
                        _ if yt => "YouTube Music didn't answer. Liquify searches again by itself.",
                        (_, true) => "Spotify's search is busy right now. Here are matches from your library and songs you've browsed; Spotify's results appear on their own when it answers.",
                        _ => "Spotify's search is busy right now. Its results appear on their own when it answers.",
                    }));
                    c.page_failed = true;
                    if kind == "offline" {
                        super::net::lost(c);
                    }
                }
                None => {}
            }
        },
    );
}

/// What Spotify finds. When it's busy, away or just slow: whoever answers first, it or YouTube
/// Music (asked only then).
async fn first_found<T>(spotify: impl Future<Output = anyhow::Result<T>>, tube: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    use futures_util::future::{Either, select};
    const PATIENCE: std::time::Duration = std::time::Duration::from_millis(900);
    let (mut spotify, tube) = (std::pin::pin!(spotify), std::pin::pin!(tube));
    let failed = match tokio::time::timeout(PATIENCE, &mut spotify).await {
        Ok(Ok(found)) => return Ok(found),
        Ok(Err(e)) => e,
        Err(_) => match select(spotify, tube).await {
            Either::Left((Ok(found), _)) | Either::Right((Ok(found), _)) => return Ok(found),
            Either::Left((Err(e), tube)) => return tube.await.map_err(|_| e),
            Either::Right((Err(_), spotify)) => return spotify.await,
        },
    };
    log::info!("Spotify's search: {failed:#}; YouTube Music's instead");
    tube.await.map_err(|_| failed)
}

pub(crate) fn show_recent_searches(c: &mut Ctx) {
    let recent = crate::core::config::load_settings().recent_searches;
    if let Some(ui) = c.ui() {
        let m: Vec<slint::SharedString> = recent.iter().map(ss).collect();
        ui.global::<State>().set_recent_searches(slint::ModelRc::new(slint::VecModel::from(m)));
    }
}

/// Newest first, no repeats (case-insensitive), at most 8.
pub(crate) fn push_recent(list: &mut Vec<String>, q: &str) {
    let q = q.trim();
    if q.chars().count() < 2 {
        return;
    }
    list.retain(|x| !x.eq_ignore_ascii_case(q));
    list.insert(0, q.to_string());
    list.truncate(8);
}

pub(crate) fn remember_search(c: &mut Ctx, q: &str) {
    let _ = crate::core::config::change_settings(|st| push_recent(&mut st.recent_searches, q));
    show_recent_searches(c);
}

pub(crate) fn forget_search(c: &mut Ctx, q: Option<&str>) {
    let _ = crate::core::config::change_settings(|st| match q {
        Some(q) => st.recent_searches.retain(|x| x != q),
        None => st.recent_searches.clear(),
    });
    show_recent_searches(c);
}

// ------------------------------------------------------------------ library

pub(crate) fn library(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let tab = s.get_library_tab().to_string();
    let m = c.set_cards("grid", vec![]);
    s.set_grid_cards(m);
    s.set_grid_empty(ss(""));
    let signed_out = not_logged_in(c);
    let sp = c.svc.spotify.clone();
    let t2 = tab.clone();
    let from_youtube = youtube_source(c);
    let ytm = c.svc.player.youtube.clone();
    // (A phone's Library is all there is; the desktop has them under Local Music.)
    let here = (tab == "playlists" && s.get_phone()).then(|| c.svc.library.clone());
    c.spawn_page(
        async move {
            // What's liked, wherever it's kept, and the playlists kept here (no account needed).
            let mut yt: Vec<Card> = (t2 == "playlists").then(super::liked::card).into_iter().collect();
            if let Some(lib) = here {
                let mut mine = tokio::task::spawn_blocking(move || local_playlists(&lib.lock())).await.unwrap_or_default();
                mine.iter_mut().for_each(|p| p.subtitle.push_str(" · on this phone"));
                yt.extend(mine);
            }
            if from_youtube {
                if ytm.account().is_some() {
                    // (Its Liked Music is a tab of Liked Songs.)
                    yt.extend(ytm.library(&t2).await?.into_iter().filter(|c| c.uri != youtube::LIKED_MUSIC));
                }
                return Ok((yt, vec![]));
            }
            if signed_out {
                return Ok((yt, vec![]));
            }
            match t2.as_str() {
                "albums" => catalog::saved_albums(&sp, 500).await.map(|v| (v, vec![])),
                "artists" => catalog::followed_artists(&sp).await.map(|v| (v, vec![])),
                _ => catalog::my_playlists(&sp, 500).await.map(|v| {
                    let mut cards = yt;
                    cards.extend(v.iter().map(|(c, _)| c.clone()));
                    (cards, v)
                }),
            }
        },
        move |c, r| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            // Another tab was picked meanwhile: its own answer fills the page.
            if s.get_library_tab().as_str() != tab {
                if tab == "playlists" && !from_youtube && let Ok((_, pl)) = r {
                    c.my_playlists = pl;
                }
                return;
            }
            s.set_loading(false);
            match r {
                Ok((cards, pl)) => {
                    if tab == "playlists" && !from_youtube {
                        c.my_playlists = pl;
                    }
                    set_error(c, "");
                    s.set_grid_empty(ss(match tab.as_str() {
                        "albums" => "No saved albums yet. Tap ♥ on an album to save it.",
                        "artists" => "You don't follow any artists yet.",
                        _ => "No playlists yet.",
                    }));
                    let m = c.set_cards("grid", cards);
                    s.set_grid_cards(m);
                }
                Err(e) => set_error(c, &e.to_string()),
            }
        },
    );
}

// ------------------------------------------------------------------ local

/// The playlists kept on this device, each with its first song's picture.
pub(crate) fn local_playlists(l: &crate::core::library::Library) -> Vec<Card> {
    let first = |id| l.playlist(id).unwrap_or_default().into_iter().next().map(|t| t.art).unwrap_or_default();
    let all = l.playlists().unwrap_or_default().into_iter();
    all.map(|p| Card { kind: CardKind::LocalPlaylist, id: p.id.to_string(), art: first(p.id), title: p.name, subtitle: model::songs(p.track_count), ..Default::default() }).collect()
}

pub(crate) fn local(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let tab = s.get_local_tab().to_string();
    let lib = c.svc.library.clone();
    let t2 = tab.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                match t2.as_str() {
                    "playlists" => (local_playlists(&l), vec![], false),
                    "tracks" => {
                        let t = l.tracks(None).unwrap_or_default();
                        let empty = t.is_empty();
                        (vec![], t.iter().map(local_track).collect(), empty)
                    }
                    _ => {
                        let t = l.tracks(None).unwrap_or_default();
                        (local_albums(&t), vec![], t.is_empty())
                    }
                }
            })
            .await
            .unwrap_or_default()
        },
        move |c, (cards, rows, empty)| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            if s.get_local_tab().as_str() != tab {
                return;
            }
            s.set_loading(false);
            s.set_grid_empty(ss(if empty {
                if cfg!(target_os = "android") { "Songs in this phone's Music and Download folders show up here (MP3, FLAC, Opus, M4A …)." } else { "No music found yet. Add the folders that hold your music (FLAC, MP3, WAV, Ogg, Opus, M4A …)." }
            } else if tab == "playlists" && cards.is_empty() {
                if s.get_phone() { "Create one, then add songs to it from their menu." } else { "Create one, then add songs to it with their + button." }
            } else {
                ""
            }));
            let m = c.set_cards("grid", cards);
            s.set_grid_cards(m);
            let m = c.set_rows("grid-rows", rows, None);
            s.set_grid_rows(m);
        },
    );
}

// ------------------------------------------------------------------ detail pages

pub(crate) fn clear_detail(c: &mut Ctx, kind: &str, title: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_d_gen(s.get_d_gen().wrapping_add(1));
    s.set_d_kind(ss(kind));
    s.set_d_title(ss(title));
    s.set_d_liked(ss(""));
    s.set_d_subtitle(ss(""));
    s.set_d_meta(ss(""));
    s.set_d_has_image(false);
    s.set_d_round(kind == "Artist");
    s.set_d_can_save(false);
    s.set_d_saved(false);
    s.set_d_can_shuffle(true);
    s.set_d_editable(false);
    s.set_d_can_rename(false);
    s.set_d_can_export(false);
    s.set_d_can_delete(false);
    s.set_d_rows_title(ss(""));
    s.set_d_cards_title(ss(""));
    s.set_d_reco_title(ss(""));
    s.set_d_reco_loading(false);
    s.set_d_can_smart(matches!(kind, "Local album" | "Local playlist"));
    s.set_d_can_download(matches!(kind, "Album" | "Playlist"));
    s.set_d_tint(slint::Color::from_rgb_u8(58, 63, 106));
    s.set_d_glow(slint::Color::from_rgb_u8(91, 100, 200));
    let m = c.set_rows("detail", vec![], None);
    s.set_d_rows(m);
    let m = c.set_cards("detail-cards", vec![]);
    s.set_d_cards(m);
    let m = c.set_rows("reco", vec![], None);
    s.set_d_reco(m);
    c.detail = Default::default();
    c.hearts.merged.clear();
    c.hearts.shown = None;
}

// ------------------------------------------------------------------ recommended songs

/// Recommendations shown at a time under a list; as many again are kept to
/// replace songs that get added.
const RECO_SHOWN: usize = 10;

/// "Recommended songs" under the open list: Spotify's own picks for a
/// Spotify list (as its apps show under a playlist), songs from the library
/// for local music. Once per visit; Refresh (`refresh`) brings others, the
/// ones already shown are skipped.
pub(crate) fn load_reco(c: &mut Ctx, refresh: bool) {
    let key = super::actions::detail_key(c);
    if key.is_empty() || key.starts_with("artist:") || (!refresh && c.detail.reco_key == key) {
        return;
    }
    let rows = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
    if rows.is_empty() {
        return;
    }
    let local = rows.iter().all(|t| t.is_local());
    if !local && (not_logged_in(c) || c.detail.local_playlist.is_some()) {
        return;
    }
    c.detail.reco_key = key.clone();
    if !refresh {
        c.detail.reco_shown.clear();
    }
    let mut skip: Vec<String> = rows.iter().map(|t| t.target().to_string()).collect();
    skip.extend(c.detail.reco_shown.iter().cloned());
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let sub = match key.split(':').next().unwrap_or("") {
        "playlist" => "Based on what's in this playlist",
        "liked" => "Based on your liked songs",
        "album" => "Based on this album",
        "local-album" => "From your music, based on this album",
        _ => "From your music, based on this playlist",
    };
    s.set_d_reco_title(ss("Recommended songs"));
    s.set_d_reco_sub(ss(sub));
    s.set_d_reco_add(c.detail.editable && (c.detail.local_playlist.is_some() || !c.detail.playlist_id.is_empty()));
    s.set_d_reco_loading(true);
    let n = RECO_SHOWN * 2;
    if local {
        let lib = c.svc.library.clone();
        c.spawn_page(
            async move {
                tokio::task::spawn_blocking(move || {
                    let (all, plays) = {
                        let l = lib.lock();
                        (l.tracks(None).unwrap_or_default(), l.play_counts().unwrap_or_default())
                    };
                    let paths: std::collections::HashSet<&str> = rows.iter().map(|t| t.path.as_str()).collect();
                    let seeds: Vec<LocalTrack> = all.iter().filter(|t| paths.contains(t.path.as_str())).cloned().collect();
                    let skip = skip.into_iter().collect();
                    crate::core::recommend::local_picks(&all, &seeds, &skip, &plays, n, rand::random()).iter().map(local_track).collect::<Vec<Track>>()
                })
                .await
                .unwrap_or_default()
            },
            move |c, picks| show_reco(c, &key, Ok(picks)),
        );
        return;
    }
    let sp = c.svc.spotify.clone();
    let ctx = c.detail.uri.clone();
    let ctx = if ctx.starts_with("spotify:playlist:") { ctx } else { String::new() };
    // Liked Songs: the newest likes say most about taste now.
    let seeds: Vec<String> = rows.iter().filter(|t| t.uri.starts_with("spotify:track:")).map(|t| t.uri.clone()).take(50).collect();
    c.spawn_page(async move { catalog::recommended(&sp, &ctx, &seeds, &skip, n).await }, move |c, r| show_reco(c, &key, r));
}

fn show_reco(c: &mut Ctx, key: &str, r: anyhow::Result<Vec<Track>>) {
    if super::actions::detail_key(c) != key {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_d_reco_loading(false);
    let mut picks = match r {
        Ok(p) => p,
        Err(e) => {
            log::info!("recommended songs unavailable: {e:#}");
            vec![]
        }
    };
    if picks.is_empty() {
        // Nothing new: what's shown stays (a refresh); none at all, no section.
        if c.rows("reco").is_none_or(|(r, _)| r.is_empty()) {
            s.set_d_reco_title(ss(""));
        } else {
            c.toast("No other recommendations right now", false);
        }
        return;
    }
    c.detail.reco_spare = picks.split_off(picks.len().min(RECO_SHOWN));
    c.detail.reco_shown.extend(picks.iter().map(|t| t.target().to_string()));
    let m = c.set_rows("reco", picks, None);
    s.set_d_reco(m);
    c.load_liked_flags("reco", None);
}

/// "Add" on a recommended song: into the open list (at its end), shown at
/// once; a spare recommendation takes its place.
pub(crate) fn reco_add(c: &mut Ctx, i: usize) {
    let Some((reco, _)) = c.rows("reco") else { return };
    let mut reco = reco.to_vec();
    if i >= reco.len() {
        return;
    }
    let mut t = reco.remove(i);
    if !c.detail.reco_spare.is_empty() {
        let spare = c.detail.reco_spare.remove(0);
        c.detail.reco_shown.push(spare.target().to_string());
        reco.push(spare);
    }
    let (mut rows, ctx) = c.rows("detail").map(|(r, x)| (r.to_vec(), x.cloned())).unwrap_or_default();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let name = s.get_d_title().to_string();
    if let Some(id) = c.detail.local_playlist {
        let (lib, song) = (c.svc.library.clone(), t.clone());
        c.spawn(async move { tokio::task::spawn_blocking(move || lib.lock().playlist_add_song(id, &song)).await? }, |c, r| {
            if let Err(e) = r {
                c.toast(format!("Couldn't add the song: {e:#}"), true);
            }
        });
    } else if !c.detail.playlist_id.is_empty() {
        let (sp, id, uri) = (c.svc.spotify.clone(), c.detail.playlist_id.clone(), t.uri.clone());
        c.spawn(async move { catalog::playlist_add(&sp, &id, &[uri]).await }, |c, r| {
            if let Err(e) = r {
                c.toast(format!("Couldn't add the song: {e:#}"), true);
            }
        });
        t.position = Some(rows.len() as u32);
    } else {
        return;
    }
    rows.push(t);
    let ms: u64 = rows.iter().map(|t| t.duration_ms).sum();
    s.set_d_meta(ss(format!("{} · {}", model::songs(rows.len()), model::fmt_total(ms))));
    let m = c.set_rows("detail", rows, ctx.clone());
    s.set_d_rows(m);
    c.load_liked_flags("detail", None);
    let m = c.set_rows("reco", reco, None);
    s.set_d_reco(m);
    c.load_liked_flags("reco", None);
    c.toast(format!("Added to {name}"), false);
}

/// Header artwork + tint colour from its palette.
fn header_art(c: &mut Ctx, art: Art) {
    if art.is_none() {
        return;
    }
    let cache = c.svc.art.clone();
    let size = c.thumb_px(240.0);
    let art = art.for_px(size);
    c.spawn_page(
        async move { cache.header(&art, size).await },
        |c, got| {
            let (Some(ui), Ok((img, palette))) = (c.ui(), got) else { return };
            let s = ui.global::<State>();
            s.set_d_image(super::to_image(&img));
            s.set_d_has_image(true);
            tint(&s, palette);
        },
    );
}

fn tint(s: &State, palette: crate::core::art::Palette) {
    let [r, g, b] = palette.accent;
    s.set_d_tint(slint::Color::from_rgb_u8(r, g, b).darker(0.35));
    s.set_d_glow(slint::Color::from_rgb_u8(r, g, b).brighter(0.15));
}

/// What's known of the page just opened, from the card or the song it was opened with: its
/// name, picture and colour are there at once, and what its service says goes over them.
pub(crate) fn known(c: &Ctx, title: &str, image: Option<slint::Image>) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_d_title().is_empty() {
        s.set_d_title(ss(title));
    }
    if let Some(image) = image.filter(|_| !s.get_d_has_image()) {
        if let Some(p) = image.to_rgba8() {
            tint(&s, crate::core::art::palette_of(p.as_bytes(), p.width(), p.height()));
        }
        s.set_d_image(image);
        s.set_d_has_image(true);
    }
}

/// A YouTube Music album, playlist or artist (`uri`: ytmusic:<kind>:<id>). Its songs play
/// on Liquify's own queue.
fn youtube_page(c: &mut Ctx, uri: String) {
    let kind = uri.split(':').nth(1).unwrap_or("").to_string();
    clear_detail(c, match kind.as_str() {
        "artist" => "Artist",
        "playlist" => "Playlist",
        _ => "Album",
    }, "");
    c.detail.album_numbers = kind == "album";
    let yt = c.svc.player.youtube.clone();
    let k = kind.clone();
    c.spawn_page(
        async move {
            match k.as_str() {
                "artist" => yt.artist(&uri).await,
                "playlist" => yt.playlist(&uri).await.map(|(h, t)| (h, t, vec![])),
                _ => yt.album(&uri).await.map(|(h, t)| (h, t, vec![])),
            }
        },
        move |c, r| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            match r {
                Ok((h, tracks, cards)) => {
                    s.set_d_kind(ss(&h.kind));
                    s.set_d_title(ss(&h.title));
                    s.set_d_subtitle(ss(&h.subtitle));
                    s.set_d_meta(ss(&h.meta));
                    s.set_d_can_save(false);
                    if kind == "artist" {
                        s.set_d_rows_title(ss(if tracks.is_empty() { "" } else { "Popular" }));
                        s.set_d_cards_title(ss(if cards.is_empty() { "" } else { "Discography" }));
                    }
                    c.detail.uri = h.uri.clone();
                    if h.uri == youtube::LIKED_MUSIC {
                        for t in &tracks {
                            c.likes.heard(&t.uri, true);
                        }
                        s.set_d_image(super::liked_cover());
                        s.set_d_has_image(true);
                    }
                    // Play starts with its first song: its audio is found now.
                    if let Some(t) = tracks.first() {
                        c.svc.player.warm(t);
                    }
                    let m = c.set_rows("detail", tracks, None);
                    s.set_d_rows(m);
                    let m = c.set_cards("detail-cards", cards);
                    s.set_d_cards(m);
                    header_art(c, h.art);
                }
                Err(e) => set_error(c, &e.to_string()),
            }
        },
    );
}

/// Downloads, a page of its own (as Wrapped): how much is here, the songs (in the order they
/// came: an album as it is), Save as MP3, and what's downloading now (the pill's, larger).
pub(crate) fn downloads(c: &mut Ctx) {
    let tracks = youtube::downloads();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_loading(false);
    s.set_dl_empty(tracks.is_empty());
    s.set_dl_can_open(cfg!(not(target_os = "android")));
    let ms: u64 = tracks.iter().map(|t| t.duration_ms).sum();
    s.set_dl_count(ss(model::thousands(tracks.len() as u64)));
    s.set_dl_count_label(ss(if tracks.len() == 1 { "song downloaded" } else { "songs downloaded" }));
    let long = model::fmt_total(ms);
    s.set_dl_summary(ss(if s.get_phone() { long } else { format!("{long} of music that plays without a connection") }));
    let spotify = tracks.iter().filter(|t| t.uri.starts_with("spotify:")).count();
    let soundcloud = tracks.iter().filter(|t| crate::core::soundcloud::is_soundcloud(&t.uri)).count();
    let youtube = tracks.len() - spotify - soundcloud;
    let m = c.set_rows("downloads", tracks, None);
    s.set_dl_songs(m);
    c.load_liked_flags("downloads", None);
    // (Off the UI thread: a file size for each song, and a folder read.)
    c.spawn_page(
        async move { tokio::task::spawn_blocking(move || (youtube::downloads_bytes(), crate::core::mp3::saved())).await.unwrap_or_default() },
        move |c, (bytes, mp3s)| {
            let Some(ui) = c.ui() else { return };
            let fact = |label: &str, value: String, note: &str| super::slint_ui::WrappedFact { label: ss(label), value: ss(value), note: ss(note) };
            let size = if bytes >= 1 << 30 { format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64) } else { format!("{} MB", (bytes + (1 << 19)) >> 20) };
            let facts = vec![
                fact("On this device", size, "out of the cache's reach"),
                fact("Saved as MP3", model::thousands(mp3s as u64), "in Music/Liquify"),
                fact("From YouTube Music", model::thousands(youtube as u64), if youtube == 1 { "song" } else { "songs" }),
                fact("From Spotify", model::thousands(spotify as u64), "through YouTube Music"),
            ];
            let facts = facts.into_iter().chain((soundcloud > 0).then(|| fact("From SoundCloud", model::thousands(soundcloud as u64), if soundcloud == 1 { "song" } else { "songs" }))).collect::<Vec<_>>();
            ui.global::<State>().set_dl_facts(ModelRc::new(VecModel::from(facts)));
        },
    );
}

fn album(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Album", "");
    c.detail.album_numbers = true;
    let sp = c.svc.spotify.clone();
    c.spawn_page(async move { catalog::album(&sp, &id).await }, |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok((h, tracks)) => {
                s.set_d_kind(ss(&h.kind));
                s.set_d_title(ss(&h.title));
                s.set_d_subtitle(ss(&h.subtitle));
                s.set_d_meta(ss(&h.meta));
                s.set_d_can_save(true);
                c.detail.uri = h.uri.clone();
                let m = c.set_rows("detail", tracks, Some(h.uri.clone()));
                s.set_d_rows(m);
                header_art(c, h.art);
                c.load_liked_flags("detail", Some(h.uri));
                load_reco(c, false);
            }
            Err(e) => set_error(c, &e.to_string()),
        }
    });
}

fn playlist(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Playlist", "");
    let sp = c.svc.spotify.clone();
    let my_id = c.me.as_ref().map(|m| m.id.clone()).unwrap_or_default();
    // 1. At once: the playlist as the last visit stored it (disk only).
    let cached = catalog::playlist_cached(&sp, &id, &my_id);
    let mut shown = String::new();
    if let Some(v) = &cached {
        playlist_header(c, &v.header, &id);
        if !v.tracks.is_empty() {
            let rows = c.set_rows("detail", v.tracks.clone(), Some(v.header.uri.clone()));
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_d_rows(rows);
                s.set_loading(false);
            }
            c.load_liked_flags("detail", (!v.header.own).then(|| v.header.uri.clone()));
            shown = v.revision.clone();
            load_reco(c, false);
        }
    }
    // 2. Spotify's current version. Rows that didn't change aren't touched.
    let id2 = id.clone();
    let t0 = std::time::Instant::now();
    c.spawn_page(async move { catalog::playlist_open(&sp, &id2, &my_id).await }, move |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok(v) => {
                log::debug!("playlist {id}: {} of {} rows in {:?} (cached revision {})", v.tracks.len(), v.total, t0.elapsed(), if shown == v.revision { "current" } else { "old/none" });
                playlist_header(c, &v.header, &id);
                let last = v.tracks.len() >= v.total;
                let n = v.tracks.len();
                if shown.is_empty() || !c.patch_rows("detail", 0, v.tracks.clone(), last) {
                    let rows = c.set_rows("detail", v.tracks, Some(v.header.uri.clone()));
                    s.set_d_rows(rows);
                }
                if shown.is_empty() {
                    c.load_liked_flags("detail", (!v.header.own).then(|| v.header.uri.clone()));
                }
                load_reco(c, false);
                // 3. The rest of a long list, in order, from the same revision.
                if !last {
                    playlist_rest(c, id, v.revision, n, v.total);
                }
            }
            Err(e) if shown.is_empty() => set_error(c, &e.to_string()),
            Err(e) => log::info!("playlist {id}: showing the saved copy ({e:#})"),
        }
    });
}

fn playlist_header(c: &mut Ctx, h: &catalog::Header, id: &str) {
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_title(ss(&h.title));
        s.set_d_subtitle(ss(&h.subtitle));
        s.set_d_meta(ss(&h.meta));
        s.set_d_can_save(!h.own);
        s.set_d_editable(h.own);
        s.set_d_can_rename(h.own);
        // Spotify offers Smart Shuffle on your own playlists (Premium).
        s.set_d_can_smart(h.own && premium(c));
    }
    let art_changed = c.detail.uri != h.uri || c.detail.snapshot != h.snapshot;
    c.detail.uri = h.uri.clone();
    c.detail.playlist_id = id.to_string();
    c.detail.snapshot = h.snapshot.clone();
    c.detail.editable = h.own;
    if art_changed {
        header_art(c, h.art.clone());
    }
}

/// More rows of the open list: if it's playing from Liquify's own queue, they join it.
fn list_grew(c: &Ctx, offset: usize, tracks: &[Track]) {
    if let Some((_, Some(context))) = c.rows("detail") {
        c.svc.player.list_grew(context, offset, tracks);
    }
}

/// Load rows `offset..total` of a playlist step by step (each step is three
/// metadata batches in parallel), patching them into place.
fn playlist_rest(c: &mut Ctx, id: String, revision: String, offset: usize, total: usize) {
    let sp = c.svc.spotify.clone();
    let (id2, rev2) = (id.clone(), revision.clone());
    c.spawn_page(async move { catalog::playlist_more(&sp, &id2, &rev2, offset).await }, move |c, r| match r {
        Ok(tracks) if !tracks.is_empty() => {
            let next = offset + tracks.len();
            let last = next >= total;
            list_grew(c, offset, &tracks);
            c.patch_rows("detail", offset, tracks, last);
            if last {
                if let (Some(ui), Some((rows, _))) = (c.ui(), c.rows("detail")) {
                    let ms: u64 = rows.iter().map(|t| t.duration_ms).sum();
                    ui.global::<State>().set_d_meta(ss(format!("{} · {}", crate::core::model::songs(rows.len()), crate::core::model::fmt_total(ms))));
                }
            } else {
                playlist_rest(c, id, revision, next, total);
            }
        }
        Ok(_) => {}
        Err(e) => log::info!("playlist {id}: rows from {offset} unavailable ({e:#})"),
    });
}

/// Spotify's Liked Songs as Spotify has them, with its own playback and picks.
pub(crate) fn liked(c: &mut Ctx) {
    clear_detail(c, "Playlist", "Liked Songs");
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_image(super::liked_cover());
        s.set_d_has_image(true);
        s.set_d_tint(slint::Color::from_rgb_u8(80, 60, 200));
        s.set_d_subtitle(ss(c.me.as_ref().map(|m| m.name.clone()).unwrap_or_default()));
        s.set_d_can_smart(premium(c));
    }
    let uri = c.me.as_ref().map(|m| format!("spotify:user:{}:collection", m.id)).unwrap_or_default();
    c.detail.uri = uri.clone();
    // At once: the list as last read, newest first.
    // The list always carries the Liked Songs context (for playback), even
    // when nothing is stored yet and the rows arrive from Spotify.
    let ctx = if uri.is_empty() { None } else { Some(uri.clone()) };
    let cached = catalog::liked_cached(&c.svc.spotify, 5000);
    let (tracks, total) = cached.clone().unwrap_or_default();
    for t in &tracks {
        c.likes.heard(&t.uri, true);
    }
    let m = c.set_rows("detail", tracks, ctx);
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_rows(m);
        if cached.is_some() {
            s.set_d_meta(ss(crate::core::model::songs(total)));
            s.set_loading(false);
        }
    }
    load_reco(c, false);
    liked_page(c, 0);
}

/// Liked Songs from Spotify, page by page, patched over what's shown.
fn liked_page(c: &mut Ctx, offset: usize) {
    let sp = c.svc.spotify.clone();
    c.spawn_page(async move { catalog::liked_page(&sp, offset).await }, move |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        match r {
            Ok((tracks, total, more)) => {
                for t in &tracks {
                    c.likes.heard(&t.uri, true);
                }
                let n = tracks.len();
                let last = !(more && offset + n < 5000 && n > 0);
                list_grew(c, offset, &tracks);
                c.patch_rows("detail", offset, tracks, last);
                s.set_d_meta(ss(crate::core::model::songs(total)));
                load_reco(c, false);
                if last {
                    s.set_loading(false);
                } else {
                    liked_page(c, offset + n);
                }
            }
            Err(e) => {
                s.set_loading(false);
                if c.rows("detail").is_none_or(|(r, _)| r.is_empty()) {
                    set_error(c, &e.to_string());
                }
            }
        }
    });
}

fn artist(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Artist", "");
    let sp = c.svc.spotify.clone();
    c.spawn_page(async move { catalog::artist(&sp, &id).await }, |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok((h, top, albums)) => {
                s.set_d_title(ss(&h.title));
                s.set_d_subtitle(ss(&h.subtitle));
                s.set_d_meta(ss(&h.meta));
                s.set_d_rows_title(ss(if top.is_empty() { "" } else { "Popular" }));
                s.set_d_cards_title(ss("Discography"));
                s.set_d_can_save(false);
                c.detail.uri = h.uri.clone();
                let m = c.set_rows("detail", top, None);
                s.set_d_rows(m);
                let m = c.set_cards("detail-cards", albums.into_iter().take(60).collect());
                s.set_d_cards(m);
                header_art(c, h.art);
                c.load_liked_flags("detail", None);
            }
            Err(e) => set_error(c, &e.to_string()),
        }
    });
}

fn local_album(c: &mut Ctx, key: String) {
    let (artist, album) = key.split_once('\u{1f}').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
    clear_detail(c, "Local album", &album);
    c.detail.album_numbers = true;
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let all = lib.lock().tracks(Some(&album)).unwrap_or_default();
                all.into_iter().filter(|t| album_key(t) == key).collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        },
        move |c, tracks| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            let total: u64 = tracks.iter().map(|t| t.duration_ms).sum();
            let year = tracks.iter().find_map(|t| t.year);
            s.set_d_subtitle(ss(match year {
                Some(y) => format!("{artist} · {y}"),
                None => artist.clone(),
            }));
            let fmt = tracks.first().map(|t| local_track(t).quality).unwrap_or_default();
            s.set_d_meta(ss(format!("{} · {} · {}", crate::core::model::songs(tracks.len()), model::fmt_total(total), fmt)));
            let art = tracks.first().map(|t| Art::File(t.path.clone())).unwrap_or_default();
            let rows: Vec<Track> = tracks.iter().map(local_track).collect();
            let m = c.set_rows("detail", rows, None);
            s.set_d_rows(m);
            header_art(c, art);
            load_reco(c, false);
        },
    );
}

fn local_playlist(c: &mut Ctx, id: i64) {
    clear_detail(c, "Local playlist", "");
    c.detail.local_playlist = Some(id);
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                let name = l.playlists().unwrap_or_default().into_iter().find(|p| p.id == id).map(|p| p.name).unwrap_or_default();
                (name, l.playlist(id).unwrap_or_default())
            })
            .await
            .unwrap_or_default()
        },
        |c, (name, rows)| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            s.set_d_title(ss(&name));
            s.set_d_editable(true);
            s.set_d_can_rename(true);
            s.set_d_can_delete(true);
            s.set_d_can_export(cfg!(not(target_os = "android")));
            c.detail.editable = true;
            let total: u64 = rows.iter().map(|t| t.duration_ms).sum();
            s.set_d_meta(ss(format!("{} · {}", crate::core::model::songs(rows.len()), model::fmt_total(total))));
            // (Smart Shuffle's songs come from the music here: into a list of it.)
            s.set_d_can_smart(!rows.is_empty() && rows.iter().all(|t| t.is_local()));
            s.set_d_can_shuffle(!rows.is_empty());
            s.set_d_can_download(rows.iter().any(youtube::can_download));
            let art = rows.first().map(|t| t.art.clone()).unwrap_or_default();
            let m = c.set_rows("detail", rows, None);
            s.set_d_rows(m);
            header_art(c, art);
            load_reco(c, false);
        },
    );
}

/// Open a card (album/playlist/artist/…).
pub(crate) fn open_card(c: &mut Ctx, kind: &str, id: &str) {
    let page = match CardKind::parse(kind) {
        Some(CardKind::Album) => Page::Album(id.into()),
        Some(CardKind::Playlist) => Page::Playlist(id.into()),
        Some(CardKind::Artist) => Page::Artist(id.into()),
        Some(CardKind::LocalAlbum) => Page::LocalAlbum(id.into()),
        Some(CardKind::LocalPlaylist) => match id.parse() {
            Ok(n) => Page::LocalPlaylist(n),
            Err(_) => return,
        },
        Some(CardKind::Liked) => Page::Liked(super::liked::Shelf::All),
        // A YouTube Music or SoundCloud song on a shelf: it plays, with its radio after it.
        Some(CardKind::Track) if youtube::is_streamed(id) => {
            return play_card(c, Card { kind: CardKind::Track, id: id.into(), uri: id.into(), ..Default::default() });
        }
        _ => return,
    };
    if matches!(page, Page::Album(_) | Page::Playlist(_) | Page::Artist(_)) && !youtube::is_streamed(id) && not_logged_in(c) {
        c.toast_link("Sign in with Spotify to open this.", "Sign in", super::SPOTIFY_SIGNIN.to_string());
        return;
    }
    c.navigate(page, true);
}

/// Play a card directly (hover play button).
pub(crate) fn play_card(c: &mut Ctx, card: Card) {
    if youtube::is_streamed(&card.uri) {
        let (yt, p, uri) = (c.svc.player.youtube.clone(), c.svc.player.clone(), card.uri.clone());
        c.spawn(
            async move {
                let tracks = yt.tracks_of(&uri).await?;
                if tracks.is_empty() {
                    anyhow::bail!("Nothing to play");
                }
                p.play_list(tracks, 0, None).await
            },
            |c, r| {
                if let Err(e) = r {
                    c.player_error(e);
                }
            },
        );
        return;
    }
    match card.kind {
        CardKind::Album | CardKind::Playlist | CardKind::Artist => {
            let p = c.svc.player.clone();
            let uri = card.uri.clone();
            c.spawn(async move { p.play_context(&uri, false).await }, |c, r| {
                if let Err(e) = r {
                    c.player_error(e);
                }
            });
        }
        CardKind::Liked => {
            let p = c.svc.player.clone();
            if !super::liked::only_spotify(c) {
                let all = super::liked::tracks(c);
                c.spawn(
                    async move {
                        let all = all.await;
                        anyhow::ensure!(!all.is_empty(), "Nothing liked yet");
                        p.play_list(all, 0, None).await
                    },
                    |c, r| {
                        if let Err(e) = r {
                            c.player_error(e);
                        }
                    },
                );
            } else if let Some(uri) = c.me.as_ref().map(|m| format!("spotify:user:{}:collection", m.id)) {
                c.spawn(async move { p.play_context(&uri, false).await }, |c, r| {
                    if let Err(e) = r {
                        c.player_error(e);
                    }
                });
            }
        }
        CardKind::LocalAlbum | CardKind::LocalPlaylist => {
            let lib = c.svc.library.clone();
            let p = c.svc.player.clone();
            c.spawn(
                async move {
                    let tracks = tokio::task::spawn_blocking(move || {
                        let l = lib.lock();
                        if card.kind == CardKind::LocalPlaylist {
                            return card.id.parse().ok().and_then(|id| l.playlist(id).ok()).unwrap_or_default();
                        }
                        let album = card.id.split_once('\u{1f}').map(|(_, b)| b.to_string()).unwrap_or_default();
                        l.tracks(Some(&album)).unwrap_or_default().iter().filter(|t| album_key(t) == card.id).map(local_track).collect()
                    })
                    .await
                    .unwrap_or_default();
                    if tracks.is_empty() {
                        return Err(anyhow::anyhow!("Nothing to play"));
                    }
                    p.play_list(tracks, 0, None).await
                },
                |c, r| {
                    if let Err(e) = r {
                        c.player_error(e);
                    }
                },
            );
        }
        CardKind::Track => {}
    }
}

/// Re-run after a scan/import finished while a local page is open. On Home
/// only the local sections are rebuilt — no Spotify requests.
pub(crate) fn refresh_local_if_open(c: &mut Ctx) {
    match c.page {
        Page::Local | Page::Wrapped | Page::Downloads => c.reload(),
        Page::Home => home_local(c),
        _ => {}
    }
}

#[allow(dead_code)]
pub(crate) fn current_page_is_detail(c: &Ctx) -> bool {
    !matches!(c.page, Page::Home | Page::Search | Page::Library | Page::Local | Page::Settings | Page::Wrapped | Page::Downloads | Page::Games)
}

#[allow(dead_code)]
fn _with_unused() {
    with(|_| ());
}

#[cfg(test)]
mod search_tests {
    use super::push_recent;

    #[test]
    fn recent_searches_are_newest_first_unique_and_capped() {
        let mut v = vec![];
        for q in ["daft", "Muse", "x", "DAFT", "a1", "a2", "a3", "a4", "a5", "a6", "a7"] {
            push_recent(&mut v, q);
        }
        assert_eq!(v.len(), 8);
        assert_eq!(v[0], "a7");
        assert!(v.contains(&"DAFT".to_string()) && !v.contains(&"daft".to_string()));
        assert!(!v.contains(&"x".to_string()), "single letters aren't kept");
    }

    /// Live (0.8): Spotify's search was busy, waited, was busy again: 4 s of nothing.
    #[tokio::test]
    async fn a_search_shows_who_answers_first() {
        use super::first_found;
        async fn after(ms: u64, r: Result<&'static str, &'static str>) -> anyhow::Result<&'static str> {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            r.map_err(|e| anyhow::anyhow!(e))
        }
        let never = || async { panic!("asked for nothing") };
        assert_eq!(first_found(after(50, Ok("s")), never()).await.unwrap(), "s", "quick enough: nobody else is asked");
        let asked = std::time::Instant::now();
        assert_eq!(first_found(after(9000, Ok("s")), after(100, Ok("y"))).await.unwrap(), "y");
        assert_eq!(first_found(after(0, Err("busy")), after(100, Ok("y"))).await.unwrap(), "y");
        assert_eq!(first_found(after(1100, Ok("s")), after(9000, Ok("y"))).await.unwrap(), "s");
        assert!(asked.elapsed().as_secs() < 5);
        // Neither: why Spotify didn't is what's said.
        assert_eq!(first_found(after(1100, Err("busy")), after(50, Err("away"))).await.unwrap_err().to_string(), "busy");
        assert_eq!(first_found(after(0, Err("busy")), after(50, Err("away"))).await.unwrap_err().to_string(), "busy");
    }
}
