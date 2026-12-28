//! A Jam, on screen and on the wire: hosting one, listening along, adding songs to the
//! host's, and Spotify's own. What is sent and how a guest keeps up is core/jam.rs.

use super::slint_ui::{Jam as UiJam, JamPerson};
use super::{Ctx, on, ss, to_image};
use crate::core::jam::{self, Ask, Clock, Follower, Own, Person, Playing, Step};
use crate::core::model::{Art, Track};
use crate::core::youtube;
use crate::playback::{Player, Source, dsp, output};
use anyhow::{Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

/// The relay (relay/worker.js). LIQUIFY_JAM_RELAY: another one, for tests or one's own.
const RELAY: &str = "https://jam.liquify-app.workers.dev";

fn relay() -> String {
    std::env::var("LIQUIFY_JAM_RELAY").unwrap_or_else(|_| RELAY.into())
}

struct Room {
    host: bool,
    /// This person's, to know them among `people`.
    id: String,
    to: mpsc::UnboundedSender<Value>,
    people: Vec<Person>,
    clock: Clock,
    /// The host's: what was last sent. A guest's: what the host plays.
    now: Playing,
    can_add: bool,
    can_control: bool,
    listening: bool,
    follower: Follower,
    /// A song being started: the player isn't judged until it's done.
    starting: bool,
    next_sent: Instant,
    /// The host's: songs guests added (a song's name, who).
    added: Vec<(String, String)>,
    /// The songs shown (the one playing first), and who added each.
    shown: (Vec<Track>, Vec<String>),
    /// A guest's own correction (ms), for a speaker that's later than it says.
    nudge: i64,
}

thread_local! {
    static ROOM: RefCell<Option<Room>> = const { RefCell::new(None) };
    /// Counts Jams: what a former one still reports is dropped.
    static RUN: Cell<u64> = const { Cell::new(0) };
    static TICK: Timer = Timer::default();
    /// Pictures asked for.
    static PICS: RefCell<std::collections::HashSet<String>> = RefCell::default();
    static SPOTIFY_ID: RefCell<String> = const { RefCell::new(String::new()) };
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn room<R>(f: impl FnOnce(&mut Room) -> R) -> Option<R> {
    ROOM.with(|r| r.borrow_mut().as_mut().map(f))
}

enum Ev {
    Up,
    Down,
    Got(Value),
    /// It can't go on (why).
    Refused(String),
}

pub(crate) fn wire(ui: &super::AppWindow) {
    let j = ui.global::<UiJam>();
    j.on_start(|| on(|c| enter(c, None)));
    j.on_join(|text| {
        on(move |c| {
            let text = text.trim().to_string();
            if let Some(token) = spotify_token(&text) {
                return spotify_join(c, token);
            }
            match jam::parse_code(&text) {
                Some(code) => enter(c, Some(code)),
                None => say(c, "That's not a Jam code. It has 8 letters and digits."),
            }
        })
    });
    j.on_leave(|| on(|c| leave(c, "")));
    j.on_listen(|v| on(move |c| listen(c, v)));
    j.on_allow(|add, control| {
        room(|r| (r.can_add, r.can_control) = (add, control));
        on(tick);
    });
    j.on_ask(|what| {
        let ask = match what.as_str() {
            "toggle" => room(|r| if r.now.playing { Ask::Pause } else { Ask::Play }),
            "next" => Some(Ask::Next),
            "prev" => Some(Ask::Prev),
            _ => None,
        };
        if let Some(a) = ask {
            room(|r| r.to.send(json!({"t": "ask", "ask": a})));
        }
    });
    j.on_remove(|id| {
        room(|r| r.to.send(json!({"t": "remove", "id": id.as_str()})));
    });
    j.on_set_nudge(|ms| {
        on(move |c| {
            let ms = ms.clamp(-1000, 1000);
            room(|r| r.nudge = ms as i64);
            if let Some(ui) = c.ui() {
                ui.global::<UiJam>().set_nudge(ms);
            }
        })
    });
    j.on_spotify_start(|| on(spotify_start));
    j.on_spotify_leave(|| on(spotify_leave));
}

/// Opened by a link: the Jam's panel, joining.
pub(crate) fn open_link(c: &mut Ctx, link: &str) {
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().invoke_show();
    }
    match jam::parse_code(link) {
        Some(code) => enter(c, Some(code)),
        None => say(c, "This link has no Jam code in it."),
    }
}

fn say(c: &Ctx, error: &str) {
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().set_error(ss(error));
    }
}

