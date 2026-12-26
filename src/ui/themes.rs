//! The theme: which look of ui/looks.slint (`Looks.all`) is on.
//!
//! The table is Slint's: everything here goes by an entry's `id`, kept in the settings
//! (`theme`; empty is Liquid Glass). A new theme needs nothing in this file.

use super::slint_ui::{Look, Looks, Skin};
use super::{Ctx, State, actions, ss};
use crate::core::config;
use i_slint_core::animations::{EasingCurve, HouseMotion, set_house_motion, set_steady_text};
use slint::{ComponentHandle, Model};
use std::sync::atomic::{AtomicU32, Ordering};

/// The window's corners in this look, logical px (`frame` gives KWin the shadow for them).
pub(crate) static CORNER: AtomicU32 = AtomicU32::new(36);

/// Where `id` is in the table. A theme this Liquify doesn't have (settings from a newer one)
/// is Liquid Glass until it does: the setting stays as it is.
fn index_of(ids: impl Iterator<Item = String>, id: &str) -> usize {
    ids.enumerate().find(|(_, i)| i == id).map_or(0, |(n, _)| n)
}

/// Dark or not: a look that only comes in one keeps to it, whatever's chosen.
pub(crate) fn dark(look_appearance: i32, chosen: bool) -> bool {
    match look_appearance {
        1 => true,
        2 => false,
        _ => chosen,
    }
}

fn motion(look: &Look) -> Option<HouseMotion> {
    let curve = match look.curve {
        1 => Some(EasingCurve::CubicBezier([0.1, 0.9, 0.2, 1.0])),
        2 => Some(EasingCurve::CubicBezier([0.42, 0.0, 0.3, 1.0])),
        3 => Some(EasingCurve::Linear),
        4 => Some(EasingCurve::CubicBezier([0.6, 0.0, 0.25, 1.0])),
        _ => None,
    };
    (curve.is_some() || look.pace != 1.0).then_some(HouseMotion { curve, scale: look.pace })
}

/// Googol's playing line, drawn as Android draws it (SystemUI's SquigglyProgress): a wave 20
/// long and 1.5 high about y = 8, moved left by `drift`. Its end runs a little ahead of the
/// place played, until they meet at 60 %, and it lies flat within one and a half waves of it.
pub(crate) fn squiggle(width: f32, played: f32, drift: f32, height: f32) -> String {
    use std::fmt::Write;
    const WAVE: f32 = 20.0;
    const FLAT: f32 = 1.5 * WAVE;
    let end = width * if played > 0.6 { played } else { 0.2 + 0.4 * played / 0.6 };
    let y = |x: f32, sign: f32| 8.0 + sign * 1.5 * height * ((end + FLAT / 2.0 - x) / FLAT).clamp(0.0, 1.0);
    let (mut x, mut sign) = (-drift - WAVE / 2.0, 1.0);
    let mut from = y(x, sign);
    let mut path = format!("M{x:.2} 8");
    while x < width {
        sign = -sign;
        let (mid, next) = (x + WAVE / 4.0, x + WAVE / 2.0);
        let to = y(next, sign);
        let _ = write!(path, "C{mid:.2} {from:.3} {mid:.2} {to:.3} {next:.2} {to:.3}");
        (x, from) = (next, to);
    }
    path
}

/// The look the settings name, on the whole interface.
pub(crate) fn apply(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let id = std::env::var("LIQUIFY_TEST_THEME").unwrap_or_else(|_| config::load_settings().theme);
    let all = ui.global::<Looks>().get_all();
    let index = index_of(all.iter().map(|l| l.id.to_string()), &id);
    let Some(look) = all.row_data(index) else { return };
    let skin = ui.global::<Skin>();
    if skin.get_index() != index as i32 {
        skin.set_index(index as i32);
    }
    CORNER.store(look.shape.frame as u32, Ordering::Relaxed);
    set_house_motion(motion(&look));
    // (Liquid Glass keeps its text as it always was, to the pixel.)
    set_steady_text(index != 0);
    actions::apply_appearance(c);
    actions::show_winter(c);
    super::visualizer::refresh(c);
}

/// A card of the picker: the window as it is covers the new look, and closes on (x, y).
pub(crate) fn pick(c: &mut Ctx, index: usize, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let Some(look) = ui.global::<Looks>().get_all().row_data(index) else { return };
    if ui.global::<Skin>().get_index() == index as i32 {
        return;
    }
    let s = ui.global::<State>();
    // (No picture, no iris: the look changes at once.)
    s.set_veil_on(false);
    if let Ok(shot) = ui.window().take_snapshot() {
        s.set_veil(slint::Image::from_rgba8_premultiplied(shot));
        s.set_veil_x(x);
        s.set_veil_y(y);
        s.set_veil_on(true);
    }
    let id = if index == 0 { String::new() } else { look.id.to_string() };
    actions::update_settings(c, |s| s.theme = id);
    apply(c);
    s.set_greeting(ss(super::home_greeting()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_playing_line_waves_then_lies_flat() {
        // The height at the end of each half wave.
        let ends = |path: &str| path.split('C').skip(1).map(|c| c.rsplit(' ').next().unwrap().parse::<f32>().unwrap()).collect::<Vec<_>>();
        let playing = ends(&squiggle(400.0, 0.7, 0.0, 1.0));
        assert_eq!((playing[3], playing[4]), (9.5, 6.5), "1.5 above and below the middle");
        assert!(playing.iter().rev().take(5).all(|y| *y == 8.0), "flat after the place played");
        assert!(ends(&squiggle(400.0, 0.7, 5.0, 0.0)).iter().all(|y| *y == 8.0), "flat when paused");
        assert!(ends(&squiggle(400.0, 0.0, 0.0, 1.0))[3] != 8.0, "a song just begun has a wave ahead of it");
    }

    #[test]
    fn an_unknown_theme_is_liquid_glass() {
        let ids = || ["liquid-glass", "ulm"].iter().map(|s| s.to_string());
        assert_eq!(index_of(ids(), ""), 0);
        assert_eq!(index_of(ids(), "ulm"), 1);
        assert_eq!(index_of(ids(), "from-the-future"), 0);
    }

    #[test]
    fn a_look_that_is_only_dark_stays_dark() {
        assert!(dark(1, false) && !dark(2, true) && dark(0, true) && !dark(0, false));
    }
}
