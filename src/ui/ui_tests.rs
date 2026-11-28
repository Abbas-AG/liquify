//! Interaction tests: the real UI in Slint's testing backend, driven by
//! pointer events. The backend hit-tests through transforms, as the GPU
//! renderer does, so the double-click bugs reproduce here.

use super::slint_ui::{AppWindow, MenuEntry, Row as UiRow, State};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

thread_local! {
    static INIT: () = i_slint_backend_testing::init_no_event_loop();
}

type Log = Rc<RefCell<Vec<String>>>;

fn app() -> (AppWindow, Log) {
    INIT.with(|_| {});
    let ui = AppWindow::new().unwrap();
    ui.window().set_size(slint::LogicalSize::new(1280.0, 820.0));
    ui.show().unwrap();
    let log: Log = Rc::default();
    let s = ui.global::<State>();
    macro_rules! record {
        ($on:ident, |$($a:ident),*| $fmt:expr) => {{
            let log = log.clone();
            s.$on(move |$($a),*| log.borrow_mut().push(format!($fmt, $($a = $a),*)));
        }};
    }
    record!(on_navigate, |p| "navigate {p}");
    record!(on_play_row, |l, i| "play-row {l} {i}");
    record!(on_toggle_play, | | "toggle-play");
    record!(on_seek, |ms| "seek {ms}");
    record!(on_set_library_tab, |t| "library-tab {t}");
    record!(on_set_toggle, |n, v| "toggle {n} {v}");
    record!(on_menu_pick, |id| "menu-pick {id}");
    record!(on_like_row, |l, i| "like {l} {i}");
    record!(on_set_volume, |v| "volume {v}");
    settle();
    (ui, log)
}

/// Lets springs and fades finish.
fn settle() {
    mock_elapsed_time(Duration::from_millis(2000));
}

fn pointer(ui: &AppWindow, x: f32, y: f32, event: fn(LogicalPosition) -> WindowEvent) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    ui.window().dispatch_event(event(LogicalPosition::new(x, y)));
}

/// A click at (x, y) held for `hold_ms`: long enough for a press animation
/// to run, as a real, unhurried click is.
fn click(ui: &AppWindow, x: f32, y: f32, hold_ms: u64) {
    pointer(ui, x, y, |position| WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(hold_ms));
    pointer(ui, x, y, |position| WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(16));
}

/// Press at one point, move to another in 12 steps, release there.
fn drag(ui: &AppWindow, x1: f32, y1: f32, x2: f32, y2: f32) {
    pointer(ui, x1, y1, |position| WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    for i in 1..=12 {
        let t = i as f32 / 12.0;
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x1 + (x2 - x1) * t, y1 + (y2 - y1) * t) });
        mock_elapsed_time(Duration::from_millis(16));
    }
    pointer(ui, x2, y2, |position| WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(16));
}

fn double_click(ui: &AppWindow, x: f32, y: f32) {
    click(ui, x, y, 40);
    mock_elapsed_time(Duration::from_millis(60));
    click(ui, x, y, 40);
}

/// On screen: not faded out and inside the window (the Now Playing sheet
/// waits below the window while closed).
fn visible(e: &ElementHandle) -> bool {
    let (x, y, w, h) = rect(e);
    e.computed_opacity() > 0.01 && w > 0.0 && h > 0.0 && x + w > 0.0 && y + h > 0.0 && x < 1280.0 && y < 820.0
}

/// The control labelled `label`: a button, tab, switch, slider or list
/// item (a Text with the same words is its own accessible element too).
fn find(ui: &AppWindow, label: &str) -> ElementHandle {
    use i_slint_backend_testing::AccessibleRole as R;
    ElementHandle::find_by_accessible_label(ui, label)
        .filter(|e| matches!(e.accessible_role(), Some(R::Button | R::Tab | R::Switch | R::Slider | R::ListItem)))
        .find(visible)
        .unwrap_or_else(|| panic!("no visible control labelled {label:?}"))
}

fn rect(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let p = e.absolute_position();
    let s = e.size();
    (p.x, p.y, s.width, s.height)
}

fn center(e: &ElementHandle) -> (f32, f32) {
    let (x, y, w, h) = rect(e);
    (x + w / 2.0, y + h / 2.0)
}

fn taken(log: &Log) -> Vec<String> {
    std::mem::take(&mut *log.borrow_mut())
}

