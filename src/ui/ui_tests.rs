//! Interaction tests: the real UI in Slint's testing backend, driven by
//! pointer events. The backend hit-tests through transforms, as the GPU
//! renderer does, so the double-click bugs reproduce here.

use super::slint_ui::{AppWindow, Cover, GameOption, Games, HeartPlace, Hearts, MenuEntry, Row as UiRow, Section, State};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use i_slint_core::input::TouchPhase;
use i_slint_core::platform::InternalEvent;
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
    record!(on_like_current, | | "like-current");
    record!(on_queue_move, |a, b| "queue-move {a} {b}");
    {
        // Where the menu opens doesn't matter here.
        let log = log.clone();
        s.on_row_menu(move |l, i, _x, _y| log.borrow_mut().push(format!("row-menu {l} {i}")));
    }
    let h = ui.global::<Hearts>();
    super::hearts::wire_words(&h);
    {
        let log = log.clone();
        h.on_open_card(move |l, i, _x, _y| log.borrow_mut().push(format!("heart-card {l} {i}")));
    }
    {
        let log = log.clone();
        h.on_card_toggle(move |p| log.borrow_mut().push(format!("heart-place {p}")));
    }
    settle();
    (ui, log)
}

/// Lets springs and fades finish.
fn settle() {
    // (A few frames first: what opens on a phone is built, then moves, `player-there` in
    // ui/phone.slint.)
    for _ in 0..4 {
        mock_elapsed_time(Duration::from_millis(20));
    }
    mock_elapsed_time(Duration::from_millis(2000));
}

fn pointer(ui: &AppWindow, x: f32, y: f32, event: fn(LogicalPosition) -> WindowEvent) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    ui.window().dispatch_event(event(LogicalPosition::new(x, y)));
}

fn touch(ui: &AppWindow, x: f32, y: f32, phase: TouchPhase) {
    let position = i_slint_core::lengths::LogicalPoint::new(x, y);
    ui.window().dispatch_event(WindowEvent::internal(InternalEvent::Touch { id: 0, position, phase, event_time: None, history: Default::default() }));
}

/// A finger put down at (x, y) and lifted.
fn tap(ui: &AppWindow, x: f32, y: f32) {
    touch(ui, x, y, TouchPhase::Started);
    mock_elapsed_time(Duration::from_millis(60));
    touch(ui, x, y, TouchPhase::Ended);
}

/// A finger from one point to another in `ms`, and off.
fn swipe(ui: &AppWindow, from: (f32, f32), to: (f32, f32), ms: u64) {
    touch(ui, from.0, from.1, TouchPhase::Started);
    let steps = ms / 8;
    for i in 1..=steps {
        mock_elapsed_time(Duration::from_millis(8));
        let k = i as f32 / steps as f32;
        touch(ui, from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k, TouchPhase::Moved);
    }
    touch(ui, to.0, to.1, TouchPhase::Ended);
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

slint::slint! {
    export component StillLab inherits Window {
        in property <float> value;
        property <float> shown: root.value;
        animate shown { duration: 0ms; easing: spring(0.22); }
        property <float> fill: root.shown;
        animate fill { duration: 0ms; }
        pure callback drawn(float) -> float;
        out property <float> out: root.drawn(root.fill);
        // Worked out from something that changes, with the same result.
        property <float> same: root.value > -1 ? 1 : 2;
        animate same { duration: 300ms; easing: ease-out; }
        pure callback drawn-same(float) -> float;
        out property <float> out-same: root.drawn-same(root.same);
        out property <float> clock;
        Timer { interval: 16ms; running: root.value > 0; triggered => { root.clock = animation-tick() / 1ms; } }
    }
}

/// An animation of 0 ms used to be worked out again at the next frame, which it asked for: each
/// step of the progress bar redrew the window three times (vendor/LIQUIFY-SLINT-PATCH.md).
#[test]
fn an_animation_of_no_length_needs_no_frame_after_it() {
    INIT.with(|_| {});
    let c = StillLab::new().unwrap();
    let n = Rc::new(std::cell::Cell::new(0));
    let n2 = n.clone();
    c.on_drawn(move |v| {
        n2.set(n2.get() + 1);
        v
    });
    c.get_out();
    for v in [0.25, 0.5] {
        mock_elapsed_time(Duration::from_millis(100));
        c.get_out();
        n.set(0);
        c.set_value(v);
        assert_eq!(c.get_out(), v);
        for _ in 0..3 {
            mock_elapsed_time(Duration::from_millis(16));
            c.get_out();
        }
        assert_eq!(n.get(), 1);
    }
}

/// The bass light and the snow drew two frames a step: every glass surface's glow was worked
/// out again (to the same value) and read the clock, and so did the snow's own timer.
#[test]
fn a_value_that_stays_and_a_clock_read_by_a_timer_need_no_frame_after_them() {
    INIT.with(|_| {});
    let c = StillLab::new().unwrap();
    c.on_drawn(|v| v);
    let n = Rc::new(std::cell::Cell::new(0));
    let n2 = n.clone();
    c.on_drawn_same(move |v| {
        n2.set(n2.get() + 1);
        v
    });
    c.get_out_same();
    for (i, v) in [0.25, 0.5, 0.75].into_iter().enumerate() {
        n.set(0);
        let before = c.get_clock();
        c.set_value(v);
        c.get_out_same();
        for _ in 0..40 {
            mock_elapsed_time(Duration::from_millis(10));
            c.get_out_same();
        }
        assert!(n.get() <= 1, "step {i}: worked out {} times", n.get());
        assert!(c.get_clock() > before);
        assert!(!c.window().has_active_animations());
    }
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

/// A window of glass moves on its way out and on its way in, and can't be pressed on the way
/// in. (Built `shown` already, the menus were there at once: seen 2027-01-02.)
#[test]
fn a_menu_splits_off_and_merges_back() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_menu_entries(ModelRc::new(VecModel::from(vec![entry("play", "Play"), entry("queue", "Add to queue")])));
    s.set_menu_x(600.0);
    s.set_menu_y(300.0);
    let frames = |n| (0..n).for_each(|_| mock_elapsed_time(Duration::from_millis(16)));
    let seen = || ElementHandle::find_by_accessible_label(&ui, "Add to queue").count();
    s.set_menu_open(true);
    frames(3);
    assert_eq!(seen(), 0, "the glass has only begun to open");
    settle();
    let (x, y) = center(&find(&ui, "Add to queue"));
    s.set_menu_open(false);
    frames(3);
    click(&ui, x, y, 16);
    assert!(taken(&log).is_empty(), "a menu on its way in was picked from");
    settle();
    assert_eq!(seen(), 0, "it's gone");
    // Another menu in its place, asked for by a pick in it.
    s.set_menu_open(true);
    settle();
    s.set_menu_open(false);
    s.set_menu_entries(ModelRc::new(VecModel::from((0..4).map(|i| entry(&format!("pl:{i}"), &format!("Playlist {i}"))).collect::<Vec<_>>())));
    s.set_menu_open(true);
    settle();
    let (x, y) = center(&find(&ui, "Playlist 3"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["menu-pick pl:3"]);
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
fn touch_tap_plays_a_song_once_and_a_long_press_opens_its_menu() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    s.set_page("local".into());
    s.set_local_tab("tracks".into());
    s.set_grid_rows(ModelRc::new(VecModel::from(vec![row("grid-rows", 0, "First"), row("grid-rows", 1, "Second"), row("grid-rows", 2, "Third")])));
    settle();
    let (x, y) = center(&find(&ui, "Second"));
    click(&ui, x - 200.0, y, 60);
    assert_eq!(taken(&log), ["play-row grid-rows 1"], "under a finger a tap plays, once");
    // Held past the long-press time: the menu, and the release doesn't play too.
    click(&ui, x - 200.0, y, 700);
    assert_eq!(taken(&log), ["row-menu grid-rows 1"], "a long press opens the row's menu only");
}

/// Each cover on the strip stays its own song's: a swipe carries the next one in under the
/// finger and it stays where it lands, whatever the player reports meanwhile (covers.rs).
#[test]
fn a_swipe_carries_the_covers_along_and_they_stay_where_they_land() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    ui.window().set_size(slint::LogicalSize::new(422.0, 944.0));
    s.set_np_active(true);
    s.set_np_playing(true);
    let tile = |at: i32| Cover { at, title: format!("Song {at}").into(), has: true, ..Default::default() };
    s.set_covers(ModelRc::new(VecModel::from(vec![tile(-1), tile(0), tile(1)])));
    s.set_cover_next(true);
    s.set_np_expanded(true);
    let ui2 = ui.as_weak();
    s.on_swipe(move |d| {
        let ui = ui2.unwrap();
        let s = ui.global::<State>();
        s.set_cover_at(s.get_cover_at() + d);
    });
    settle();
    let cover = |at: i32| ElementHandle::find_by_accessible_label(&ui, &format!("Cover of Song {at}")).next().map(|e| center(&e));
    let (x, y) = cover(0).expect("the playing song's cover");
    assert!(cover(1).is_none(), "the next one waits out of sight");
    drag(&ui, x + 100.0, y, x - 100.0, y);
    assert_eq!(s.get_cover_at(), 1, "on to the next song");
    // Let go, the strip goes on from where the finger left it.
    let (left, mut last) = (cover(0).unwrap().0, cover(1).unwrap().0);
    assert!(left < x - 60.0 && last > x + 60.0, "{left} {last}");
    for _ in 0..40 {
        mock_elapsed_time(Duration::from_millis(16));
        let now = cover(1).unwrap().0;
        assert!(now <= last + 0.01 && now >= x - 0.5, "straight to its place: {last} {now}");
        last = now;
    }
    assert!((last - x).abs() < 0.5, "in its place");
    assert!(cover(0).is_none());
    // Nothing that way: it gives a little and comes back.
    s.set_cover_next(false);
    drag(&ui, x + 100.0, y, x - 100.0, y);
    assert_eq!(s.get_cover_at(), 1);
    settle();
    assert!((cover(1).unwrap().0 - x).abs() < 0.5);
}

/// Live bug (0.2.0, phone): "Spotify is busy" sat in Search's title row and pushed the
/// whole page wider than the screen.
#[test]
fn the_network_message_leaves_a_phones_page_where_it_is() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    ui.window().set_size(slint::LogicalSize::new(422.0, 944.0));
    s.set_page("search".into());
    settle();
    let switch = || {
        let tab = |l: &str| rect(&ElementHandle::find_by_accessible_label(&ui, l).find(|e| visible(e) && e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab)).unwrap());
        (tab("Spotify"), tab("YouTube Music"))
    };
    let before = switch();
    assert!(before.0.0 > 0.0 && before.1.0 + before.1.2 <= 422.0, "on the screen: {before:?}");
    s.set_net_visible(true);
    s.set_net_kind("offline".into());
    s.set_net_text("Offline · 12 changes waiting".into());
    settle();
    assert_eq!(switch(), before);
}

