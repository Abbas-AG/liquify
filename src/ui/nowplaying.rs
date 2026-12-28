//! Keeps the UI in sync with the playback controller: track info, artwork
//! and the artwork-derived backdrop, interpolated position (a UI timer that
//! only runs while playing), lyrics and queue panels, notifications.

use super::slint_ui::State;
use super::{AppWindow, Ctx, on, ss, with};
use crate::core::catalog;
use crate::core::lyrics;
use crate::core::art::{Palette, Pixels};
use crate::core::model::Art;
use crate::playback::{Notice, NowPlaying, Repeat, Source};
use slint::{ComponentHandle, Timer, TimerMode};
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
                && ui.global::<State>().get_np_panel() == "queue"
            {
                load_queue(c);
            }
        }
        Notice::TrackStarted(np) => {
            notify(c, *np);
            if let Some(ui) = c.ui()
                && ui.global::<State>().get_np_panel() == "lyrics"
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
            s.set_engine_state(ss(state));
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
    let art_changed = np.art != c.np.art;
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
    s.set_np_quality(ss(&np.quality));
    s.set_np_duration_ms(np.duration_ms.min(i32::MAX as u64) as i32);
    set_position(&s, c.intents.position(np.position_now(), playing, now));
    s.set_volume(c.intents.volume(np.volume, now) as i32);
    s.set_shuffle(c.intents.shuffle(np.shuffle, now));
    s.set_smart_shuffle(c.intents.smart(np.smart, now));
    s.set_can_smart_shuffle(np.smart_ok != Some(false));
    s.set_repeat(ss(match c.intents.repeat(np.repeat, now) {
        Repeat::Off => "off",
        Repeat::All => "all",
        Repeat::One => "one",
    }));
    s.set_np_full_control(np.full_control);
    s.set_np_ad(np.ad);
    s.set_np_can_next(np.can_next);
    s.set_np_can_prev(np.can_prev);
    s.set_np_can_seek(np.can_seek);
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

    if art_changed {
        load_np_art(c, np.art.clone());
    } else if track_changed {
        s.set_np_art_kept(s.get_np_art_kept() + 1);
    }
    if track_changed {
        c.refresh_rows();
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
            s.set_lyrics(super::lyric_lines(&[]));
            s.set_lyric_index(-1);
            s.set_lyrics_status(ss(""));
        }
    }
    super::actions::update_tray(c, None);
    restart_ticker(playing && ui.window().is_visible(), current_interval(c, &ui));
    super::visualizer::refresh(c);
    load_neighbors(c);
    tick();
    settle_starting(c);
}

/// Position ticker: runs only while playing and the window is shown (no
/// idle or tray wake-ups), and only as often as the progress bar in view
/// moves `step` of a pixel: duration / its width in device pixels (the bars
/// report their widths), 33–500 ms. A whole pixel at a time is seen as a hop,
/// a quarter isn't (edges are smoothed): a 3-minute song on a 450 px bar ticks
/// every 100 ms. Every tick redraws the window, so no more often than that. Synced lyrics change lines on time, so they
/// tighten it to at most 100 ms.
fn ticker_interval(duration_ms: u64, synced_lyrics: bool, bar_px: f32, step: f32) -> Duration {
    let px = if bar_px.is_finite() { bar_px.max(100.0) } else { 1000.0 };
    let mut ms = ((duration_ms as f32 / px * step) as u64).clamp(33, 500);
    if synced_lyrics {
        ms = ms.min(100);
    }
    Duration::from_millis(ms)
}

/// Starts ticking (if it isn't) or stops. The ticks re-arm themselves
/// (`tick`): each one waits the interval, or less to land just after the
/// next whole second, so the time labels count evenly.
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

/// The next tick: after `interval`, or just after the next whole second of
/// `pos_ms` if that comes first.
fn schedule_next_tick(pos_ms: u64, interval: Duration) {
    let to_second = Duration::from_millis(1000 - pos_ms % 1000 + 3);
    let delay = interval.min(to_second).max(Duration::from_millis(20));
    POS_TIMER.with(|t| t.start(TimerMode::SingleShot, delay, tick));
}

