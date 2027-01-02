//! The window: keys, the mini player, moving and closing it, the tray.

use super::*;

pub(super) fn wire_window(ui: &AppWindow, s: &State) {
    s.on_toggle_mini(|| on(toggle_mini));
    ui.global::<Minis>().on_pick(|i| on(move |c| pick_mini(c, i)));
    s.on_window_drag(|| on(window_drag));
    s.on_window_minimize(|| {
        on(|c| {
            let Some(ui) = c.ui() else { return };
            // Straight to the system: Slint remembers a minimize, and Wayland never tells a
            // window it came back, so its next minimize looked like no change and did nothing.
            #[cfg(not(target_os = "android"))]
            {
                use slint::winit_030::WinitWindowAccessor;
                ui.window().with_winit_window(|w| w.set_minimized(true));
            }
            #[cfg(target_os = "android")]
            ui.window().set_minimized(true);
        })
    });
    s.on_window_maximize(|| on(toggle_maximized));
    s.on_window_close(|| {
        on(|c| {
            // (Closing the mini player brings the full window back next time: at once.)
            if c.ui().is_some_and(|ui| ui.global::<State>().get_mini_mode()) {
                toggle_mini(c);
                apply_mini(c, false);
            }
            if let Some(ui) = c.ui() {
                ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
        })
    });
    s.on_quit(quit);
    s.on_key(|text, ctrl, shift, alt| with(|c| key(c, &text, ctrl, shift, alt)).unwrap_or(false));
    ui.window().on_close_requested(|| {
        if config::load_settings().close_to_tray {
            on(|c| c.hidden_to_tray());
            slint::CloseRequestResponse::HideWindow
        } else {
            quit();
            slint::CloseRequestResponse::HideWindow
        }
    });
}

pub(crate) fn quit() {
    on(move |c| {
        // remember the window size (not the mini player's, nor the whole screen's)
        if let Some(ui) = c.ui() {
            let mini = ui.global::<State>().get_mini_mode();
            let w = ui.window();
            let size = if mini { c.saved_size } else if w.is_maximized() || w.is_fullscreen() { c.free_size } else { Some(w.size().to_logical(w.scale_factor())) };
            if let Some(sz) = size {
                update_settings(c, |s| {
                    s.window_width = sz.width.round() as u32;
                    s.window_height = sz.height.round() as u32;
                });
            }
        }
        // (A Jam's end gets a moment to go out.)
        let wait = if crate::ui::jam::closing(c) { 300 } else { 0 };
        slint::Timer::single_shot(std::time::Duration::from_millis(wait), || drop(slint::quit_event_loop()));
    });
}

/// Closes what lies over the page, the topmost first (Escape, Android's Back); false: there
/// was nothing.
pub(super) fn close_top(ui: &AppWindow) -> bool {
    use crate::ui::slint_ui::{Games, Jam};
    let s = ui.global::<State>();
    if s.get_menu_open() {
        s.set_menu_open(false);
    } else if ui.global::<Games>().get_keys_open() {
        ui.global::<Games>().set_keys_open(false);
    } else if ui.global::<crate::ui::UiHearts>().get_card_open() {
        ui.global::<crate::ui::UiHearts>().set_card_open(false);
    } else if s.get_prompt_open() {
        s.invoke_prompt_cancel();
    } else if s.get_pair_open() {
        s.invoke_pair_close();
    } else if ui.global::<Jam>().get_open() && ui.global::<Jam>().get_view() != "" {
        ui.global::<Jam>().set_view(ss(""));
    } else if ui.global::<Jam>().get_open() {
        ui.global::<Jam>().set_open(false);
    } else if s.get_np_panel() != "" && s.get_np_expanded() {
        s.set_np_panel(ss(""));
    } else if s.get_np_expanded() {
        s.set_np_expanded(false);
    } else {
        return false;
    }
    true
}

pub(super) fn key(c: &mut Ctx, text: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
    use slint::platform::Key;
    let k = |key: Key| -> String { char::from(key).to_string() };
    let Some(ui) = c.ui() else { return false };
    let s = ui.global::<State>();
    let t = text.to_lowercase();
    let p = c.svc.player.clone();
    macro_rules! go {
        ($e:expr) => {{
            run(c, async move { $e.await });
            true
        }};
    }
    // Android's back gesture: first what Escape closes, then back through the pages; at
    // the start of the history, to the background as Home does (the music plays on; an
    // unhandled Back would close the activity).
    #[cfg(target_os = "android")]
    if t == k(Key::Back) {
        if close_top(&ui) {
        } else if s.get_phone() && s.get_page() == "settings" && !s.get_settings_list() {
            s.set_settings_list(true);
        } else if s.get_page() == "games" && ui.global::<crate::ui::slint_ui::Games>().get_stage() != "" {
            crate::ui::games::leave(c);
        } else if s.get_can_back() {
            s.invoke_back();
        } else {
            i_slint_backend_android_activity::move_task_to_back();
        }
        return true;
    }
    if t == k(Key::Escape) {
        if close_top(&ui) {
            return true;
        }
        if s.get_mini_mode() {
            toggle_mini(c);
            return true;
        }
        ui.invoke_focus_root(); // out of an empty text field
        return false;
    }
    if !ctrl && !alt && crate::ui::games::key(c, &t) {
        return true;
    }
    match (t.as_str(), ctrl, shift, alt) {
        ("?", false, _, false) => {
            ui.global::<crate::ui::slint_ui::Games>().set_keys_open(true);
            true
        }
        ("l", true, false, false) => {
            crate::ui::hearts::press_current(c);
            true
        }
        (" ", false, _, false) => {
            toggle_play(c);
            true
        }
        // Enter plays the selected song (one click selects a row).
        ("\n" | "\r", false, false, false) if s.get_sel_index() >= 0 && s.get_sel_list() != "" => {
            let (list, i) = (s.get_sel_list().to_string(), s.get_sel_index() as usize);
            play_row(c, &list, i);
            true
        }
        (x, true, false, false) if x == k(Key::RightArrow) => {
            if crate::ui::jam::control(c, Ask::Next) {
                return true;
            }
            c.np_dir = (1, Some(Instant::now()));
            go!(p.next())
        }
        (x, true, false, false) if x == k(Key::LeftArrow) => {
            if crate::ui::jam::control(c, Ask::Prev) {
                return true;
            }
            c.np_dir = (-1, Some(Instant::now()));
            go!(p.prev())
        }
        (x, false, true, false) if x == k(Key::RightArrow) => {
            seek_by(c, 10_000);
            true
        }
        (x, false, true, false) if x == k(Key::LeftArrow) => {
            seek_by(c, -10_000);
            true
        }
        (x, true, _, false) if x == k(Key::UpArrow) => {
            // (At the top already, and still pressing.)
            thread_local!(static PAST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) });
            let most = louder::most();
            PAST.set(if s.get_volume() >= 100 && most == 100 { PAST.get() + 1 } else { 0 });
            if PAST.get() == 4 {
                PAST.set(0);
                c.toast("This one doesn't go to 11.", false);
            }
            let v = (s.get_volume().clamp(0, most as i32) as u8 + 5).min(most);
            set_volume(c, v);
            true
        }
        (x, true, _, false) if x == k(Key::DownArrow) => {
            let v = (s.get_volume().clamp(0, louder::most() as i32) as u8).saturating_sub(5);
            set_volume(c, v);
            true
        }
        (x, false, false, true) if x == k(Key::LeftArrow) => {
            c.go_back();
            true
        }
        (x, false, false, true) if x == k(Key::RightArrow) => {
            c.go_forward();
            true
        }
        ("m", true, _, _) => {
            toggle_mini(c);
            true
        }
        ("m", false, false, false) => {
            toggle_mute(c);
            true
        }
        ("s", false, false, false) => {
            toggle_shuffle(c);
            true
        }
        ("r", false, false, false) => {
            cycle_repeat(c);
            true
        }
        ("f", true, false, false) if s.get_np_expanded() || !s.get_find_can() => {
            c.navigate(Page::Search, true);
            true
        }
        // The open list's own field.
        ("f", true, false, false) => {
            s.set_find_wanted(true);
            true
        }
        ("k", true, _, _) | ("/", false, _, false) => {
            c.navigate(Page::Search, true);
            true
        }
        ("q", false, false, false) => {
            set_panel(c, "queue");
            true
        }
        ("l", false, false, false) => {
            set_panel(c, "lyrics");
            true
        }
        ("f", false, false, false) => {
            s.set_np_expanded(!s.get_np_expanded());
            true
        }
        (",", true, _, _) => {
            c.navigate(Page::Settings, true);
            true
        }
        ("q", true, _, _) => {
            quit();
            true
        }
        (_, false, _, false) => {
            crate::ui::games::listen(c, &t);
            false
        }
        _ => false,
    }
}