/// Start a Jam (no code) or join one.
fn enter(c: &mut Ctx, join: Option<String>) {
    match room(|r| r.host) {
        Some(true) => return say(c, "End this Jam first."),
        // Another Jam's link moves a guest there; this one's again changes nothing.
        Some(false) => {
            let here = c.ui().map(|ui| ui.global::<UiJam>().get_code().replace(' ', ""));
            if join.is_none() || join == here {
                return;
            }
            leave(c, "");
        }
        None => {}
    }
    let host = join.is_none();
    let code = join.unwrap_or_else(jam::new_code);
    let id = format!("{:016x}", rand::random::<u64>());
    // Only this Liquify knows it: it's what makes it the host, also after a lost connection.
    let key = host.then(|| format!("{:032x}", rand::random::<u128>()));
    let name = c.me.as_ref().map(|m| m.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| if host { "Host" } else { "Guest" }.into());
    let run = RUN.get() + 1;
    RUN.set(run);
    let (to, rx) = mpsc::unbounded_channel();
    ROOM.with(|r| {
        *r.borrow_mut() = Some(Room {
            host,
            id: id.clone(),
            to,
            people: vec![],
            clock: Clock::default(),
            now: Playing::default(),
            can_add: true,
            can_control: false,
            // (Someone who joins from elsewhere would hear nothing until they found the switch.)
            listening: !host,
            follower: Follower::default(),
            starting: false,
            next_sent: Instant::now(),
            added: vec![],
            shown: Default::default(),
            nudge: 0,
        })
    });
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        let link = format!("{}/j/{code}", relay());
        j.set_error(ss(""));
        j.set_host(host);
        j.set_code(ss(format!("{} {}", &code[..4], &code[4..])));
        j.set_qr(super::actions::qr_image(&link).unwrap_or_default());
        j.set_link(ss(link));
        j.set_can_add(true);
        j.set_can_control(false);
        j.set_listening(!host);
        j.set_name(ss("Jam"));
        j.set_rows(ModelRc::default());
        j.set_by(ModelRc::default());
        j.set_sync(ss(""));
        j.set_nudge(0);
        j.set_people(ModelRc::default());
        j.set_away(false);
        j.set_stage(ss("connecting"));
    }
    // Tests only: the code, for a scripted guest.
    if let (true, Some(out)) = (host, std::env::var_os("LIQUIFY_TEST_JAM_OUT")) {
        let _ = std::fs::write(out, &code);
    }
    let pic = c.me.as_ref().and_then(|m| match &m.avatar {
        Art::Url(u) => jam::picture(u).map(str::to_string),
        _ => None,
    });
    c.svc.rt.spawn(connection(code, Me { id, name, pic, key }, rx, run));
    TICK.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(250), || on(tick)));
}

fn leave(c: &mut Ctx, why: &str) {
    RUN.set(RUN.get() + 1);
    TICK.with(|t| t.stop());
    dsp::set_pace(1.0);
    let Some(r) = ROOM.with(|r| r.borrow_mut().take()) else { return };
    if r.host {
        let _ = r.to.send(json!({"t": "end"}));
    }
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_stage(ss(""));
        j.set_qr(slint::Image::default());
        j.set_error(ss(why));
    }
}

struct Me {
    id: String,
    name: String,
    pic: Option<String>,
    key: Option<String>,
}

