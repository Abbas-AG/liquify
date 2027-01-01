//! A Jam, on screen and on the wire: hosting one, listening along, adding songs to the
//! host's, and Spotify's own. What is sent and how a guest keeps up is core/jam.rs.

use super::slint_ui::{Jam as UiJam, JamPerson, State};
use super::{Ctx, on, pages, ss, to_image, ts};
use crate::core::jam::{self, Answer, Ask, Clock, Follower, Own, Person, Playing, Step};
use crate::core::model::{Art, Track};
use crate::core::{catalog, likes, scaccount, youtube};
use crate::playback::queue::Repeat;
use crate::playback::{Player, Source, dsp, output};
use crate::system::SysCmd;
use anyhow::{Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

/// The relay (relay/worker.js). LIQUIFY_JAM_RELAY: another one, for tests or one's own. (Set
/// while building, it's that build's: an Android app is started without variables.)
const RELAY: &str = "https://jam.liquify-app.workers.dev";

fn relay() -> String {
    std::env::var("LIQUIFY_JAM_RELAY").unwrap_or_else(|_| option_env!("LIQUIFY_JAM_RELAY").unwrap_or(RELAY).into())
}

struct Room {
    host: bool,
    /// This person's, to know them among `people`.
    id: String,
    to: mpsc::UnboundedSender<Value>,
    /// The connection is there.
    up: bool,
    people: Vec<Person>,
    /// Everyone met, by id: what they're called, and since when they're gone.
    met: HashMap<String, (String, Option<Instant>)>,
    /// People's pictures by address (None: on its way).
    pics: HashMap<String, Option<slint::Image>>,
    /// This person's own name and picture, as the others have them.
    me: (String, String),
    /// What the host is called, and their id.
    host_name: String,
    host_id: String,
    clock: Clock,
    /// The host's: what was last sent. A guest's: what the host plays.
    now: Playing,
    /// The host's two switches.
    speaker: bool,
    can_control: bool,
    /// A guest's: they hear it on this device.
    listening: bool,
    follower: Follower,
    /// A song being started: the player isn't judged until it's done.
    starting: bool,
    in_time: bool,
    /// What a guest's player has after the song (their names; None: not told yet).
    after: Option<Vec<String>>,
    next_sent: Instant,
    /// The host's: songs added in the Jam (a song's name, who), and those of them that wait in
    /// Spotify's own queue, which Liquify can't read.
    added: Vec<(String, String)>,
    queued: Vec<Track>,
    answers: Vec<(Instant, Answer)>,
    /// When the song last changed, and which guest did it.
    changed: (Instant, String),
    /// A guest's songs the host hasn't answered yet.
    wants: Vec<Want>,
    /// The songs shown (the one playing first), and who added each.
    shown: (Vec<Track>, Vec<String>),
    /// A guest's own correction (ms), for a speaker that's later than it says.
    nudge: i64,
    looked: Instant,
}

struct Want {
    /// The song's [`jam::name`].
    song: String,
    title: String,
    at: Instant,
    mark: Mark,
}

/// The row of the panel's search a song was added from (of which search, which row).
type Mark = Option<(u64, usize)>;

thread_local! {
    static ROOM: RefCell<Option<Room>> = const { RefCell::new(None) };
    /// Counts Jams: what a former one still reports is dropped.
    static RUN: Cell<u64> = const { Cell::new(0) };
    static TICK: Timer = Timer::default();
    /// How far each found song is on its way into the Jam.
    static MARKS: RefCell<Rc<VecModel<i32>>> = RefCell::default();
    static SPOTIFY_ID: RefCell<String> = const { RefCell::new(String::new()) };
}
/// Counts the panel's searches.
static SEARCH: AtomicU64 = AtomicU64::new(0);

const DROPPED: &str = "The connection to the Jam dropped. It comes back by itself: try again in a moment.";

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn room<R>(f: impl FnOnce(&mut Room) -> R) -> Option<R> {
    ROOM.with(|r| r.borrow_mut().as_mut().map(f))
}

impl Room {
    fn say(&self, v: Value) {
        let _ = self.to.send(v);
    }
    /// What `id` is called here.
    fn called(&self, id: &str) -> Option<String> {
        self.met.get(id).map(|(n, _)| n.clone())
    }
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
    j.on_leave(|| on(leave_now));
    j.on_share(|link| crate::share(&link));
    j.on_set_speaker(|v| {
        room(|r| r.speaker = v);
        on(tick);
    });
    j.on_set_control(|v| {
        room(|r| r.can_control = v);
        on(tick);
    });
    j.on_ask(|what| on(move |c| press(c, &what)));
    j.on_search(|q| on(move |c| search(c, q.trim().to_string())));
    j.on_add(|i| {
        on(move |c| {
            let i = i.max(0) as usize;
            if let Some(t) = c.rows("jam:found").and_then(|(r, _)| r.get(i)).cloned() {
                offer(c, &t, Some((SEARCH.load(Ordering::Relaxed), i)));
            }
        })
    });
    j.on_remove(|id| {
        room(|r| r.say(json!({"t": "remove", "id": id.as_str()})));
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

/// Why nothing comes of it: on the start page, or as a message while a Jam is on.
fn say(c: &mut Ctx, error: &str) {
    if on_now() {
        return c.toast(error, true);
    }
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().set_error(ts(error));
    }
}

/// A Liquify Jam is on.
pub(crate) fn on_now() -> bool {
    room(|_| ()).is_some()
}

/// Someone else's Jam is on: what plays is theirs to say.
pub(crate) fn guest() -> bool {
    room(|r| !r.host) == Some(true)
}

/// This person's name and picture as the others see them: of the accounts signed in, the
/// first that has one.
fn myself(c: &Ctx, host: bool) -> (String, String) {
    let spotify = c.me.as_ref().map(|m| (m.name.clone(), if let Art::Url(u) = &m.avatar { u.clone() } else { String::new() }));
    let cloud = scaccount::current().map(|a| (a.name, String::new()));
    let all: Vec<(String, String)> = spotify.into_iter().chain(c.svc.player.youtube.account()).chain(cloud).collect();
    let name = all.iter().map(|(n, _)| n.trim()).find(|n| !n.is_empty()).unwrap_or(if host { "Host" } else { "Guest" });
    let pic = all.iter().find_map(|(_, p)| jam::picture(p)).unwrap_or("");
    (name.chars().take(40).collect(), pic.into())
}

/// Start a Jam (no code) or join one.
fn enter(c: &mut Ctx, join: Option<String>) {
    match room(|r| r.host) {
        Some(true) if join.is_none() => return,
        Some(true) => return say(c, "You're hosting a Jam. End it, then open the link again."),
        // Another Jam's link moves a guest there; this one's again changes nothing.
        Some(false) => {
            let here = c.ui().map(|ui| ui.global::<UiJam>().get_code().replace(' ', ""));
            if join.is_none() || join == here {
                return;
            }
            leave_now(c);
        }
        None => {}
    }
    let host = join.is_none();
    let code = join.unwrap_or_else(jam::new_code);
    let id = format!("{:016x}", rand::random::<u64>());
    // Only this Liquify knows it: it's what makes it the host, also after a lost connection.
    let key = host.then(|| format!("{:032x}", rand::random::<u128>()));
    let me = myself(c, host);
    let run = RUN.get() + 1;
    RUN.set(run);
    let (to, rx) = mpsc::unbounded_channel();
    ROOM.with(|r| {
        *r.borrow_mut() = Some(Room {
            host,
            id: id.clone(),
            to,
            up: false,
            people: vec![],
            met: HashMap::new(),
            pics: HashMap::new(),
            me: me.clone(),
            host_name: "the host".into(),
            host_id: String::new(),
            clock: Clock::default(),
            now: Playing { can_add: true, ..Default::default() },
            speaker: false,
            can_control: false,
            listening: !host,
            follower: Follower::default(),
            starting: false,
            in_time: false,
            after: None,
            next_sent: Instant::now(),
            added: vec![],
            queued: vec![],
            answers: vec![],
            changed: (Instant::now(), String::new()),
            wants: vec![],
            shown: Default::default(),
            nudge: 0,
            looked: Instant::now(),
        })
    });
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        let link = format!("{}/j/{code}", relay());
        j.set_error(ss(""));
        j.set_notice(ss(""));
        j.set_host(host);
        j.set_code(ss(format!("{} {}", &code[..4], &code[4..])));
        j.set_qr(super::actions::qr_image(&link).unwrap_or_default());
        j.set_link(ss(link));
        j.set_can_add(true);
        j.set_can_control(false);
        j.set_speaker(false);
        j.set_name(ts("Jam"));
        j.set_rows(ModelRc::default());
        j.set_by(ModelRc::default());
        j.set_status(ss(""));
        j.set_good(false);
        j.set_playing(false);
        j.set_nudge(0);
        j.set_people(ModelRc::default());
        // (What a host does first is ask people in.)
        j.set_view(ss(if host { "invite" } else { "" }));
        j.set_stage(ss("connecting"));
        ui.global::<State>().set_in_jam(true);
    }
    // Tests only: the code, for a scripted guest.
    if let (true, Some(out)) = (host, std::env::var_os("LIQUIFY_TEST_JAM_OUT")) {
        let _ = std::fs::write(out, &code);
    }
    c.svc.rt.spawn(connection(code, id, key, me, rx, run));
    TICK.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(250), || on(tick)));
}