/// The interval for what the window shows now.
fn current_interval(c: &Ctx, ui: &AppWindow) -> Duration {
    let s = ui.global::<State>();
    // Lyrics follow the song closely only while they're on screen.
    let synced = !c.lyrics.is_empty() && s.get_lyrics_synced() && s.get_np_expanded() && s.get_np_panel() == "lyrics";
    // Every tick redraws the window. A phone's screen has ~3 pixels to a point: a
    // tick per point moves the bar as smoothly to the eye, with a third of the
    // frames (measured: drawing is most of what Liquify costs a phone while it plays).
    let scale = if cfg!(target_os = "android") { 1.0 } else { ui.window().scale_factor() };
    // (A terminal's cells, a dot display and paper move in steps, as they do.)
    use super::slint_ui::{Face, Skin};
    let steps = matches!(ui.global::<Skin>().get_slider(), Face::Tube | Face::Dots | Face::Ink);
    ticker_interval(c.np.duration_ms, synced, s.get_progress_width() * scale, if steps { 1.0 } else { 0.25 })
}

/// Restarts the position ticker for the play state the UI shows (an
/// optimistic pause stops the bar at once).
pub(crate) fn retick(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let playing = ui.global::<State>().get_np_playing() && ui.window().is_visible();
    restart_ticker(playing, current_interval(c, &ui));
    super::visualizer::refresh(c);
}

/// The shown position: the bar's milliseconds, and the labels' seconds
/// (which change, and redraw, once a second).
pub(crate) fn set_position(s: &State, ms: u64) {
    s.set_np_position_ms(ms.min(i32::MAX as u64) as i32);
    s.set_np_position_s((ms / 1000).min(i32::MAX as u64) as i32);
}