/// A long list on a phone: only the lines on the screen exist, each the right song, wherever
/// it's scrolled to; the last one stops above the dock.
#[test]
fn a_phones_long_list_builds_only_what_is_on_the_screen() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    ui.window().set_size(slint::LogicalSize::new(400.0, 860.0));
    s.set_page("detail".into());
    s.set_d_kind("Playlist".into());
    s.set_d_title("Long".into());
    let rows: Vec<UiRow> = (0..500).map(|i| UiRow { title: format!("Song {i}").into(), list: "detail".into(), index: i, ..Default::default() }).collect();
    s.set_d_rows(ModelRc::new(VecModel::from(rows)));
    settle();
    let shown = || {
        let mut v: Vec<(i32, f32)> = (0..500)
            .flat_map(|i| {
                let line = |e: &ElementHandle| visible(e) && e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem);
                ElementHandle::find_by_accessible_label(&ui, &format!("Song {i}")).filter(line).map(move |e| (i, rect(&e).1)).collect::<Vec<_>>()
            })
            .collect();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
    };
    let first = shown();
    assert_eq!(first[0].0, 0);
    assert!(first.len() < 24, "{} lines were built", first.len());
    for by in [700.0, 3000.0, 9000.0] {
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position: LogicalPosition::new(200.0, 400.0), delta_x: 0.0, delta_y: -by });
        settle();
        let v = shown();
        assert!(v.len() < 24, "{} lines were built", v.len());
        assert!(v[0].0 > 0, "it scrolled");
        for w in v.windows(2) {
            assert_eq!(w[1].0, w[0].0 + 1, "the lines follow each other: {v:?}");
            assert!((w[1].1 - w[0].1 - 64.0).abs() < 0.6, "one line apart: {v:?}");
        }
    }
    // A tap plays the song under the finger.
    let (i, y) = shown().into_iter().find(|(_, y)| *y > 300.0).unwrap();
    click(&ui, 150.0, y + 32.0, 60);
    assert_eq!(taken(&log), [format!("play-row detail {i}")]);
    // A touch that stops it while it glides does only that; the next one plays.
    swipe(&ui, (200.0, 700.0), (200.0, 400.0), 80);
    mock_elapsed_time(Duration::from_millis(100));
    let gliding = s.get_d_scroll();
    mock_elapsed_time(Duration::from_millis(30));
    assert!(s.get_d_scroll() < gliding - 10.0, "it glides on: {gliding} -> {}", s.get_d_scroll());
    tap(&ui, 150.0, 500.0);
    let stopped = s.get_d_scroll();
    settle();
    assert_eq!((s.get_d_scroll(), taken(&log)), (stopped, vec![]), "stopped, nothing played");
    tap(&ui, 150.0, 500.0);
    settle();
    assert_eq!(taken(&log).len(), 1, "a tap on it at rest plays");
    // Back on it: where it was left.
    s.set_d_scroll(0.0);
    s.set_d_back_to(2000.0);
    settle();
    assert_eq!((s.get_d_scroll(), s.get_d_back_to()), (-2000.0, 0.0));
    // A shorter list in its place (another playlist, a search in it).
    let rows: Vec<UiRow> = (0..3).map(|i| UiRow { title: format!("Song {i}").into(), list: "detail".into(), index: i, ..Default::default() }).collect();
    s.set_d_rows(ModelRc::new(VecModel::from(rows)));
    s.set_d_gen(s.get_d_gen() + 1);
    s.set_d_scroll(0.0);
    settle();
    assert_eq!(shown().iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1, 2]);
}

/// A phone's keyboard covers the lower half: what "Find in this list" finds stands above it.
#[test]
fn a_phones_find_field_goes_up_while_its_typed_in() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    ui.window().set_size(slint::LogicalSize::new(400.0, 860.0));
    s.set_page("detail".into());
    s.set_d_kind("Playlist".into());
    s.set_d_title("Long".into());
    let rows = |n: i32| ModelRc::new(VecModel::from((0..n).map(|i| UiRow { title: format!("Song {i}").into(), list: "detail".into(), index: i, ..Default::default() }).collect::<Vec<_>>()));
    s.set_d_rows(rows(100));
    settle();
    let top = |ui: &AppWindow| rect(&ElementHandle::find_by_accessible_label(ui, "Song 0").find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)).unwrap()).1;
    assert!(top(&ui) > 400.0, "beneath the cover and the buttons");
    s.set_find_wanted(true);
    settle();
    assert!(top(&ui) < 160.0, "the songs start under the bar and the field: {}", top(&ui));
    // One song found: it doesn't fall back beneath the keyboard.
    s.set_find("song".into());
    s.set_d_rows(rows(1));
    settle();
    assert!(top(&ui) < 160.0, "{}", top(&ui));
}

/// Scrolled through under a finger, the lyrics find the song again a few seconds later.
#[test]
fn scrolled_lyrics_find_the_song_again() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    ui.window().set_size(slint::LogicalSize::new(400.0, 860.0));
    s.set_np_active(true);
    s.set_np_title("Sung".into());
    s.set_lyrics(ModelRc::new(VecModel::from((0..60).map(|i| super::LyricLine { text: format!("Line {i}").into(), ms: i * 1000, ..Default::default() }).collect::<Vec<_>>())));
    s.set_lyrics_synced(true);
    s.set_lyric_index(20);
    s.set_np_expanded(true);
    s.set_np_panel("lyrics".into());
    settle();
    settle();
    let at = |ui: &AppWindow| ElementHandle::find_by_accessible_label(ui, "Line 20").next().map(|e| rect(&e).1);
    let sung = at(&ui);
    assert!(sung.is_some(), "the line being sung is in sight");
    swipe(&ui, (200.0, 500.0), (200.0, 250.0), 80);
    mock_elapsed_time(Duration::from_millis(1500));
    assert_eq!(at(&ui), None, "scrolled away");
    mock_elapsed_time(Duration::from_millis(4000));
    settle();
    assert_eq!(at(&ui), sung, "back at the song");
}

