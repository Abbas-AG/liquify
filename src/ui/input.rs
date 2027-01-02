//! Pointer presses and touches before Slint's own handling: outside a menu, a field, a card.

use super::*;

/// Where the open menu is.
pub(super) fn open_menu_rect(s: &State) -> interaction::Rect {
    let h = s.get_menu_entries().row_count() as f32 * interaction::MENU_ITEM_H + interaction::MENU_PAD;
    interaction::Rect { x: s.get_menu_x(), y: s.get_menu_y(), w: interaction::MENU_W, h: h.min(s.get_menu_max_h()) }
}

/// A press outside a heart's card closes it (and goes on to what's beneath).
pub(super) fn close_card(ui: &AppWindow, x: f32, y: f32) {
    let h = ui.global::<UiHearts>();
    let card = interaction::Rect { x: h.get_card_x(), y: h.get_card_y(), w: h.get_card_w(), h: h.get_card_h() };
    if x.is_nan() || !card.contains(x, y) {
        h.set_card_open(false);
    }
}

/// A place in the window as the interface counts it: from the right edge in a language
/// written from there.
pub(super) fn across(window: &slint::Window, x: f32) -> f32 {
    if i_slint_core::mirror::on() { window.size().width as f32 / window.scale_factor().max(0.1) - x } else { x }
}

/// A press at (`x`, `y`), `x` as [`across`] gives it: an open menu or card it's beside closes.
pub(super) fn close_beside(ui: &AppWindow, x: f32, y: f32) {
    let s = ui.global::<State>();
    if s.get_menu_open() {
        if x.is_nan() || interaction::press_dismisses_menu(open_menu_rect(&s), x, y) {
            s.set_menu_open(false);
        }
    } else if ui.global::<UiHearts>().get_card_open() {
        close_card(ui, x, y);
    }
}