/// Position ticks so far (LIQUIFY_FRAME_STATS=verbose compares them with frames).
pub(crate) static TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn tick() {
    TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    with(|c| {
        let Some(ui) = c.ui() else { return };
        if !ui.window().is_visible() {
            // Hidden in the tray: nothing to draw, so no more ticks until
            // the window is shown again (raise() reticks).
            restart_ticker(false, Duration::ZERO);
            return;
        }
        let s = ui.global::<State>();
        let shown_playing = s.get_np_playing();
        let pos = c.intents.position(c.np.position_now(), shown_playing, std::time::Instant::now());
        set_position(&s, pos);
        if !c.lyrics.is_empty() && s.get_lyrics_synced() {
            let idx = lyrics::current_line(&c.lyrics, pos + 250).map(|i| i as i32).unwrap_or(-1);
            if s.get_lyric_index() != idx {
                s.set_lyric_index(idx);
            }
        }
        // Follows the bar in view (a resize, Now Playing opened).
        if shown_playing {
            schedule_next_tick(pos, current_interval(c, &ui));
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

type Cover = (Pixels, Pixels, Pixels, Palette);

thread_local! {
    /// Covers made ready for the songs either side of the one playing (and its own): a change
    /// of song shows its cover in the same frame as its title.
    static READY: std::cell::RefCell<Vec<(Art, Cover)>> = const { std::cell::RefCell::new(vec![]) };
    /// The cover on screen: whose, and whether it's the sharp one.
    static SHOWN: std::cell::RefCell<(Art, bool)> = const { std::cell::RefCell::new((Art::None, false)) };
}

/// Covers kept ready (about 1.5 MB each).
const READY_COVERS: usize = 4;

fn keep_ready(art: &Art, cover: &Cover) {
    READY.with(|r| {
        let mut r = r.borrow_mut();
        r.retain(|(a, _)| a != art);
        r.push((art.clone(), cover.clone()));
        if r.len() > READY_COVERS {
            r.remove(0);
        }
    });
}

/// The old song's cover isn't shown under the new one's title for longer than this.
const COVER_WAIT: Duration = Duration::from_millis(120);

fn load_np_art(c: &mut Ctx, art: Art) {
    let Some(ui) = c.ui() else { return };
    if art.is_none() {
        return no_cover(&ui, &art);
    }
    if let Some(cover) = READY.with(|r| r.borrow().iter().find(|(a, _)| *a == art).map(|(_, p)| p.clone())) {
        return show_cover(c, &art, cover, true);
    }
    // The largest Now Playing cover (560 px), so it's never upscaled, from
    // a rendition at least that large.
    let size = super::px(&ui, 560.0);
    // The player bar's and mini player's covers (52 and 104 px) get a copy
    // of their own size: the 560 px one, shrunk by the GPU, looked rough.
    let small = super::px(&ui, 112.0);
    let a2 = art.for_px(size);
    // Meanwhile the small one its row showed, else none: never the song's before.
    if let Some(at_hand) = c.svc.art.at_hand(&a2) {
        let (cache, art) = (c.svc.art.clone(), art.clone());
        c.spawn(async move { cache.now_playing(&at_hand, size, small).await }, move |c, got| {
            if let Ok(cover) = got
                && c.np.art == art
                && SHOWN.with(|s| s.borrow().0 != art)
            {
                show_cover(c, &art, cover, false);
            }
        });
    }
    let waited = art.clone();
    Timer::single_shot(COVER_WAIT, move || {
        on(move |c| {
            if c.np.art == waited
                && SHOWN.with(|s| s.borrow().0 != waited)
                && let Some(ui) = c.ui()
            {
                no_cover(&ui, &Art::None);
            }
        })
    });
    let cache = c.svc.art.clone();
    c.spawn(async move { cache.now_playing(&a2, size, small).await }, move |c, got| {
        if let Ok(cover) = &got {
            keep_ready(&art, cover);
        }
        if c.np.art != art {
            return; // superseded
        }
        match got {
            Ok(cover) => show_cover(c, &art, cover, true),
            Err(_) => {
                if SHOWN.with(|s| s.borrow().0 != art)
                    && let Some(ui) = c.ui()
                {
                    no_cover(&ui, &Art::None);
                }
                // (The network was away: asked again while the song plays.)
                Timer::single_shot(Duration::from_secs(5), move || {
                    on(move |c| {
                        if c.np.art == art && c.np.playing {
                            load_np_art(c, art);
                        }
                    })
                });
            }
        }
    });
}

/// No cover (or not yet): the plain tile.
fn no_cover(ui: &AppWindow, art: &Art) {
    let s = ui.global::<State>();
    SHOWN.with(|s| *s.borrow_mut() = (art.clone(), true));
    s.set_np_has_art(false);
    s.set_bg_has_art(false);
    s.set_np_art_kept(s.get_np_art_kept() + 1);
}

/// `art`'s cover on screen, with its light in the window.
fn show_cover(c: &mut Ctx, art: &Art, (p, thumb, wash, palette): Cover, sharp: bool) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let (was, was_sharp) = SHOWN.with(|s| s.replace((art.clone(), sharp)));
    if was == *art && s.get_np_has_art() {
        // The same picture, sharper: in its place, without another entrance.
        if sharp && !was_sharp {
            let img = super::to_image(&p);
            if c.np_slot_a { s.set_np_art_a(img) } else { s.set_np_art_b(img) }
            s.set_np_art(super::to_image(&thumb));
        }
        return;
    }
    // Now Playing cross-fade: fill the hidden slot, then flip.
    let img = super::to_image(&p);
    if c.np_slot_a {
        s.set_np_art_b(img);
    } else {
        s.set_np_art_a(img);
    }
    c.np_slot_a = !c.np_slot_a;
    s.set_np_art_show_a(c.np_slot_a);
    // The new cover slides in the way the song changed.
    s.set_np_dir(change_dir(c, std::time::Instant::now()));
    entering(&s, |s, v| s.set_np_art_entering(v));
    s.set_np_art(super::to_image(&thumb));
    s.set_np_has_art(true);
    c.art_serial += 1;
    s.set_np_art_serial(c.art_serial);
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
    let [r, g, b] = palette.accent;
    s.set_accent(slint::Color::from_rgb_u8(r, g, b));
    let [r, g, b] = palette.base;
    s.set_base(slint::Color::from_rgb_u8(r, g, b));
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

thread_local! {
    /// The covers loaded for the songs either side: (previous, next).
    static NEIGHBORS: std::cell::RefCell<[Option<Art>; 2]> = const { std::cell::RefCell::new([None, None]) };
}

/// The covers either side of the playing song, loaded ahead so a swipe shows them as the
/// finger moves (and the switch then finds the cover in the art cache). Only when they
/// change: a song change, a new queue, shuffle.
fn load_neighbors(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let (prev, next) = c.svc.player.neighbors();
    // As Now Playing asks for a Spotify cover (Player::show_now): the same rendition.
    let art_of = |t: Option<crate::core::model::Track>| {
        t.map(|t| match t.art {
            Art::Url(u) => Art::Url(crate::core::model::sharper_url(&u, 640)),
            a => a,
        })
        .filter(|a| !a.is_none())
    };
    let want = [art_of(prev), art_of(next)];
    let changed = NEIGHBORS.with(|n| {
        let mut n = n.borrow_mut();
        let ch = *n != want;
        *n = want.clone();
        ch
    });
    if !changed {
        return;
    }
    let s = ui.global::<State>();
    let size = super::px(&ui, 560.0);
    let (small, bar) = (super::px(&ui, 340.0), super::px(&ui, 112.0));
    for (i, art) in want.into_iter().enumerate() {
        let Some(art) = art else {
            if i == 0 { s.set_np_has_prev_art(false) } else { s.set_np_has_next_art(false) }
            continue;
        };
        let cache = c.svc.art.clone();
        let a2 = art.for_px(size);
        c.spawn(
            async move {
                let cover = cache.now_playing(&a2, size, bar).await.ok()?;
                let big = cover.0.clone();
                Some((tokio::task::spawn_blocking(move || crate::core::art::shrink(&big, small)).await.ok()?, cover))
            },
            move |c, got| {
                let img = got.map(|(img, cover)| {
                    keep_ready(&art, &cover);
                    img
                });
                // Still the cover wanted there?
                if NEIGHBORS.with(|n| n.borrow()[i].as_ref() != Some(&art)) {
                    return;
                }
                let Some(ui) = c.ui() else { return };
                let s = ui.global::<State>();
                match (i, img) {
                    (0, Some(p)) => { s.set_np_prev_art(super::to_image(&p)); s.set_np_has_prev_art(true); }
                    (_, Some(p)) => { s.set_np_next_art(super::to_image(&p)); s.set_np_has_next_art(true); }
                    (0, None) => s.set_np_has_prev_art(false),
                    (_, None) => s.set_np_has_next_art(false),
                }
            },
        );
    }
}

// ------------------------------------------------------------------ lyrics

pub(crate) fn load_lyrics(c: &mut Ctx, force: bool) {
    let np = c.np.clone();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if !np.active() {
        s.set_lyrics_status(ss("Play something to see its lyrics."));
        return;
    }
    if !force && c.lyrics_for == np.target && (!c.lyrics.is_empty() || !s.get_lyrics_status().is_empty()) {
        return;
    }
    c.lyrics_for = np.target.clone();
    s.set_lyrics_status(ss("Looking for lyrics…"));
    s.set_lyrics(super::lyric_lines(&[]));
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
                    s.set_lyrics_status(ss("Instrumental — no lyrics"));
                }
                Ok(l) if l.synced.is_some() => {
                    c.lyrics = lyrics::parse_lrc(l.synced.as_deref().unwrap_or(""));
                    s.set_lyrics_synced(true);
                    s.set_lyrics_rtl(super::lyrics_rtl(&c.lyrics));
                    s.set_lyrics(super::lyric_lines(&c.lyrics));
                    s.set_lyrics_status(ss(""));
                    retick(c);
                    tick();
                }
                Ok(l) if l.plain.is_some() => {
                    c.lyrics = l.plain.unwrap_or_default().lines().map(|t| lyrics::Line { ms: 0, text: t.to_string() }).collect();
                    s.set_lyrics_synced(false);
                    s.set_lyrics_rtl(super::lyrics_rtl(&c.lyrics));
                    s.set_lyrics(super::lyric_lines(&c.lyrics));
                    s.set_lyrics_status(ss(""));
                }
                Ok(_) => {
                    c.lyrics.clear();
                    s.set_lyrics_status(ss("No lyrics found for this song."));
                }
                Err(e) => {
                    log::info!("lyrics: {e:#}");
                    c.lyrics.clear();
                    c.lyrics_for.clear();
                    s.set_lyrics_status(ss("Can't reach the lyrics service right now. Retrying…"));
                    // Retry while the panel stays open on the same song.
                    let target = c.np.target.clone();
                    slint::Timer::single_shot(Duration::from_secs(15), move || {
                        super::on(move |c| {
                            let open = c.ui().is_some_and(|ui| ui.global::<State>().get_np_panel() == "lyrics");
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

// ------------------------------------------------------------------ queue

pub(crate) fn load_queue(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    // (Its rows move: an open menu would act on another song.)
    if s.get_menu_open() && c.menu_target.as_ref().is_some_and(|(l, _)| l == "queue") {
        s.set_menu_open(false);
    }
    match c.np.source {
        Source::Local | Source::None => {
            let marked = c.svc.player.local_upcoming_marked(200);
            c.queue_picks = marked.iter().filter(|(_, p)| *p).map(|(t, _)| t.target().to_string()).collect();
            let mut up: Vec<_> = marked.into_iter().map(|(t, _)| t).collect();
            // A song from YouTube Music in place of a Spotify one: its list goes on after it.
            let spotify_after = up.is_empty() && {
                up = c.svc.player.stand_in_upcoming(200);
                !up.is_empty()
            };
            s.set_queue_can_move(!spotify_after && up.len() > 1);
            let youtube = crate::core::youtube::is_streamed(&c.np.target) || c.np.target.starts_with("spotify:");
            s.set_queue_note(ss(if spotify_after {
                "Playing from YouTube Music · then on Spotify, from your list"
            } else if up.is_empty() && youtube {
                if crate::core::soundcloud::is_soundcloud(&c.np.target) { "SoundCloud's radio goes on after this song." } else { "YouTube Music's radio goes on after this song." }
            } else if up.is_empty() {
                "Nothing queued. Use “Add to queue” from a song's ⋯ menu."
            } else if c.svc.player.now().smart {
                "Smart Shuffle: songs with a sparkle are recommended for this list"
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
            let up = c.svc.player.web_upcoming(200);
            s.set_queue_can_move(false);
            s.set_queue_note(ss(if up.is_empty() { "Spotify picks what plays next." } else { "Next from the list you started" }));
            let m = c.set_rows("queue", up, None);
            s.set_queue_rows(m);
            c.load_liked_flags("queue", None);
        }
        // A song from YouTube Music (Spotify keeps it from this country): the list it was
        // in goes on after it, on Spotify.
        Source::YouTube => {
            let up = c.svc.player.stand_in_upcoming(200);
            s.set_queue_can_move(false);
            s.set_queue_note(ss(if up.is_empty() { "Playing from YouTube Music" } else { "Playing from YouTube Music · then on Spotify, from your list" }));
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
        let ms = |step, lyrics| ticker_interval(240_000, lyrics, 480.0, step).as_millis();
        assert_eq!((ms(0.25, false), ms(1.0, false)), (125, 500));
        assert_eq!(ms(1.0, true), 100, "synced lyrics stay on time");
        assert_eq!(ticker_interval(1_000, false, 480.0, 0.25).as_millis(), 33, "never faster than 30 a second");
    }
}