thread_local! {
    /// A switch to (true) or from (false) the mini player, waiting for the window's new size.
    static MINI_PENDING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

thread_local! {
    /// The mini player's next layout, waiting for the window's new size.
    static LAYOUT_PENDING: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Room around the mini player's glass, for its shadow. (Windows' glass is the window: the
/// player is all of it.)
const MINI_INSET: f32 = if cfg!(windows) { 0.0 } else { 10.0 };

/// The mini player's window in layout `index` (ui/mini-layouts.slint): width, height, and its
/// glass's corner radius.
fn mini_window(ui: &AppWindow, index: usize) -> (f32, f32, f32) {
    let all = ui.global::<Minis>().get_all();
    let Some(l) = all.row_data(index).or_else(|| all.row_data(0)) else { return (500.0, 150.0, 26.0) };
    (l.w + 2.0 * MINI_INSET, l.h + 2.0 * MINI_INSET, if cfg!(windows) { 8.0 } else { l.r })
}
fn mini_now(ui: &AppWindow) -> (f32, f32, f32) {
    mini_window(ui, ui.global::<Minis>().get_index().max(0) as usize)
}

/// Where layout `id` is in the table. One this Liquify doesn't have is the classic one.
pub(crate) fn mini_index(ui: &AppWindow, id: &str) -> i32 {
    ui.global::<Minis>().get_all().iter().position(|l| l.id == id).unwrap_or(0) as i32
}

/// Another layout of the mini player, kept for the next time; on screen, the window takes its
/// size first, as in [`toggle_mini`].
pub(crate) fn pick_mini(c: &mut Ctx, index: i32) {
    if MINI_PENDING.get().is_some() || LAYOUT_PENDING.get().is_some() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let Some(look) = ui.global::<Minis>().get_all().row_data(index.max(0) as usize) else { return };
    update_settings(c, |s| s.mini_layout = look.id.to_string());
    let s = ui.global::<State>();
    if !s.get_mini_mode() {
        ui.global::<Minis>().set_index(index);
        return;
    }
    let index = index as usize;
    let (old, new) = (mini_now(&ui), mini_window(&ui, index));
    LAYOUT_PENDING.set(Some(index));
    s.set_mini_w(old.0.min(new.0));
    s.set_mini_h(old.1.min(new.1));
    // (The smallest size allowed follows a frame later.)
    slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
        on(move |c| {
            #[cfg(target_os = "linux")]
            c.spawn(async move { crate::system::kwin::resize_mini(new.0.round() as u32, new.1.round() as u32).await }, move |c, r| {
                if let Err(e) = r {
                    log::info!("KWin's window placement isn't here: {e}");
                    if let Some(ui) = c.ui() {
                        ui.window().set_size(slint::LogicalSize::new(new.0, new.1));
                    }
                    apply_layout(c);
                }
            });
            #[cfg(all(not(target_os = "linux"), not(target_os = "android")))]
            {
                if let Some(ui) = c.ui() {
                    use slint::winit_030::WinitWindowAccessor;
                    let to = ui.window().with_winit_window(|w| {
                        let (at, screen, scale) = (w.outer_position().ok()?, w.current_monitor()?, w.scale_factor());
                        let (was, on, all) = (w.outer_size(), screen.position(), screen.size());
                        let grown = |new: f32, was: u32| (new as f64 * scale).round() as i32 - was as i32;
                        Some((
                            kept_edge(at.x, was.width as i32, grown(new.0, was.width), on.x, all.width as i32),
                            kept_edge(at.y, was.height as i32, grown(new.1, was.height), on.y, all.height as i32),
                        ))
                    });
                    ui.window().set_size(slint::LogicalSize::new(new.0, new.1));
                    if let Some(Some((x, y))) = to {
                        ui.window().with_winit_window(|w| w.set_outer_position(winit::dpi::PhysicalPosition::new(x, y)));
                    }
                }
                apply_layout(c);
            }
        })
    });
    slint::Timer::single_shot(std::time::Duration::from_millis(400), || on(apply_layout));
}