fn row(list: &str, index: i32, title: &str) -> UiRow {
    UiRow {
        list: list.into(),
        index,
        title: title.into(),
        subtitle: "Artist".into(),
        album: "Album".into(),
        duration: "3:00".into(),
        number: (index + 1).to_string().into(),
        playable: true,
        local: true,
        ..Default::default()
    }
}

fn entry(id: &str, label: &str) -> MenuEntry {
    MenuEntry { id: id.into(), label: label.into(), ..Default::default() }
}

#[test]
fn an_open_menu_does_not_swallow_the_next_click() {
    // Before 5.1 a full-window click catcher sat under every menu: the
    // first click on anything else only closed the menu.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_menu_entries(ModelRc::new(VecModel::from(vec![entry("play", "Play"), entry("queue", "Add to queue")])));
    s.set_menu_x(600.0);
    s.set_menu_y(300.0);
    s.set_menu_open(true);
    settle();
    let (x, y) = center(&find(&ui, "Settings"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["navigate settings"], "the first click outside an open menu must reach its target");

    // A click on an item picks it and closes the menu.
    let (x, y) = center(&find(&ui, "Add to queue"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["menu-pick queue"]);
    assert!(!s.get_menu_open());
}

slint::slint! {
    import { ToolbarButton } from "ui/glass.slint";
    // The pre-5.1 pressable: the hit area inside the element that shrinks.
    export component PressLab inherits Window {
        width: 300px;
        height: 200px;
        out property <int> old-clicks;
        out property <int> new-clicks;
        old := Rectangle {
            x: 20px;
            y: 20px;
            width: 40px;
            height: 40px;
            transform-scale: ta.pressed ? 0.92 : 1.0;
            animate transform-scale { duration: 240ms; }
            ta := TouchArea { clicked => { root.old-clicks += 1; } }
        }
        ToolbarButton {
            x: 120px;
            y: 20px;
            size: 40px;
            clicked => { root.new-clicks += 1; }
        }
    }
}

#[test]
fn a_click_near_the_edge_of_a_pressed_button_counts() {
    INIT.with(|_| {});
    let lab = PressLab::new().unwrap();
    lab.show().unwrap();
    settle();
    // 1.5 px inside the right edge, held while the press animation runs.
    click_on(&lab, 20.0 + 40.0 - 1.5, 40.0);
    assert_eq!(lab.get_old_clicks(), 0, "the old pattern drops the click: the release lands outside the shrunken hit area");
    click_on(&lab, 120.0 + 40.0 - 1.5, 40.0);
    assert_eq!(lab.get_new_clicks(), 1, "the hit area must not shrink under the pointer");
}

fn click_on(c: &PressLab, x: f32, y: f32) {
    let w = c.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    w.dispatch_event(WindowEvent::PointerPressed { position: LogicalPosition::new(x, y), button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(300));
    w.dispatch_event(WindowEvent::PointerReleased { position: LogicalPosition::new(x, y), button: PointerEventButton::Left });
}

#[test]
fn glass_buttons_answer_a_click_at_their_edge() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    settle();
    // The play button grows under a press; a click just inside its edge,
    // held while it grows and bounces, still lands.
    let (x, y, w, h) = rect(&find(&ui, "Play"));
    click(&ui, x + w - 1.5, y + h / 2.0, 300);
    assert_eq!(taken(&log), ["toggle-play"]);
    // Every sidebar item, also near its edge.
    for page in ["Home", "Search", "Local Music", "Settings"] {
        let (x, y, w, h) = rect(&find(&ui, page));
        click(&ui, x + w - 2.0, y + h - 2.0, 200);
        settle();
    }
    assert_eq!(taken(&log), ["navigate home", "navigate search", "navigate local", "navigate settings"]);
}

#[test]
fn one_click_selects_a_song_and_a_double_click_plays_it_once() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("local".into());
    s.set_local_tab("tracks".into());
    s.set_grid_rows(ModelRc::new(VecModel::from(vec![row("grid-rows", 0, "First"), row("grid-rows", 1, "Second"), row("grid-rows", 2, "Third")])));
    settle();
    let (x, y) = center(&find(&ui, "Second"));
    click(&ui, x - 200.0, y, 60);
    assert_eq!((s.get_sel_list().as_str(), s.get_sel_index()), ("grid-rows", 1), "a single click selects at once");
    assert!(taken(&log).is_empty(), "a single click doesn't play");
    double_click(&ui, x - 200.0, y);
    assert_eq!(taken(&log), ["play-row grid-rows 1"], "a double click plays exactly once");
}

#[test]
fn queue_rows_play_on_double_click() {
    // Before 5.1 the queue's own double-click handler sat beneath the row
    // and could never fire.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_queue_rows(ModelRc::new(VecModel::from(vec![row("queue", 0, "Up First"), row("queue", 1, "Up Second")])));
    s.set_np_panel("queue".into());
    s.set_np_expanded(true);
    settle();
    let (x, y) = center(&find(&ui, "Up Second"));
    double_click(&ui, x - 100.0, y);
    assert_eq!(taken(&log), ["play-row queue 1"]);
}

#[test]
fn tabs_pick_once_and_ignore_the_current_tab() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("library".into());
    s.set_library_tab("playlists".into());
    settle();
    let tab = ElementHandle::find_by_accessible_label(&ui, "Albums").find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab));
    let (x, y) = center(&tab.expect("Albums tab"));
    click(&ui, x, y, 80);
    assert_eq!(taken(&log), ["library-tab albums"]);
    let tab = ElementHandle::find_by_accessible_label(&ui, "Playlists").find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab));
    s.set_library_tab("playlists".into());
    settle();
    let (x, y) = center(&tab.expect("Playlists tab"));
    click(&ui, x, y, 80);
    assert!(taken(&log).is_empty(), "the selected tab doesn't fire again");
}

