//! Keeps the UI in sync with the playback controller: track info, artwork
//! and the artwork-derived backdrop, interpolated position (a UI timer that
//! only runs while playing), lyrics and queue panels, notifications.

use super::covers::{Side, Song};
use super::slint_ui::State;
use super::{AppWindow, Ctx, on, ss, ts, with};
use crate::core::catalog;
use crate::core::lyrics;
use crate::core::art::{Palette, Pixels, may_come};
use crate::core::model::Art;
use crate::playback::{Mix, Notice, NowPlaying, Origin, Repeat, Source};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::time::Duration;

thread_local! {
    static POS_TIMER: Timer = Timer::default();
}

pub(crate) fn start(ui: &AppWindow, mut np_rx: tokio::sync::watch::Receiver<NowPlaying>, mut notices: tokio::sync::mpsc::UnboundedReceiver<Notice>) {
    let rt = with(|c| c.svc.rt.clone()).expect("ctx");
    let _ = ui;
    rt.spawn(async move {
        loop {
            if np_rx.changed().await.is_err() {
                break;
            }
            let np = np_rx.borrow_and_update().clone();
            let _ = slint::invoke_from_event_loop(move || {
                on(move |c| apply(c, np));
            });
        }
    });
    rt.spawn(async move {
        while let Some(n) = notices.recv().await {
            let _ = slint::invoke_from_event_loop(move || {
                on(move |c| on_notice(c, n));
            });
        }
    });
}

/// Lyrics or the queue (`panel`) are open: in the full player, or as the mini player's layout.
pub(crate) fn shows(ui: &super::AppWindow, panel: &str) -> bool {
    let s = ui.global::<State>();
    if s.get_mini_mode() { ui.global::<super::slint_ui::Minis>().get_now().id == panel } else { s.get_np_panel() == panel }
}

fn on_notice(c: &mut Ctx, n: Notice) {
    match n {
        Notice::Error(e) => c.error(e),
        Notice::Info(m) => c.toast(m, false),
        Notice::Link(m, action, link) => c.toast_link(m, &action, link),
        Notice::PlayerTakesOver(why) => {
            super::actions::arm_player_signin();
            if let Some(m) = why {
                c.toast(m, false);
            }
        }
        Notice::ShowWindow => super::actions::raise(c),
        Notice::QueueChanged => {
            if let Some(ui) = c.ui()
                && shows(&ui, "queue")
            {
                load_queue(c);
            }
        }
        Notice::TrackStarted(np) => {
            notify(c, *np);
            if let Some(ui) = c.ui()
                && shows(&ui, "lyrics")
            {
                load_lyrics(c, false);
            }
        }
        Notice::Engine(st) => {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            if let Some(t) = &st.tier {
                s.set_plan(ss(super::plan_label(t)));
            }
            let free = st.backend == "webplayer";
            s.set_free_plan(free);
            s.set_player_needs_login(
                free && crate::playback::webplayer::AVAILABLE && st.web.logged_in != Some(true)
                    && (st.web.needs_login || st.web.logged_in == Some(false) || !crate::playback::spotify_engine::web_profile_has_session()),
            );
            s.set_webplayer_running(st.web.running);
            let state = if let Some(e) = &st.error {
                e.clone()
            } else if st.connecting {
                "Connecting…".into()
            } else if free {
                if st.web.needs_login || (st.web.running && st.web.logged_in == Some(false)) {
                    "Spotify needs you to sign in again".into()
                } else if st.web.running {
                    match &st.web.account {
                        Some(a) => format!("Playing through Spotify's player · signed in as {a}"),
                        None => "Playing through Spotify's player".into(),
                    }
                } else {
                    "Spotify's player starts when you play a Spotify song".into()
                }
            } else if st.connected {
                format!("Playing in Liquify as “{}”", st.device_name)
            } else {
                "Not connected".into()
            };
            let state = if cfg!(windows) && free { "its songs play from YouTube Music".to_string() } else { state };
            s.set_engine_state(ts(state));
            // Liquify just started with its window in front, and Spotify
            // plays through its web player: that starts now, ahead of the
            // first song (see Engine::prewarm). Once per run: later ones
            // follow the window's focus and pointer.
            static STARTUP_WARM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if free && !st.connecting && !st.web.running && ui.window().is_visible() && super::actions::window_focused(&ui) && !STARTUP_WARM.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let player = c.svc.player.clone();
                c.svc.rt.spawn(async move {
                    // Android builds the WebView on the thread that also brings Liquify's
                    // window up: after the first screen (~0.3 s), not in its way. Every
                    // second here is a second more before the first song can start.
                    #[cfg(target_os = "android")]
                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                    player.prewarm().await
                });
            }
            // Spotify signed its player out (its session ended): offer the
            // sign-in once.
            static PROMPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if st.web.needs_login && st.web.headless {
                if super::actions::player_signin_next(false) {
                    // Just signed in in the browser: the player's own
                    // sign-in is the next step, so it opens by itself.
                    PROMPTED.store(true, std::sync::atomic::Ordering::Relaxed);
                    c.toast("One more step for Spotify Free: sign in to Spotify's player in the window.", false);
                    super::actions::sign_in(c, super::actions::SignInVia::Window);
                } else if !PROMPTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    c.toast_link(crate::playback::webplayer::SIGN_IN_AGAIN, "Sign in", super::SPOTIFY_PLAYER_SIGNIN.to_string());
                }
            } else if st.web.logged_in == Some(true) {
                super::actions::player_signin_next(true);
                PROMPTED.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            if st.has_credentials || st.connected {
                s.set_logged_in(s.get_logged_in() || c.svc.spotify.has_refresh_token());
            }
            super::actions::update_tray(c, Some(free));
        }
    }
}

