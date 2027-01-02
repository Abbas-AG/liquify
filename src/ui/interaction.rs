//! Interaction rules that keep every control answering the first click.
//!
//! * **Intents** — what the user last asked for (play/pause, seek, volume,
//!   shuffle, repeat) is shown at once and held until the playback engine
//!   reports it, so a late report from before the click can't flip the
//!   control back (which made people click twice). A report that never
//!   comes gives way to the engine after a few seconds.
//! * **Menus without a blocking overlay** — a context menu used to sit on a
//!   full-window click catcher: the first click elsewhere only closed the
//!   menu. Now the window's input hook closes it on a press outside it and
//!   lets that same press through to what's under the pointer.
//! * **The pointer** — followed for the glass's specular highlights.
//! * **System preferences** — light/dark and "no animations" from the
//!   desktop portal (KDE writes its animation speed there too).

use crate::playback::Repeat;
use std::time::{Duration, Instant};

/// How long a requested state is held without confirmation.
const HOLD: Duration = Duration::from_millis(3000);
const HOLD_VOLUME: Duration = Duration::from_millis(1500);
const HOLD_SEEK: Duration = Duration::from_millis(2500);
/// A reported position within this of the expected one confirms a seek.
const SEEK_TOLERANCE_MS: u64 = 1500;

#[derive(Clone, Copy, Debug)]
struct Held<T> {
    value: T,
    since: Instant,
}

/// What the user asked for and the engine hasn't confirmed yet.
#[derive(Default, Debug)]
pub(crate) struct Intents {
    playing: Option<Held<bool>>,
    volume: Option<Held<u8>>,
    seek: Option<Held<u64>>,
    shuffle: Option<Held<bool>>,
    smart: Option<Held<bool>>,
    repeat: Option<Held<Repeat>>,
}

/// The rule every field follows: a report matching the request confirms
/// it; a different one is ignored while the request is fresh; after that
/// the engine wins.
fn resolve<T: Copy + PartialEq>(held: &mut Option<Held<T>>, reported: T, now: Instant, hold: Duration, same: impl Fn(T, T) -> bool) -> T {
    match *held {
        Some(h) if same(h.value, reported) => {
            *held = None;
            reported
        }
        Some(h) if now.duration_since(h.since) < hold => h.value,
        Some(_) => {
            *held = None;
            reported
        }
        None => reported,
    }
}

impl Intents {
    pub fn want_playing(&mut self, v: bool, now: Instant) {
        self.playing = Some(Held { value: v, since: now });
    }
    pub fn want_volume(&mut self, v: u8, now: Instant) {
        self.volume = Some(Held { value: v, since: now });
    }
    pub fn want_seek(&mut self, ms: u64, now: Instant) {
        self.seek = Some(Held { value: ms, since: now });
    }
    pub fn want_shuffle(&mut self, v: bool, now: Instant) {
        self.shuffle = Some(Held { value: v, since: now });
    }
    pub fn want_smart(&mut self, v: bool, now: Instant) {
        self.smart = Some(Held { value: v, since: now });
    }
    pub fn want_repeat(&mut self, v: Repeat, now: Instant) {
        self.repeat = Some(Held { value: v, since: now });
    }
    /// A new track resets what was asked of the old one.
    pub fn track_changed(&mut self) {
        self.seek = None;
        self.playing = None;
    }

    pub fn playing(&mut self, reported: bool, now: Instant) -> bool {
        resolve(&mut self.playing, reported, now, HOLD, |a, b| a == b)
    }
    pub fn volume(&mut self, reported: u8, now: Instant) -> u8 {
        resolve(&mut self.volume, reported, now, HOLD_VOLUME, |a, b| a.abs_diff(b) <= 1)
    }
    pub fn shuffle(&mut self, reported: bool, now: Instant) -> bool {
        resolve(&mut self.shuffle, reported, now, HOLD, |a, b| a == b)
    }
    pub fn smart(&mut self, reported: bool, now: Instant) -> bool {
        resolve(&mut self.smart, reported, now, HOLD, |a, b| a == b)
    }
    pub fn repeat(&mut self, reported: Repeat, now: Instant) -> Repeat {
        resolve(&mut self.repeat, reported, now, HOLD, |a, b| a == b)
    }
    /// The position to show: the engine's, unless a seek it hasn't caught
    /// up with is pending, in which case where that seek has got to.
    pub fn position(&mut self, reported: u64, playing: bool, now: Instant) -> u64 {
        let Some(h) = self.seek else { return reported };
        let elapsed = now.duration_since(h.since);
        let expected = h.value + if playing { elapsed.as_millis() as u64 } else { 0 };
        if reported.abs_diff(expected) <= SEEK_TOLERANCE_MS {
            self.seek = None;
            reported
        } else if elapsed < HOLD_SEEK {
            expected
        } else {
            self.seek = None;
            reported
        }
    }
    #[cfg(test)]
    pub fn seeking(&self) -> bool {
        self.seek.is_some()
    }
}

/// A rect in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