/// A message stands over the play button, whatever is beside the bar, and never past its ends.
#[test]
fn a_message_comes_out_of_the_bar_at_the_play_button() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_toast("Added to the queue".into());
    s.set_toast_visible(true);
    let middle = |id: &str| ElementHandle::find_by_element_id(&ui, id).next().map(|e| rect(&e)).map(|(x, _, w, _)| x + w / 2.0);
    for (w, h) in [(1280.0, 820.0), (1900.0, 1000.0), (900.0, 700.0)] {
        ui.window().set_size(slint::LogicalSize::new(w, h));
        settle();
        let (toast, play) = (middle("DesktopShell::toast").unwrap(), middle("PlayerBar::play").unwrap());
        assert!((toast - play).abs() < 1.0, "{w}: message at {toast}, play button at {play}");
    }
    s.set_toast("A message with so much to say that it is longer than the bar below it, ".repeat(5).into());
    settle();
    let at = |id: &str| rect(&ElementHandle::find_by_element_id(&ui, id).next().unwrap());
    let (toast, bar) = (at("DesktopShell::toast"), at("DesktopShell::player-bar"));
    assert!(toast.0 > bar.0 && toast.0 + toast.2 < bar.0 + bar.2, "{toast:?} {bar:?}");
}

/// A translated line stands right under its own, in all three ways lyrics are shown.
#[test]
fn a_translated_line_stands_under_its_own() {
    for (touch, synced, size) in [(false, true, (1280.0, 820.0)), (true, true, (400.0, 860.0)), (false, false, (1280.0, 820.0))] {
        let (ui, _log) = app();
        let s = ui.global::<State>();
        s.set_touch(touch);
        ui.window().set_size(slint::LogicalSize::new(size.0, size.1));
        s.set_np_active(true);
        let line = |i: i32| super::LyricLine { text: format!("Ligne {i}").into(), ms: i * 1000, also: if i == 2 { "".into() } else { format!("Line {i}").into() } };
        s.set_lyrics(ModelRc::new(VecModel::from((0..8).map(line).collect::<Vec<_>>())));
        s.set_lyrics_synced(synced);
        s.set_lyrics_translated(true);
        s.set_lyric_index(1);
        s.set_np_expanded(true);
        s.set_np_panel("lyrics".into());
        settle();
        settle();
        let at = |label: &str| ElementHandle::find_by_accessible_label(&ui, label).next().map(|e| rect(&e));
        for i in [0, 1, 3] {
            let (own, also) = (at(&format!("Ligne {i}")).unwrap(), at(&format!("Line {i}")).unwrap());
            assert!(also.1 >= own.1 + own.3 - 1.0 && also.1 < own.1 + own.3 + 12.0, "touch {touch}, timed {synced}, line {i}: {own:?} {also:?}");
            let next = at(&format!("Ligne {}", i + 1)).unwrap();
            assert!(next.1 >= also.1 + also.3, "touch {touch}, timed {synced}, line {i}: {also:?} {next:?}");
        }
        assert!(find(&ui, "Translate lyrics").size().width > 0.0);
    }
}

/// Songs on one of Home's shelves stand four under each other and go by a column at a time.
#[test]
fn a_shelfs_songs_go_by_a_column_at_a_time() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    s.set_music_source("youtube".into());
    ui.window().set_size(slint::LogicalSize::new(400.0, 860.0));
    let rows: Vec<UiRow> = (0..12).map(|i| UiRow { title: format!("Song {i}").into(), list: "home:yt0".into(), index: i, ..Default::default() }).collect();
    let shelf = Section { over: "Because you played".into(), title: "One".into(), style: "rows".into(), rows: ModelRc::new(VecModel::from(rows)), ..Default::default() };
    // (More shelves under it: the page scrolls too, up and down.)
    let more = |i: i32| Section { title: format!("Shelf {i}").into(), style: "cards".into(), ..Default::default() };
    s.set_home_sections(ModelRc::new(VecModel::from(vec![shelf, more(1), more(2), more(3), more(4)])));
    s.set_page("home".into());
    settle();
    let place = |i: i32| {
        let line = |e: &ElementHandle| visible(e) && e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem);
        ElementHandle::find_by_accessible_label(&ui, &format!("Song {i}")).find(line).map(|e| rect(&e))
    };
    let (x, y, w, _) = place(0).unwrap();
    assert_eq!((x, place(3).unwrap().1), (0.0, y + 3.0 * 64.0));
    assert_eq!((place(4).unwrap().0, place(4).unwrap().1), (w, y), "the next column begins beside it");
    // (from, to, how long): the song that's first then.
    for (from, to, ms, first) in [(300.0, 180.0, 64, 4), (300.0, 200.0, 64, 8), (300.0, 100.0, 64, 8), (100.0, 160.0, 48, 4), (100.0, 300.0, 40, 0)] {
        swipe(&ui, (from, y + 30.0), (to, y + 30.0), ms);
        settle();
        let at = place(first).unwrap().0;
        // (The last column ends at the screen's edge.)
        assert!((at - if first == 8 { 400.0 - w } else { 0.0 }).abs() < 0.6, "song {first} is at {at}");
    }
    // More sideways than down is the shelf's, more down than sideways the page's.
    swipe(&ui, (300.0, y + 100.0), (180.0, y + 60.0), 64);
    settle();
    assert_eq!((place(4).unwrap().0, place(4).unwrap().1), (0.0, y));
    swipe(&ui, (300.0, y + 150.0), (270.0, y + 80.0), 800);
    settle();
    let up = place(4).unwrap();
    assert!(up.0 == 0.0 && up.1 < y - 50.0, "the page went up, not the shelf aside: {up:?}");
    assert_eq!(taken(&log), Vec::<String>::new());
    tap(&ui, 150.0, up.1 + 90.0);
    settle();
    assert_eq!(taken(&log), ["play-row home:yt0 5"]);
}

