//! The heart: what a press does, what it says before and after, its card, and the likes on
//! their way to an account. Which song is where is `core/likes.rs`; Spotify's own queue is
//! `core/writes.rs`, YouTube Music's and SoundCloud's is here (kept in the library, table
//! `like_queue`).

use super::slint_ui::{HeartPlace, Hearts as UiHearts, State};
use super::{Ctx, interaction, on, ss, ts};
use crate::core::catalog;
use crate::core::likes::{self, Change, Place, Places, Rule};
use crate::core::model::Track;
use crate::core::writes::{self, Edit};
use crate::core::{scaccount, soundcloud, youtube};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::HashMap;
use std::time::Duration;

/// The toast link that takes the last heart back.
pub(crate) const UNDO: &str = "liquify:undo-heart";
/// An account usually answers within ~0.6 s; after this the message says it hasn't.
const PATIENCE: Duration = Duration::from_millis(1200);

type Job = Box<dyn FnOnce() + Send>;
/// A like taken off this device: its key, the song as kept, when it was liked.
type Kept = (String, String, i64);

/// The last press, for its message and Undo.
struct Said {
    no: u64,
    song: Track,
    changes: Vec<Change>,
    kept: Vec<Kept>,
}

struct Card {
    song: Track,
    others: Vec<String>,
    /// Being looked for in the other service, and where it wasn't found.
    looking: Option<Place>,
    missing: Vec<Place>,
}

#[derive(Default)]
pub(crate) struct Hearts {
    pub rule: Rule,
    /// Spotify's Liked Songs as just read, for when no list of them is kept on disk.
    pub spotify: Vec<Track>,
    /// What the open list of likes was made from (see `liked.rs`): the same, the same list.
    pub shown: Option<super::liked::Made>,
    /// Everything liked, as one list: a row's other copies (see `liked.rs`).
    pub merged: HashMap<String, Vec<String>>,
    /// The library's writes, one after the other in the order pressed, off the UI thread.
    io: Option<tokio::sync::mpsc::UnboundedSender<Job>>,
    said: Option<Said>,
    presses: u64,
    card: Option<Card>,
    /// Likes on their way to YouTube Music and SoundCloud, and the one being sent.
    queue: Vec<(Track, bool)>,
    sending: Option<String>,
    /// Accounts whose session ended: theirs wait for the next sign-in.
    pub held: Vec<Place>,
    attempt: u32,
}

/// The accounts signed in.
pub(crate) fn signed(c: &Ctx) -> Places {
    let mut p = Places::default();
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        p.set(Place::Spotify, s.get_logged_in());
        p.set(Place::YouTube, s.get_yt_signed_in());
        p.set(Place::SoundCloud, s.get_sc_signed_in());
    }
    p
}

impl Ctx {
    /// A song's heart: liked, its places (or where a press puts it), waiting for an account.
    pub fn heart_of(&self, list: &str, key: &str, signed: Places) -> (bool, i32, bool) {
        let h = self.likes.heart(key, self.others(list, key));
        // (In one place's own list, the heart is that place's: a press there touches no other.)
        if let Some(p) = self.only(list) {
            let liked = h.places.has(p);
            return (liked, if liked || h.waiting { h.places.0 } else { p.bit() } as i32, h.waiting);
        }
        let liked = h.places.any();
        let places = if liked || h.waiting { h.places } else { likes::Likes::destination(key, self.hearts.rule, signed) };
        (liked, places.0 as i32, h.waiting)
    }

    /// The one place whose likes `list` is.
    fn only(&self, list: &str) -> Option<Place> {
        match self.page {
            super::Page::Liked(super::liked::Shelf::Only(p)) if list == "detail" => Some(p),
            _ => None,
        }
    }

    /// The other copies of a row that stands for several (everything liked, as one list).
    fn others(&self, list: &str, key: &str) -> &[String] {
        if list == "detail" { self.hearts.merged.get(key).map(Vec::as_slice).unwrap_or_default() } else { &[] }
    }
}