#[test]
fn a_switch_toggles_once_per_click() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("settings".into());
    s.set_settings_section("desktop".into());
    settle();
    let (x, y) = center(&find(&ui, "Reduce transparency"));
    click(&ui, x, y, 120);
    assert_eq!(taken(&log), ["toggle reduce-transparency true"]);
}

#[test]
fn the_progress_bar_seeks_once_where_it_was_clicked() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_duration_ms(200_000);
    s.set_np_position_ms(10_000);
    s.set_np_position_s(10);
    s.set_np_can_seek(true);
    settle();
    let (x, y, w, h) = rect(&find(&ui, "Position"));
    click(&ui, x + w * 0.25, y + h / 2.0, 80);
    let seeks = taken(&log);
    assert_eq!(seeks.len(), 1, "{seeks:?}");
    let ms: i32 = seeks[0].trim_start_matches("seek ").parse().unwrap();
    // The thumb's centre travels from 10 px in to 10 px before the end
    // (glass.slint GlassSlider), and that span is 0..100 %.
    let want = ((w * 0.25 - 10.0) / (w - 20.0) * 200_000.0) as i32;
    assert!((ms - want).abs() < 1_500, "seek to the point clicked ({want}): {ms}");
}

#[test]
fn a_slider_dragged_to_its_end_is_at_100_percent() {
    // The volume stopped at ~93 %: the thumb stops 10 px short of the end,
    // and the value needed the pointer at the very edge.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_volume(40);
    settle();
    let (x, y, w, h) = rect(&find(&ui, "Volume"));
    // Press on the thumb, drag it to where it stops (its centre 10 px in).
    let from = x + 10.0 + (w - 20.0) * 0.4;
    drag(&ui, from, y + h / 2.0, x + w - 10.0, y + h / 2.0);
    let got = taken(&log);
    assert!(got.iter().any(|e| e == "volume 100"), "{got:?}");
}

#[test]
fn hover_controls_take_no_clicks_while_hidden() {
    // A row's like button is hidden until the row is hovered. Hidden, it
    // must not exist for input; shown, one click on it likes the song.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("local".into());
    s.set_local_tab("tracks".into());
    let mut r = row("grid-rows", 0, "Only");
    r.local = false;
    s.set_grid_rows(ModelRc::new(VecModel::from(vec![r])));
    settle();
    let (x, y) = center(&find(&ui, "Only"));
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    settle();
    let (lx, ly) = center(&find(&ui, "Like Only"));
    // Away: the button fades out and leaves the input tree.
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(5.0, 5.0) });
    settle();
    assert!(ElementHandle::find_by_accessible_label(&ui, "Like Only").all(|e| !visible(&e)));
    // Hovered again, it takes exactly one click.
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(lx, ly) });
    settle();
    click(&ui, lx, ly, 60);
    assert_eq!(taken(&log), ["like grid-rows 0"]);
}