/// Live bug (0.3.0, phone): YouTube Music's button kept the width of "Sign in" once it said
/// "Sign out", which was cut off.
#[test]
fn the_youtube_music_button_fits_what_it_says_after_signing_in() {
    for (w, h, touch) in [(422.0, 944.0, true), (1280.0, 820.0, false)] {
        let (ui, _log) = app();
        ui.window().set_size(slint::LogicalSize::new(w, h));
        let s = ui.global::<State>();
        s.set_touch(touch);
        s.set_logged_in(true);
        s.set_settings_list(false);
        s.set_settings_section("account".into());
        s.set_page("settings".into());
        settle();
        // (Spotify's own Sign out is above it.)
        let button = |label: &str| ElementHandle::find_by_accessible_label(&ui, label).filter(visible).map(|e| rect(&e)).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_else(|| panic!("no {label} button"));
        button("Sign in");
        s.set_yt_stage("window".into());
        settle();
        s.set_yt_stage("".into());
        s.set_yt_signed_in(true);
        s.set_yt_name("AG".into());
        settle();
        let after = button("Sign out");
        s.set_page("home".into());
        settle();
        s.set_page("settings".into());
        settle();
        let fresh = button("Sign out");
        println!("{w}: after signing in {after:?}, fresh {fresh:?}");
        assert!((after.2 - fresh.2).abs() < 0.5 && (after.0 - fresh.0).abs() < 0.5 && (after.1 - fresh.1).abs() < 0.5, "{after:?} {fresh:?}");
    }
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
fn a_window_that_grows_has_its_bar_at_the_bottom_at_once_and_no_closed_player_in_it() {
    let (ui, _log) = app();
    let sheet = || ElementHandle::find_by_accessible_label(&ui, "PLAYING FROM").map(|e| rect(&e).1).next();
    let lyrics = find(&ui, "Lyrics");
    let bar = || rect(&lyrics).1;
    let before = bar();
    ui.window().set_size(slint::LogicalSize::new(1280.0, 1080.0));
    mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(bar(), before + 260.0);
    assert!(sheet().is_none_or(|y| y >= 1080.0), "{:?}", sheet());
    ui.global::<State>().set_np_expanded(true);
    settle();
    assert!(sheet().is_some_and(|y| y < 100.0), "open, it's all there: {:?}", sheet());
    ui.global::<State>().set_np_expanded(false);
    settle();
    assert!(sheet().is_none_or(|y| y >= 1080.0), "{:?}", sheet());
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

/// The snow and the bass visualizer each had a clock: together they drew the window up to
/// 120 times a second on a fast screen.
#[test]
fn the_snow_moves_with_the_bass_lights_steps() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    let moves = |ms: u64| {
        let (mut last, mut n) = (s.get_winter_t(), 0);
        for _ in 0..ms {
            mock_elapsed_time(Duration::from_millis(1));
            if s.get_winter_t() != last {
                (last, n) = (s.get_winter_t(), n + 1);
            }
        }
        n
    };
    assert!(moves(160) >= 9, "on its own clock");
    s.set_viz_running(true);
    mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(moves(160), 0, "only with the visualizer's steps");
    s.set_viz_step(1);
    assert_eq!(moves(5), 1);
    s.set_viz_running(false);
    assert!(moves(160) >= 9);
    s.set_np_expanded(true);
    settle();
    assert_eq!(moves(160), 0, "nothing falls beneath the full player");
}

/// On a phone the last buttons of a local playlist were outside the screen: what isn't Play or
/// Shuffle is behind one button now, in a sheet that shows all of it.
#[test]
fn a_local_playlists_sheet_fits_a_narrow_phone() {
    let (ui, log) = app();
    ui.window().set_size(slint::LogicalSize::new(360.0, 640.0));
    let s = ui.global::<State>();
    let asked = log.clone();
    s.on_detail_menu(move || asked.borrow_mut().push("detail-menu".into()));
    s.set_touch(true);
    s.set_page("detail".into());
    s.set_d_kind("Local playlist".into());
    s.set_d_title("Evening drive".into());
    s.set_d_can_shuffle(true);
    s.set_d_can_download(true);
    settle();
    assert!(ElementHandle::find_by_accessible_label(&ui, "Play").find(visible).is_none(), "nothing in it to play");
    s.set_d_rows(ModelRc::new(VecModel::from(vec![row("detail", 0, "A")])));
    settle();
    let button = |label: &str| ElementHandle::find_by_accessible_label(&ui, label).find(visible).unwrap_or_else(|| panic!("no {label}"));
    let inside = |label: &str| {
        let (x, y, w, h) = rect(&button(label));
        assert!(x >= 0.0 && x + w <= 360.0 && y >= 0.0 && y + h <= 640.0, "{label}: {x} + {w}, {y} + {h}");
    };
    for l in ["Play", "Shuffle", "Download every song of this list", "More", "Back"] {
        inside(l);
    }
    let (x, y) = center(&button("More"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["detail-menu"]);
    let e = ["Find in this list", "Sort…", "Rename…", "Save as a playlist file", "Delete…"];
    s.set_menu_title("Evening drive".into());
    s.set_menu_entries(ModelRc::new(VecModel::from(e.map(|l| MenuEntry { id: l.into(), label: l.into(), ..Default::default() }).to_vec())));
    s.set_menu_open(true);
    settle();
    for l in e {
        inside(l);
    }
    let (x, y) = center(&button("Delete…"));
    click(&ui, x, y, 60);
    settle();
    assert_eq!(taken(&log), ["menu-pick Delete…"]);
    assert!(!s.get_menu_open(), "a pick closes the sheet");
    // A tap beside a sheet closes it, and does nothing else.
    s.set_menu_open(true);
    settle();
    click(&ui, 180.0, 60.0, 60);
    settle();
    assert!(!s.get_menu_open());
    assert!(taken(&log).is_empty());
}

#[test]
fn a_queued_song_is_dragged_to_another_place_by_its_grip() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    let titles = ["One", "Two", "Three", "Four"];
    let rows = || ModelRc::new(VecModel::from(titles.iter().enumerate().map(|(i, t)| row("queue", i as i32, t)).collect::<Vec<_>>()));
    s.set_queue_rows(rows());
    s.set_np_panel("queue".into());
    s.set_np_expanded(true);
    settle();
    assert!(ElementHandle::find_by_accessible_label(&ui, "Move One").next().is_none(), "Spotify's queue isn't Liquify's to change");
    s.set_queue_can_move(true);
    for touch in [false, true] {
        s.set_touch(touch);
        settle();
        let grip = |t: &str| center(&ElementHandle::find_by_accessible_label(&ui, &format!("Move {t}")).next().expect("a grip"));
        let (x, y) = grip("One");
        drag(&ui, x, y, x, y + 2.0 * 56.0 + 10.0);
        assert_eq!(taken(&log), ["queue-move 0 2"]);
        let (x, y) = grip("Four");
        drag(&ui, x, y, x - 90.0, y - 900.0);
        assert_eq!(taken(&log), ["queue-move 3 0"], "past the list's end it's the first");
        drag(&ui, x, y, x, y - 20.0);
        assert!(taken(&log).is_empty(), "back where it was");
        // The queue moved on in the meantime: nothing is moved.
        pointer(&ui, x, y, |position| WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y - 112.0) });
        s.set_queue_rows(rows());
        mock_elapsed_time(Duration::from_millis(16));
        pointer(&ui, x, y - 112.0, |position| WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        assert!(taken(&log).is_empty());
    }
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

fn library_tab(ui: &AppWindow, label: &str) -> (f32, f32) {
    let tab = ElementHandle::find_by_accessible_label(ui, label).find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab));
    center(&tab.unwrap_or_else(|| panic!("{label} tab")))
}

#[test]
fn tabs_follow_a_hold_and_drag_and_pick_where_it_is_let_go() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("library".into());
    s.set_library_tab("playlists".into());
    settle();
    let (px, py) = library_tab(&ui, "Playlists");
    let (ax, _) = library_tab(&ui, "Albums");
    drag(&ui, px, py, ax, py);
    assert_eq!(taken(&log), ["library-tab albums"], "picked once, where the drag ended");
}

#[test]
fn a_tab_drag_back_to_the_current_tab_picks_nothing() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("library".into());
    s.set_library_tab("playlists".into());
    settle();
    let (px, py) = library_tab(&ui, "Playlists");
    let (ax, _) = library_tab(&ui, "Albums");
    pointer(&ui, px, py, |position| WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    for x in [px + (ax - px) / 2.0, ax, px + (ax - px) / 2.0, px] {
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, py) });
        mock_elapsed_time(Duration::from_millis(16));
    }
    pointer(&ui, px, py, |position| WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(16));
    assert!(taken(&log).is_empty(), "let go on the current tab: nothing changes");
}

/// Settings → Desktop, scrolled until the control labelled `label` is in the window (the
/// themes come first, and what's scrolled out of a page isn't there to be found).
fn scroll_desktop_settings_to(ui: &AppWindow, label: &str) {
    let s = ui.global::<State>();
    s.set_page("settings".into());
    s.set_settings_section("desktop".into());
    settle();
    let position = LogicalPosition::new(700.0, 400.0);
    for _ in 0..40 {
        if ElementHandle::find_by_accessible_label(ui, label).any(|e| visible(&e) && rect(&e).1 < 600.0) {
            return;
        }
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -100.0 });
        settle();
    }
    panic!("no {label:?} anywhere on the page");
}

/// The "Reduce transparency" switch on Settings → Desktop: (left, centre y) of its track.
fn transparency_switch(ui: &AppWindow) -> (f32, f32) {
    scroll_desktop_settings_to(ui, "Reduce transparency");
    // The switch itself (its row carries the same label and toggles on a click too).
    let sw = ElementHandle::find_by_accessible_label(ui, "Reduce transparency")
        .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Switch))
        .expect("Reduce transparency switch");
    let (x, y, w, h) = rect(&sw);
    assert_eq!(w.round(), 54.0, "the switch's track");
    (x, y + h / 2.0)
}