/// The connection, for as long as the Jam: made again when it drops.
async fn connection(code: String, me: Me, mut rx: mpsc::UnboundedReceiver<Value>, run: u64) {
    let tell = |ev: Ev| {
        let _ = slint::invoke_from_event_loop(move || on(move |c| event(c, run, ev)));
    };
    let mut url = match url::Url::parse(&format!("{}/room/{code}", relay().replacen("http", "ws", 1))) {
        Ok(u) => u,
        Err(e) => return tell(Ev::Refused(e.to_string())),
    };
    url.query_pairs_mut().append_pair("id", &me.id).append_pair("name", &me.name);
    for (k, v) in [("key", &me.key), ("pic", &me.pic)] {
        if let Some(v) = v {
            url.query_pairs_mut().append_pair(k, v);
        }
    }
    let mut tries = 0u32;
    loop {
        match tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(url.as_str())).await {
            Ok(Ok((ws, _))) => {
                tries = 0;
                let (mut tx, mut from) = ws.split();
                tell(Ev::Up);
                // (A handful at once first: the clocks agree before the first song starts.)
                let mut beat = tokio::time::interval(Duration::from_millis(120));
                let mut beats = 0;
                let mut heard = Instant::now();
                loop {
                    let out = tokio::select! {
                        m = rx.recv() => match m {
                            Some(v) => v,
                            // Left: the last words have gone out.
                            None => {
                                let _ = tx.close().await;
                                return;
                            }
                        },
                        _ = beat.tick() => {
                            if heard.elapsed() > Duration::from_secs(20) {
                                break;
                            }
                            beats += 1;
                            if beats == 8 {
                                beat = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(5), Duration::from_secs(5));
                            }
                            json!({"t": "ping", "c": now_ms()})
                        }
                        m = from.next() => {
                            match m {
                                Some(Ok(Message::Text(t))) => {
                                    heard = Instant::now();
                                    if let Ok(mut v) = serde_json::from_str::<Value>(&t) {
                                        v["here"] = json!(now_ms());
                                        tell(Ev::Got(v));
                                    }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                            continue;
                        }
                    };
                    if tx.send(Message::text(out.to_string())).await.is_err() {
                        break;
                    }
                }
            }
            Ok(Err(WsError::Http(r))) if matches!(r.status().as_u16(), 403 | 404 | 409 | 429) => {
                return tell(Ev::Refused(match r.status().as_u16() {
                    403 => "This Jam is full.".into(),
                    429 => "Too many tries. Wait a minute, then try again.".into(),
                    404 => "There's no Jam with this code. It may be over.".into(),
                    _ => "Couldn't start the Jam. Try again.".to_string(),
                }));
            }
            Ok(Err(e)) => log::warn!("jam: {e}"),
            Err(_) => log::warn!("jam: the connection timed out"),
        }
        if rx.is_closed() {
            return;
        }
        tell(Ev::Down);
        tries += 1;
        if tries > 20 {
            return tell(Ev::Refused("The connection to the Jam was lost.".into()));
        }
        tokio::time::sleep(Duration::from_secs(u64::from(tries.min(5)))).await;
    }
}

fn event(c: &mut Ctx, run: u64, ev: Ev) {
    if run != RUN.get() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let j = ui.global::<UiJam>();
    match ev {
        Ev::Up => {
            j.set_stage(ss("on"));
            // (After a lost connection the relay counts a guest as not listening.)
            room(|r| {
                if r.host { r.now = Playing::default() } else if r.listening { let _ = r.to.send(json!({"t": "listening", "on": true})); }
            });
        }
        Ev::Down => j.set_stage(ss("connecting")),
        Ev::Refused(why) => leave(c, &why),
        Ev::Got(v) => got(c, v),
    }
}

fn got(c: &mut Ctx, mut v: Value) {
    let here = v["here"].as_i64().unwrap_or_else(now_ms);
    match v["t"].as_str().unwrap_or("") {
        "pong" => {
            if let (Some(sent), Some(relay)) = (v["c"].as_i64(), v["s"].as_i64()) {
                room(|r| r.clock.pong(sent, relay, here));
            }
        }
        "people" => {
            let people: Vec<Person> = serde_json::from_value(v["people"].take()).unwrap_or_default();
            room(|r| r.people = people);
            show_people(c);
        }
        "welcome" | "state" if room(|r| !r.host) == Some(true) => {
            let Ok(mut p) = serde_json::from_value::<Playing>(v["state"].take()) else { return };
            p.track = p.track.and_then(jam::received);
            // (One that's dropped takes its name in `by` along.)
            let mut by = p.by.split_off(p.by.len().min(1));
            by.resize(p.next.len(), String::new());
            let kept: Vec<(Track, String)> = p.next.into_iter().zip(by).filter_map(|(t, b)| Some((jam::received(t)?, b))).take(NEXT).collect();
            p.by.resize(1, String::new());
            let (next, by): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
            p.next = next;
            p.by.extend(by);
            p.by.truncate(NEXT + 1);
            if let Some(ui) = c.ui() {
                let j = ui.global::<UiJam>();
                j.set_playing(p.playing);
                j.set_can_add(p.can_add);
                j.set_can_control(p.can_control);
            }
            let songs: Vec<Track> = p.track.iter().chain(&p.next).cloned().collect();
            let by = (0..songs.len()).map(|i| p.by.get(i).map_or(String::new(), |b| b.chars().take(40).collect())).collect();
            show_songs(c, songs, by);
            room(|r| r.now = p);
            tick(c);
        }
        "asked" => {
            let who = v["name"].as_str().unwrap_or("Someone").to_string();
            if let Ok(a) = serde_json::from_value::<Ask>(v["ask"].take()) {
                asked(c, who, a);
            }
        }
        "over" => leave(c, "The host ended the Jam."),
        "removed" => leave(c, "The host removed you from the Jam."),
        _ => {}
    }
}