/// This person leaves; a host's Jam ends.
pub(crate) fn leave_now(c: &mut Ctx) {
    leave(c, None);
}

/// The Jam is over here: by this person's choice, or for a reason (`why`).
fn leave(c: &mut Ctx, why: Option<String>) {
    RUN.set(RUN.get() + 1);
    TICK.with(|t| t.stop());
    dsp::set_pace(1.0);
    let Some(r) = ROOM.with(|r| r.borrow_mut().take()) else { return };
    if r.host {
        r.say(json!({"t": "end"}));
    }
    let Some(ui) = c.ui() else { return };
    let j = ui.global::<UiJam>();
    j.set_stage(ss(""));
    j.set_view(ss(""));
    j.set_qr(slint::Image::default());
    j.set_people(ModelRc::default());
    ui.global::<State>().set_in_jam(false);
    match why {
        None if r.host => c.toast("The Jam is over.", false),
        None => c.toast("You left the Jam. What plays now is only for you.", false),
        Some(why) => {
            // (On the start page, and for someone who has the panel closed.)
            j.set_error(ts(&why));
            if !j.get_open() {
                c.toast(why, false);
            }
        }
    }
}

/// Liquify closes. A host's Jam ends for everyone now, not when the relay stops waiting for
/// them (true: give the word a moment to go out).
pub(crate) fn closing(c: &mut Ctx) -> bool {
    let host = room(|r| r.host && r.up) == Some(true);
    if host {
        leave_now(c);
    }
    host
}