/// Hold the pointer down at `x0`, then slide through `xs` (16 ms apart) and let go at the
/// last one. The hold first, as a finger does: a scrolling page holds a press back for a
/// moment to see whether it starts a scroll, and moves inside that moment are not a drag.
fn hold_and_slide(ui: &AppWindow, x0: f32, y: f32, xs: &[f32]) {
    pointer(ui, x0, y, |position| WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(150));
    for &x in xs {
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
        mock_elapsed_time(Duration::from_millis(16));
    }
    let last = *xs.last().unwrap_or(&x0);
    pointer(ui, last, y, |position| WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    mock_elapsed_time(Duration::from_millis(16));
}

#[test]
fn a_switch_held_and_dragged_past_its_end_toggles() {
    let (ui, log) = app();
    let (x, y) = transparency_switch(&ui);
    // Let go beyond the track: no click can come from there, so the drag decided.
    hold_and_slide(&ui, x + 18.0, y, &[x + 28.0, x + 40.0, x + 52.0, x + 66.0, x + 74.0]);
    assert_eq!(taken(&log), ["toggle reduce-transparency true"]);
}

#[test]
fn a_switch_dragged_across_toggles_once() {
    let (ui, log) = app();
    let (x, y) = transparency_switch(&ui);
    // Let go on the switch: the click that comes with the release must not toggle again.
    hold_and_slide(&ui, x + 18.0, y, &[x + 26.0, x + 34.0, x + 42.0, x + 48.0]);
    assert_eq!(taken(&log), ["toggle reduce-transparency true"]);
}

#[test]
fn a_switch_dragged_and_brought_back_does_not_toggle() {
    let (ui, log) = app();
    let (x, y) = transparency_switch(&ui);
    hold_and_slide(&ui, x + 18.0, y, &[x + 26.0, x + 34.0, x + 42.0, x + 30.0, x + 20.0, x + 16.0]);
    assert_eq!(taken(&log), Vec::<String>::new(), "let go on the side it started: no change, and no click");
}

#[test]
fn a_switch_toggles_once_per_click() {
    let (ui, log) = app();
    scroll_desktop_settings_to(&ui, "Reduce transparency");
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
    // The whole bar is 0..100 % with the pointer on it and off it, so the marker never moves.
    let want = 50_000;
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

/// The vertical centre of the visible control labelled `label` nearest to `y`.
fn centre_near(ui: &AppWindow, label: &str, y: f32) -> f32 {
    use i_slint_backend_testing::AccessibleRole as R;
    ElementHandle::find_by_accessible_label(ui, label)
        .filter(|e| matches!(e.accessible_role(), Some(R::Button | R::Slider)))
        .filter(visible)
        .map(|e| {
            let (_, ey, _, eh) = rect(&e);
            ey + eh / 2.0
        })
        .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
        .unwrap_or_else(|| panic!("no visible control labelled {label:?}"))
}

#[test]
fn sliders_sit_on_their_buttons_line() {
    // A slider beside buttons is centred on them (seen: the full player's volume sat
    // higher than the lyrics and queue buttons next to it).
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_title("Song".into());
    settle();
    let mute = centre_near(&ui, "Mute", 0.0);
    let vol = centre_near(&ui, "Volume", mute);
    assert!((vol - mute).abs() < 1.0, "player bar: volume at {vol}, mute at {mute}");
    s.set_np_expanded(true);
    settle();
    let lyrics = centre_near(&ui, "Lyrics", 0.0);
    let vol = centre_near(&ui, "Volume", lyrics);
    assert!((vol - lyrics).abs() < 1.0, "full player: volume at {vol}, lyrics at {lyrics}");
}

#[test]
fn settings_stays_clear_of_the_account_chip_in_the_shortest_window() {
    let (ui, _log) = app();
    for (h, pinned) in [(520.0, false), (520.0, true), (820.0, true)] {
        ui.global::<State>().set_sidebar_pinned_compact(pinned);
        ui.window().set_size(slint::LogicalSize::new(1280.0, h));
        settle();
        let (_, y, _, height) = rect(&find(&ui, "Settings"));
        let chip = rect(&find(&ui, "Sign in")).1 - if pinned { 42.0 } else { 0.0 };
        assert!(y + height <= chip, "{h}: Settings ends at {} and the chip starts at {chip}", y + height);
        assert!(h < 600.0 || height == 40.0);
    }
}

#[test]
fn player_bar_has_the_heart_at_every_width() {
    // Liked Songs for the song playing, in the bar at every width (the phone's
    // mini player is the compact one), one click each.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_title("Song".into());
    s.set_np_can_like(true);
    s.set_np_places(1);
    for w in [1280.0, 900.0, 600.0] {
        ui.window().set_size(slint::LogicalSize::new(w, 820.0));
        settle();
        let (x, y) = center(&find(&ui, "Like: goes to Spotify Liked Songs"));
        click(&ui, x, y, 60);
        assert_eq!(taken(&log), ["like-current"], "window {w} px wide");
    }
    // Liked: it says so, and the other way.
    s.set_np_liked(true);
    settle();
    find(&ui, "In Spotify Liked Songs. Press to remove");
}

/// Every heart says where a like goes before the press and where it is after, a file's too,
/// and one still on its way never says it has arrived.
#[test]
fn a_rows_heart_says_where_its_like_goes_and_a_press_only_likes() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    let rows = [
        UiRow { local: false, places: 1, ..row("detail", 0, "Spot") },
        UiRow { local: false, youtube: true, places: 2, ..row("detail", 1, "Tube") },
        UiRow { places: 4, ..row("detail", 2, "File") },
        UiRow { local: false, places: 5, liked: true, ..row("detail", 3, "Both") },
        UiRow { local: false, places: 1, liked: true, waiting: true, ..row("detail", 4, "Sent") },
    ];
    s.set_d_rows(ModelRc::new(VecModel::from(rows.to_vec())));
    s.set_page("detail".into());
    settle();
    let names = [
        "Spot. Like: goes to Spotify Liked Songs",
        "Tube. Like: goes to YouTube Music likes",
        "File. Like: stays on this device",
        "Both. In Spotify Liked Songs and this device's likes. Press to choose which to remove",
        "Sent. On its way to Spotify Liked Songs",
    ];
    for (i, name) in names.iter().enumerate() {
        let (x, y) = center(&find(&ui, name));
        click(&ui, x, y, 60);
        assert_eq!(taken(&log), [format!("like detail {i}")], "{name}");
    }
}

/// Resting on a heart shows its tooltip; holding it opens its card and is no press.
#[test]
fn a_heart_held_opens_its_card_and_one_rested_on_shows_where_it_goes() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_title("Song".into());
    s.set_np_can_like(true);
    s.set_np_places(1);
    settle();
    let h = ui.global::<Hearts>();
    let (x, y) = center(&find(&ui, "Like: goes to Spotify Liked Songs"));
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    mock_elapsed_time(Duration::from_millis(100));
    assert!(h.get_hot() && !h.get_tip_shown());
    mock_elapsed_time(Duration::from_millis(400));
    assert!(h.get_tip_shown());
    assert_eq!(h.get_tip(), "Like: goes to Spotify Liked Songs");
    // Liked meanwhile: it says so at once.
    s.set_np_liked(true);
    mock_elapsed_time(Duration::from_millis(32));
    assert_eq!(h.get_tip(), "In Spotify Liked Songs. Press to remove");
    click(&ui, x, y, 700);
    assert_eq!(taken(&log), ["heart-card  0"]);
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["like-current"], "the press after it is one again");
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(600.0, 300.0) });
    mock_elapsed_time(Duration::from_millis(32));
    assert!(!h.get_hot() && !h.get_tip_shown());
}

/// The card's switches: one for each place, and none that does nothing.
#[test]
fn a_hearts_card_switches_each_place_by_itself() {
    let (ui, log) = app();
    let h = ui.global::<Hearts>();
    let place = |place, name: &str, on, can| HeartPlace { place, name: name.into(), note: "".into(), on, can, busy: false };
    h.set_card_places(ModelRc::new(VecModel::from(vec![place(1, "Spotify Liked Songs", true, true), place(2, "YouTube Music likes", false, false), place(4, "This device", false, true)])));
    h.set_card_x(300.0);
    h.set_card_y(200.0);
    h.set_card_open(true);
    settle();
    for (name, wants) in [("Spotify Liked Songs", vec!["heart-place 1"]), ("YouTube Music likes", vec![]), ("This device", vec!["heart-place 4"])] {
        let (x, y) = center(&find(&ui, name));
        click(&ui, x, y, 60);
        assert_eq!(taken(&log), wants, "{name}");
    }
}

/// The games fit a phone and a wide window, and each answer is one press.
#[test]
fn first_notes_and_the_cover_puzzle_take_presses_at_every_width() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    let g = ui.global::<Games>();
    let seen: Log = Rc::default();
    let (a, b) = (seen.clone(), seen.clone());
    g.on_tune_pick(move |i| a.borrow_mut().push(format!("pick {i}")));
    g.on_puzzle_slide(move |i| b.borrow_mut().push(format!("slide {i}")));
    g.set_rounds(8);
    let option = |n: i32, state| GameOption { title: format!("Song {n}").into(), artist: "Band".into(), state };
    s.set_page("games".into());
    for w in [1280.0, 400.0, 360.0] {
        ui.window().set_size(slint::LogicalSize::new(w, 820.0));
        g.set_stage("listen".into());
        g.set_options(ModelRc::new(VecModel::from((0..4).map(|n| option(n, 0)).collect::<Vec<_>>())));
        settle();
        // (The sidebar has slid away.)
        settle();
        for i in 0..2 {
            let e = find(&ui, &format!("Song {i}, Band"));
            let (x, _, bw, _) = rect(&e);
            assert!(x >= 0.0 && x + bw <= w);
            let (x, y) = center(&e);
            click(&ui, x, y, 60);
            assert_eq!(taken(&seen), [format!("pick {i}")], "window {w}");
        }
        // Answered: they're no longer to press.
        g.set_options(ModelRc::new(VecModel::from((0..4).map(|n| option(n, if n == 2 { 1 } else { 3 })).collect::<Vec<_>>())));
        g.set_stage("answer".into());
        settle();
        let (x, y) = center(&find(&ui, "Song 0, Band"));
        click(&ui, x, y, 60);
        assert!(taken(&seen).is_empty());
        // The puzzle: the square that is at place 1 says so, wherever it belongs.
        g.set_tiles(ModelRc::new(VecModel::from(vec![1, 0, 2, 3, 4, 5, 6, 7, 8])));
        g.set_stage("puzzle".into());
        settle();
        let (x, y) = center(&find(&ui, "Square 1"));
        click(&ui, x, y, 60);
        assert_eq!(taken(&seen), ["slide 1"], "window {w}");
        g.set_stage("".into());
        settle();
    }
}