/// Where a window that grows by `by` starts: the edge nearer to the screen's stays in place,
/// and all of it on the screen.
#[cfg_attr(not(windows), allow(dead_code))]
fn kept_edge(at: i32, size: i32, by: i32, screen: i32, length: i32) -> i32 {
    let far = at + size / 2 > screen + length / 2;
    let to = if far { at - by } else { at };
    to.min(screen + length - size - by).max(screen)
}

/// The layout waiting for the window's new size, if there's one.
fn apply_layout(c: &mut Ctx) {
    let Some(index) = LAYOUT_PENDING.take() else { return };
    let Some(ui) = c.ui() else { return };
    ui.global::<Minis>().set_index(index as i32);
    mini_glass(c, true);
    mini_loads(c);
}

/// What the layout on screen shows besides the song: its lyrics, or what comes next.
pub(super) fn mini_loads(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    if nowplaying::shows(&ui, "lyrics") {
        nowplaying::load_lyrics(c, false);
    }
    if nowplaying::shows(&ui, "queue") {
        nowplaying::load_queue(c);
    }
    nowplaying::retick(c);
}

/// To or from the mini player. The window changes size first (from KWin, size and place in
/// one step); the switch itself waits for the new size ([`mini_resized`]), so neither look
/// is ever drawn at the other's size. The full window stays built behind the mini player
/// (app.slint), so it's back at once: building it again took an 80 ms frame.
pub(crate) fn toggle_mini(c: &mut Ctx) {
    if MINI_PENDING.get().is_some() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let w = ui.window();
    let mini = !s.get_mini_mode();
    let (mini_w, mini_h, _) = mini_now(&ui);
    LAYOUT_PENDING.set(None);
    MINI_PENDING.set(Some(mini));
    if mini {
        if w.is_maximized() {
            w.set_maximized(false);
        }
        c.saved_size = Some(w.size().to_logical(w.scale_factor()));
        #[cfg(not(target_os = "android"))]
        {
            use slint::winit_030::WinitWindowAccessor;
            // (Wayland doesn't tell a window where it is: KWin places it on the way back.)
            c.saved_pos = w.with_winit_window(|w| w.outer_position().ok()).flatten();
        }
        s.set_np_expanded(false);
        // The window can get that small once its minimum size has followed (a frame later).
        s.set_mini_w(mini_w);
        s.set_mini_h(mini_h);
        s.set_mini_size(true);
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
            on(move |c| {
                if let Some(ui) = c.ui() {
                    ui.window().set_size(slint::LogicalSize::new(mini_w, mini_h));
                }
                // (A size the window asks for itself comes without a resize event on Wayland:
                // it's the window's at once, and so is the switch.)
                resized_itself(c, true);
            })
        });
    } else {
        let back = c.saved_size.take().unwrap_or(slint::LogicalSize::new(1280.0, 820.0));
        #[cfg(not(target_os = "android"))]
        let pos = c.saved_pos.take();
        // Size and place at once, centred on the mini player, on its screen (KWin); elsewhere
        // the size, and the place it was before (Windows, X11).
        #[cfg(not(target_os = "android"))]
        let elsewhere = move |c: &mut Ctx| {
            if let Some(ui) = c.ui() {
                use slint::winit_030::WinitWindowAccessor;
                ui.window().set_size(back);
                if let Some(pos) = pos {
                    ui.window().with_winit_window(|w| w.set_outer_position(pos));
                }
            }
            resized_itself(c, false);
        };
        #[cfg(target_os = "linux")]
        c.spawn(async move { crate::system::kwin::back_from_mini(back.width.round() as u32, back.height.round() as u32).await }, move |c, r| {
            if let Err(e) = r {
                log::info!("KWin's window placement isn't here: {e}");
                elsewhere(c);
            }
        });
        #[cfg(all(not(target_os = "linux"), not(target_os = "android")))]
        elsewhere(c);
    }
    // A system that didn't resize (or ignored the size): the switch happens all the same.
    slint::Timer::single_shot(std::time::Duration::from_millis(400), move || {
        on(move |c| {
            if MINI_PENDING.get() == Some(mini) {
                apply_mini(c, mini);
            }
        })
    });
}