/// A guest asks for something: the host's own rules decide.
fn asked(c: &mut Ctx, who: String, a: Ask) {
    let Some((add, control)) = room(|r| (r.host && r.can_add, r.host && r.can_control)) else { return };
    let p = c.svc.player.clone();
    match a {
        Ask::Add(t) if add => {
            let Some(t) = jam::received(*t) else { return };
            let title = t.title.clone();
            room(|r| {
                r.added.push((jam::name_of(&t), who.clone()));
                if r.added.len() > 200 {
                    r.added.remove(0);
                }
            });
            c.spawn(
                async move {
                    if p.now().source == Source::None { p.play_index(vec![t], 0, None).await } else { p.add_to_queue(t).await }
                },
                move |c, r| match r {
                    Ok(()) => c.toast(format!("{who} added “{title}”"), false),
                    Err(e) => c.error(anyhow!("{who} wanted “{title}”: {e:#}")),
                },
            );
        }
        Ask::Add(_) => {}
        _ if !control => {}
        a => c.spawn(
            async move {
                match a {
                    Ask::Play => p.play().await,
                    Ask::Pause => p.pause().await,
                    Ask::Next => p.next().await,
                    Ask::Seek(ms) => p.seek(ms).await,
                    _ => p.prev().await,
                }
            },
            |c, r| {
                if let Err(e) = r {
                    c.error(e);
                }
            },
        ),
    }
}

/// The player's own buttons, for a guest who listens along: they ask the host, if guests
/// may. True: taken care of here.
pub(crate) fn control(c: &mut Ctx, a: Ask) -> bool {
    let Some(may) = room(|r| (!r.host && r.listening).then_some(r.now.can_control)).flatten() else { return false };
    if may {
        room(|r| r.to.send(json!({"t": "ask", "ask": a})));
    } else if matches!(a, Ask::Play | Ask::Pause) {
        return false; // (only here)
    } else {
        c.toast("The host picks what plays in this Jam.", false);
    }
    true
}

fn show_people(c: &mut Ctx) {
    let (Some(ui), Some((people, me))) = (c.ui(), room(|r| (r.people.clone(), r.id.clone()))) else { return };
    let j = ui.global::<UiJam>();
    let size = super::px(&ui, 48.0);
    let rows: Vec<JamPerson> = people
        .iter()
        .map(|p| {
            let img = jam::picture(&p.pic).and_then(|u| c.images.get(&(Art::Url(u.into()).key(), size)));
            JamPerson {
                id: ss(&p.id),
                name: ss(&p.name),
                letter: ss(p.name.chars().next().map(|l| l.to_uppercase().to_string()).unwrap_or_default()),
                tint: (p.name.bytes().map(u32::from).sum::<u32>() % 6) as i32,
                host: p.host,
                me: p.id == me,
                listening: p.listening,
                has_image: img.is_some(),
                image: img.unwrap_or_default(),
            }
        })
        .collect();
    let host = people.iter().find(|p| p.host);
    j.set_away(host.is_none());
    if let Some(h) = host {
        j.set_name(ss(if h.name == "Host" { "Jam".to_string() } else { format!("{}'s Jam", h.name) }));
    }
    let missing: Vec<Art> = people.iter().zip(&rows).filter(|(_, r)| !r.has_image).filter_map(|(p, _)| jam::picture(&p.pic)).map(|u| Art::Url(u.into())).collect();
    j.set_people(ModelRc::new(VecModel::from(rows)));
    for art in missing {
        if PICS.with(|p| !p.borrow_mut().insert(art.key())) {
            continue; // on its way, or it couldn't be had
        }
        let (cache, a) = (c.svc.art.clone(), art.for_px(size));
        c.spawn(async move { cache.load(&a, size).await }, move |c, r| match r {
            Ok(p) => {
                c.images.put((art.key(), size), to_image(&p));
                show_people(c);
            }
            Err(e) => log::debug!("a picture in the jam: {e:#}"),
        });
    }
}