/// The connection, for as long as the Jam: made again when it drops.
async fn connection(code: String, id: String, key: Option<String>, me: (String, String), mut rx: mpsc::UnboundedReceiver<Value>, run: u64) {
    /// The relay waits this long for a host, so everyone tries as long.
    const PATIENCE: Duration = Duration::from_secs(5 * 60);
    let tell = |ev: Ev| {
        let _ = slint::invoke_from_event_loop(move || on(move |c| event(c, run, ev)));
    };
    let base = match url::Url::parse(&format!("{}/room/{code}", relay().replacen("http", "ws", 1))) {
        Ok(u) => u,
        Err(e) => return tell(Ev::Refused(e.to_string())),
    };
    let address = |name: &str, pic: &str| {
        let mut u = base.clone();
        u.query_pairs_mut().append_pair("id", &id).append_pair("name", name);
        for (k, v) in [("key", key.as_deref().unwrap_or("")), ("pic", pic)] {
            if !v.is_empty() {
                u.query_pairs_mut().append_pair(k, v);
            }
        }
        u.to_string()
    };
    let mut url = address(&me.0, &me.1);
    let (mut tries, mut before, mut lost) = (0u32, false, Instant::now());
    // The connection until the next one is there (a new name): nobody is seen to go.
    let mut last = None;
    loop {
        match tokio::time::timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(url.as_str())).await {
            Ok(Ok((ws, _))) => {
                drop(last.take());
                (tries, before) = (0, true);
                let (mut tx, mut from) = ws.split();
                tell(Ev::Up);
                // (A handful at once first: the clocks agree before the first song starts.)
                let mut beat = tokio::time::interval(Duration::from_millis(120));
                let mut beats = 0;
                let mut heard = Instant::now();
                let renamed = loop {
                    let out = tokio::select! {
                        m = rx.recv() => match m {
                            Some(v) if v["t"] == "me" => {
                                url = address(v["name"].as_str().unwrap_or(""), v["pic"].as_str().unwrap_or(""));
                                break true;
                            }
                            Some(v) => v,
                            // Left: the last words have gone out.
                            None => {
                                let _ = tx.close().await;
                                return;
                            }
                        },
                        _ = beat.tick() => {
                            if heard.elapsed() > Duration::from_secs(20) {
                                break false;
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
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break false,
                                _ => {}
                            }
                            continue;
                        }
                    };
                    if tx.send(Message::text(out.to_string())).await.is_err() {
                        break false;
                    }
                };
                lost = Instant::now();
                if renamed {
                    last = Some((tx, from));
                    continue;
                }
            }
            // (Too many at once from one place, on the way back in: a little later.)
            Ok(Err(WsError::Http(r))) if matches!(r.status().as_u16(), 403 | 404 | 409) || (r.status().as_u16() == 429 && !before) => {
                return tell(Ev::Refused(match r.status().as_u16() {
                    403 => "This Jam is full.".into(),
                    429 => "Too many tries. Wait a minute, then try again.".into(),
                    404 if before => "The Jam is over.".into(),
                    404 => "There's no Jam with this code. It may be over.".into(),
                    _ => "Couldn't start the Jam. Try again.".to_string(),
                }));
            }
            Ok(Err(e)) => log::warn!("jam: {e}"),
            Err(_) => log::warn!("jam: the connection timed out"),
        }
        drop(last.take());
        if rx.is_closed() {
            return;
        }
        tell(Ev::Down);
        tries += 1;
        if before && lost.elapsed() > PATIENCE {
            return tell(Ev::Refused("The connection to the Jam was lost.".into()));
        }
        if !before && tries >= 4 {
            return tell(Ev::Refused("The Jam can't be reached. Check your connection, then try again.".into()));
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
            room(|r| {
                r.up = true;
                if r.host {
                    r.now = Playing::default(); // (said again)
                }
            });
            tick(c);
        }
        Ev::Down => {
            room(|r| r.up = false);
            j.set_stage(ss("connecting"));
            tick(c);
        }
        Ev::Refused(why) => leave(c, Some(why)),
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
        "people" => people(c, serde_json::from_value(v["people"].take()).unwrap_or_default()),
        t @ ("welcome" | "state") if guest() => {
            let first = t == "welcome";
            if let Ok(p) = serde_json::from_value::<Playing>(v["state"].take()) {
                state(c, p, first);
            }
            if first {
                room(|r| r.say(json!({"t": "listening", "on": r.listening})));
            }
        }
        "asked" => {
            let (id, name) = (v["id"].as_str().unwrap_or("").to_string(), v["name"].as_str().unwrap_or("Someone").to_string());
            if let Ok(a) = serde_json::from_value::<Ask>(v["ask"].take()) {
                asked(c, id, name, a);
            }
        }
        "over" => {
            let h = room(|r| r.host_name.clone()).unwrap_or_default();
            leave(c, Some(format!("{} ended the Jam.", capital(&h))));
        }
        "removed" => leave(c, Some("The host removed you from the Jam.".into())),
        _ => {}
    }
}

fn capital(s: &str) -> String {
    let mut l = s.chars();
    l.next().map_or(String::new(), |f| f.to_uppercase().chain(l).collect())
}

/// What the host plays, to a guest.
fn state(c: &mut Ctx, mut p: Playing, first: bool) {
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
        j.set_can_add(p.can_add);
        j.set_can_control(p.can_control);
        j.set_speaker(p.speaker);
    }
    let songs: Vec<Track> = p.track.iter().chain(&p.next).cloned().collect();
    let by = (0..songs.len()).map(|i| p.by.get(i).map_or(String::new(), |b| b.chars().take(48).collect())).collect();
    show_songs(c, songs, by);
    let switch = room(|r| {
        r.now = p;
        (r.listening == r.now.speaker).then_some(!r.now.speaker)
    });
    if let Some(yes) = switch.flatten() {
        listen(c, yes, first);
    }
    answered(c);
    tick(c);
}

/// This guest hears the Jam on their own device from now on, or it's the host's speaker's.
fn listen(c: &mut Ctx, yes: bool, first: bool) {
    let Some((theirs, h)) = room(|r| {
        r.listening = yes;
        let theirs = std::mem::take(&mut r.follower).started();
        if !first {
            r.say(json!({"t": "listening", "on": yes}));
        }
        (theirs, r.host_name.clone())
    }) else {
        return;
    };
    dsp::set_pace(1.0);
    if !yes && theirs && c.np.playing {
        let p = c.svc.player.clone();
        c.svc.rt.spawn(async move { p.pause().await });
    }
    if !first {
        c.toast(if yes { "The Jam plays on everyone's own device now.".into() } else { format!("The Jam plays only on {h}'s speaker now.") }, false);
    }
}