/// A Play/Shuffle start is over once music plays: the button that started
/// it answers (pops), and its turning ring goes. The report of the song
/// from before the press doesn't count (a start sets buffering at once,
/// and the first 250 ms are skipped); a start that's already playing by
/// then is looked at again when they're up.
fn settle_starting(c: &mut Ctx) {
    let Some((key, kind, at)) = c.starting.clone() else { return };
    if !c.np.playing || c.np.buffering {
        return;
    }
    let min = std::time::Duration::from_millis(250);
    if at.elapsed() < min {
        Timer::single_shot(min - at.elapsed() + std::time::Duration::from_millis(5), || {
            with(|c| settle_starting(c));
        });
        return;
    }
    if let Some(ui) = c.ui()
        && key == super::actions::detail_key(c)
    {
        let s = ui.global::<State>();
        match kind {
            "play" => s.set_d_play_ok(s.get_d_play_ok() + 1),
            _ => s.set_d_shuffle_ok(s.get_d_shuffle_ok() + 1),
        }
    }
    c.starting = None;
    super::show_starting(c);
}

fn apply(c: &mut Ctx, np: NowPlaying) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let track_changed = np.target != c.np.target || np.title != c.np.title;
    let now = std::time::Instant::now();
    if track_changed {
        c.intents.track_changed();
        // The titles roll to the new song (ui/components.slint TickerText),
        // the way the user went: back for Previous, onward otherwise.
        if np.active() && c.np.active() {
            s.set_np_title_prev(ss(&c.np.title));
            s.set_np_artist_prev(ss(&artists_once(&c.np.artist)));
            s.set_np_dir(change_dir(c, now));
            entering(&s, |s, v| s.set_np_text_entering(v));
        }
    }
    // What the user asked for and the engine hasn't reported yet wins over
    // the report (interaction.rs): no control flips back under the pointer.
    let playing = c.intents.playing(np.playing, now);
    // A Play/Shuffle start is over once music plays (not the report of the
    // song from before the press: a start sets buffering at once).
    s.set_np_active(np.active());
    s.set_np_playing(playing);
    s.set_np_buffering(np.buffering);
    s.set_np_title(ss(&np.title));
    s.set_np_artist(ss(&artists_once(&np.artist)));
    s.set_np_album(ss(&np.album));
    s.set_np_quality(ts(&np.quality));
    s.set_np_duration_ms(np.duration_ms.min(i32::MAX as u64) as i32);
    let at = c.intents.position(np.position_now(), playing, now);
    set_position(c, &s, at);
    s.set_volume(c.intents.volume(np.volume, now) as i32);
    s.set_shuffle(c.intents.shuffle(np.shuffle, now));
    s.set_smart_shuffle(c.intents.smart(np.smart, now));
    s.set_repeat(ss(match c.intents.repeat(np.repeat, now) {
        Repeat::Off => "off",
        Repeat::All => "all",
        Repeat::One => "one",
    }));
    s.set_queue_own(np.own_queue);
    s.set_np_ad(np.ad);
    s.set_np_can_next(np.can_next);
    s.set_np_can_prev(np.can_prev);
    s.set_np_can_seek(np.can_seek);
    let station = crate::core::radio::is_radio(&np.target);
    s.set_np_live(station);
    let spotify_track = np.target.starts_with("spotify:track:");
    s.set_np_has_album(!np.album_uri.is_empty());
    // (Without an id, the artist is looked up by name: see actions::open_artist.)
    s.set_np_has_artist(!np.artist.trim().is_empty());
    s.set_np_youtube(crate::core::youtube::is_streamed(&np.target));
    s.set_np_service(ss(if crate::core::soundcloud::is_soundcloud(&np.target) { "SoundCloud" } else { "YouTube Music" }));
    let was_target = c.np.target.clone();
    if np.playing && !c.np.playing {
        super::games::music_started(c);
    }
    c.np = np.clone();
    c.sync_np_liked();

    if track_changed {
        c.refresh_rows();
        c.schedule_trim(); // (the last one's sound and covers)
        if spotify_track && !c.likes.known(&np.target) && c.svc.spotify.has_refresh_token() {
            let sp = c.svc.spotify.clone();
            let uri = np.target.clone();
            c.spawn(async move { (catalog::library_contains(&sp, std::slice::from_ref(&uri)).await, uri) }, |c, (r, uri)| {
                if let Ok(v) = r {
                    c.likes.heard(&uri, v.first().copied().unwrap_or(false));
                    c.refresh_rows();
                }
            });
        }
        if was_target != np.target {
            c.lyrics.clear();
            c.lyrics_for.clear();
            s.set_lyrics(super::lyric_lines(&[], &Default::default()));
            s.set_lyric_index(-1);
            s.set_lyrics_status(ss(""));
        }
    }
    super::actions::update_tray(c, None);
    restart_ticker(playing && seen(&ui), current_interval(c, &ui));
    super::visualizer::refresh(c);
    follow_covers(c);
    settle_starting(c);
}

/// Position ticker: runs only while playing and the window is shown (no
/// idle or tray wake-ups), and only as often as the progress bar in view
/// moves `step` of a pixel: duration / its width in device pixels (the bars
/// report their widths), 33–500 ms. A whole pixel at a time is seen as a hop,
/// a quarter isn't (edges are smoothed): a 3-minute song on a 450 px bar ticks
/// every 100 ms. Every tick redraws the window, so no more often than that.
fn ticker_interval(duration_ms: u64, bar_px: f32, step: f32) -> Duration {
    let px = if bar_px.is_finite() { bar_px.max(100.0) } else { 1000.0 };
    Duration::from_millis(((duration_ms as f32 / px * step) as u64).clamp(33, 500))
}