/// The songs everyone sees: the one playing, then what's next.
fn show_songs(c: &mut Ctx, songs: Vec<Track>, by: Vec<String>) {
    if room(|r| r.shown.0 == songs && r.shown.1 == by) != Some(false) {
        return;
    }
    let names: Vec<slint::SharedString> = by.iter().map(ss).collect();
    let rows = c.set_rows("jam", songs.clone(), None);
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_by(ModelRc::new(VecModel::from(names)));
        j.set_rows(rows);
    }
    for i in 1..songs.len() {
        c.request_art("jam", i, 44.0);
    }
    c.request_art("jam", 0, 72.0);
    room(|r| r.shown = (songs, by));
}

/// "Add to queue" while a guest: the song goes to the host's queue. False: not in a Jam.
pub(crate) fn add(c: &mut Ctx, t: &Track) -> bool {
    match room(|r| (!r.host).then(|| (r.now.can_add, r.to.clone()))).flatten() {
        None => false,
        Some((false, _)) => {
            c.toast("The host of this Jam adds the songs.", true);
            true
        }
        Some((true, to)) => {
            let _ = to.send(json!({"t": "ask", "ask": Ask::Add(Box::new(jam::shared(t)))}));
            c.toast(format!("Sent “{}” to the Jam", t.title), false);
            true
        }
    }
}

fn listen(c: &mut Ctx, yes: bool) {
    let Some(playing) = room(|r| {
        r.listening = yes;
        r.follower = Follower::default();
        let _ = r.to.send(json!({"t": "listening", "on": yes}));
        r.now.playing
    }) else {
        return;
    };
    dsp::set_pace(1.0);
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_listening(yes);
        j.set_sync(ss(""));
    }
    if !yes && playing && c.np.playing {
        let p = c.svc.player.clone();
        c.svc.rt.spawn(async move { p.pause().await });
    }
    tick(c);
}

/// Songs sent along after the one playing: a guest's player goes on by itself.
const NEXT: usize = 20;

fn tick(c: &mut Ctx) {
    match room(|r| (r.host, r.listening)) {
        Some((true, _)) => host_tick(c),
        Some((false, true)) => guest_tick(c),
        _ => {}
    }
}

/// What's heard here now (ms), and how long after it's played sound comes out.
fn heard(np: &crate::playback::NowPlaying) -> (i64, i64) {
    match output::heard() {
        Some(h) if np.source == Source::Local && np.playing && !np.buffering => h,
        _ => (np.position_now() as i64, 0),
    }
}

/// The song as the guests get it: when YouTube Music plays it, the very recording, so that
/// every line is sung at the same moment.
fn exact(t: &Track, on_youtube: bool) -> Track {
    let t = jam::shared(t);
    match youtube::id_of(&t) {
        Some(id) if on_youtube && !t.is_local() => Track { uri: format!("ytmusic:track:{id}"), id, ..t },
        _ => t,
    }
}

/// The host's side: says what plays when that isn't what the guests think.
fn host_tick(c: &mut Ctx) {
    let p = &c.svc.player;
    let np = p.now();
    let own = np.source == Source::Local;
    let track = (np.active() && !np.ad).then(|| Track {
        uri: if own && !youtube::is_streamed(&np.target) && !np.target.starts_with("spotify:") { String::new() } else { np.target.clone() },
        title: np.title.clone(),
        artists: vec![(np.artist.clone(), String::new())],
        album: np.album.clone(),
        duration_ms: np.duration_ms,
        art: np.art.clone(),
        playable: true,
        ..Default::default()
    });
    let mut next = if track.is_some() { upcoming(p, np.source) } else { vec![] };
    next.truncate(NEXT);
    let (pos, _) = heard(&np);
    let songs: Vec<Track> = track.iter().chain(&next).cloned().collect();
    let Some(by) = room(|r| {
        let by: Vec<String> = songs.iter().map(|t| { let n = jam::name_of(t); r.added.iter().rev().find(|(a, _)| *a == n).map_or(String::new(), |(_, w)| w.clone()) }).collect();
        let at = r.clock.relay(now_ms());
        let s = Playing {
            track: track.as_ref().map(|t| exact(t, own)),
            // (Not out of the speaker yet: it will be at 0 a little later.)
            pos: pos.max(0) as u64,
            at: at - pos.min(0),
            playing: np.playing && !np.buffering && !np.ad,
            next: next.iter().map(|t| exact(t, own)).collect(),
            can_add: r.can_add,
            can_control: r.can_control,
            by: by.clone(),
        };
        let same = Playing { pos: s.pos, at: s.at, ..r.now.clone() } == s;
        // (Said again every 15 s: small slips add up.)
        if same && (s.pos_at(at) as i64 - r.now.pos_at(at) as i64).abs() < 15 && r.next_sent.elapsed() < Duration::from_secs(15) {
            return by;
        }
        r.next_sent = Instant::now();
        let _ = r.to.send(json!({"t": "state", "state": s}));
        r.now = s;
        by
    }) else {
        return;
    };
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().set_playing(np.playing);
    }
    show_songs(c, songs, by);
}