// ------------------------------------------------------------------ adding songs

/// "Add to Jam", wherever the song is. False: no Jam is on.
pub(crate) fn add(c: &mut Ctx, t: &Track) -> bool {
    offer(c, t, None)
}

fn offer(c: &mut Ctx, t: &Track, mark: Mark) -> bool {
    if crate::core::radio::is_radio(&t.uri) {
        c.toast("Radio stations can't be played in a Jam.", true);
        return true;
    }
    let Some((host, up, may, h)) = room(|r| (r.host, r.up, r.now.can_add, r.host_name.clone())) else { return false };
    if host {
        let me = room(|r| r.called(&r.id).unwrap_or_else(|| r.me.0.clone())).unwrap_or_default();
        set_mark(mark, 1);
        put(c, t.clone(), me, None, mark);
    } else if !up {
        c.toast(DROPPED, true);
    } else if !may {
        c.toast(format!("Only {h} adds songs to this Jam."), true);
    } else {
        set_mark(mark, 1);
        room(|r| {
            r.say(json!({"t": "ask", "ask": Ask::Add(Box::new(jam::shared(t)))}));
            r.wants.push(Want { song: jam::name_of(t), title: t.title.clone(), at: Instant::now(), mark });
        });
        if mark.is_none() {
            c.toast(format!("Adding “{}” to the Jam", t.title), false);
        }
    }
    true
}

fn set_mark(mark: Mark, to: i32) {
    if let Some((search, row)) = mark
        && search == SEARCH.load(Ordering::Relaxed)
    {
        MARKS.with(|m| {
            let m = m.borrow();
            if row < m.row_count() {
                m.set_row_data(row, to);
            }
        });
    }
}

/// A guest's songs the host has answered, or their queue shows (all an older Liquify does).
fn answered(c: &mut Ctx) {
    let Some((done, h)) = room(|r| {
        let mut done = vec![];
        for w in std::mem::take(&mut r.wants) {
            let there = r.now.track.iter().chain(&r.now.next).any(|t| jam::name_of(t) == w.song);
            match r.now.answers.iter().rev().find(|a| a.to == r.id && a.song == w.song) {
                Some(a) => done.push((w, Some(a.why.chars().take(200).collect::<String>()))),
                None if there => done.push((w, Some(String::new()))),
                None if w.at.elapsed() > Duration::from_secs(15) => done.push((w, None)),
                None => r.wants.push(w),
            }
        }
        (done, r.host_name.clone())
    }) else {
        return;
    };
    for (w, said) in done {
        set_mark(w.mark, if said.as_deref() == Some("") { 2 } else { 0 });
        match said.as_deref() {
            Some("") => c.toast(format!("“{}” is in the Jam", w.title), false),
            Some(why) => c.toast(why, true),
            None => c.toast(format!("No answer from {h}'s Liquify about “{}”. It may not have been added.", w.title), true),
        }
    }
}

/// The host's side: `t` into the queue, for whoever asked (`to`: a guest's id).
fn put(c: &mut Ctx, t: Track, who: String, to: Option<String>, mark: Mark) {
    let (song, title) = (jam::name_of(&t), t.title.clone());
    room(|r| {
        r.added.push((song.clone(), who.clone()));
        if r.added.len() > 200 {
            r.added.remove(0);
        }
    });
    let (p, sp) = (c.svc.player.clone(), c.svc.spotify.clone());
    let into = async move {
        let t = fitting(&p, &sp, t).await?;
        let np = p.now();
        let over = !np.playing && !np.buffering && np.duration_ms > 0 && np.position_ms + 500 >= np.duration_ms;
        if np.source == Source::None || over {
            p.play_index(vec![t], 0, None).await?;
            return Ok(None);
        }
        p.add_to_queue(t.clone()).await?;
        Ok((np.queue_source() == Source::Spotify).then_some(t))
    };
    c.spawn(into, move |c, done: Result<Option<Track>>| {
        let (waits, why) = match done {
            Ok(t) => (t, String::new()),
            Err(e) => (None, format!("{e:#}")),
        };
        let guests = to.is_some();
        room(|r| {
            r.queued.extend(waits);
            if !why.is_empty()
                && let Some(i) = r.added.iter().rposition(|(s, _)| *s == song)
            {
                r.added.remove(i);
            }
            if let Some(to) = to {
                r.answers.push((Instant::now(), Answer { to, song, why: why.clone() }));
            }
        });
        set_mark(mark, if why.is_empty() { 2 } else { 0 });
        match (why.is_empty(), guests) {
            (true, true) => c.toast(format!("{who} added “{title}”"), false),
            (true, false) => c.toast(format!("“{title}” is in the Jam"), false),
            (false, true) => log::info!("jam: “{title}” for {who}: {why}"),
            (false, false) => c.toast(why, true),
        }
        tick(c);
    });
}

/// `t` as what plays here can take it: Spotify's player holds only its own songs, and
/// Liquify's queue those it can stream (a file on another device is neither).
async fn fitting(p: &Player, sp: &crate::core::spotify_api::Spotify, t: Track) -> Result<Track> {
    let (spotify, file) = (t.uri.starts_with("spotify:"), t.uri.is_empty() && !t.is_local());
    let title = t.title.clone();
    if p.now().queue_source() == Source::Spotify {
        if spotify {
            return Ok(t);
        }
        let q = format!("{} {}", t.title, t.artists.first().map_or("", |a| a.0.as_str()));
        let found = catalog::search(sp, &q).await.map_err(|e| anyhow!("“{title}” couldn't be looked up on Spotify: {e:#}"))?.tracks.into_iter().find(|f| likes::same_song(&t, f));
        return found.map(|f| Track { uri: f.uri, id: f.id, path: String::new(), ..t }).ok_or_else(|| anyhow!("Spotify plays this Jam, and “{title}” isn't there."));
    }
    let found = if file {
        p.youtube.find_song(&t).await
    } else if spotify && p.now().queue_source() == Source::Local && !p.can_play_next(&t) {
        p.youtube.stand_in(&t).await
    } else {
        return Ok(t);
    };
    match found {
        Ok(Some(f)) => Ok(Track { uri: f.uri, id: f.id, ..t }),
        Ok(None) => Err(anyhow!("“{title}” wasn't found on YouTube Music, which plays this Jam.")),
        Err(e) => Err(anyhow!("“{title}” couldn't be looked up: {e:#}")),
    }
}