/// The sort button is beside the filter at every width, and says when a list isn't in its order.
#[test]
fn lists_offer_their_order_beside_the_filter() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    let seen: Log = Rc::default();
    let p = seen.clone();
    s.on_sort_menu(move |_, _| p.borrow_mut().push("sort".into()));
    s.set_d_rows(ModelRc::new(VecModel::from((0..12).map(|i| row("detail", i, "A")).collect::<Vec<_>>())));
    s.set_page("detail".into());
    for w in [1280.0, 400.0, 360.0] {
        ui.window().set_size(slint::LogicalSize::new(w, 820.0));
        settle();
        settle();
        for (sorted, label) in [(false, "Sort"), (true, "Sort (not in list order)")] {
            s.set_sorted(sorted);
            settle();
            let e = find(&ui, label);
            let (x, _, bw, _) = rect(&e);
            assert!(x >= 0.0 && x + bw <= w, "at {w}");
            let (x, y) = center(&e);
            click(&ui, x, y, 60);
            assert_eq!(taken(&seen), ["sort"], "window {w}");
        }
    }
}

/// Liked Songs' tabs, at a phone's width too: each inside the window, one press each.
#[test]
fn liked_songs_tabs_fit_every_width() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    let picked: Log = Rc::default();
    let p = picked.clone();
    let weak = ui.as_weak();
    s.on_set_liked_tab(move |t| {
        p.borrow_mut().push(t.to_string());
        weak.unwrap().global::<State>().set_d_liked(t);
    });
    s.set_d_liked("all".into());
    s.set_d_rows(ModelRc::new(VecModel::from(vec![row("detail", 0, "A")])));
    s.set_page("detail".into());
    for w in [1280.0, 700.0, 400.0, 360.0] {
        ui.window().set_size(slint::LogicalSize::new(w, 820.0));
        settle();
        for (label, name) in [("Spotify", "spotify"), (if s.get_width_class() == 0 { "YouTube" } else { "YouTube Music" }, "youtube"), (if s.get_width_class() == 0 { "Device" } else { "This device" }, "device")] {
            let e = find(&ui, label);
            let (x, _, tw, _) = rect(&e);
            assert!(x >= 0.0 && x + tw <= w, "{label} at {w}");
            let (x, y) = center(&e);
            click(&ui, x, y, 60);
            assert_eq!(taken(&picked), [name], "window {w}");
        }
    }
}

#[test]
fn the_player_bar_keeps_its_buttons_inside_at_every_width() {
    // The mini player button went out of the window as it got narrower (seen 2026-12-20).
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_title("Song".into());
    s.set_np_can_like(true);
    s.set_np_places(1);
    let three = || (0..3).map(|i| crate::ui::slint_ui::JamPerson { name: "A".into(), tint: i, ..Default::default() }).collect::<Vec<_>>();
    ui.global::<crate::ui::slint_ui::Jam>().set_people(ModelRc::new(VecModel::from(three())));
    for (jam, w) in [("", 780..=1400), ("on", 780..=1400)].into_iter().flat_map(|(j, r)| r.step_by(20).map(move |w| (j, w))) {
        ui.global::<crate::ui::slint_ui::Jam>().set_stage(jam.into());
        let w = w as f32;
        ui.window().set_size(slint::LogicalSize::new(w, 820.0));
        settle();
        use i_slint_backend_testing::AccessibleRole as R;
        for e in ElementHandle::find_by_accessible_label(&ui, "Mini player").filter(|e| e.accessible_role() == Some(R::Button)).filter(visible) {
            let (x, _, bw, _) = rect(&e);
            assert!(x + bw <= w - 20.0, "window {w}: the mini player button ends at {}", x + bw);
        }
        let (hx, _, hw, _) = rect(&find(&ui, "Like: goes to Spotify Liked Songs"));
        let (nx, _, nw, _) = rect(&find(&ui, "Next"));
        assert!(nx + nw < hx, "window {w}: the transport ({}) reaches the heart ({hx})", nx + nw);
        let _ = hw;
    }
}

#[test]
fn the_greeting_is_whole_beside_the_person_on_a_phone() {
    // "Happy holidays" was cut off by the buttons beside it (seen 2026-12-22).
    let (ui, _log) = app();
    let s = ui.global::<State>();
    s.set_touch(true);
    s.set_page("home".into());
    s.set_greeting("Happy New Year's Eve".into());
    for w in [360.0, 422.0] {
        ui.window().set_size(slint::LogicalSize::new(w, 944.0));
        settle();
        let (gx, _, gw, _) = rect(&ElementHandle::find_by_accessible_label(&ui, "Happy New Year's Eve").next().expect("the greeting"));
        let (px, _, pw, _) = rect(&find(&ui, "You: Settings, Wrapped, Jam and more"));
        assert!(gw > w * 0.74, "screen {w}: the greeting has {gw}");
        assert!(gx + gw <= px && px + pw <= w, "screen {w}: the greeting ends at {}, the person is at {px} + {pw}", gx + gw);
    }
}

#[test]
fn hover_controls_take_no_clicks_while_hidden() {
    // A row's ⋯ button is hidden until the row is hovered. Hidden, it must
    // not exist for input; shown, one click on it opens the row's menu. Its
    // Liked Songs heart is always there (no hover needed) and takes one click.
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_page("local".into());
    s.set_local_tab("tracks".into());
    let mut r = row("grid-rows", 0, "Only");
    r.local = false;
    r.places = 1;
    s.set_grid_rows(ModelRc::new(VecModel::from(vec![r])));
    settle();
    let (hx, hy) = center(&find(&ui, "Only. Like: goes to Spotify Liked Songs"));
    click(&ui, hx, hy, 60);
    assert_eq!(taken(&log), ["like grid-rows 0"]);
    let (x, y) = center(&find(&ui, "Only"));
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    settle();
    let (mx, my) = center(&find(&ui, "More for Only"));
    // Away: the ⋯ button fades out and leaves the input tree.
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(5.0, 5.0) });
    settle();
    assert!(ElementHandle::find_by_accessible_label(&ui, "More for Only").all(|e| !visible(&e)));
    // Hovered again, it takes exactly one click.
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(mx, my) });
    settle();
    click(&ui, mx, my, 60);
    assert_eq!(taken(&log), ["row-menu grid-rows 0"]);
}

#[test]
fn about_opens_the_authors_instagram() {
    let (ui, _) = app();
    let s = ui.global::<State>();
    let opened = Rc::new(std::cell::Cell::new(0));
    let o = opened.clone();
    s.on_open_instagram(move || o.set(o.get() + 1));
    s.set_page("settings".into());
    s.set_settings_section("about".into());
    settle();
    let (x, y) = center(&find(&ui, "Instagram"));
    click(&ui, x, y, 60);
    assert_eq!(opened.get(), 1);
}

#[test]
fn ctrl_f_types_into_the_open_lists_own_field() {
    let (ui, _log) = app();
    let s = ui.global::<State>();
    let asked = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let a = asked.clone();
    s.on_find_in_list(move |q| *a.borrow_mut() = q.to_string());
    s.set_page("local".into());
    s.set_local_tab("tracks".into());
    let rows = |n: i32| ModelRc::new(VecModel::from((0..n).map(|i| row("grid-rows", i, &format!("Song {i}"))).collect::<Vec<_>>()));
    s.set_grid_rows(rows(3));
    settle();
    assert!(!s.get_find_can(), "a list this short needs no field");
    s.set_grid_rows(rows(30));
    settle();
    s.set_find_wanted(true);
    settle();
    assert!(!s.get_find_wanted(), "the field took the keyboard");
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: "7".into() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: "7".into() });
    settle();
    assert_eq!((s.get_find().as_str(), asked.borrow().as_str()), ("7", "7"));
    s.set_grid_rows(rows(0));
    settle();
    assert!(s.get_find_can(), "nothing found: the field stays, to change the words");
}