/// `t`'s likes elsewhere are kept under `key`: the same song as that account (or file) has it.
fn as_key(t: &Track, key: &str) -> Track {
    if t.target() == key {
        return t.clone();
    }
    let file = Place::account_of(key).is_none();
    Track {
        id: youtube::video_id(key).unwrap_or(key.rsplit(':').next().unwrap_or("")).to_string(),
        uri: if file { String::new() } else { key.to_string() },
        path: if file { key.to_string() } else { String::new() },
        title: t.title.clone(),
        artists: t.artists.iter().map(|(n, _)| (n.clone(), String::new())).collect(),
        album: t.album.clone(),
        duration_ms: t.duration_ms,
        art: t.art.clone(),
        playable: true,
        ..Default::default()
    }
}

// ------------------------------------------------------------ pressing

/// The song playing, as its row shows it or as it plays.
pub(crate) fn playing(c: &Ctx) -> Option<Track> {
    let np = &c.np;
    if !np.active() || np.ad || np.target.is_empty() {
        return None;
    }
    Some(c.track_by_key(&np.target).unwrap_or_else(|| {
        let account = Place::account_of(&np.target);
        Track {
            id: youtube::video_id(&np.target).unwrap_or("").to_string(),
            uri: if account.is_some() { np.target.clone() } else { String::new() },
            path: if account.is_some() { String::new() } else { np.target.clone() },
            title: np.title.clone(),
            artists: vec![(np.artist.clone(), np.artist_uri.clone())],
            album: np.album.clone(),
            album_id: np.album_uri.clone(),
            album_uri: np.album_uri.clone(),
            duration_ms: np.duration_ms,
            playable: true,
            art: np.art.clone(),
            quality: match account {
                Some(Place::YouTube) => "YouTube Music".into(),
                Some(Place::SoundCloud) => "SoundCloud".into(),
                _ => String::new(),
            },
            ..Default::default()
        }
    }))
}

pub(crate) fn press_current(c: &mut Ctx) {
    if let Some(t) = playing(c) {
        press(c, "", t, None);
    }
}

/// Just under the heart that was pressed.
pub(crate) fn hot_at(c: &Ctx) -> Option<(f32, f32)> {
    let ui = c.ui()?;
    let h = ui.global::<UiHearts>();
    Some((h.get_hot_x(), h.get_hot_y()))
}

/// A heart was pressed: `song` in to the setting's places, or out of the one it's in. In
/// several, its card opens (at `at`, else in the middle) and nothing is changed yet.
pub(crate) fn press(c: &mut Ctx, list: &str, song: Track, at: Option<(f32, f32)>) {
    let others = c.others(list, song.target()).to_vec();
    let Some(changes) = c.likes.press(song.target(), &others, c.hearts.rule, signed(c), c.only(list)) else {
        return choose(c, song, others, at);
    };
    if changes.is_empty() {
        let place = c.likes.heart(song.target(), &others).places.names();
        return c.toast(format!("In {place}, which is signed out. Sign in to change it"), true);
    }
    change(c, song, changes, vec![]);
}

/// Makes `changes` to `song`'s likes: shown at once, kept in the library, sent to the
/// accounts, and said. `kept`: likes this device gets back as they were (Undo).
fn change(c: &mut Ctx, song: Track, changes: Vec<Change>, kept: Vec<Kept>) {
    let sp = c.svc.spotify.clone();
    let lib = c.svc.library.clone();
    // What to do off the UI thread, in the order pressed.
    let mut work: Vec<Box<dyn FnOnce(&mut Vec<Kept>) -> anyhow::Result<()> + Send>> = vec![];
    for ch in &changes {
        c.likes.apply(ch);
        let (lib, t, on, key) = (lib.clone(), as_key(&song, &ch.key), ch.on, ch.key.clone());
        match ch.place {
            Place::Spotify => {
                let sp = sp.clone();
                work.push(Box::new(move |_| {
                    sp.writes.enqueue(Edit::Library { uri: key, saved: on });
                    Ok(())
                }));
            }
            Place::YouTube | Place::SoundCloud => {
                let queued = queue(&mut c.hearts.queue, t.clone(), on, c.hearts.sending.as_deref() == Some(key.as_str()));
                work.push(Box::new(move |_| lib.lock().queue_like(&t, queued)));
            }
            Place::Device => {
                let was = kept.iter().find(|k| k.0 == key).cloned();
                work.push(Box::new(move |taken| {
                    let lib = lib.lock();
                    match (on, was) {
                        (true, Some((key, json, at))) => lib.put_device_like(&key, &json, at),
                        (true, None) => lib.like_on_device(&t),
                        (false, _) => {
                            taken.extend(lib.take_device_like(&key)?.map(|(json, at)| (key, json, at)));
                            Ok(())
                        }
                    }
                }));
            }
        }
    }
    show_waiting(c);
    c.hearts.presses += 1;
    let no = c.hearts.presses;
    c.hearts.said = Some(Said { no, song, changes, kept: vec![] });
    c.refresh_rows();
    let rt = c.svc.rt.clone();
    let io = c.hearts.io.get_or_insert_with(|| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Job>();
        rt.spawn(async move {
            while let Some(job) = rx.recv().await {
                let _ = tokio::task::spawn_blocking(job).await;
            }
        });
        tx
    });
    let _ = io.send(Box::new(move || {
        let mut taken = vec![];
        let r = work.into_iter().try_for_each(|w| w(&mut taken));
        let spotify = sp.writes.waiting();
        let _ = slint::invoke_from_event_loop(move || on(move |c| kept_now(c, no, r, taken, spotify)));
    }));
}