fn upcoming(p: &Player, source: Source) -> Vec<Track> {
    match source {
        Source::Spotify => p.web_upcoming(NEXT),
        Source::YouTube => p.stand_in_upcoming(NEXT),
        _ => {
            let up: Vec<Track> = p.local_upcoming_marked(NEXT).into_iter().map(|(t, _)| t).collect();
            if up.is_empty() { p.stand_in_upcoming(NEXT) } else { up }
        }
    }
}

/// A listening guest's side: whatever keeps this player beside the host's.
fn guest_tick(c: &mut Ctx) {
    let np = c.svc.player.now();
    let (pos, delay) = heard(&np);
    let nudge = room(|r| r.nudge).unwrap_or(0);
    let own = Own {
        song: jam::name(&np.title, &np.artist),
        pos: pos - nudge,
        playing: np.playing,
        buffering: np.buffering || np.ad,
        can_seek: np.can_seek,
        can_glide: np.source == Source::Local,
        delay: delay + nudge,
    };
    let mut words = "Catching up";
    let Some((step, host)) = room(|r| {
        if r.starting {
            return None;
        }
        let now = r.clock.relay(now_ms());
        let s = r.follower.step(&r.now, &own, now);
        let apart = own.pos - r.now.pos_at(now) as i64;
        log::debug!("jam: {s:?}, apart {apart} ms, pace {:.4}, heard after {} ms (playing {}, “{}”)", r.follower.pace, own.delay, own.playing, np.title);
        dsp::set_pace(r.follower.pace);
        let there = own.song == r.now.track.as_ref().map(jam::name_of).unwrap_or_default();
        words = if !own.playing { "Paused here" } else if there && apart.abs() < 60 { "In sync" } else { "Catching up" };
        r.starting = s == Step::Load;
        Some((s, r.now.clone()))
    })
    .flatten() else {
        return;
    };
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().set_sync(ss(words));
    }
    let p = c.svc.player.clone();
    match step {
        Step::Nothing => {}
        Step::Astray => {
            listen(c, false);
            // (What they just picked plays on.)
            let p = c.svc.player.clone();
            c.svc.rt.spawn(async move { p.play().await });
            c.toast("You're playing your own music now. Press “Listen on this device” in Jam to come back.", false);
        }
        Step::Load => c.spawn(async move { load(&p, host).await }, |c, r| {
            room(|r| r.starting = false);
            if let Err(e) = r {
                c.error(anyhow!("Couldn't play the Jam's song here: {e:#}"));
            }
        }),
        s => {
            c.svc.rt.spawn(async move {
                let r = match s {
                    Step::Seek(ms) => p.seek(ms).await,
                    Step::Play => p.play().await,
                    _ => p.pause().await,
                };
                if let Err(e) = r {
                    log::warn!("jam: {e:#}");
                }
            });
        }
    }
}

/// The host's song on this Liquify and account, with those after it. The host's own files
/// are found on YouTube Music by name.
async fn load(p: &Player, host: Playing) -> Result<()> {
    let mut t = host.track.ok_or_else(|| anyhow!("nothing plays"))?;
    if t.uri.is_empty() {
        let found = p.youtube.find_song(&t).await?.ok_or_else(|| anyhow!("“{}” is the host's own file, and YouTube Music doesn't have it", t.title))?;
        t = Track { uri: found.uri, id: found.id, ..t };
    }
    // One queue holds one kind of song: those of another kind load when it's their turn.
    let kind = |t: &Track| t.uri.starts_with("spotify:");
    let mut list = vec![t];
    let same = kind(&list[0]);
    list.extend(host.next.into_iter().take_while(|n| !n.uri.is_empty() && kind(n) == same));
    if p.now().shuffle {
        p.set_shuffle(false).await?;
    }
    p.play_index(list, 0, None).await
}