#[test]
fn a_menu_taller_than_the_window_scrolls_to_its_last_entry() {
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_menu_entries(ModelRc::new(VecModel::from((0..40).map(|i| entry(&format!("pl:{i}"), &format!("Playlist {i}"))).collect::<Vec<_>>())));
    s.set_menu_x(600.0);
    s.set_menu_y(100.0);
    s.set_menu_max_h(400.0);
    s.set_menu_open(true);
    settle();
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(700.0, 300.0) });
    for _ in 0..30 {
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position: LogicalPosition::new(700.0, 300.0), delta_x: 0.0, delta_y: -100.0 });
        mock_elapsed_time(Duration::from_millis(16));
    }
    settle();
    click(&ui, 700.0, 475.0, 60);
    assert_eq!(taken(&log), ["menu-pick pl:39"]);
}

/// Every theme's words can be read on everything they're written on (WCAG AA, 4.5:1), its id
/// is its own, and it can be put on.
#[test]
fn every_theme_is_readable() {
    use super::slint_ui::{Looks, Skin};
    use slint::{Color, Model};
    fn over(c: Color, below: [f32; 3]) -> [f32; 3] {
        let a = c.alpha() as f32 / 255.0;
        let c = [c.red(), c.green(), c.blue()];
        std::array::from_fn(|i| c[i] as f32 / 255.0 * a + below[i] * (1.0 - a))
    }
    fn light(c: [f32; 3]) -> f32 {
        let l = c.map(|v| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) });
        0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    }
    let (ui, _) = app();
    let looks: Vec<_> = ui.global::<Looks>().get_all().iter().collect();
    let ids: std::collections::HashSet<_> = looks.iter().map(|l| l.id.to_string()).collect();
    assert_eq!(ids.len(), looks.len());
    let mut bad = vec![];
    for (n, look) in looks.iter().enumerate().skip(1) {
        for (name, only, t) in [("dark", 1, &look.dark), ("light", 2, &look.light)] {
            if look.appearance != 0 && look.appearance != only {
                continue;
            }
            let base = over(t.base, [0.5; 3]);
            let page = over(t.page, base);
            // (Rolling Hills' sidebar is only a backdrop: its words are in boxes, app.slint's Sidebar.)
            let side = if look.id == "rolling-hills" { &t.panel } else { &t.side };
            let mut check = |what: &str, ink: Color, on: [f32; 3]| {
                let (a, b) = (light(over(ink, on)), light(on));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                if ratio < 4.5 {
                    bad.push(format!("{} {name}: {what} {ratio:.1}", look.id));
                }
            };
            for (place, plate, below) in [("sidebar", side, base), ("panel", &t.panel, page), ("bar", &t.bar, base), ("deck", &t.deck, page), ("menu", &t.fly, page), ("card", &t.card, page)] {
                for (end, c) in [("top", plate.top), ("bottom", plate.bottom)] {
                    let on = over(c, below);
                    check(&format!("text on {place} {end}"), t.text, on);
                    check(&format!("text-2 on {place} {end}"), t.text_2, on);
                    check(&format!("text-3 on {place} {end}"), t.text_3, on);
                }
            }
            for (what, ink) in [("text", t.text), ("text-2", t.text_2), ("text-3", t.text_3), ("accent", t.accent), ("danger", t.danger)] {
                check(&format!("{what} on page"), ink, page);
            }
            check("selected row", t.row_ink, over(t.row_on, page));
            check("on accent", t.on_accent, over(t.accent, page));
        }
        ui.global::<Skin>().set_index(n as i32);
        settle();
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// An artist's page: five songs and "Show more", then the albums, on the PC and a phone. (All
/// of a hundred songs stood before the first album.)
#[test]
fn an_artists_albums_come_after_five_songs() {
    for (phone, w, h) in [(false, 1280.0, 1000.0), (true, 412.0, 1500.0)] {
        let (ui, _log) = app();
        ui.window().set_size(slint::LogicalSize::new(w, h));
        let s = ui.global::<State>();
        s.set_touch(phone);
        s.set_page("detail".into());
        s.set_d_kind("Artist".into());
        s.set_d_title("Someone".into());
        s.set_d_rows_title("Popular".into());
        s.set_d_cards_title("Discography".into());
        s.set_d_rows(ModelRc::new(VecModel::from((0..40).map(|i| row("detail", i, &format!("Song {i}"))).collect::<Vec<_>>())));
        s.set_d_cards(ModelRc::new(VecModel::from(vec![crate::ui::slint_ui::Card { list: "detail-cards".into(), title: "An album".into(), ..Default::default() }])));
        settle();
        // (`visible` knows a window of 820 only.)
        let at = |label: &str| ElementHandle::find_by_accessible_label(&ui, label).filter(|e| e.computed_opacity() > 0.01).map(|e| rect(&e)).find(|(_, y, w, eh)| *w > 0.0 && *eh > 0.0 && *y < h);
        let there = |label: &str| at(label).is_some();
        let songs = || (0..40).filter(|i| there(&format!("Song {i}"))).count();
        assert_eq!(songs(), 5, "phone {phone}");
        let (x, more, width, height) = at("Show more").unwrap();
        assert!(x >= 0.0 && x + width <= w, "phone {phone}: {x} + {width}");
        let (_, album, ..) = at("An album").unwrap_or_else(|| panic!("phone {phone}: no album in sight"));
        assert!(more < album, "phone {phone}: {more}, {album}");
        click(&ui, x + width / 2.0, more + height / 2.0, 60);
        settle();
        assert!(songs() > 5 && !there("Show more"), "phone {phone}");
    }
}

/// What Shuffle plays is chosen beside it, wherever that's possible, in a window of any width.
#[test]
fn shuffles_choice_stands_beside_it() {
    for (phone, w) in [(false, 1280.0), (false, 700.0), (true, 360.0)] {
        let (ui, log) = app();
        ui.window().set_size(slint::LogicalSize::new(w, 800.0));
        let s = ui.global::<State>();
        let (all, pick) = (log.clone(), log.clone());
        s.on_detail_shuffle(move || all.borrow_mut().push("shuffle".into()));
        s.on_pick_detail_shuffle(move |_, _| pick.borrow_mut().push("choose".into()));
        s.set_touch(phone);
        s.set_page("detail".into());
        s.set_d_kind("Playlist".into());
        s.set_d_title("Evening drive".into());
        s.set_d_rows(ModelRc::new(VecModel::from(vec![row("detail", 0, "A")])));
        settle();
        assert!(ElementHandle::find_by_accessible_label(&ui, "Choose what Shuffle plays").find(visible).is_none(), "nothing to choose");
        s.set_d_mixes(true);
        s.set_d_mix_name("Smart shuffle".into());
        s.set_d_mix_label("Spotify + YouTube mix".into());
        settle();
        for (label, does) in [(if phone { "Shuffle" } else { "Smart shuffle" }, "shuffle"), ("Choose what Shuffle plays", "choose")] {
            let (x, _, width, _) = rect(&find(&ui, label));
            assert!(x >= 0.0 && x + width <= w, "{label} at {w}: {x} + {width}");
            let (x, y) = center(&find(&ui, label));
            click(&ui, x, y, 60);
            settle();
            assert_eq!(taken(&log), [does], "{label} at {w}");
        }
    }
}

/// A Jam that's on, its panel open: who's here, one song playing and `next` after it.
fn in_a_jam(ui: &AppWindow, host: bool, next: i32) -> crate::ui::slint_ui::Jam<'_> {
    use crate::ui::slint_ui::JamPerson;
    let j = ui.global::<crate::ui::slint_ui::Jam>();
    let who = |name: &str, host, me| JamPerson { id: name.into(), name: name.into(), letter: name[..1].into(), host, me, listening: true, ..Default::default() };
    j.set_people(ModelRc::new(VecModel::from(vec![who("Sam", true, host), who("Alexandria the Second", false, !host)])));
    j.set_rows(ModelRc::new(VecModel::from((0..=next).map(|i| row("jam", i, &format!("Song {i}"))).collect::<Vec<_>>())));
    j.set_by(ModelRc::new(VecModel::from((0..=next).map(|i| if i % 2 == 0 { who("Sam", true, host) } else { JamPerson::default() }).collect::<Vec<_>>())));
    (j.set_host(host), j.set_stage("on".into()), j.set_name("Sam's Jam".into()), j.set_status("In time with Sam".into()));
    ui.global::<State>().set_in_jam(true);
    j.invoke_show();
    j
}