pub(crate) const MENU_W: f32 = 250.0;
pub(crate) const MENU_ITEM_H: f32 = 38.0;
pub(crate) const MENU_PAD: f32 = 12.0;
const MENU_MARGIN: f32 = 10.0;

/// How tall a menu of `entries` is with room for all of them.
pub(crate) fn menu_height(entries: usize) -> f32 {
    entries as f32 * MENU_ITEM_H + MENU_PAD
}

/// Where a menu of `entries` asked for at (`x`, `y`) goes in a window of
/// `win_w` x `win_h`: inside the window, flipped above the point when it
/// would run off the bottom. Must match `ContextMenu` in app.slint.
#[cfg(test)]
pub(crate) fn menu_rect(x: f32, y: f32, entries: usize, win_w: f32, win_h: f32) -> Rect {
    menu_rect_in(x, y, entries, win_w, 0.0, win_h)
}

/// The menu opened at (`x`, `y`): inside the window across, and down between `top` and
/// `bottom` (on a phone, the band the status bar and the gesture bar leave), flipped up
/// above the point when it would run past the bottom.
pub(crate) fn menu_rect_in(x: f32, y: f32, entries: usize, win_w: f32, top: f32, bottom: f32) -> Rect {
    let w = MENU_W;
    // (Taller than the window: it scrolls, below the window's own buttons, which stay on top.)
    let all = menu_height(entries);
    let top = if all > bottom - top - 2.0 * MENU_MARGIN { top.max(84.0) } else { top };
    let h = all.min((bottom - top - 2.0 * MENU_MARGIN).max(MENU_ITEM_H + MENU_PAD));
    let mx = x.min(win_w - w - MENU_MARGIN).max(MENU_MARGIN);
    let (lo, hi) = (top + MENU_MARGIN, bottom - MENU_MARGIN);
    let my = if y + h > hi { (y - h).max(lo) } else { y.max(lo) };
    Rect { x: mx, y: my, w, h }
}

/// A card of `size` under the point (`x`, `y`): inside the window, over the point when it
/// would run past the bottom (`over`: how far up that is, past what it belongs to).
pub(crate) fn card_rect(x: f32, y: f32, over: f32, size: (f32, f32), win_w: f32, top: f32, bottom: f32) -> Rect {
    let (w, h) = size;
    let x = x.min(win_w - w - MENU_MARGIN).max(MENU_MARGIN);
    let y = if y + h > bottom - MENU_MARGIN { y - over - h } else { y };
    Rect { x, y: y.min(bottom - MENU_MARGIN - h).max(top + MENU_MARGIN), w, h }
}

/// Every word of `find` (lowercase) is somewhere in the row's words.
pub(crate) fn finds(find: &str, row: &[&str]) -> bool {
    let row: Vec<String> = row.iter().map(|w| w.to_lowercase()).collect();
    find.split_whitespace().all(|w| row.iter().any(|r| r.contains(w)))
}

/// Whether a press at (`px`, `py`) closes an open menu at `menu`: any
/// press outside it. The press itself still goes on to what's beneath.
pub(crate) fn press_dismisses_menu(menu: Rect, px: f32, py: f32) -> bool {
    !menu.contains(px, py)
}

/// Pointer moves below this (logical px) don't move the specular light:
/// slow drifts would otherwise redraw the window every frame for a change
/// nobody can see.
#[cfg(not(target_os = "android"))]
pub(crate) const POINTER_STEP: f32 = 3.0;

