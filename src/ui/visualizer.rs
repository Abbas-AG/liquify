//! The bass visualizer: the light behind the window and the glass pulse with the music's
//! bass (State.bass, 0…1; ui/app.slint `BassLight`, ui/glass.slint `GlassMaterial`).
//!
//! The bass level comes from wherever the music plays (playback/dsp.rs: local files are
//! measured in Liquify, Spotify's web player measures in its page). A timer turns it into
//! the pulse (60 steps a second, 30 on a phone: see [`STEP`]), only while music plays, the setting is on and the
//! window can be seen: otherwise nothing runs and nothing redraws for it. When it stops,
//! the pulse falls back to rest first.

use super::{Ctx, State, with};
use crate::playback::dsp;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Steps a second, and the smallest change worth a frame. Every step redraws the whole
/// window (glass included): measured on a phone (HONOR, 120 Hz) ~8 ms of GPU per frame
/// on Now Playing, so the phone takes 30 steps a second and skips smaller changes.
#[cfg(target_os = "android")]
const STEP: Duration = Duration::from_millis(33);
#[cfg(not(target_os = "android"))]
const STEP: Duration = Duration::from_millis(16);
#[cfg(target_os = "android")]
const VISIBLE_CHANGE: f32 = 0.02;
#[cfg(not(target_os = "android"))]
const VISIBLE_CHANGE: f32 = 0.006;

/// The app is in front (Android: the activity is resumed). The desktop leaves it on and
/// goes by the window's visibility.
pub static FOREGROUND: AtomicBool = AtomicBool::new(true);

struct Viz {
    timer: slint::Timer,
    pulse: dsp::Pulse,
    at: Instant,
    shown: f32,
    running: bool,
    /// Seconds since the last picture (see visuals.rs): half as many of those do.
    since: f32,
}

thread_local! {
    static VIZ: RefCell<Option<Viz>> = const { RefCell::new(None) };
}

fn wanted(c: &Ctx) -> bool {
    let Some(ui) = c.ui() else { return false };
    let s = ui.global::<State>();
    // (A theme with nothing that moves with the music has no use for the clock.)
    let skin = ui.global::<super::slint_ui::Skin>();
    let idle = skin.get_meter() == super::slint_ui::Face::Hills && ui.global::<super::slint_ui::Visual>().get_kind() == 0;
    s.get_s_bass_viz() && !idle && (skin.get_glass() || skin.get_now().wave) && !s.get_reduce_motion() && s.get_np_playing() && ui.window().is_visible() && FOREGROUND.load(Ordering::Relaxed)
}

/// Start or stop for what's true now (play state, the setting, the window). Cheap:
/// call it whenever one of them may have changed.
pub(crate) fn refresh(c: &mut Ctx) {
    let want = wanted(c);
    c.svc.player.set_viz(want);
    if !want {
        // The timer runs on until the pulse has settled (see tick).
        return;
    }
    VIZ.with(|v| {
        let mut v = v.borrow_mut();
        let viz = v.get_or_insert_with(|| Viz { timer: slint::Timer::default(), pulse: dsp::Pulse::default(), at: Instant::now(), shown: 0.0, running: false, since: 0.0 });
        if !viz.running {
            viz.running = true;
            viz.at = Instant::now();
            viz.timer.start(slint::TimerMode::Repeated, STEP, tick);
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_viz_running(true);
            }
        }
    });
}

fn tick() {
    with(|c| {
        let want = wanted(c);
        let Some(ui) = c.ui() else { return };
        VIZ.with(|v| {
            let mut v = v.borrow_mut();
            let Some(viz) = v.as_mut() else { return };
            let now = Instant::now();
            let dt = now.duration_since(viz.at).as_secs_f32();
            viz.at = now;
            let out = viz.pulse.step(if want { dsp::raw_level() } else { None }, dt);
            // A step too small to see doesn't cost a frame.
            if (out - viz.shown).abs() > VISIBLE_CHANGE || (out == 0.0 && viz.shown != 0.0) {
                viz.shown = out;
                ui.global::<State>().set_bass(out);
            }
            // (The snow moves in the same frame.)
            let s = ui.global::<State>();
            s.set_viz_step(s.get_viz_step().wrapping_add(1));
            s.set_viz_clock((s.get_viz_clock() + dt.min(0.1)) % 1000.0);
            viz.since += dt;
            let kind = ui.global::<super::slint_ui::Visual>().get_kind();
            if kind > 0 && viz.since > 0.03 && ui.global::<super::slint_ui::Skin>().get_meter() == super::slint_ui::Face::Hills {
                super::visuals::frame(&ui, kind as usize, out, viz.since.min(0.1));
                viz.since = 0.0;
            }
            if !want && out == 0.0 {
                s.set_viz_running(false);
                viz.running = false;
                viz.timer.stop();
            }
        });
    });
}