#[test]
fn add_songs_searches_in_the_jams_panel_whatever_page_is_open() {
    // It only went to Search: on that page already, a press did nothing (seen 2026-12-29).
    let (ui, log) = app();
    let j = in_a_jam(&ui, false, 3);
    let said: Log = Rc::default();
    let (a, b) = (said.clone(), said.clone());
    j.on_search(move |q| a.borrow_mut().push(format!("search {q}")));
    j.on_add(move |i| b.borrow_mut().push(format!("add {i}")));
    for page in ["home", "search"] {
        ui.global::<State>().set_page(page.into());
        j.set_view("".into());
        settle();
        let (x, y) = center(&find(&ui, "Add songs"));
        click(&ui, x, y, 60);
        settle();
        assert_eq!(j.get_view(), "add", "on {page}");
        // What's typed goes there at once.
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: "a".into() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: "a".into() });
        assert_eq!(taken(&said), ["search ", "search a"], "on {page}");
    }
    j.set_found(ModelRc::new(VecModel::from(vec![row("jam:found", 0, "One"), row("jam:found", 1, "Two")])));
    let marks = Rc::new(VecModel::from(vec![0, 0]));
    j.set_marks(marks.clone().into());
    settle();
    let (x, y) = center(&find(&ui, "Add Two to the Jam"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&said), ["add 1"]);
    // In already: another press doesn't add it twice.
    slint::Model::set_row_data(&*marks, 1, 2);
    settle();
    let (x, y) = center(&find(&ui, "Two, added"));
    click(&ui, x, y, 60);
    assert!(taken(&said).is_empty());
    assert!(taken(&log).is_empty(), "and the page stays as it is");
}

#[test]
fn keys_work_after_the_field_that_had_the_focus_is_gone() {
    // A phone's Back after "Add songs" went nowhere: the field was gone, its focus with it.
    let (ui, log) = app();
    let keys = log.clone();
    ui.global::<State>().on_key(move |t, _, _, _| {
        keys.borrow_mut().push(format!("key {t}"));
        true
    });
    let press = |t: &str| {
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: t.into() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: t.into() });
    };
    let j = in_a_jam(&ui, false, 3);
    j.set_view("add".into());
    settle();
    press("a");
    assert!(taken(&log).is_empty(), "typed into the field");
    j.set_view("".into());
    settle();
    press("b");
    assert_eq!(taken(&log), ["key b"], "the panel's first page");
    j.set_open(false);
    settle();
    press("c");
    assert_eq!(taken(&log), ["key c"]);
}

#[test]
fn a_menu_beside_the_jams_panel_lies_over_it() {
    // A row's menu opened beneath the panel: "Add to queue" couldn't be pressed (seen 2026-12-29).
    let (ui, log) = app();
    in_a_jam(&ui, false, 3);
    let s = ui.global::<State>();
    s.set_menu_entries(ModelRc::new(VecModel::from(vec![entry("queue", "Add to Jam")])));
    s.set_menu_x(950.0);
    s.set_menu_y(300.0);
    s.set_menu_open(true);
    settle();
    let (x, y) = center(&find(&ui, "Add to Jam"));
    click(&ui, x, y, 60);
    assert_eq!(taken(&log), ["menu-pick queue"]);
}

#[test]
fn a_jams_buttons_are_in_sight_at_every_size() {
    let (ui, _log) = app();
    for (phone, sizes) in [(false, vec![(780.0, 560.0), (900.0, 640.0), (1280.0, 820.0), (2200.0, 1200.0)]), (true, vec![(360.0, 640.0), (422.0, 944.0)])] {
        ui.global::<State>().set_touch(phone);
        for (w, h) in sizes {
            ui.window().set_size(slint::LogicalSize::new(w, h));
            for host in [true, false] {
                let j = in_a_jam(&ui, host, 20);
                settle();
                for label in ["Add songs", if host { "End" } else { "Leave" }, "Invite friends", "Close"] {
                    let e = ElementHandle::find_by_accessible_label(&ui, label).filter(|e| e.computed_opacity() > 0.01 && rect(e).3 > 0.0).last().unwrap_or_else(|| panic!("{w}x{h}: no {label}")); // (`visible` knows a window of 820 only.)
                    let (x, y, bw, bh) = rect(&e);
                    assert!(x >= 0.0 && x + bw <= w && y >= 0.0 && y + bh <= h, "{w}x{h}, host {host}: {label} is at {x} {y}, {bw} x {bh}");
                }
                j.set_open(false);
            }
        }
    }
}

#[test]
fn ending_a_jam_with_others_in_it_is_asked_once_more() {
    let (ui, _log) = app();
    let j = in_a_jam(&ui, true, 1);
    let left = Rc::new(std::cell::Cell::new(0));
    let n = left.clone();
    j.on_leave(move || n.set(n.get() + 1));
    settle();
    let (x, y) = center(&find(&ui, "End"));
    click(&ui, x, y, 60);
    assert_eq!(left.get(), 0);
    mock_elapsed_time(Duration::from_millis(500));
    let (x, y) = center(&find(&ui, "End for everyone"));
    click(&ui, x, y, 60);
    assert_eq!(left.get(), 1);
}

/// Every layout of the mini player: its buttons are all inside the glass, none over another,
/// and play plays.
#[test]
fn every_mini_player_layout_keeps_its_buttons_inside() {
    use i_slint_backend_testing::AccessibleRole as R;
    use slint::Model;
    let (ui, log) = app();
    let s = ui.global::<State>();
    s.set_np_active(true);
    s.set_np_playing(false);
    s.set_np_title("A song with a name that goes on for longer than most".into());
    s.set_np_artist("Somebody, Somebody Else and the Others".into());
    s.set_np_can_like(true);
    s.set_np_places(1);
    s.set_np_duration_ms(215_000);
    s.set_mini_size(true);
    s.set_mini_mode(true);
    let minis = ui.global::<super::slint_ui::Minis>();
    let all: Vec<_> = minis.get_all().iter().collect();
    assert!(all.len() >= 10);
    let mut ids: Vec<_> = all.iter().map(|l| l.id.to_string()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), all.len(), "two layouts with one id");
    let inset = if cfg!(windows) { 0.0 } else { 10.0 };
    for (i, l) in all.iter().enumerate() {
        let (w, h) = (l.w + 2.0 * inset, l.h + 2.0 * inset);
        s.set_mini_w(w);
        s.set_mini_h(h);
        ui.window().set_size(slint::LogicalSize::new(w, h));
        minis.set_index(i as i32);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(w / 2.0, h / 2.0) });
        settle();
        let seen = |label: &str| -> Vec<(f32, f32, f32, f32)> {
            ElementHandle::find_by_accessible_label(&ui, label)
                .filter(|e| e.accessible_role() == Some(R::Button) && visible(e))
                .map(|e| rect(&e))
                .filter(|r| r.0 < w && r.1 < h)
                .collect()
        };
        let mut found: Vec<(&str, (f32, f32, f32, f32))> = vec![];
        for label in ["Play", "Previous", "Next", "Mute", "Shuffle", "Repeat", "Like: goes to Spotify Liked Songs"] {
            let at = seen(label);
            assert!(at.len() <= 1, "{}: {label} {} times", l.name, at.len());
            found.extend(at.into_iter().map(|r| (label, r)));
        }
        for (n, (label, a)) in found.iter().enumerate() {
            assert!(a.0 >= inset - 0.5 && a.1 >= inset - 0.5 && a.0 + a.2 <= w - inset + 0.5 && a.1 + a.3 <= h - inset + 0.5, "{}: {label} at {a:?} of {w}x{h}", l.name);
            for (other, b) in &found[n + 1..] {
                let apart = a.0 + a.2 <= b.0 + 0.5 || b.0 + b.2 <= a.0 + 0.5 || a.1 + a.3 <= b.1 + 0.5 || b.1 + b.3 <= a.1 + 0.5;
                assert!(apart, "{}: {label} {a:?} over {other} {b:?}", l.name);
            }
        }
        let play = found.iter().find(|(l, _)| *l == "Play").unwrap_or_else(|| panic!("{}: no play button", l.name)).1;
        taken(&log);
        click(&ui, play.0 + play.2 / 2.0, play.1 + play.3 / 2.0, 60);
        assert_eq!(taken(&log), ["toggle-play"], "{}", l.name);
        settle();
    }
}