/// The panel's own search: songs only, from the catalogue Home and Search show.
fn search(c: &mut Ctx, q: String) {
    let n = SEARCH.fetch_add(1, Ordering::Relaxed) + 1;
    let Some(ui) = c.ui() else { return };
    let j = ui.global::<UiJam>();
    j.set_found_note(ss(""));
    let some = q.chars().count() >= 2;
    j.set_searching(some);
    if !some {
        return show_found(c, vec![]);
    }
    let (tube, cloud) = (pages::streamed_source(c) || pages::not_logged_in(c), pages::soundcloud_source(c));
    let (sp, yt) = (c.svc.spotify.clone(), c.svc.player.youtube.clone());
    c.spawn(
        async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if SEARCH.load(Ordering::Relaxed) != n {
                return None; // (still typing)
            }
            let r = if cloud {
                yt.search_soundcloud(&q).await
            } else if tube {
                yt.search(&q).await
            } else {
                pages::first_found(catalog::search(&sp, &q), yt.search(&q)).await
            };
            Some((q, r))
        },
        move |c, r| {
            let Some((q, r)) = r.filter(|_| SEARCH.load(Ordering::Relaxed) == n) else { return };
            let (songs, note) = match r {
                Ok(r) if r.tracks.is_empty() => (vec![], format!("Nothing found for “{q}”.")),
                Ok(r) => (r.tracks.into_iter().take(20).collect(), String::new()),
                Err(e) => {
                    log::warn!("jam's search: {e:#}");
                    (vec![], "The search didn't answer. Check your connection, then try again.".into())
                }
            };
            if let Some(ui) = c.ui() {
                let j = ui.global::<UiJam>();
                j.set_searching(false);
                j.set_found_note(ts(note));
            }
            show_found(c, songs);
        },
    );
}

fn show_found(c: &mut Ctx, songs: Vec<Track>) {
    let n = songs.len();
    let marks = Rc::new(VecModel::from(vec![0; n]));
    MARKS.with(|m| *m.borrow_mut() = marks.clone());
    let rows = c.set_rows("jam:found", songs, None);
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_marks(marks.into());
        j.set_found(rows);
    }
    for i in 0..n {
        c.request_art("jam:found", i, 44.0);
    }
}

// ------------------------------------------------------------------ playing, pausing, skipping

/// A guest asks for something: the host's own rules decide.
fn asked(c: &mut Ctx, id: String, name: String, a: Ask) {
    let Some((may, who)) = room(|r| r.host.then(|| (r.can_control, r.called(&id).unwrap_or(name)))).flatten() else { return };
    let p = c.svc.player.clone();
    match a {
        Ask::Add(t) => {
            if let Some(t) = jam::received(*t) {
                put(c, t, who, Some(id), None);
            }
        }
        _ if !may => {}
        // The song had just gone when they pressed: that skip was for it.
        Ask::Next | Ask::Prev if room(|r| jam::same_skip(r.changed.0.elapsed(), &r.changed.1, &id)) == Some(true) => {}
        a => {
            if matches!(a, Ask::Next | Ask::Prev) {
                room(|r| r.changed = (Instant::now(), id));
                c.toast(format!("{who} skipped the song"), false);
            }
            c.spawn(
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
            )
        }
    }
}

/// The player's own buttons while a Jam is on: a guest's ask the host, if guests may. True:
/// taken care of here.
pub(crate) fn control(c: &mut Ctx, a: Ask) -> bool {
    let Some((host, may, up, going, here, h)) = room(|r| {
        if r.host && matches!(a, Ask::Next | Ask::Prev) {
            r.changed = (Instant::now(), String::new());
        }
        (r.host, r.now.can_control, r.up, r.now.playing, r.listening, r.host_name.clone())
    }) else {
        return false;
    };
    // (Only here: their own pause, and the end of it.)
    let own = match a {
        Ask::Pause => !(here && may && going),
        Ask::Play => here && going,
        _ => false,
    };
    if host || own {
        return false;
    }
    if !here {
        c.toast(format!("This Jam plays on {h}'s speaker."), false);
    } else if may && up {
        room(|r| r.say(json!({"t": "ask", "ask": a})));
    } else if may {
        c.toast(DROPPED, true);
    } else if matches!(a, Ask::Play) {
        c.toast(format!("{} paused the Jam.", capital(&h)), false);
    } else {
        c.toast(format!("Only {h} can skip in this Jam."), false);
    }
    true
}

/// The same pressed elsewhere: media keys, a headset, the system's own controls. What pauses
/// from there (a call, headphones pulled out) pauses only here.
pub(crate) fn sys(c: &mut Ctx, cmd: &SysCmd) -> bool {
    let a = match cmd {
        SysCmd::Play => Ask::Play,
        SysCmd::Toggle if c.np.playing => Ask::Pause,
        SysCmd::Toggle => Ask::Play,
        SysCmd::Next => Ask::Next,
        SysCmd::Prev => Ask::Prev,
        SysCmd::SeekBy(d) => Ask::Seek((c.np.position_now() as i64 + d).max(0) as u64),
        SysCmd::SeekTo(ms) => Ask::Seek(*ms),
        _ => return false,
    };
    control(c, a)
}