/// The window has a new size (ui/input.rs, before Slint lays it out): the mini player switch
/// waiting for it happens now, so the first frame at this size is already the new look.
pub(crate) fn mini_resized(c: &mut Ctx, width: f32, height: f32) {
    let Some(ui) = c.ui() else { return };
    if let Some(i) = LAYOUT_PENDING.get() {
        let (w, h, _) = mini_window(&ui, i);
        if (width - w).abs() <= 2.0 && (height - h).abs() <= 2.0 {
            apply_layout(c);
        }
    }
    let Some(mini) = MINI_PENDING.get() else { return };
    let (w, h, _) = mini_now(&ui);
    let small = width <= w + 2.0 && height <= h + 2.0;
    if small == mini {
        apply_mini(c, mini);
    }
}

/// The window took the size it asked for (see `toggle_mini`): the switch waiting for it.
pub(super) fn resized_itself(c: &mut Ctx, mini: bool) {
    if MINI_PENDING.get() == Some(mini) {
        apply_mini(c, mini);
    }
}

/// The switch itself: the look, the system's glass behind the mini player, keep-above.
pub(super) fn apply_mini(c: &mut Ctx, mini: bool) {
    MINI_PENDING.set(None);
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_mini_mode(mini);
    s.set_mini_size(mini);
    mini_glass(c, mini);
    // Only the mini player stays in front (KWin; elsewhere `always-on-top` in app.slint; the
    // way back, KWin's placement above already let go).
    #[cfg(target_os = "linux")]
    if mini {
        c.svc.rt.spawn(async move {
            if let Err(e) = crate::system::kwin::keep_above(true).await {
                log::info!("KWin's keep-above isn't here: {e}");
            }
        });
    }
    mini_loads(c);
}