// ------------------------------------------------------------------ Spotify's own Jam
// Spotify decides who may do what: starting one needs Premium, a free account can join one
// at the same place. Liquify only passes on what was asked, and says what Spotify answered.

/// The Jam in one of Spotify's links (…/socialsession/<token>).
pub(crate) fn spotify_token(s: &str) -> Option<String> {
    let rest = s.split_once("socialsession/").or_else(|| s.split_once("spotify:socialsession:"))?.1;
    let t: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    (t.len() >= 10).then_some(t)
}

async fn spotify(sp: std::sync::Arc<crate::core::spotify_api::Spotify>, method: &'static str, ep: String) -> Result<Value> {
    let b = sp.browse().await.ok_or_else(|| anyhow!("Sign in to Spotify first."))?;
    b.spclient_json(method, &ep, None).await
}

fn spotify_set(c: &Ctx, stage: &str, link: &str, note: &str) {
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_spotify_stage(ss(stage));
        j.set_spotify_qr(if link.is_empty() { Default::default() } else { super::actions::qr_image(link).unwrap_or_default() });
        j.set_spotify_link(ss(link));
        j.set_spotify_note(ss(note));
    }
}

fn spotify_on(c: &mut Ctx, v: &Value) {
    let members: Vec<&str> = v["session_members"].as_array().into_iter().flatten().filter_map(|m| m["display_name"].as_str()).collect();
    let token = v["join_session_token"].as_str().unwrap_or("");
    SPOTIFY_ID.with(|s| *s.borrow_mut() = v["session_id"].as_str().unwrap_or("").to_string());
    let link = if token.is_empty() { String::new() } else { format!("https://open.spotify.com/socialsession/{token}") };
    let note = if members.len() > 1 { format!("In it: {}", members.join(", ")) } else { "Send the link, or let them scan the code.".into() };
    spotify_set(c, "on", &link, &note);
}

fn spotify_start(c: &mut Ctx) {
    spotify_set(c, "busy", "", "");
    c.spawn(spotify(c.svc.spotify.clone(), "GET", "/social-connect/v2/sessions/current_or_new?activate=true".into()), |c, r| match r {
        Ok(v) if v["session_id"].is_string() => spotify_on(c, &v),
        r => {
            log::warn!("spotify's jam: {:?}", r.err());
            spotify_set(c, "", "", "Spotify didn't start a Jam. It only lets Premium accounts host one; a Liquify Jam works with any account.");
        }
    });
}

pub(crate) fn spotify_join(c: &mut Ctx, token: String) {
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().invoke_show();
    }
    spotify_set(c, "busy", "", "");
    let ep = format!("/social-connect/v2/sessions/join/{token}?playback_control=listen_and_control&join_type=deeplinking");
    c.spawn(spotify(c.svc.spotify.clone(), "POST", ep), |c, r| match r {
        Ok(v) if v["session_id"].is_string() => spotify_on(c, &v),
        r => {
            log::warn!("spotify's jam: {:?}", r.err());
            spotify_set(c, "", "", "Spotify didn't let you in. The Jam may be over, or the host is somewhere else: free accounts can only join where the host is.");
        }
    });
}

fn spotify_leave(c: &mut Ctx) {
    let id = SPOTIFY_ID.with(|s| std::mem::take(&mut *s.borrow_mut()));
    spotify_set(c, "", "", "");
    if id.is_empty() {
        return;
    }
    let sp = c.svc.spotify.clone();
    c.svc.rt.spawn(async move {
        // (Its answer is empty: only a refusal is worth a word.)
        if let Err(e) = spotify(sp, "POST", format!("/social-connect/v3/sessions/{id}/leave")).await {
            log::info!("leaving spotify's jam: {e:#}");
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn spotifys_links() {
        let t = super::spotify_token("https://open.spotify.com/socialsession/abcDEF0123456789?si=x");
        assert_eq!(t.as_deref(), Some("abcDEF0123456789"));
        assert_eq!(super::spotify_token("https://open.spotify.com/track/abcDEF0123456789"), None);
    }
}