/// The panel's own buttons.
fn press(c: &mut Ctx, what: &str) {
    let speaker = room(|r| (!r.host && !r.listening).then_some((r.now.playing, r.up))).flatten();
    let Some((playing, up)) = speaker else {
        let Some(ui) = c.ui() else { return };
        let what = what.to_string();
        // (Those need `c` themselves.)
        return Timer::single_shot(Duration::ZERO, move || {
            let s = ui.global::<State>();
            match what.as_str() {
                "toggle" => s.invoke_toggle_play(),
                "next" => s.invoke_next(),
                _ => s.invoke_prev(),
            }
        });
    };
    if !up {
        return c.toast(DROPPED, true);
    }
    let a = match what {
        "toggle" if playing => Ask::Pause,
        "toggle" => Ask::Play,
        "next" => Ask::Next,
        _ => Ask::Prev,
    };
    room(|r| r.say(json!({"t": "ask", "ask": a})));
}

/// A guest wants to play something of their own (a list, their queue): there's one music in a
/// Jam. True: said so, with the way out.
pub(crate) fn taken(c: &mut Ctx) -> bool {
    let Some(name) = c.ui().filter(|_| guest()).map(|ui| ui.global::<UiJam>().get_name()) else { return false };
    let name = if name == "Jam" { "a Jam".into() } else { name.to_string() };
    c.toast_link(format!("You're in {name}. Leave it to play your own music."), "Leave", LEAVE.into());
    true
}
/// What that message's button does (see `on_toast_act`).
pub(crate) const LEAVE: &str = "jam:leave";

// ------------------------------------------------------------------ who's here

fn people(c: &mut Ctx, mut all: Vec<Person>) {
    // (The host first; the others stay where they are when the connection is made again.)
    all.sort_by(|a, b| (!a.host, &a.id).cmp(&(!b.host, &b.id)));
    let Some(new) = room(|r| {
        let names = jam::names(&all);
        let first = r.met.is_empty();
        let mut new = vec![];
        for (p, n) in all.iter().zip(&names) {
            if r.met.insert(p.id.clone(), (n.clone(), None)).is_none() && !first && p.id != r.id {
                new.push(n.clone());
            }
            if p.host {
                r.host_name = if n == "Host" { "the host".into() } else { n.clone() };
                r.host_id = p.id.clone();
            }
        }
        for (id, (_, gone)) in r.met.iter_mut() {
            if gone.is_none() && !all.iter().any(|p| p.id == *id) {
                *gone = Some(Instant::now());
            }
        }
        r.people = all;
        new
    }) else {
        return;
    };
    show_people(c);
    if let Some(n) = new.last() {
        // (The code has done its work.)
        if let Some(ui) = c.ui().filter(|ui| ui.global::<UiJam>().get_view() == "invite") {
            ui.global::<UiJam>().set_view(ss(""));
        }
        c.toast(if new.len() > 1 { format!("{} people joined the Jam", new.len()) } else { format!("{n} joined the Jam") }, false);
    }
}

/// Once a second: who hasn't come back, and a name or a picture of one's own that came later
/// (Liquify opened by the invitation, or signed in during the Jam).
fn look_around(c: &mut Ctx) {
    let due = room(|r| {
        let due = r.looked.elapsed() > Duration::from_secs(1);
        if due {
            r.looked = Instant::now();
        }
        due.then_some(r.host)
    });
    let Some(host) = due.flatten() else { return };
    let me = myself(c, host);
    let left = room(|r| {
        if r.up && r.me != me {
            r.say(json!({"t": "me", "name": me.0, "pic": me.1}));
            r.me = me;
        }
        // (Gone for a moment is a bad connection; the host is spoken of in the panel.)
        let gone: Vec<String> = r.met.iter().filter(|(_, (_, g))| g.is_some_and(|g| g.elapsed() > Duration::from_secs(10))).map(|(id, _)| id.clone()).collect();
        gone.iter().filter_map(|id| r.met.remove(id).filter(|_| *id != r.host_id)).map(|(n, _)| n).last()
    });
    if let Some(n) = left.flatten() {
        c.toast(format!("{n} left the Jam"), false);
    }
    answered(c);
}

fn face(r: &Room, p: &Person, name: &str) -> JamPerson {
    let img = r.pics.get(&p.pic).cloned().flatten();
    let of = if p.id.is_empty() { name } else { &p.id };
    JamPerson {
        id: ss(&p.id),
        name: ss(name),
        letter: ss(name.chars().next().map(|l| l.to_uppercase().to_string()).unwrap_or_default()),
        tint: (of.bytes().map(u32::from).sum::<u32>() % 6) as i32,
        host: p.host,
        me: p.id == r.id,
        listening: p.listening,
        has_image: img.is_some(),
        image: img.unwrap_or_default(),
    }
}

/// Who's here, and beside each song who added it. Pictures are kept with the Jam: the covers'
/// cache lets go of what's old and of everything once the window is hidden, and a picture lost
/// that way never came back.
fn show_people(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let Some((rows, by, missing)) = room(|r| {
        let names = jam::names(&r.people);
        let mut rows: Vec<JamPerson> = r.people.iter().zip(&names).map(|(p, n)| face(r, p, n)).collect();
        // (Two in the same colour looked like one person: up to six have one each.)
        for i in 1..rows.len().min(6) {
            while rows[..i].iter().any(|p| p.tint == rows[i].tint) {
                rows[i].tint = (rows[i].tint + 1) % 6;
            }
        }
        let mut missing: Vec<String> = r.people.iter().filter_map(|p| jam::picture(&p.pic)).filter(|u| !r.pics.contains_key(*u)).map(str::to_string).collect();
        missing.sort();
        missing.dedup();
        r.pics.extend(missing.iter().map(|u| (u.clone(), None)));
        let by: Vec<JamPerson> = r.shown.1.iter().map(|n| rows.iter().find(|p| p.name == n.as_str()).cloned().unwrap_or_else(|| face(r, &Person::default(), n))).collect();
        (rows, by, missing)
    }) else {
        return;
    };
    let j = ui.global::<UiJam>();
    if let Some(h) = rows.iter().find(|p| p.host) {
        j.set_name(ts(if h.name == "Host" { "Jam".to_string() } else { format!("{}'s Jam", h.name) }));
    }
    j.set_people(ModelRc::new(VecModel::from(rows)));
    j.set_by(ModelRc::new(VecModel::from(by)));
    let size = super::px(&ui, 56.0);
    for url in missing {
        let (cache, a) = (c.svc.art.clone(), Art::Url(url.clone()).for_px(size));
        c.spawn(async move { cache.load(&a, size).await }, move |c, got| {
            let shown = got.is_ok();
            room(|r| match got {
                Ok(p) => {
                    r.pics.insert(url, Some(to_image(&p)));
                }
                // (Asked for again when someone comes or goes.)
                Err(e) => {
                    log::info!("a picture in the jam: {e:#}");
                    r.pics.remove(&url);
                }
            });
            if shown {
                show_people(c);
            }
        });
    }
}