/// The system's glass behind the mini player in its shape and size now, or none.
fn mini_glass(c: &mut Ctx, mini: bool) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let (mini_w, mini_h, radius) = mini_now(&ui);
    s.set_mini_w(mini_w);
    s.set_mini_h(mini_h);
    // The desktop softly through the mini player: the system blurs behind it, in its shape
    // (the whole window's blur, a setting on KWin, goes meanwhile: it would show the window).
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        let w = ui.window();
        let inset = MINI_INSET;
        let blur = config::load_settings().window_blur;
        let shape = mini.then_some((inset as f64, inset as f64, (mini_w - 2.0 * inset) as f64, (mini_h - 2.0 * inset) as f64, radius as f64));
        let on = w
            .with_winit_window(|w| {
                if blur {
                    w.set_blur(!mini);
                }
                crate::system::window_glass::set(w, shape)
            })
            .unwrap_or(false);
        s.set_mini_blur(on);
        #[cfg(target_os = "linux")]
        w.with_winit_window(|w| crate::ui::frame(w, mini, s.get_translucent()));
    }
}

/// A press on the window's empty top edge (or the mini player's glass): the window follows
/// the pointer; a second press right after maximizes it, or restores it (the mini player: back
/// to the whole window).
pub(super) fn window_drag(c: &mut Ctx) {
    log::debug!("window drag");
    thread_local! {
        static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    let Some(ui) = c.ui() else { return };
    let again = LAST.with(|l| l.replace(Some(Instant::now())).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400)));
    if again {
        LAST.with(|l| l.set(None));
        return if ui.global::<State>().get_mini_mode() { toggle_mini(c) } else { toggle_maximized(c) };
    }
    // The system moves the window from here, and keeps the button's release: Liquify is told
    // it now, or the edge stays held, and every click after it moved the window again (seen
    // on Plasma, Dec 2026). After this press is handled, while the button is still down.
    #[cfg(not(target_os = "android"))]
    {
        let s = ui.global::<State>();
        let position = slint::LogicalPosition::new(s.get_pointer_x(), s.get_pointer_y());
        let weak = ui.as_weak();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
            use slint::winit_030::WinitWindowAccessor;
            ui.window().with_winit_window(|w| {
                if let Err(e) = w.drag_window() {
                    log::debug!("moving the window: {e}");
                }
            });
        });
    }
}