/// The window's input hook (see interaction.rs): follows the pointer for
/// the glass's specular light, and closes an open menu on a press outside
/// it while letting that press go on to what's beneath.
#[cfg(not(target_os = "android"))]
pub(super) fn install_input_hook(ui: &AppWindow) {
    use slint::winit_030::winit::event::{ElementState, WindowEvent};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let weak = ui.as_weak();
    let mut cursor = (f32::NAN, f32::NAN);
    let mut shown = (f32::NAN, f32::NAN);
    // Someone is at Liquify: Spotify's player starts ahead of the first
    // song, or one stopped while idle gets ready to play on (asked at most
    // every 5 s; the player decides).
    let mut asked: Option<std::time::Instant> = None;
    // `sure`: the window got the focus or a click (someone is certainly there; a pointer
    // only passing over it isn't, and an unused pre-warm holds those back for a while).
    let mut prewarm = move |sure: bool| {
        if asked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5)) {
            return;
        }
        asked = Some(std::time::Instant::now());
        let svc = with(|c| {
            pages::home_again(c);
            (c.svc.rt.clone(), c.svc.player.clone())
        });
        if let Some((rt, player)) = svc {
            rt.spawn(async move { player.prewarm_if(sure).await });
        }
    };
    ui.window().on_winit_window_event(move |window, event| {
        let Some(ui) = weak.upgrade() else { return EventResult::Propagate };
        let s = ui.global::<State>();
        match event {
            WindowEvent::Focused(true) | WindowEvent::MouseInput { state: ElementState::Pressed, .. } => prewarm(true),
            WindowEvent::CursorMoved { .. } => prewarm(false),
            _ => {}
        }
        if matches!(event, WindowEvent::Focused(true) | WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::KeyboardInput { .. } | WindowEvent::MouseWheel { .. }) {
            wake_snow(&s);
        }
        if let WindowEvent::Resized(size) = event {
            // A mini player switch waiting for this size (actions::toggle_mini).
            let scale = window.scale_factor().max(0.1);
            let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
            on(move |c| actions::mini_resized(c, w, h));
            // The system's own word: Slint's copy is brought up to date only after this hook,
            // so read here it still said "maximized" just after a restore (square corners).
            #[cfg(not(target_os = "android"))]
            {
                use slint::winit_030::WinitWindowAccessor;
                let maximized = window.with_winit_window(|w| w.is_maximized()).unwrap_or(false);
                if s.get_maximized() != maximized {
                    s.set_maximized(maximized);
                }
                if !maximized && !s.get_mini_mode() && w > 0.0 && window.with_winit_window(|w| w.fullscreen().is_none()) == Some(true) {
                    on(move |c| c.free_size = Some(slint::LogicalSize::new(w, h)));
                }
                #[cfg(target_os = "linux")]
                window.with_winit_window(|w| frame(w, s.get_mini_mode(), s.get_translucent()));
            }
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let scale = window.scale_factor().max(0.1);
                cursor = (across(window, position.x as f32 / scale), position.y as f32 / scale);
                if !s.get_pointer_in() {
                    s.set_pointer_in(true);
                }
                let step = interaction::POINTER_STEP;
                if shown.0.is_nan() || (cursor.0 - shown.0).abs() >= step || (cursor.1 - shown.1).abs() >= step {
                    shown = cursor;
                    s.set_pointer_x(cursor.0);
                    s.set_pointer_y(cursor.1);
                }
            }
            WindowEvent::CursorLeft { .. } => s.set_pointer_in(false),
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } if s.get_menu_open() => close_beside(&ui, cursor.0, cursor.1),
            WindowEvent::Focused(false) if s.get_menu_open() => s.set_menu_open(false),
            // A right click on a heart: its card. (The rows beneath have a menu of their own,
            // and the heart's own touch area takes only the left button.)
            WindowEvent::MouseInput { state: ElementState::Pressed, button: slint::winit_030::winit::event::MouseButton::Right, .. } if ui.global::<UiHearts>().get_hot() => {
                hearts::open_hot(&ui);
                return EventResult::PreventDefault;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } if ui.global::<UiHearts>().get_card_open() => close_beside(&ui, cursor.0, cursor.1),
            WindowEvent::MouseWheel { .. } => {
                ui.global::<UiHearts>().set_tip_shown(false);
                ui.global::<UiHearts>().set_card_open(false);
            }
            _ => {}
        }
        // Slint handles every event as usual: nothing here swallows input.
        EventResult::Propagate
    });
}

/// Android: touches come through the vendored Android backend's pointer hook, which sees
/// each one before a control does. A touch screen gets the touch motion (Motion.touch:
/// drags track the finger, highlights stay at rest), and a press outside an open menu
/// closes it, as a click does on the desktop.
#[cfg(target_os = "android")]
pub(super) fn install_input_hook(ui: &AppWindow) {
    use i_slint_backend_android_activity::PointerPhase;
    ui.global::<State>().set_touch(true);
    let weak = ui.as_weak();
    i_slint_backend_android_activity::set_pointer_hook(move |p, phase| {
        let Some(ui) = weak.upgrade() else { return };
        let s = ui.global::<State>();
        wake_snow(&s);
        // A finger on Liquify: Spotify's player gets ready if it was stopped while idle,
        // so the song about to be picked doesn't wait for it (it did, seconds to half a
        // minute, when only Liquify's start warmed it).
        if phase == PointerPhase::Down {
            prewarm_now();
        }
        // (A phone's sheets lie on a ground of their own, which takes the press.)
        if s.get_phone() {
            return;
        }
        if phase == PointerPhase::Down {
            close_beside(&ui, across(ui.window(), p.x), p.y);
        }
    });
}

/// Android: Liquify left the screen. A text field that kept the focus (Search) would bring
/// the keyboard back up by itself on return, over the player bar; the focus goes back to
/// the window instead.
#[cfg(target_os = "android")]
pub(crate) fn release_text_focus() {
    with_ctx(|c| {
        if let Some(ui) = c.ui() {
            ui.invoke_focus_root();
        }
    });
}