/// A like (or unlike) into the queue. Taking back one that hasn't left yet
/// leaves nothing to send. Returns what the library's copy of the queue keeps for it.
fn queue(q: &mut Vec<(Track, bool)>, t: Track, on: bool, on_its_way: bool) -> Option<bool> {
    let was = q.iter().position(|(x, _)| x.uri == t.uri).map(|i| q.remove(i).1);
    if was == Some(!on) && !on_its_way {
        return None;
    }
    q.push((t, on));
    Some(on)
}

/// The library has press `no`'s changes (or couldn't take them).
fn kept_now(c: &mut Ctx, no: u64, r: anyhow::Result<()>, taken: Vec<Kept>, spotify: Vec<(String, bool)>) {
    c.likes.set_waiting(Place::Spotify, spotify);
    let last = c.hearts.said.as_mut().filter(|s| s.no == no);
    if let Err(e) = r {
        // This device's copy failed (a full drive): what it shows is undone.
        if let Some(s) = last {
            let device: Vec<Change> = s.changes.iter().filter(|x| x.place == Place::Device).map(|x| Change { on: !x.on, ..x.clone() }).collect();
            device.iter().for_each(|x| c.likes.apply(x));
        }
        c.hearts.said = None;
        c.refresh_rows();
        return c.error(format!("Couldn't save that on this device: {e:#}"));
    }
    if let Some(s) = last {
        s.kept = taken;
    }
    c.refresh_rows();
    send_next(c);
    say(c, no, false);
    slint::Timer::single_shot(PATIENCE, move || on(move |c| say(c, no, true)));
}

/// Says how press `no` went, once its accounts answered, or (`late`) that they haven't.
fn say(c: &mut Ctx, no: u64, late: bool) {
    let Some(s) = c.hearts.said.as_ref().filter(|s| s.no == no && no > 0) else { return };
    let waiting = Places::of(&s.changes.iter().filter(|x| x.place != Place::Device && c.likes.is_waiting(&x.key)).map(|x| x.place).collect::<Vec<_>>());
    if waiting.any() && !late {
        return;
    }
    let sum = |on| Places::of(&s.changes.iter().filter(|x| x.on == on && !waiting.has(x.place)).map(|x| x.place).collect::<Vec<_>>());
    let mut msg = likes::done(sum(true), sum(false));
    if waiting.any() {
        if !msg.is_empty() {
            msg.push_str(". ");
        }
        let offline = c.svc.spotify.net_state().borrow().offline || c.hearts.attempt > 0;
        msg.push_str(&likes::not_yet(s.changes.iter().any(|x| x.on), waiting, offline));
    }
    c.toast_link(msg, "Undo", UNDO.to_string());
    // Said: an answer that comes later only changes the hearts. (Undo still knows the press.)
    if let Some(s) = c.hearts.said.as_mut() {
        s.no = 0;
    }
}

pub(crate) fn undo(c: &mut Ctx) {
    let Some(s) = c.hearts.said.take() else { return };
    let back = s.changes.into_iter().map(|x| Change { on: !x.on, ..x }).collect();
    change(c, s.song, back, s.kept);
}