/// The songs everyone sees: the one playing, then what's next.
fn show_songs(c: &mut Ctx, songs: Vec<Track>, by: Vec<String>) {
    if room(|r| r.shown.0 == songs && r.shown.1 == by) != Some(false) {
        return;
    }
    let n = songs.len();
    room(|r| r.shown = (songs.clone(), by));
    let rows = c.set_rows("jam", songs, None);
    show_people(c); // (who added each)
    if let Some(ui) = c.ui() {
        ui.global::<UiJam>().set_rows(rows);
    }
    for i in 1..n {
        c.request_art("jam", i, 44.0);
    }
    c.request_art("jam", 0, 72.0);
}

// ------------------------------------------------------------------ keeping time

/// Songs sent along after the one playing: a guest's player goes on by itself.
const NEXT: usize = 20;

fn tick(c: &mut Ctx) {
    look_around(c);
    match room(|r| (r.host, r.listening)) {
        Some((true, _)) => host_tick(c),
        Some((false, true)) => guest_tick(c),
        _ => {}
    }
    show_status(c);
}

/// How the Jam is going, in the panel.
fn show_status(c: &mut Ctx) {
    let (Some(ui), here) = (c.ui(), c.svc.player.now().playing) else { return };
    let j = ui.global::<UiJam>();
    let Some((status, good, playing, notice)) = room(|r| {
        let h = &r.host_name;
        let away = !r.host && !r.people.is_empty() && !r.people.iter().any(|p| p.host);
        let notice = if !r.up && !r.people.is_empty() {
            "The connection dropped. It comes back by itself.".to_string()
        } else if away {
            format!("{} lost the connection. The Jam waits up to 5 minutes for them.", capital(h))
        } else {
            String::new()
        };
        let playing = if r.host { here } else { r.now.playing && !(r.listening && r.follower.paused()) };
        let (status, good) = if (r.host && !here) || (!r.host && !r.now.playing) {
            ("Paused".to_string(), false)
        } else if r.host {
            (if r.speaker { "Plays only on this device" } else if r.people.len() < 2 { "Only you are here so far" } else { "Everyone hears this" }.into(), false)
        } else if !r.listening {
            (format!("Plays on {h}'s speaker"), false)
        } else if r.follower.cant() {
            ("Can't play here. The next song brings you back in.".into(), false)
        } else if r.follower.paused() {
            ("Paused only for you".into(), false)
        } else if r.in_time {
            (format!("In time with {h}"), true)
        } else {
            ("Catching up".into(), false)
        };
        (status, good, playing, notice)
    }) else {
        return;
    };
    j.set_status(ts(status));
    j.set_good(good);
    j.set_playing(playing);
    j.set_notice(ts(notice));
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
        Some(id) if on_youtube && !t.is_local() => Track { uri: youtube::uri_of(&id), id, ..t },
        _ => t,
    }
}

/// The host's side: says what plays when that isn't what the guests think.
fn host_tick(c: &mut Ctx) {
    let p = &c.svc.player;
    let np = p.now();
    let own = np.source == Source::Local;
    // (A station isn't for a Jam: its guests would search for a song called that.)
    let track = (np.active() && !np.ad && !crate::core::radio::is_radio(&np.target)).then(|| Track {
        uri: if own && !youtube::is_streamed(&np.target) && !np.target.starts_with("spotify:") { String::new() } else { np.target.clone() },
        title: np.title.clone(),
        artists: vec![(np.artist.clone(), String::new())],
        album: np.album.clone(),
        duration_ms: np.duration_ms,
        art: np.art.clone(),
        playable: true,
        ..Default::default()
    });
    let mut next = if track.is_some() { upcoming(p) } else { vec![] };
    let now_name = track.as_ref().map(jam::name_of);
    // Those in Spotify's queue come before its list, until their turn.
    room(|r| {
        if let Some(i) = r.queued.iter().position(|t| Some(jam::name_of(t)) == now_name) {
            r.queued.drain(..=i);
        }
        if np.queue_source() == Source::Spotify {
            next.splice(0..0, r.queued.iter().cloned());
        } else {
            r.queued.clear();
        }
    });
    next.truncate(NEXT);
    let (pos, _) = heard(&np);
    let songs: Vec<Track> = track.iter().chain(&next).cloned().collect();
    let Some((by, speaker, control)) = room(|r| {
        let by: Vec<String> = songs.iter().map(|t| { let n = jam::name_of(t); r.added.iter().rev().find(|(a, _)| *a == n).map_or(String::new(), |(_, w)| w.clone()) }).collect();
        if r.now.track.as_ref().map(jam::name_of) != now_name && r.changed.0.elapsed() > jam::SAME_SKIP {
            r.changed = (Instant::now(), String::new()); // (it ended)
        }
        r.answers.retain(|(at, _)| at.elapsed() < Duration::from_secs(30));
        let at = r.clock.relay(now_ms());
        let s = Playing {
            track: track.as_ref().map(|t| exact(t, own)),
            // (Not out of the speaker yet: it will be at 0 a little later.)
            pos: pos.max(0) as u64,
            at: at - pos.min(0),
            playing: np.playing && !np.buffering && !np.ad,
            next: next.iter().map(|t| exact(t, own)).collect(),
            can_add: true,
            can_control: r.can_control,
            by: by.clone(),
            speaker: r.speaker,
            rate: if own { dsp::speed() } else { 1.0 },
            answers: r.answers.iter().map(|(_, a)| a.clone()).collect(),
        };
        if r.up && !r.now.says(&s, r.next_sent.elapsed().as_millis() as u64) {
            r.next_sent = Instant::now();
            r.say(json!({"t": "state", "state": s}));
            r.now = s;
        }
        (by, r.speaker, r.can_control)
    }) else {
        return;
    };
    if let Some(ui) = c.ui() {
        let j = ui.global::<UiJam>();
        j.set_speaker(speaker);
        j.set_can_control(control);
    }
    show_songs(c, songs, by);
}