/// KDE's "Animation speed" slider at its far end writes 0 here.
#[cfg(not(target_os = "android"))]
pub(crate) fn kde_animations_off(kdeglobals: &str) -> bool {
    let mut in_kde = false;
    for line in kdeglobals.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_kde = line == "[KDE]";
        } else if in_kde
            && let Some(v) = line.strip_prefix("AnimationDurationFactor=")
        {
            return v.trim().parse::<f64>().is_ok_and(|f| f <= 0.0);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_takes_the_words_in_any_order_and_field() {
        let row = ["Blue Hair", "TV Girl", "Death of a Party Girl"];
        assert!(finds("hair tv", &row) && finds("BLUE".to_lowercase().as_str(), &row) && finds("", &row));
        assert!(!finds("blue sky", &row));
        assert!(finds("أغنية", &["أغنية جديدة"]));
    }

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn play_pause_intent_survives_a_stale_report() {
        // The bug: pause clicked, the engine's next report still says
        // playing (sent before it saw the click), the button flipped back
        // and the user had to click again.
        let now = t0();
        let mut i = Intents::default();
        i.want_playing(false, now);
        assert!(!i.playing(true, now + Duration::from_millis(120)), "stale 'playing' report must not flip the button back");
        assert!(!i.playing(false, now + Duration::from_millis(400)), "confirmation");
        // Once confirmed, the engine is the truth again.
        assert!(i.playing(true, now + Duration::from_millis(900)));
    }

    #[test]
    fn unconfirmed_intent_gives_way_to_the_engine() {
        let now = t0();
        let mut i = Intents::default();
        i.want_playing(true, now);
        assert!(i.playing(false, now + Duration::from_millis(500)));
        assert!(!i.playing(false, now + HOLD + Duration::from_millis(1)), "engine wins after the hold");
    }

    #[test]
    fn seek_holds_until_the_engine_arrives() {
        let now = t0();
        let mut i = Intents::default();
        i.want_seek(90_000, now);
        // A report from before the seek (position 12 s) is ignored.
        assert_eq!(i.position(12_000, true, now + Duration::from_millis(200)), 90_200);
        // The engine catches up: confirmed.
        assert_eq!(i.position(90_500, true, now + Duration::from_millis(400)), 90_500);
        assert!(!i.seeking());
        assert_eq!(i.position(91_000, true, now + Duration::from_millis(900)), 91_000);
    }

    #[test]
    fn paused_seek_does_not_advance() {
        let now = t0();
        let mut i = Intents::default();
        i.want_seek(30_000, now);
        assert_eq!(i.position(5_000, false, now + Duration::from_millis(800)), 30_000);
    }

    #[test]
    fn volume_and_toggles_hold() {
        let now = t0();
        let mut i = Intents::default();
        i.want_volume(40, now);
        assert_eq!(i.volume(70, now + Duration::from_millis(100)), 40);
        assert_eq!(i.volume(41, now + Duration::from_millis(200)), 41, "within one step confirms");
        i.want_shuffle(true, now);
        assert!(i.shuffle(false, now + Duration::from_millis(100)));
        i.want_repeat(Repeat::One, now);
        assert_eq!(i.repeat(Repeat::All, now + Duration::from_millis(100)), Repeat::One);
        assert_eq!(i.repeat(Repeat::One, now + Duration::from_millis(200)), Repeat::One);
        assert_eq!(i.repeat(Repeat::Off, now + Duration::from_millis(300)), Repeat::Off);
    }

    #[test]
    fn track_change_drops_pending_seek() {
        let now = t0();
        let mut i = Intents::default();
        i.want_seek(100_000, now);
        i.track_changed();
        assert_eq!(i.position(0, true, now), 0);
    }

    #[test]
    fn menu_stays_inside_the_window_and_flips_up() {
        let r = menu_rect(1200.0, 100.0, 5, 1280.0, 800.0);
        assert_eq!(r.x, 1280.0 - 250.0 - 10.0);
        assert_eq!(r.y, 100.0);
        assert_eq!(r.h, 5.0 * 38.0 + 12.0);
        let r = menu_rect(100.0, 760.0, 5, 1280.0, 800.0);
        assert_eq!(r.y, 760.0 - r.h);
        let r = menu_rect(-50.0, 10.0, 30, 1280.0, 400.0);
        assert_eq!(r.x, 10.0);
        assert_eq!((r.y, r.y + r.h), (94.0, 390.0), "taller than the window: below its buttons, and it scrolls");
    }

    #[test]
    fn a_menu_stays_clear_of_a_phones_status_and_gesture_bars() {
        // 46 px of status bar, the gesture bar from 900 px down.
        let r = menu_rect_in(100.0, 20.0, 3, 422.0, 46.0, 900.0);
        assert_eq!(r.y, 56.0, "below the status bar");
        let r = menu_rect_in(100.0, 860.0, 3, 422.0, 46.0, 900.0);
        assert_eq!(r.y, 860.0 - r.h, "flipped up above the gesture bar");
    }

    #[test]
    fn press_outside_closes_and_inside_keeps_the_menu() {
        let r = menu_rect(100.0, 100.0, 4, 1280.0, 800.0);
        assert!(!press_dismisses_menu(r, 120.0, 120.0));
        assert!(press_dismisses_menu(r, 90.0, 120.0));
        assert!(press_dismisses_menu(r, 120.0, 100.0 + r.h + 1.0));
    }

    #[test]
    fn a_hearts_card_stays_in_the_window_and_clear_of_its_heart() {
        let at = |x, y| card_rect(x, y, 50.0, (312.0, 284.0), 400.0, 30.0, 840.0);
        assert_eq!((at(20.0, 100.0).x, at(20.0, 100.0).y), (20.0, 100.0));
        // At the right edge and the bottom (the player bar's heart): in from the edge, over it.
        let r = at(380.0, 800.0);
        assert_eq!((r.x, r.y), (78.0, 466.0));
        assert!(r.y + r.h <= 800.0 - 50.0);
        // A low window: never past its top.
        assert_eq!(card_rect(0.0, 200.0, 50.0, (312.0, 284.0), 400.0, 0.0, 250.0).y, 10.0);
    }

    #[test]
    fn kde_animation_factor() {
        assert!(kde_animations_off("[General]\nfoo=1\n[KDE]\nAnimationDurationFactor=0\n"));
        assert!(!kde_animations_off("[KDE]\nAnimationDurationFactor=0.5\n"));
        assert!(!kde_animations_off("[Other]\nAnimationDurationFactor=0\n"));
        assert!(!kde_animations_off(""));
    }
}