// ------------------------------------------------------------ the accounts' answers

/// Spotify took a library change, or its queue moved on.
pub(crate) fn spotify_answered(c: &mut Ctx) {
    let waiting = c.svc.spotify.writes.waiting();
    c.likes.set_waiting(Place::Spotify, waiting);
    c.refresh_rows();
    if let Some(no) = c.hearts.said.as_ref().map(|s| s.no) {
        say(c, no, false);
    }
}

/// `place` refused the change of `uri`: the heart is as it was. (The message is the caller's.)
pub(crate) fn refused(c: &mut Ctx, uri: &str, asked: bool) {
    let waiting = c.svc.spotify.writes.waiting();
    c.likes.set_waiting(Place::Spotify, waiting);
    // (Unless the person already asked for the opposite.)
    if !c.likes.is_waiting(uri) {
        c.likes.refused(uri, asked);
    }
    if c.hearts.said.as_ref().is_some_and(|s| s.changes.iter().any(|x| x.key == uri)) {
        c.hearts.said = None;
    }
    c.refresh_rows();
}

/// Whether `place`'s account is there to be asked.
fn reachable(yt: &youtube::YouTube, place: Place) -> bool {
    if place == Place::SoundCloud { scaccount::current().is_some_and(|a| !a.ended) } else { yt.account().is_some() }
}

/// Sends the oldest like waiting for YouTube Music or SoundCloud, then the next.
pub(crate) fn send_next(c: &mut Ctx) {
    let yt = c.svc.player.youtube.clone();
    if c.hearts.sending.is_some() {
        return;
    }
    let next = c.hearts.queue.iter().find(|(t, _)| Place::account_of(&t.uri).is_some_and(|p| reachable(&yt, p) && !c.hearts.held.contains(&p))).cloned();
    let Some((t, on_)) = next else { return };
    let place = Place::account_of(&t.uri).unwrap_or(Place::YouTube);
    let id = youtube::video_id(&t.uri).unwrap_or("").to_string();
    c.hearts.sending = Some(t.uri.clone());
    let lib = c.svc.library.clone();
    c.spawn(
        async move {
            let r = if place == Place::SoundCloud { soundcloud::like(yt.http(), &id, on_).await } else { yt.like(&id, on_).await };
            if r.is_ok() || r.as_ref().is_err_and(refusal) {
                let (t, ok) = (t.clone(), r.is_ok());
                let _ = tokio::task::spawn_blocking(move || {
                    let lib = lib.lock();
                    let _ = lib.queue_like(&t, None);
                    if ok {
                        let _ = lib.account_like(&t, on_);
                    }
                })
                .await;
            }
            let page = if r.as_ref().is_err_and(|e| e.to_string() == soundcloud::BROWSER_ONLY) { soundcloud::page_of(yt.http(), &id).await } else { None };
            (r, t, page)
        },
        move |c, (r, t, page)| {
            c.hearts.sending = None;
            // (Signed out meanwhile, the queue is gone.)
            let Some(i) = c.hearts.queue.iter().position(|(x, _)| x.uri == t.uri) else { return };
            match r {
                Ok(()) => {
                    c.hearts.attempt = 0;
                    if c.hearts.queue[i].1 == on_ {
                        c.hearts.queue.remove(i);
                    } else {
                        // Pressed again while it was on its way: that goes next.
                        let lib = c.svc.library.clone();
                        c.svc.rt.spawn_blocking(move || lib.lock().queue_like(&t, Some(!on_)));
                    }
                    answered(c);
                    send_next(c);
                }
                Err(e) if refusal(&e) => {
                    let wanted = c.hearts.queue.remove(i).1 == on_;
                    show_waiting(c);
                    let of = if place == Place::SoundCloud { "SoundCloud" } else { "YouTube Music" };
                    log::warn!("{of} refused a like: {e:#}");
                    refused(c, &t.uri, on_);
                    if !wanted {
                        // (Taken back meanwhile: it's as the person wants it.)
                    } else if e.to_string() == soundcloud::BROWSER_ONLY {
                        only_in_browser(c, t, on_, page);
                    } else {
                        c.toast(format!("{of} didn't take that change ({e:#}). “{}” is as it was", t.title), true);
                    }
                    send_next(c);
                }
                Err(e) => {
                    log::info!("a like waits: {e:#}");
                    if super::actions::session_ended(c, &e.to_string()) {
                        // Kept until the next sign-in; the other account's go on.
                        c.hearts.held.push(place);
                        return send_next(c);
                    }
                    c.hearts.attempt += 1;
                    let wait = writes::backoff(c.hearts.attempt - 1);
                    slint::Timer::single_shot(wait, || on(send_next));
                }
            }
        },
    );
}