pub(super) fn toggle_maximized(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    // (The system's state: Slint's copy lags, and a maximize from the system, such as
    // Meta+Up, made the button do nothing the first time.)
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        ui.window().with_winit_window(|w| w.set_maximized(!w.is_maximized()));
    }
}

pub(crate) fn raise(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let _ = ui.show();
    // The position ticker stops while the window is hidden.
    crate::ui::nowplaying::retick(c);
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        ui.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
    }
}

/// Android: the activity's window is focused whenever it's shown.
#[cfg(target_os = "android")]
pub(crate) fn window_focused(ui: &AppWindow) -> bool {
    ui.window().is_visible()
}

#[cfg(not(target_os = "android"))]
pub(crate) fn window_focused(ui: &AppWindow) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true)
}

pub(crate) fn show_hide(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    #[cfg(windows)]
    let in_front = crate::system::windows_shell::in_front();
    #[cfg(not(windows))]
    let in_front = window_focused(&ui);
    if ui.window().is_visible() && in_front {
        let _ = ui.hide();
        c.hidden_to_tray();
    } else {
        raise(c);
    }
}

/// Android has no tray (the media notification takes its place); Windows' follows the song
/// by itself (windows_shell.rs).
#[cfg(not(target_os = "linux"))]
pub(crate) fn update_tray(_c: &mut Ctx, _free: Option<bool>) {}

/// Keep the tray menu's Play/Pause label and tooltip current.
#[cfg(target_os = "linux")]
pub(crate) fn update_tray(c: &mut Ctx, free: Option<bool>) {
    let Some(h) = c.svc.tray.get().cloned() else { return };
    let playing = c.np.playing;
    let title = if c.np.active() { format!("{} — {}", c.np.title, c.np.artist) } else { String::new() };
    c.svc.rt.spawn(async move {
        h.update(|t| {
            t.playing = playing;
            t.title = title;
            if let Some(f) = free {
                t.free_plan = f;
            }
        })
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::kept_edge;

    #[test]
    fn a_mini_player_grows_away_from_the_nearest_edge() {
        assert_eq!(kept_edge(20, 100, 300, 0, 1920), 20, "at the left it grows right");
        assert_eq!(kept_edge(1800, 100, 300, 0, 1920), 1500, "at the right it grows left");
        assert_eq!(kept_edge(1500, 300, -200, 0, 1920), 1700, "and back to where it was");
        assert_eq!(kept_edge(2000, 100, 300, 1920, 1280), 2000, "on the second screen");
        assert_eq!(kept_edge(850, 100, 1500, 0, 1920), 320, "all of it on the screen");
    }
}