fn upcoming(p: &Player) -> Vec<Track> {
    let up: Vec<Track> = p.local_upcoming_marked(NEXT).into_iter().map(|(t, _)| t).collect();
    if !up.is_empty() && p.now().queue_source() == Source::Local { up } else { p.list_upcoming(NEXT) }
}

/// A listening guest's side: whatever keeps this player beside the host's.
fn guest_tick(c: &mut Ctx) {
    let np = c.svc.player.now();
    let (pos, delay) = heard(&np);
    let nudge = room(|r| r.nudge).unwrap_or(0);
    let own = Own {
        song: jam::name(&np.title, &np.artist),
        pos: pos - nudge,
        duration: np.duration_ms,
        playing: np.playing,
        // (Spotify's can be paused from another device; one it can't play stays at its start.)
        held: c.svc.player.held() || (np.source == Source::Spotify && np.position_ms > 3000),
        buffering: np.buffering || np.ad,
        can_seek: np.can_seek,
        can_glide: np.source == Source::Local,
        delay: delay + nudge,
    };
    let Some((step, host, gave_up, after)) = room(|r| {
        if r.starting {
            return None;
        }
        let now = r.clock.relay(now_ms());
        let could = !r.follower.cant();
        let s = r.follower.step(&r.now, &own, now);
        let apart = own.pos - r.now.pos_at(now) as i64;
        log::debug!("jam: {s:?}, apart {apart} ms, pace {:.4}, heard after {} ms (playing {}, “{}”)", r.follower.pace, own.delay, own.playing, np.title);
        // (A host's slowed song is as slow here.)
        dsp::set_pace((r.follower.pace as f64 * r.now.speed() / dsp::speed() as f64) as f32);
        let there = own.playing && !own.buffering && r.follower.on(&r.now, &own);
        r.in_time = there && apart.abs() < if r.in_time { 120 } else { 60 };
        r.starting = s == Step::Load;
        // Songs added meanwhile: this player goes on to the same one as the host's.
        let names: Vec<String> = r.now.next.iter().map(jam::name_of).collect();
        let after = there && s == Step::Nothing && np.source == Source::Local && r.after.as_ref() != Some(&names);
        if r.starting {
            r.after = None; // (its queue may hold songs of the guest's own)
        } else if after {
            r.after = Some(names);
        }
        Some((s, r.now.clone(), could && r.follower.cant(), after))
    })
    .flatten() else {
        return;
    };
    let p = c.svc.player.clone();
    if after {
        let _rt = c.svc.rt.enter();
        p.follow_with(following(&p, true, &host.next));
    }
    if gave_up {
        cant_play(c, &host, "");
    }
    match step {
        Step::Nothing => {}
        Step::Load => {
            let (run, h) = (RUN.get(), host.clone());
            let start = async move { tokio::time::timeout(Duration::from_secs(45), load(&p, h)).await.unwrap_or_else(|_| Err(anyhow!("it took too long"))) };
            c.spawn(start, move |c, r| {
                if run != RUN.get() {
                    return;
                }
                let listening = room(|r| {
                    r.starting = false;
                    r.listening
                });
                if let Err(e) = r {
                    room(|r| r.follower.give_up());
                    cant_play(c, &host, &format!("{e:#}"));
                } else if listening == Some(false) {
                    // (The host's speaker took over meanwhile.)
                    let p = c.svc.player.clone();
                    c.svc.rt.spawn(async move { p.pause().await });
                }
            })
        }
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

fn cant_play(c: &mut Ctx, host: &Playing, why: &str) {
    let title = host.track.as_ref().map_or("", |t| t.title.as_str());
    log::warn!("jam: “{title}” can't play here: {why}");
    c.toast(format!("“{title}” can't play here{}{why}. The next song brings you back in.", if why.is_empty() { "" } else { ": " }), true);
}

/// Those of `next` that one player holds, Liquify's `own` or Spotify's: the others load when
/// it's their turn.
fn following(p: &Player, own: bool, next: &[Track]) -> Vec<Track> {
    next.iter().take_while(|n| !n.uri.is_empty() && p.own(n) == own).cloned().collect()
}

/// The host's song on this Liquify and account, with those after it. The host's own files
/// are found on YouTube Music by name.
async fn load(p: &Player, host: Playing) -> Result<()> {
    let mut t = host.track.ok_or_else(|| anyhow!("nothing plays"))?;
    if t.uri.is_empty() {
        let found = p.youtube.find_song(&t).await?.ok_or_else(|| anyhow!("it's a file of the host's own, and YouTube Music doesn't have it"))?;
        t = Track { uri: found.uri, id: found.id, ..t };
    }
    let mut list = following(p, p.own(&t), &host.next);
    list.insert(0, t);
    if p.now().shuffle {
        p.set_shuffle(false).await?;
    }
    if p.now().repeat != Repeat::Off {
        p.set_repeat(Repeat::Off).await?;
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
        j.set_spotify_note(ts(note));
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