/// SoundCloud takes this like only from a browser: it's kept on this device instead, and the
/// message leads to the song's page.
fn only_in_browser(c: &mut Ctx, t: Track, liked: bool, page: Option<String>) {
    let msg = if liked { format!("“{}” is liked in Liquify. SoundCloud only takes likes in the browser", t.title) } else { format!("SoundCloud only takes this in the browser. “{}” is as it was", t.title) };
    if liked && !c.likes.heart(&t.uri, &[]).places.has(Place::Device) {
        let here = Change { key: t.uri.clone(), place: Place::Device, on: true };
        change(c, t, vec![here], vec![]);
        // (Said here, with the button.)
        c.hearts.said = None;
    }
    match page {
        Some(p) => c.toast_link(msg, "Open", p),
        None => c.toast(msg, false),
    }
}

/// A definite no (not a busy server, a lost connection or an ended session): waiting won't help.
fn refusal(e: &anyhow::Error) -> bool {
    let s = format!("{e:#}");
    !youtube::offline(e) && ![youtube::SESSION_ENDED, scaccount::SESSION_ENDED].contains(&s.as_str()) && !s.contains("answered 5") && !s.contains("answered 429") && !s.contains("no answer")
}

fn show_waiting(c: &mut Ctx) {
    for p in [Place::YouTube, Place::SoundCloud] {
        let waiting: Vec<_> = c.hearts.queue.iter().filter(|(t, _)| Place::account_of(&t.uri) == Some(p)).map(|(t, on)| (t.uri.clone(), *on)).collect();
        c.likes.set_waiting(p, waiting);
    }
}

fn answered(c: &mut Ctx) {
    show_waiting(c);
    c.refresh_rows();
    if let Some(no) = c.hearts.said.as_ref().map(|s| s.no) {
        say(c, no, false);
    }
}

// ------------------------------------------------------------ start, sign-in, sign-out

/// The hearts known from the start, before the first page shows: this device's likes and both
/// accounts' as last read, so no network or rate limit makes a liked song look unliked.
pub(crate) fn load(c: &mut Ctx) {
    set_rule_shown(c);
    {
        let lib = c.svc.library.lock();
        for k in lib.device_like_keys().unwrap_or_default() {
            c.likes.set_device(&k, true);
        }
        for (a, b) in lib.like_twins().unwrap_or_default() {
            c.likes.pair(&a, &b);
        }
        // (An account that isn't signed in has none: they went with it.)
        for k in lib.account_like_keys().unwrap_or_default() {
            c.likes.heard(&k, true);
        }
        c.hearts.queue = lib.like_queue().unwrap_or_default();
    }
    show_waiting(c);
    if c.svc.spotify.has_refresh_token() {
        // (Off the UI thread: the stored list is a few thousand songs' JSON.)
        let sp = c.svc.spotify.clone();
        c.spawn(
            async move { tokio::task::spawn_blocking(move || (crate::core::native::stored_liked(&sp.meta).unwrap_or_default(), sp.writes.waiting())).await.unwrap_or_default() },
            |c, (uris, waiting)| {
                for uri in uris {
                    if !c.likes.known(&uri) {
                        c.likes.heard(&uri, true);
                    }
                }
                c.likes.set_waiting(Place::Spotify, waiting);
                c.refresh_rows();
            },
        );
    }
    super::liked::link(c);
    load_account(c, Place::YouTube);
    load_account(c, Place::SoundCloud);
    send_next(c);
}