/// Android's window counts as visible from the start to the end: whether the activity is on
/// the screen. (Always, elsewhere.)
static ON_SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Android: the activity left the screen, or it's back, with the song's place as it is now.
#[cfg(target_os = "android")]
pub fn on_screen(is: bool) {
    ON_SCREEN.store(is, std::sync::atomic::Ordering::Relaxed);
    tick();
    if is {
        with(super::pages::home_again);
    }
}

/// Whether somebody could see the window.
fn seen(ui: &AppWindow) -> bool {
    ui.window().is_visible() && ON_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Starts ticking (if it isn't) or stops. The ticks re-arm themselves
/// (`tick`): see `next_tick`.
fn restart_ticker(playing: bool, interval: Duration) {
    POS_TIMER.with(|t| {
        if playing {
            if !t.running() {
                t.start(TimerMode::SingleShot, interval, tick);
            }
        } else if t.running() {
            t.stop();
        }
    });
}

/// The next tick: after `interval`, or as soon as a clock beside the bar counts on, or the
/// lyrics on screen get to their next line (sung at `line`), if that's before.
fn next_tick(pos_ms: u64, interval: Duration, clock: bool, line: Option<u64>) -> Duration {
    let second = clock.then_some(pos_ms / 1000 * 1000 + 1000);
    let next = second.into_iter().chain(line).min().map(|at| Duration::from_millis(at.saturating_sub(pos_ms) + 3));
    next.map_or(interval, |n| n.min(interval)).max(Duration::from_millis(20))
}

/// A line of the lyrics lights up this much before it's sung.
const LINE_AHEAD: u64 = 250;

/// The interval for what the window shows now.
fn current_interval(c: &Ctx, ui: &AppWindow) -> Duration {
    let s = ui.global::<State>();
    // Every tick redraws the window. A phone's screen has ~3 pixels to a point: a
    // tick per point moves the bar as smoothly to the eye, with a third of the
    // frames (measured: drawing is most of what Liquify costs a phone while it plays).
    let scale = if cfg!(target_os = "android") { 1.0 } else { ui.window().scale_factor() };
    // (A terminal's cells, a dot display and paper move in steps, as they do.)
    use super::slint_ui::{Face, Skin};
    let steps = matches!(ui.global::<Skin>().get_slider(), Face::Tube | Face::Dots | Face::Ink);
    let step = if steps { 1.0 } else if only_a_line(&s) { 0.5 } else { 0.25 };
    ticker_interval(c.np.duration_ms, s.get_progress_width() * scale, step)
}

/// A phone's dock: the song's place is a thin line there, without a clock.
fn only_a_line(s: &State) -> bool {
    s.get_phone() && !s.get_np_expanded()
}

/// Restarts the position ticker for the play state the UI shows (an
/// optimistic pause stops the bar at once).
pub(crate) fn retick(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let playing = ui.global::<State>().get_np_playing() && seen(&ui);
    restart_ticker(playing, current_interval(c, &ui));
    super::visualizer::refresh(c);
}

/// The shown position: the bar's milliseconds, the labels' seconds (which change, and
/// redraw, once a second), and the line of the lyrics that's sung there.
pub(crate) fn set_position(c: &Ctx, s: &State, ms: u64) {
    s.set_np_position_ms(ms.min(i32::MAX as u64) as i32);
    s.set_np_position_s((ms / 1000).min(i32::MAX as u64) as i32);
    if !c.lyrics.is_empty() && s.get_lyrics_synced() {
        s.set_lyric_index(lyrics::current_line(&c.lyrics, ms + LINE_AHEAD).map_or(-1, |i| i as i32));
    }
}

/// Position ticks so far (LIQUIFY_FRAME_STATS=verbose compares them with frames).
pub(crate) static TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn tick() {
    TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    with(|c| {
        let Some(ui) = c.ui() else { return };
        if !seen(&ui) {
            // Hidden in the tray, or the phone's screen is off: nothing to draw, so no more
            // ticks until the window is shown again (raise() reticks, `on_screen`).
            restart_ticker(false, Duration::ZERO);
            return;
        }
        let s = ui.global::<State>();
        let shown_playing = s.get_np_playing();
        let pos = c.intents.position(c.np.position_now(), shown_playing, std::time::Instant::now());
        set_position(c, &s, pos);
        // A song that stays on in the full player: its lyrics are there before they're asked for.
        if pos > 3_000 && shown_playing && s.get_np_expanded() && !c.np.ad && c.lyrics.is_empty() && s.get_lyrics_status().is_empty() {
            load_lyrics(c, false);
        }
        // Follows the bar in view (a resize, Now Playing opened).
        if shown_playing {
            let lyrics = s.get_lyrics_synced() && (s.get_np_expanded() || s.get_mini_mode()) && shows(&ui, "lyrics");
            let line = c.lyrics.get((s.get_lyric_index() + 1) as usize).filter(|_| lyrics).map(|l| l.ms.saturating_sub(LINE_AHEAD));
            let delay = next_tick(pos, current_interval(c, &ui), !only_a_line(&s), line);
            POS_TIMER.with(|t| t.start(TimerMode::SingleShot, delay, tick));
        } else {
            restart_ticker(false, Duration::ZERO);
        }
    });
}

/// The direction of a song change: the user's Next / Previous / pick from
/// the last few seconds, else onward (a song ending).
fn change_dir(c: &Ctx, now: std::time::Instant) -> i32 {
    match c.np_dir {
        (d, Some(at)) if now.duration_since(at) < Duration::from_secs(5) => d,
        _ => 1,
    }
}

/// Puts a change animation in its first pose for one frame, then lets it
/// run: `set(true)` now, `set(false)` 16 ms later.
fn entering(s: &State, set: fn(&State, bool)) {
    set(s, true);
    Timer::single_shot(Duration::from_millis(16), move || {
        with(|c| {
            if let Some(ui) = c.ui() {
                set(&ui.global::<State>(), false);
            }
        });
    });
}

/// The strip of covers (covers.rs) follows the player: the song playing and the ones either
/// side, whose pictures are loaded ahead (a change of song finds its cover ready).
pub(crate) fn follow_covers(c: &mut Ctx) {
    let now = std::time::Instant::now();
    let np = &c.np;
    if !np.active() {
        c.covers.clear();
        return show_covers(c);
    }
    let was = c.covers.at();
    let song = Song { target: np.target.clone(), title: np.title.clone(), artist: np.artist.clone(), art: sharp(&np.art) };
    let (can_prev, can_next) = (np.can_prev, np.can_next);
    let dir = change_dir(c, now);
    c.covers.playing(song, dir, now);
    let (prev, next) = c.svc.player.neighbors();
    let side = |t: Option<crate::core::model::Track>, can: bool| match t {
        Some(t) => Side::Song(cover_of(&t)),
        None if can => Side::Unknown,
        None => Side::None,
    };
    let still = !covers_move(c) && c.covers.at() == was;
    c.covers.beside([side(prev, can_prev), side(next, can_next)], still);
    if c.covers.at() != was {
        rest_soon();
    }
    show_covers(c);
    let ahead = c.svc.player.covers_ahead(8);
    if let Some(art) = ahead.get(1) {
        make_ready(c, sharp(art));
    }
    if AHEAD.with(|a| a.replace(ahead.clone())) != ahead {
        let art = c.svc.art.clone();
        c.svc.rt.spawn(async move { art.keep_at_hand(ahead).await });
    }
}

/// As the player asks for a Spotify cover (Player::show_now): the same rendition.
fn sharp(a: &Art) -> Art {
    match a {
        Art::Url(u) => Art::Url(crate::core::model::sharper_url(u, 640)),
        a => a.clone(),
    }
}

fn cover_of(t: &crate::core::model::Track) -> Song {
    Song { target: t.target().to_string(), title: t.title.clone(), artist: t.artist_names(), art: sharp(&t.art) }
}

/// The cover, its small copy, and the light it gives.
type Picture = (Pixels, Pixels, Pixels, Palette);

thread_local! {
    /// The cover two songs on, and its picture once it's made: a second quick skip finds it.
    static READY: std::cell::RefCell<Option<(Art, Option<Picture>)>> = const { std::cell::RefCell::new(None) };
    /// The covers being made by `make_ready`.
    static MAKING: std::cell::RefCell<Vec<Art>> = const { std::cell::RefCell::new(vec![]) };
    /// The songs whose covers are kept at hand (`keep_at_hand`).
    static AHEAD: std::cell::RefCell<Vec<Art>> = const { std::cell::RefCell::new(vec![]) };
    /// Runs while the covers may still move (see `rest_soon`).
    static REST: Timer = Timer::default();
    /// Whose light the window has.
    static LIT: std::cell::RefCell<Art> = const { std::cell::RefCell::new(Art::None) };
}

fn covers_move(c: &Ctx) -> bool {
    REST.with(|t| t.running()) || c.ui().is_some_and(|ui| ui.global::<State>().get_cover_held())
}

/// The strip moves: once it rests, the tiles out of sight go and the neighbours are the
/// ones wanted now.
fn rest_soon() {
    REST.with(|t| {
        t.start(TimerMode::SingleShot, Duration::from_millis(700), || {
            on(|c| {
                if c.ui().is_some_and(|ui| ui.global::<State>().get_cover_held()) {
                    return rest_soon();
                }
                c.covers.settle();
                show_covers(c);
            })
        })
    });
}

/// A finger let go of the strip past the point: on to that cover now; the song follows.
pub(crate) fn swiped(c: &mut Ctx, dir: i32) {
    let beyond = c.covers.target(dir).and_then(|t| c.svc.player.beyond(&t, dir as isize));
    c.covers.swiped(dir, beyond.map_or(Side::Unknown, |t| Side::Song(cover_of(&t))), std::time::Instant::now());
    rest_soon();
    show_covers(c);
    // (A song that never came: back to the one that plays.)
    Timer::single_shot(super::covers::HOLD + Duration::from_millis(50), || on(follow_covers));
}

/// The strip as it is now, the window's light from its cover, and the pictures it wants.
fn show_covers(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let (prev, next) = c.covers.reaches();
    s.set_cover_prev(prev);
    s.set_cover_next(next);
    let moved = s.get_cover_at() != c.covers.at();
    s.set_cover_at(c.covers.at());
    // (Its picture may have been on the strip already, as its album's.)
    if moved || !c.covers.has_art() || c.covers.now_sharp().is_some_and(|a| LIT.with(|l| *l.borrow() != *a)) {
        show_light(c);
    }
    let (size, small) = cover_px(&ui);
    for w in c.covers.wanted() {
        // Made ahead (`make_ready`).
        if let Some(p) = READY.with(|r| r.borrow_mut().take_if(|r| r.0 == w.art && r.1.is_some())).and_then(|r| r.1) {
            came(c, w.id, &w.art, p, true);
            continue;
        }
        let art = w.art.for_px(size);
        // Meanwhile the small one its row showed, or the one kept at hand.
        if let Some(at_hand) = c.svc.art.at_hand(&art) {
            let cache = c.svc.art.clone();
            let (id, art) = (w.id, w.art.clone());
            c.spawn(async move { cache.now_playing(&at_hand, size, small).await }, move |c, got| {
                if let Ok(p) = got {
                    came(c, id, &art, p, false);
                }
            });
        }
        // (Being made ahead: it comes by itself.)
        if MAKING.with(|m| m.borrow().contains(&w.art)) {
            continue;
        }
        let cache = c.svc.art.clone();
        c.spawn(async move { cache.now_playing(&art, size, small).await }, move |c, got| match got {
            Ok(p) => came(c, w.id, &w.art, p, true),
            Err(e) if may_come(&w.art, &e) => ask_again(w.id),
            Err(_) => {}
        });
    }
}

/// (The network was away: asked again while the song plays.)
fn ask_again(id: u32) {
    Timer::single_shot(Duration::from_secs(5), move || {
        on(move |c| {
            c.covers.ask_again(id);
            show_covers(c);
        })
    });
}

/// Large enough for the full player on this screen (its sharpest source is 640 px); a
/// phone's is as wide as the screen less its sides (ui/phone.slint). The player bar's and
/// mini player's covers (52 and 104 px) get a copy of their own size: the large one, shrunk
/// by the GPU, looked rough.
fn cover_px(ui: &AppWindow) -> (u32, u32) {
    let (size, small) = if ui.global::<State>().get_phone() {
        // (Android's window comes after the first cover is asked for: until then it has no width.)
        let wide = ui.window().size().to_logical(ui.window().scale_factor()).width;
        (if wide > 200.0 { wide - 48.0 } else { 400.0 }, 52.0)
    } else {
        (560.0, 112.0)
    };
    (super::px(ui, size), super::px(ui, small))
}

/// Makes the picture of the cover two songs on. It took up to half a second on a small phone:
/// longer than from one quick skip to the next.
fn make_ready(c: &mut Ctx, art: Art) {
    let Some(ui) = c.ui() else { return };
    if art.is_none() || c.covers.shows(&art) || !c.covers.waiting(&art).is_empty() || READY.with(|r| r.borrow().as_ref().is_some_and(|r| r.0 == art)) {
        return;
    }
    READY.set(Some((art.clone(), None)));
    MAKING.with(|m| m.borrow_mut().push(art.clone()));
    let (size, small) = cover_px(&ui);
    let (cache, px) = (c.svc.art.clone(), art.for_px(size));
    c.spawn(async move { cache.now_playing(&px, size, small).await }, move |c, got| {
        MAKING.with(|m| m.borrow_mut().retain(|a| *a != art));
        let ids = c.covers.waiting(&art);
        match got {
            Ok(p) if ids.is_empty() => READY.with(|r| {
                if let Some(r) = r.borrow_mut().as_mut().filter(|r| r.0 == art) {
                    r.1 = Some(p);
                }
            }),
            Ok(p) => ids.into_iter().for_each(|id| came(c, id, &art, p.clone(), true)),
            Err(e) if may_come(&art, &e) => ids.into_iter().for_each(ask_again),
            Err(_) => {}
        }
    });
}

fn came(c: &mut Ctx, id: u32, art: &Art, (p, thumb, wash, palette): Picture, sharp: bool) {
    if c.covers.picture(id, art, super::to_image(&p), super::to_image(&thumb), (wash, palette), sharp) {
        show_light(c);
    }
}

/// The window's light: the playing song's cover, once it's here (the light before stays
/// until then), or none for a song without one.
fn show_light(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let Some((art, wash, palette)) = c.covers.light() else {
        s.set_np_has_art(false);
        if !c.covers.has_art() {
            s.set_bg_has_art(false);
            LIT.with(|l| l.take());
        }
        return;
    };
    s.set_np_has_art(true);
    let at = c.covers.at();
    if let Some(t) = c.covers.model.iter().find(|t| t.at == at) {
        s.set_np_art(t.small);
    }
    if LIT.with(|l| l.replace(art.clone())) == art {
        return; // (the same album's next song, or the same picture sharper)
    }
    c.art_serial += 1;
    let img = super::to_image(&wash);
    // cross-fade: fill the hidden slot, then flip
    if c.bg_slot_a {
        s.set_bg_b(img);
    } else {
        s.set_bg_a(img);
    }
    c.bg_slot_a = !c.bg_slot_a;
    s.set_bg_show_a(c.bg_slot_a);
    s.set_bg_has_art(true);
    colour(&s, palette.accent, palette.base);
    #[cfg(target_os = "android")]
    c.svc.rt.spawn_blocking(move || std::fs::write(light_file(), [palette.accent, palette.base].concat()));
}

fn colour(s: &State, [r, g, b]: [u8; 3], [r2, g2, b2]: [u8; 3]) {
    s.set_accent(slint::Color::from_rgb_u8(r, g, b));
    s.set_base(slint::Color::from_rgb_u8(r2, g2, b2));
}

/// A phone starts in the colours it was closed in (the last song's), not in others that turn
/// into them once its cover is read again.
#[cfg(target_os = "android")]
pub(crate) fn last_light(s: &State) {
    if let Some([r, g, b, r2, g2, b2]) = std::fs::read(light_file()).ok().and_then(|v| <[u8; 6]>::try_from(v).ok()) {
        colour(s, [r, g, b], [r2, g2, b2]);
        s.set_bg_has_art(true);
    }
}

#[cfg(target_os = "android")]
fn light_file() -> std::path::PathBuf {
    crate::core::config::cache_dir().join("light")
}

/// Artist names as shown: each once ("A, B, A" from a player's report is "A, B").
pub(crate) fn artists_once(s: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for name in s.split(", ").map(str::trim).filter(|n| !n.is_empty()) {
        if !seen.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            seen.push(name);
        }
    }
    seen.join(", ")
}

// ------------------------------------------------------------------ lyrics

pub(crate) fn load_lyrics(c: &mut Ctx, force: bool) {
    let np = c.np.clone();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if !np.active() {
        s.set_lyrics_status(ts("Play something to see its lyrics."));
        return;
    }
    // shortcut: no lyrics for what a station plays; look up its "Artist - Song" when asked for.
    if crate::core::radio::is_radio(&np.target) {
        s.set_lyrics_status(ts("No lyrics for radio stations."));
        return;
    }
    if !force && c.lyrics_for == np.target && (!c.lyrics.is_empty() || !s.get_lyrics_status().is_empty()) {
        return;
    }
    c.lyrics_for = np.target.clone();
    s.set_lyrics_status(ts("Looking for lyrics…"));
    s.set_lyrics_translated(false);
    s.set_lyrics(super::lyric_lines(&[], &Default::default()));
    let lib = c.svc.library.clone();
    let http = c.svc.spotify.http().clone();
    let (title, artist, album, dur) = (np.title.clone(), np.artist.split(", ").next().unwrap_or("").to_string(), np.album.clone(), np.duration_ms);
    let target = np.target.clone();
    let yt = c.svc.player.youtube.clone();
    let song = target.clone();
    c.spawn(
        async move {
            let secs = (dur + 500) / 1000;
            let key = lyrics::lyrics_key(&title, &artist, &album, secs);
            let k2 = key.clone();
            let l2 = lib.clone();
            let cached = tokio::task::spawn_blocking(move || l2.lock().lyrics_get(&k2).ok().flatten()).await.ok().flatten();
            // (Not "none": lyrics come later, and a service that didn't answer looks the same.)
            if let Some(json) = cached
                && let Ok(l) = serde_json::from_str::<lyrics::Lyrics>(&json)
                && l.found
            {
                return Ok(l);
            }
            // YouTube Music's songs: its own lyrics first (timed, from Musixmatch); other
            // songs: LRCLIB's, and YouTube Music's when LRCLIB has none with timing.
            let l = match crate::core::youtube::video_id(&song) {
                Some(id) => {
                    let theirs = yt.lyrics(id).await.ok().flatten();
                    match theirs {
                        Some(l) if l.synced.is_some() => l,
                        // Timed lines from LRCLIB beat YouTube Music's plain ones.
                        theirs => match lyrics::fetch_lyrics(&http, &title, &artist, &album, secs).await {
                            Ok(l) if l.synced.is_some() || l.instrumental => l,
                            Ok(l) => theirs.unwrap_or(l),
                            Err(e) => theirs.ok_or(e)?,
                        },
                    }
                }
                None => {
                    let lrclib = lyrics::fetch_lyrics(&http, &title, &artist, &album, secs).await;
                    if lrclib.as_ref().is_ok_and(|l| l.synced.is_some() || l.instrumental) {
                        lrclib?
                    } else {
                        let probe = crate::core::model::Track { title: title.clone(), artists: vec![(artist.clone(), String::new())], duration_ms: dur, ..Default::default() };
                        let found = yt.find_song(&probe).await.ok().flatten();
                        let theirs = match found.as_ref().and_then(|t| crate::core::youtube::video_id(&t.uri)) {
                            Some(id) => yt.lyrics(id).await.ok().flatten(),
                            None => None,
                        };
                        match (theirs, lrclib) {
                            (Some(y), Ok(l)) if y.synced.is_some() || !l.found => y,
                            (_, Ok(l)) => l,
                            (Some(y), Err(_)) => y,
                            (None, Err(e)) => return Err(e),
                        }
                    }
                }
            };
            if l.found
                && let Ok(json) = serde_json::to_string(&l)
            {
                let _ = tokio::task::spawn_blocking(move || lib.lock().lyrics_put(&key, &json)).await;
            }
            anyhow::Ok(l)
        },
        move |c, r| {
            if c.np.target != target {
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            match r {
                Ok(l) if l.instrumental => {
                    c.lyrics.clear();
                    s.set_lyrics_status(ts("Instrumental — no lyrics"));
                }
                Ok(l) if l.synced.is_some() => {
                    c.lyrics = lyrics::parse_lrc(l.synced.as_deref().unwrap_or(""));
                    s.set_lyrics_synced(true);
                    s.set_lyrics_rtl(super::lyrics_rtl(&c.lyrics));
                    // (A song that stands still has no tick to find its line.)
                    let at = c.intents.position(c.np.position_now(), s.get_np_playing(), std::time::Instant::now());
                    set_position(c, &s, at);
                    s.set_lyrics(super::lyric_lines(&c.lyrics, &Default::default()));
                    s.set_lyrics_status(ss(""));
                    retick(c);
                    translate_lyrics(c, false);
                }
                Ok(l) if l.plain.is_some() => {
                    c.lyrics = l.plain.unwrap_or_default().lines().map(|t| lyrics::Line { ms: 0, text: t.to_string() }).collect();
                    s.set_lyrics_synced(false);
                    s.set_lyrics_rtl(super::lyrics_rtl(&c.lyrics));
                    s.set_lyrics(super::lyric_lines(&c.lyrics, &Default::default()));
                    s.set_lyrics_status(ss(""));
                    translate_lyrics(c, false);
                }
                Ok(_) => {
                    c.lyrics.clear();
                    s.set_lyrics_status(ts("No lyrics found for this song."));
                }
                Err(e) => {
                    log::info!("lyrics: {e:#}");
                    c.lyrics.clear();
                    c.lyrics_for.clear();
                    s.set_lyrics_status(ts("Can't reach the lyrics service right now. Retrying…"));
                    // Retry while the panel stays open on the same song.
                    let target = c.np.target.clone();
                    slint::Timer::single_shot(Duration::from_secs(15), move || {
                        super::on(move |c| {
                            let open = c.ui().is_some_and(|ui| shows(&ui, "lyrics"));
                            if open && c.np.target == target && c.lyrics.is_empty() {
                                load_lyrics(c, false);
                            }
                        });
                    });
                }
            }
        },
    );
}

/// Under each line what it means, in the language chosen for lyrics. `asked`: just now, so
/// there's an answer also when nothing changes.
pub(crate) fn translate_lyrics(c: &mut Ctx, asked: bool) {
    let to = crate::core::config::load_settings().lyrics_language;
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let name = lyrics::LANGUAGES.iter().find(|l| l.0 == to).map(|l| l.1);
    s.set_lyrics_into(ts(name.unwrap_or_default()));
    let Some(name) = name.filter(|_| !c.lyrics.is_empty()) else {
        s.set_lyrics_translated(false);
        return s.set_lyrics(super::lyric_lines(&c.lyrics, &Default::default()));
    };
    let (target, lines) = (c.lyrics_for.clone(), c.lyrics.clone());
    let (lib, http) = (c.svc.library.clone(), c.svc.spotify.http().clone());
    let (key, into) = (format!("{to}|{target}"), to.clone());
    c.spawn(
        async move {
            let (l2, k2) = (lib.clone(), key.clone());
            let kept = tokio::task::spawn_blocking(move || l2.lock().lyrics_get(&k2).ok().flatten()).await.ok().flatten();
            if let Some(known) = kept.and_then(|json| serde_json::from_str::<std::collections::HashMap<String, String>>(&json).ok())
                && lyrics::wordy(&lines).all(|l| known.contains_key(l))
            {
                return Ok(known);
            }
            let known = lyrics::translate(&http, &lines, &into).await?;
            let json = serde_json::to_string(&known)?;
            let _ = tokio::task::spawn_blocking(move || lib.lock().lyrics_put(&key, &json)).await;
            anyhow::Ok(known)
        },
        move |c, r| {
            // (Another song or another language since.)
            if c.lyrics_for != target || crate::core::config::load_settings().lyrics_language != to {
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            match r {
                Ok(known) => {
                    let any = known.values().any(|t| !t.is_empty());
                    s.set_lyrics_translated(any);
                    s.set_lyrics(super::lyric_lines(&c.lyrics, &known));
                    if asked && !any {
                        c.toast(format!("These lyrics are in {name} already"), false);
                    }
                }
                Err(e) => {
                    log::info!("lyrics translation: {e:#}");
                    // (Not the language chosen before.)
                    s.set_lyrics_translated(false);
                    s.set_lyrics(super::lyric_lines(&c.lyrics, &Default::default()));
                    if asked {
                        c.toast("Couldn't translate the lyrics right now", true);
                    }
                }
            }
        },
    );
}

// ------------------------------------------------------------------ queue

pub(crate) fn load_queue(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    // (Its rows move: an open menu would act on another song.)
    if s.get_menu_open() && c.menu_target.as_ref().is_some_and(|(l, _)| l == "queue") {
        s.set_menu_open(false);
    }
    match c.np.queue_source() {
        Source::Local | Source::None => {
            let marked = c.svc.player.local_upcoming_marked(200);
            let radio = |s: Origin| marked.iter().any(|(_, o)| *o == s);
            let (smart, radio, own) = (radio(Origin::Suggested), radio(Origin::Radio), radio(Origin::List));
            let of_spotify = marked.iter().any(|(t, o)| *o == Origin::Radio && t.uri.starts_with("spotify:"));
            let only_spotify = smart && Mix::parse(&crate::core::config::load_settings().shuffle_mix) == Mix::Spotify;
            c.queue_from = marked
                .iter()
                .filter_map(|(t, o)| {
                    let from = match o {
                        Origin::List => return None,
                        Origin::Radio => "Radio",
                        Origin::Suggested if t.is_local() => "From your music",
                        Origin::Suggested => "Suggested",
                    };
                    Some((t.target().to_string(), from))
                })
                .collect();
            let goes_on = crate::core::config::load_settings().keep_playing;
            let mut up: Vec<_> = marked.into_iter().map(|(t, _)| t).collect();
            // A song from YouTube Music in place of a Spotify one: its list goes on after it.
            let spotify_after = up.is_empty() && {
                up = c.svc.player.list_upcoming(200);
                !up.is_empty()
            };
            s.set_queue_can_move(!spotify_after && up.len() > 1);
            let youtube = crate::core::youtube::is_streamed(&c.np.target) || c.np.target.starts_with("spotify:");
            s.set_queue_note(ts(if spotify_after {
                "After this one, your list goes on with Spotify"
            } else if up.is_empty() && youtube && !goes_on {
                "The music stops after this song."
            } else if up.is_empty() && youtube {
                if crate::core::soundcloud::is_soundcloud(&c.np.target) { "SoundCloud's radio goes on after this song." } else { "YouTube Music's radio goes on after this song." }
            } else if up.is_empty() {
                "Nothing queued. Use “Add to queue” from a song's menu."
            } else if only_spotify {
                "Your list's Spotify songs, with Spotify's suggestions mixed in. The Shuffle button changes that."
            } else if smart {
                "Your list, with suggested songs mixed in. The Shuffle button changes that."
            } else if of_spotify {
                "After your list, more of Spotify's suggestions go on."
            } else if radio && own {
                "After your list, YouTube Music's radio goes on with songs like it."
            } else if radio {
                "Your list is over. YouTube Music's radio goes on with songs like it."
            } else {
                ""
            }));
            let m = c.set_rows("queue", up, None);
            s.set_queue_rows(m);
            c.load_liked_flags("queue", None);
        }
        Source::Spotify => {
            // What Spotify plays next: the rest of the list it was started from (ads and
            // Spotify's own picks can come in between). Known here, so no Web API call.
            let up = c.svc.player.list_upcoming(200);
            s.set_queue_can_move(false);
            s.set_queue_note(ts(if up.is_empty() { "Spotify picks what plays next." } else if c.np.shuffle { "Next, in Spotify's shuffled order" } else { "Next from the list you started" }));
            let m = c.set_rows("queue", up, None);
            s.set_queue_rows(m);
            c.load_liked_flags("queue", None);
        }
        // A song from YouTube Music (Spotify keeps it from this country): the list it was
        // in goes on after it, on Spotify.
        Source::YouTube => {
            let up = c.svc.player.list_upcoming(200);
            s.set_queue_can_move(false);
            s.set_queue_note(ts(if up.is_empty() { "Playing from YouTube Music" } else { "After this one, your list goes on with Spotify" }));
            let m = c.set_rows("queue", up, None);
            s.set_queue_rows(m);
            c.load_liked_flags("queue", None);
        }
    }
}

// ------------------------------------------------------------------ notifications

/// The song that just started (`np`, carried by the notice itself: the
/// UI's own copy may still be the song before). Not for ads.
/// Android: the media notification (MediaSession) will show the song; no separate one.
#[cfg(target_os = "android")]
fn notify(_c: &mut Ctx, _np: NowPlaying) {}

#[cfg(not(target_os = "android"))]
fn notify(c: &mut Ctx, np: NowPlaying) {
    if !np.active() || np.ad || np.title.is_empty() || !crate::core::config::load_settings().notifications {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let focused = ui.window().is_visible() && super::actions::window_focused(&ui);
    if focused {
        return;
    }
    #[cfg(target_os = "linux")]
    let bus = c.svc.session_bus.clone();
    let art = c.svc.art.clone();
    c.svc.rt.spawn(async move {
        // A file path the notification daemon (Windows) can read for the cover.
        let icon = match &np.art {
            Art::Url(_) => {
                let _ = art.bytes(&np.art).await;
                art.disk_file(&np.art).map(|p| p.to_string_lossy().into_owned())
            }
            // This song's own cover, in a file of its own: the media
            // controls' cover file may still hold the song before.
            Art::File(path) => match art.bytes(&np.art).await {
                Ok(bytes) => tokio::task::spawn_blocking({
                    let path = path.clone();
                    move || notify_cover(&path, &bytes)
                })
                .await
                .ok()
                .flatten(),
                Err(_) => None,
            },
            Art::None => None,
        };
        let body = if np.album.is_empty() { np.artist.clone() } else { format!("{} — {}", np.artist, np.album) };
        #[cfg(target_os = "linux")]
        if let Ok(conn) = bus.get_or_try_init(zbus::Connection::session).await {
            crate::system::notify::track(conn, &np.title, &body, icon.as_deref()).await;
        }
        #[cfg(windows)]
        let _ = tokio::task::spawn_blocking(move || crate::system::windows_notify::track(&np.title, &body, icon.as_deref())).await;
    });
}

/// A local song's cover for its notification: one small file per song in
/// the cache (the 8 newest kept).
#[cfg(not(target_os = "android"))]
fn notify_cover(path: &str, bytes: &[u8]) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let dir = crate::core::config::cache_dir().join("notify");
    std::fs::create_dir_all(&dir).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    let file = dir.join(format!("{:016x}", h.finish()));
    if !file.exists() {
        std::fs::write(&file, bytes).ok()?;
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut all: Vec<(std::time::SystemTime, std::path::PathBuf)> =
            rd.filter_map(|e| e.ok()).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
        if all.len() > 8 {
            all.sort();
            for (_, p) in all.iter().take(all.len() - 8) {
                if *p != file {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
    Some(file.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_moves_by_quarters_of_a_pixel() {
        let ms = |step| ticker_interval(240_000, 480.0, step).as_millis();
        assert_eq!((ms(0.25), ms(1.0)), (125, 500));
        assert_eq!(ticker_interval(1_000, 480.0, 0.25).as_millis(), 33, "never faster than 30 a second");
    }

    #[test]
    fn a_clock_and_the_next_line_come_on_time() {
        let every = Duration::from_millis(400);
        let ms = |pos, clock, line| next_tick(pos, every, clock, line).as_millis();
        assert_eq!(ms(10_100, true, None), 400);
        assert_eq!((ms(10_900, true, None), ms(10_900, false, None)), (103, 400));
        assert_eq!((ms(10_100, true, Some(10_300)), ms(10_100, false, Some(12_000))), (203, 400));
        assert_eq!(ms(10_100, false, Some(9_000)), 20, "one that's late: right away");
    }
}
