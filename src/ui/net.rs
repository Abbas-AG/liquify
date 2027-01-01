//! Network status → the UI's status pill, and automatic recovery: when Spotify answers again
//! after a rate limit or outage, or the connection is back, a page that couldn't load reloads
//! by itself (no Retry button).

use super::slint_ui::State;
use super::{Ctx, on, ss, ts};
use crate::core::spotify_api::NetState;
use crate::core::writes::{Edit, Outcome};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::Cell;
use std::time::{Duration, Instant};

/// Without a connection, or after Spotify's pause, it's asked again this often (while someone
/// is looking).
const LOOK: Duration = Duration::from_secs(4);

thread_local! {
    static COUNTDOWN: Timer = Timer::default();
    static LAST: std::cell::RefCell<NetState> = std::cell::RefCell::new(NetState::default());
    /// YouTube Music or SoundCloud can't be reached (Spotify's own state is in `LAST`).
    static AWAY: Cell<bool> = const { Cell::new(false) };
    static LOOKING: Timer = Timer::default();
    static ASKING: Cell<bool> = const { Cell::new(false) };
    /// When the connection was last back.
    static BACK_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(crate) fn start() {
    let Some((rt, mut rx, sp)) = super::with(|c| (c.svc.rt.clone(), c.svc.spotify.net_state(), c.svc.spotify.clone())) else { return };
    rt.spawn(async move {
        while rx.changed().await.is_ok() {
            let st = rx.borrow_and_update().clone();
            let _ = slint::invoke_from_event_loop(move || on(move |c| apply(c, st)));
        }
    });
    // Queued library/playlist edits: deliver them, report the outcome, and
    // keep the pill's "changes waiting" count current.
    rt.spawn(sp.writes.clone().run((*sp).clone()));
    let mut outcomes = sp.writes.outcomes();
    rt.spawn(async move {
        loop {
            match outcomes.recv().await {
                Ok(o) => {
                    let _ = slint::invoke_from_event_loop(move || on(move |c| outcome(c, o)));
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });
    let mut pending = sp.writes.pending();
    rt.spawn(async move {
        while pending.changed().await.is_ok() {
            let _ = slint::invoke_from_event_loop(|| {
                on(|c| {
                    let st = LAST.with(|l| l.borrow().clone());
                    show(c, &st);
                })
            });
        }
    });
}

fn outcome(c: &mut Ctx, o: Outcome) {
    match o {
        Outcome::Rejected(edit, msg) => {
            log::warn!("edit rejected: {edit:?}: {msg}");
            if let Edit::Library { uri, saved } = &edit {
                super::hearts::refused(c, uri, *saved);
            } else {
                c.reload();
            }
            c.toast(format!("Spotify didn't accept that change ({}).", msg.chars().take(120).collect::<String>()), true);
        }
        Outcome::Done(Edit::PlaylistAdd { playlist, .. }) if c.detail.playlist_id == playlist => c.reload(),
        Outcome::Done(Edit::Library { .. }) => super::hearts::spotify_answered(c),
        Outcome::Done(_) => {}
    }
}

/// Something couldn't be loaded for want of a connection. It's said, and looked for; what
/// didn't load does when it's back.
pub(crate) fn lost(c: &mut Ctx) {
    // (Just back, and this still can't be reached: that's not the connection.)
    if LAST.with(|l| l.borrow().offline) || BACK_AT.get().is_some_and(|at| at.elapsed() < 4 * LOOK) {
        return;
    }
    AWAY.set(true);
    let st = LAST.with(|l| l.borrow().clone());
    show(c, &st);
    look();
}

/// A cover couldn't be loaded: for want of a connection? Else it's asked for again at once.
pub(crate) fn doubt(c: &mut Ctx) {
    if AWAY.get() || LAST.with(|l| l.borrow().offline) || ASKING.replace(true) {
        return; // (`back` asks for it)
    }
    let yt = c.svc.player.youtube.clone();
    c.spawn(async move { yt.reachable().await }, |c, there| {
        ASKING.set(false);
        if there { c.art_again() } else { lost(c) }
    });
}

fn look() {
    LOOKING.with(|t| {
        if !t.running() {
            t.start(TimerMode::Repeated, LOOK, || on(ask));
        }
    });
}

fn ask(c: &mut Ctx) {
    let (st, other) = (LAST.with(|l| l.borrow().clone()), AWAY.get());
    if !st.offline && st.cooldown_until.is_none() && !other {
        return LOOKING.with(|t| t.stop());
    }
    // (Requests that wait for the end of a pause go on by themselves.)
    let spotify = if st.offline { true } else { st.waiting == 0 && st.cooldown_until.is_some_and(|t| t <= Instant::now()) };
    if !spotify && !other {
        return;
    }
    let seen = c.ui().is_some_and(|ui| ui.window().is_visible()) && super::visualizer::FOREGROUND.load(std::sync::atomic::Ordering::Relaxed);
    if !seen || ASKING.replace(true) {
        return;
    }
    let (sp, yt) = (c.svc.spotify.clone(), c.svc.player.youtube.clone());
    let asked = async move {
        if spotify {
            let _ = sp.ask_now("/me").await; // (Its answer is news by itself: `apply`.)
        }
        other && yt.reachable().await
    };
    c.spawn(asked, |c, there| {
        ASKING.set(false);
        if there {
            AWAY.set(false);
            BACK_AT.set(Some(Instant::now()));
            let st = LAST.with(|l| l.borrow().clone());
            show(c, &st);
            back(c);
        }
    });
}

/// Reachable again: what waited goes on.
fn back(c: &mut Ctx) {
    super::hearts::send_next(c); // (its likes waited for the network too)
    c.art_again();
    if c.me.is_none() {
        super::pages::refresh_me(c);
    }
    if c.page_failed {
        log::info!("reachable again; reloading the page");
        c.page_failed = false;
        c.reload();
    }
}

fn apply(c: &mut Ctx, st: NetState) {
    let prev = LAST.with(|l| std::mem::replace(&mut *l.borrow_mut(), st.clone()));
    let online = prev.offline && !st.offline;
    if online {
        AWAY.set(false); // (the connection is there: YouTube Music's own answer may wait for Spotify's pause)
        BACK_AT.set(Some(Instant::now()));
    }
    let recovered = online || (prev.cooldown_until.is_some() && st.cooldown_until.is_none() && !st.offline);
    show(c, &st);
    if st.cooldown_until.is_some() {
        // 1 Hz countdown only while a cooldown is active.
        COUNTDOWN.with(|t| {
            if !t.running() {
                t.start(TimerMode::Repeated, Duration::from_secs(1), || {
                    on(|c| {
                        let st = LAST.with(|l| l.borrow().clone());
                        show(c, &st);
                    })
                });
            }
        });
    } else {
        COUNTDOWN.with(|t| t.stop());
    }
    if st.offline || st.cooldown_until.is_some() {
        look();
    }
    if recovered {
        back(c);
    }
    // Spotify ended the saved login: sign in again with the Spotify
    // session saved in Liquify's Spotify component, without a window. Only
    // if that needs the person does Liquify ask (a toast with Sign in).
    if st.signed_out && !prev.signed_out {
        log::info!("Spotify ended the saved login; signing in again with the saved session");
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_logged_in(false);
        }
        super::actions::sign_in(c, super::actions::SignInVia::Silent);
    }
}

fn show(c: &mut Ctx, st: &NetState) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let left = st.cooldown_until.map(|t| t.saturating_duration_since(Instant::now()).as_secs() as i32).unwrap_or(0);
    let waiting = *c.svc.spotify.writes.pending().borrow();
    let waiting = match waiting {
        0 => String::new(),
        1 => " · 1 change waiting".into(),
        n => format!(" · {n} changes waiting"),
    };
    if st.offline || AWAY.get() {
        s.set_net_visible(true);
        s.set_net_kind(ss("offline"));
        s.set_net_text(ts(if s.get_phone() { format!("Offline{waiting}") } else { format!("Offline · showing saved content{waiting}") }));
        s.set_net_countdown(0);
    // (Said when something waits for it. Nearly everything comes another way.)
    } else if st.cooldown_until.is_some() && (st.waiting > 0 || c.page_failed || !waiting.is_empty()) {
        s.set_net_visible(true);
        s.set_net_kind(ss("limited"));
        s.set_net_text(ts(if left > 0 { format!("Spotify is busy{waiting}") } else { format!("Spotify is busy · checking{waiting}") }));
        s.set_net_countdown(left.max(0));
    } else {
        s.set_net_visible(false);
        s.set_net_countdown(0);
    }
    s.set_net_stats(ss(c.svc.spotify.stats.summary()));
}