/// The likes of `place`'s account (YouTube Music's or SoundCloud's), when one is signed in,
/// read again.
pub(crate) fn load_account(c: &mut Ctx, place: Place) {
    let yt = c.svc.player.youtube.clone();
    if !reachable(&yt, place) {
        return;
    }
    let lib = c.svc.library.clone();
    let presses = c.hearts.presses;
    c.spawn(
        async move {
            let tracks = if place == Place::SoundCloud { soundcloud::liked(yt.http()).await? } else { yt.liked().await?.into_iter().map(|t| (t, 0)).collect() };
            let keys: Vec<String> = tracks.iter().map(|(t, _)| t.uri.clone()).collect();
            tokio::task::spawn_blocking(move || lib.lock().put_account_likes(place.prefix(), &tracks)).await??;
            anyhow::Ok(keys)
        },
        move |c, r| match r {
            // (A heart pressed while it was read may be missing in it: read again.)
            Ok(_) if c.hearts.presses != presses => load_account(c, place),
            Ok(keys) => {
                c.likes.account_read(place, &keys);
                c.refresh_rows();
                super::liked::account_read(c, place);
            }
            Err(e) => {
                log::info!("{}: {e:#}", place.name());
                super::actions::session_ended(c, &e.to_string());
                super::liked::account_failed(c, place, &format!("{e:#}"));
            }
        },
    );
}

/// An account signed out: its likes go from here, and what hadn't reached it. Returns how
/// many changes that were.
pub(crate) fn signed_out(c: &mut Ctx, place: Place) -> usize {
    let lost = c.likes.waiting_for(place);
    if place != Place::Spotify {
        c.hearts.queue.retain(|(t, _)| Place::account_of(&t.uri) != Some(place));
        c.hearts.attempt = 0;
        let lib = c.svc.library.clone();
        c.svc.rt.spawn_blocking(move || lib.lock().forget_account_likes(place.prefix()));
    }
    c.likes.forget_account(place);
    c.refresh_rows();
    lost
}

/// "Signed out", and what that cost.
pub(crate) fn signed_out_text(what: &str, lost: usize) -> String {
    match lost {
        0 => what.to_string(),
        1 => format!("{what}. 1 like hadn't reached the account and is gone"),
        n => format!("{what}. {n} likes hadn't reached the account and are gone"),
    }
}

// ------------------------------------------------------------ the setting

fn rule_name(r: Rule) -> &'static str {
    match r {
        Rule::Match => "The song's own account",
        Rule::Both => "Its account and this device",
        Rule::Device => "This device only",
    }
}

fn set_rule_shown(c: &mut Ctx) {
    let hearts_to = crate::core::config::load_settings().hearts_to;
    c.hearts.rule = Rule::parse(&hearts_to);
    let Some(ui) = c.ui() else { return };
    let h = ui.global::<UiHearts>();
    h.set_rule(ss(match c.hearts.rule {
        Rule::Match => "match",
        Rule::Both => "both",
        Rule::Device => "device",
    }));
    h.set_card_rule(ts(rule_name(c.hearts.rule)));
}

// ------------------------------------------------------------ the card

/// The hearts' words (see `likes::describe`).
pub(crate) fn wire_words(h: &UiHearts) {
    h.on_describe(|places, liked, waiting, only| ts(likes::describe(Places(places as u8), liked, waiting, Place::from_bit(only))));
}

pub(crate) fn wire(ui: &super::AppWindow) {
    let h = ui.global::<UiHearts>();
    wire_words(&h);
    h.on_open_card(|list, i, x, y| on(move |c| open_card(c, &list, i as usize, Some((x, y)))));
    h.on_card_toggle(|bit| on(move |c| card_toggle(c, bit)));
    h.on_card_settings(|| {
        on(|c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_settings_section(ss("library"));
                ui.global::<State>().set_settings_list(false);
            }
            c.navigate(super::Page::Settings, true);
        })
    });
    h.on_set_rule(|v| {
        on(move |c| {
            super::actions::update_settings(c, |s| s.hearts_to = v.to_string());
            set_rule_shown(c);
            c.refresh_rows();
        })
    });
}

/// The heart under the pointer was right-clicked.
pub(crate) fn open_hot(ui: &super::AppWindow) {
    let h = ui.global::<UiHearts>();
    h.set_tip_shown(false);
    h.invoke_open_card(h.get_hot_list(), h.get_hot_index(), h.get_hot_x(), h.get_hot_y());
}

/// The card of a row's song (`list` "": the one playing), `at` just under its heart or in
/// the middle.
pub(crate) fn open_card(c: &mut Ctx, list: &str, idx: usize, at: Option<(f32, f32)>) {
    if c.ui().is_some_and(|ui| ui.global::<State>().get_mini_mode()) {
        return; // (No room for it there.)
    }
    let song = if list.is_empty() { playing(c) } else { c.rows(list).and_then(|(r, _)| r.get(idx)).cloned() };
    let Some(song) = song else { return };
    let others = c.others(list, song.target()).to_vec();
    choose(c, song, others, at);
}

fn choose(c: &mut Ctx, song: Track, others: Vec<String>, at: Option<(f32, f32)>) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_mini_mode() {
        // The mini player has no room for it: the window first.
        super::actions::toggle_mini(c);
        slint::Timer::single_shot(Duration::from_millis(500), move || on(move |c| choose(c, song, others, None)));
        return;
    }
    let h = ui.global::<UiHearts>();
    h.set_card_count(card_places(signed(c), &song).count() as i32);
    h.set_card_title(ss(&song.title));
    h.set_card_artist(ss(song.artist_names()));
    c.hearts.card = Some(Card { song, others, looking: None, missing: vec![] });
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    let (x, y) = at.unwrap_or(((size.width - h.get_card_w()) / 2.0, (size.height - h.get_card_h()) / 2.0));
    let at = interaction::card_rect(x, y, 52.0, (h.get_card_w(), h.get_card_h()), size.width, s.get_safe_top(), size.height - s.get_safe_bottom());
    h.set_card_open(false);
    h.set_card_x(at.x);
    h.set_card_y(at.y);
    s.set_menu_open(false);
    h.set_card_open(true);
    show_card(c);
}

/// The places a song's card lists: SoundCloud only for who uses it.
fn card_places(signed: Places, song: &Track) -> impl Iterator<Item = Place> {
    let sc = signed.has(Place::SoundCloud) || Place::account_of(song.target()) == Some(Place::SoundCloud);
    Place::ALL.into_iter().filter(move |p| *p != Place::SoundCloud || sc)
}

/// The open card's places as they are now.
pub(crate) fn show_card(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let Some(card) = c.hearts.card.as_ref().filter(|_| ui.global::<UiHearts>().get_card_open()) else { return };
    let signed = signed(c);
    let keys = c.likes.keys(card.song.target(), &card.others);
    let copies = c.likes.copies(card.song.target(), &card.others);
    let places: Vec<HeartPlace> = card_places(signed, &card.song)
        .map(|p| {
            let on = copies.iter().any(|(q, _)| *q == p);
            let there = keys.iter().find(|k| Place::account_of(k) == Some(p));
            let can = p == Place::Device || (signed.has(p) && !card.missing.contains(&p));
            let note = if p == Place::Device {
                if on { "Kept here, no account needed" } else { "Not kept here" }
            } else if !signed.has(p) {
                "Signed out"
            } else if card.looking == Some(p) {
                "Looking for the same song there"
            } else if card.missing.contains(&p) {
                "The same song isn't there"
            } else if there.is_some_and(|k| c.likes.is_waiting(k)) {
                if on { "On its way" } else { "Being removed" }
            } else if on {
                "Liked there"
            } else if there.is_none() {
                "Not liked. Looks it up there"
            } else {
                "Not liked there"
            };
            HeartPlace {
                place: p.bit() as i32,
                name: ts(if p == Place::Device { "This device" } else { p.name() }),
                note: ts(note),
                on,
                can,
                busy: card.looking == Some(p),
            }
        })
        .collect();
    ui.global::<UiHearts>().set_card_places(ModelRc::new(VecModel::from(places)));
}

/// One of the card's switches: in or out of that place alone.
fn card_toggle(c: &mut Ctx, bit: i32) {
    let Some(place) = Place::from_bit(bit) else { return };
    let Some(card) = &c.hearts.card else { return };
    if card.looking.is_some() {
        return;
    }
    let song = card.song.clone();
    let off: Vec<Change> = c.likes.copies(song.target(), &card.others).into_iter().filter(|(p, _)| *p == place).map(|(_, k)| Change { place, key: k.to_string(), on: false }).collect();
    if !off.is_empty() {
        return change(c, song, off, vec![]);
    }
    let key = if place == Place::Device { Some(song.target().to_string()) } else { c.likes.keys(song.target(), &card.others).into_iter().find(|k| Place::account_of(k) == Some(place)).map(str::to_string) };
    if let Some(key) = key {
        return change(c, song, vec![Change { place, key, on: true }], vec![]);
    }
    // The other service has it under a name of its own: found first, and only an exact
    // match is liked there.
    c.hearts.card.as_mut().unwrap().looking = Some(place);
    show_card(c);
    let (yt, sp, want) = (c.svc.player.youtube.clone(), c.svc.spotify.clone(), song.clone());
    c.spawn(
        async move {
            if place == Place::YouTube {
                return Ok(yt.find_song(&want).await?.filter(|f| likes::same_song(&want, f)));
            }
            if place == Place::SoundCloud {
                let q = format!("{} {}", want.artists.first().map_or("", |a| a.0.as_str()), want.title);
                return Ok(soundcloud::search(yt.http(), &q).await?.tracks.into_iter().find(|f| likes::same_song(&want, f)));
            }
            let q = format!("{} {}", want.title, want.artists.first().map_or("", |a| a.0.as_str()));
            anyhow::Ok(catalog::search(&sp, &q).await?.tracks.into_iter().find(|f| likes::same_song(&want, f)))
        },
        move |c, r| {
            let open = c.hearts.card.as_mut().filter(|k| k.song.target() == song.target());
            let wanted = open.is_some();
            if let Some(card) = open {
                card.looking = None;
                if matches!(r, Ok(None)) {
                    card.missing.push(place);
                }
            }
            match r {
                // (The card was closed meanwhile: the person still asked for it.)
                Ok(Some(found)) => {
                    c.likes.pair(song.target(), &found.uri);
                    let (lib, a, b) = (c.svc.library.clone(), song.target().to_string(), found.uri.clone());
                    c.svc.rt.spawn_blocking(move || lib.lock().add_like_twin(&a, &b));
                    change(c, found.clone(), vec![Change { place, key: found.uri, on: true }], vec![]);
                }
                Ok(None) => {
                    if !wanted {
                        c.toast(format!("“{}” isn't in {}'s catalogue", song.title, match place { Place::Spotify => "Spotify", Place::SoundCloud => "SoundCloud", _ => "YouTube Music" }), true);
                    }
                }
                Err(e) => c.error(e),
            }
            show_card(c);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn y(id: &str) -> Track {
        Track { uri: format!("ytmusic:track:{id}"), title: id.into(), ..Default::default() }
    }

    #[test]
    fn taking_a_like_back_before_it_left_sends_nothing() {
        let mut q = vec![];
        assert_eq!(queue(&mut q, y("a"), true, false), Some(true));
        assert_eq!(queue(&mut q, y("b"), true, false), Some(true));
        assert_eq!(queue(&mut q, y("a"), false, false), None);
        assert_eq!(q, [(y("b"), true)]);
        // On its way already: the opposite must follow it.
        assert_eq!(queue(&mut q, y("b"), false, true), Some(false));
        assert_eq!(q, [(y("b"), false)]);
    }

    #[test]
    fn only_a_definite_no_drops_a_like() {
        let e = |s: &str| anyhow::anyhow!(s.to_string());
        assert!(refusal(&e("YouTube Music answered 400 Bad Request")));
        for s in ["YouTube Music answered 503 Service Unavailable", "YouTube Music answered 429 Too Many Requests", "Couldn't reach YouTube Music (timed out)", youtube::SESSION_ENDED, scaccount::SESSION_ENDED, "SoundCloud answered 503 Service Unavailable"] {
            assert!(!refusal(&e(s)), "{s}");
        }
    }

    #[test]
    fn a_likes_copy_elsewhere_is_the_same_song_under_that_places_key() {
        let song = Track { uri: "spotify:track:a".into(), title: "T".into(), artists: vec![("X".into(), "spotify:artist:x".into())], album_id: "z".into(), ..Default::default() };
        let v = as_key(&song, "ytmusic:track:v");
        assert_eq!((v.target(), v.id.as_str(), v.title.as_str(), v.album_id.as_str()), ("ytmusic:track:v", "v", "T", ""));
        assert!(as_key(&song, "/m/a.flac").is_local());
        assert_eq!(as_key(&song, "spotify:track:a"), song);
    }
}
