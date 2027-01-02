//! What the LIQUIFY_TEST_* variables make a hidden test window do (docs/TECHNICAL.md).

use super::*;

/// Screenshot and layout hooks for testing (no effect unless set):
/// LIQUIFY_TEST_PAGE=home|search|library|local|settings[:section],
/// LIQUIFY_TEST_EXPAND=1 (Now Playing), LIQUIFY_TEST_PANEL=queue|lyrics,
/// LIQUIFY_TEST_SNAPSHOT=<png> after LIQUIFY_TEST_SNAPSHOT_MS (default 3000),
/// LIQUIFY_TEST_QUIT=1 to quit after it. LIQUIFY_TEST_APPEARANCE is read by
/// apply_appearance.
pub(super) fn test_hooks(c: &mut Ctx) {
    #[cfg(not(target_os = "android"))]
    crate::record::set_epoch();
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some((w, h)) = var("LIQUIFY_TEST_SIZE").and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
    }) {
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
            on(move |c| {
                if let Some(ui) = c.ui() {
                    ui.window().set_size(slint::LogicalSize::new(w, h));
                }
            })
        });
    }
    // LIQUIFY_TEST_RESIZE=<steps>[@<start ms>]: a live window resize, one new
    // width every 8 ms (1500 → 900 → 1500 logical px), timed as one frame
    // burst by LIQUIFY_FRAME_STATS; quits after it with LIQUIFY_TEST_QUIT.
    if let Some((steps, at)) = var("LIQUIFY_TEST_RESIZE").and_then(|v| {
        let (s, a) = v.split_once('@').unwrap_or((v.as_str(), "2500"));
        Some((s.parse::<u32>().ok()?, a.parse::<u64>().ok()?))
    }) {
        slint::Timer::single_shot(std::time::Duration::from_millis(at), move || {
            let step = std::cell::Cell::new(0u32);
            let timer = slint::Timer::default();
            crate::RESIZING.store(true, std::sync::atomic::Ordering::Relaxed);
            timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(8), move || {
                let i = step.get();
                step.set(i + 1);
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    if i >= steps {
                        crate::RESIZING.store(false, std::sync::atomic::Ordering::Relaxed);
                        if std::env::var_os("LIQUIFY_TEST_QUIT").is_some() {
                            slint::Timer::single_shot(std::time::Duration::from_millis(700), || {
                                let _ = slint::quit_event_loop();
                            });
                        }
                        return;
                    }
                    let phase = (i as f32 / steps as f32 * std::f32::consts::TAU).cos();
                    let w = 1200.0 + 300.0 * phase;
                    ui.window().set_size(slint::LogicalSize::new(w.round(), 900.0 + (60.0 * phase).round()));
                });
            });
            std::mem::forget(timer);
        });
    }
    if let Some(p) = var("LIQUIFY_TEST_PAGE") {
        let (page, section) = p.split_once(':').unwrap_or((p.as_str(), ""));
        if let Some(ui) = c.ui() {
            match page {
                "settings" if !section.is_empty() => ui.global::<State>().set_settings_section(ss(section)),
                "local" if !section.is_empty() => ui.global::<State>().set_local_tab(ss(section)),
                "library" if !section.is_empty() => ui.global::<State>().set_library_tab(ss(section)),
                _ => {}
            }
        }
        let page = match page {
            "search" => Page::Search,
            "library" => Page::Library,
            "local" => Page::Local,
            "settings" => Page::Settings,
            "liked" => Page::Liked(liked::Shelf::parse(section)),
            "wrapped" => Page::Wrapped,
            "games" => Page::Games,
            "downloads" => Page::Downloads,
            _ => Page::Home,
        };
        c.navigate(page, true);
    }
    // LIQUIFY_TEST_POINTER=<x>,<y>: where the glass's light comes from.
    if let Some((x, y)) = var("LIQUIFY_TEST_POINTER").and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))
    }) && let Some(ui) = c.ui()
    {
        let s = ui.global::<State>();
        s.set_pointer_in(true);
        s.set_pointer_x(x);
        s.set_pointer_y(y);
    }
    // LIQUIFY_TEST_OPEN=localalbum:<artist>/<album> opens a local album page.
    if let Some(rest) = var("LIQUIFY_TEST_OPEN").and_then(|v| v.strip_prefix("localalbum:").map(str::to_string))
        && let Some((artist, album)) = rest.split_once('/')
    {
        c.navigate(Page::LocalAlbum(format!("{artist}\u{1f}{album}")), true);
    }
    // LIQUIFY_TEST_DRAG=<x1>,<y1>,<x2>,<y2>@<ms>[,<shot.png>]: a pointer drag
    // (press, 12 moves, release), optionally snapshotted before the release.
    if let Some((coords, rest)) = var("LIQUIFY_TEST_DRAG").and_then(|v| v.split_once('@').map(|(a, b)| (a.to_string(), b.to_string()))) {
        let c4: Vec<f32> = coords.split(',').filter_map(|x| x.parse().ok()).collect();
        let (ms, shot) = rest.split_once(',').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((rest.clone(), None));
        if c4.len() == 4
            && let Ok(ms) = ms.parse::<u64>()
        {
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || test_drag(0, c4.clone(), shot.clone()));
        }
    }
    // LIQUIFY_TEST_FX=off@<ms>,on@<ms>,reverb<n>@<ms>,bass<db>@<ms>: the Sound
    // settings' own handlers on a timeline.
    if let Some(plan) = var("LIQUIFY_TEST_FX") {
        for item in plan.split(',') {
            let Some((what, ms)) = item.split_once('@') else { continue };
            let Ok(ms) = ms.parse::<u64>() else { continue };
            let what = what.to_string();
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    let s = ui.global::<State>();
                    match what.as_str() {
                        "off" => s.invoke_set_toggle(ss("effects"), false),
                        "on" => s.invoke_set_toggle(ss("effects"), true),
                        w if w.starts_with("reverb") => s.invoke_fx_value(ss("reverb"), w[6..].parse().unwrap_or(0.0), true),
                        w if w.starts_with("bass") => s.invoke_fx_value(ss("bass"), w[4..].parse().unwrap_or(0.0), true),
                        _ => {}
                    }
                })
            });
        }
    }
    // LIQUIFY_TEST_UI=<step>@<ms>,…: the interface's own handlers on a
    // timeline, as clicks reach them. Steps: open:<playlist id>, play and
    // shuffleplay (the open list's Play / Shuffle buttons), card:<playlist
    // id> (a card's play button), shuffle and repeat (the player bar's
    // buttons), next, login and logout (the Sign in / Sign out buttons),
    // hover:<x>:<y> (the pointer moves there), page:<page>[:<tab>],
    // find:<words> (in the open list), expand:[<panel>] (the full player),
    // localalbum:<artist>/<album>, toast:<text> (a message), key:<up|esc|ctrl|a…>
    // (ctrl stays down), snap:<png> (a snapshot).
    if let Some(plan) = var("LIQUIFY_TEST_UI") {
        for item in plan.split(',') {
            let Some((what, ms)) = item.rsplit_once('@') else { continue };
            let Ok(ms) = ms.parse::<u64>() else { continue };
            let what = what.to_string();
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                log::info!("test step: {what}");
                on(move |c| {
                    let Some(ui) = c.ui() else { return };
                    let s = ui.global::<State>();
                    match what.split_once(':') {
                        Some(("open", id)) => c.navigate(Page::Playlist(id.to_string()), true),
                        // The phone's layout on a computer, and a YouTube Music account without one.
                        Some(("state", "touch")) => s.set_touch(true),
                        Some(("state", "mini")) => actions::toggle_mini(c),
                        // mini:<layout's id>
                        Some(("mini", id)) => actions::pick_mini(c, actions::mini_index(&ui, id)),
                        Some(("state", "settings-section")) => s.set_settings_list(false),
                        // The card of the heart under the pointer (after hover:), as a right click.
                        Some(("state", "heart-card")) => hearts::open_hot(&ui),
                        // (What's downloading, there and gone again.)
                        Some(("state", "downloading")) => {
                            s.set_dl_text(ss("Downloading 3 of 12"));
                            s.set_dl_progress(0.25);
                            s.set_dl_visible(!s.get_dl_visible());
                        }
                        Some(("state", "keys")) => ui.global::<slint_ui::Games>().set_keys_open(true),
                        Some(("state", "puzzle")) => ui.global::<slint_ui::Games>().invoke_puzzle_start(3),
                        Some(("state", "first-notes")) => ui.global::<slint_ui::Games>().invoke_tune_start(),
                        Some(("state", "sort")) => s.invoke_sort_menu(700.0, 330.0),
                        Some(("state", "yt-signing-in")) => {
                            s.set_signin_browser(ss("Brave"));
                            s.set_yt_stage(ss("browser"));
                        }
                        Some(("state", "yt-signed-in")) => {
                            s.set_yt_stage(ss(""));
                            s.set_yt_signed_in(true);
                            s.set_yt_name(ss("AG"));
                        }
                        // jam:start, jam:join, jam:listen:<on|off>, jam:open (joining: the code
                        // the host wrote to LIQUIFY_TEST_JAM_OUT).
                        Some(("jam", what)) => {
                            let j = ui.global::<slint_ui::Jam>();
                            match what {
                                "start" => j.invoke_start(),
                                "join" => j.invoke_join(ss(std::env::var("LIQUIFY_TEST_JAM_CODE").ok().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default())),
                                "speaker:on" | "speaker:off" => j.invoke_set_speaker(what == "speaker:on"),
                                "leave" => j.invoke_leave(),
                                "open" => j.invoke_show(),
                                "people" | "invite" | "main" | "add-view" => j.set_view(ss(match what { "main" => "", "add-view" => "add", w => w })),
                                "allow" => j.invoke_set_control(true),
                                "hide" => c.hidden_to_tray(),
                                // (Signed in from now on as someone with the picture at LIQUIFY_TEST_PIC.)
                                w if w.starts_with("me:") => {
                                    let avatar = var("LIQUIFY_TEST_PIC").map_or(Default::default(), crate::core::model::Art::Url);
                                    c.me = Some(crate::core::catalog::Me { id: String::new(), name: w[3..].into(), product: String::new(), avatar });
                                }
                                w if w.starts_with("search:") => j.invoke_search(ss(&w[7..])),
                                w if w.starts_with("pick:") => j.invoke_add(w[5..].parse().unwrap_or(0)),
                                "add" => {
                                    if let Some(t) = c.rows("search:tracks").and_then(|(r, _)| r.first().cloned()) {
                                        log::info!("jam add: {} “{}”", jam::add(c, &t), t.title);
                                    }
                                }
                                w => j.invoke_ask(ss(w)),
                            }
                        }
                        // A theme by its id, as a click in the picker (or at once: theme-now).
                        Some(("visual", n)) => {
                            let now = ui.global::<slint_ui::Visual>().get_kind();
                            visuals::turn(c, n.parse().unwrap_or(0) - now);
                        }
                        Some((how @ ("theme" | "theme-now"), id)) => {
                            let all = ui.global::<slint_ui::Looks>().get_all();
                            let i = all.iter().position(|l| l.id == id).unwrap_or(0);
                            themes::pick(c, i, 640.0, 400.0);
                            if how == "theme-now" {
                                s.set_veil_on(false);
                            }
                        }
                        Some(("appearance", v)) => s.invoke_set_appearance((v == "light") as i32),
                        // A row's menu: menu:<list>:<row>:<x>:<y>.
                        Some(("menu", at)) => {
                            let p: Vec<&str> = at.split(':').collect();
                            if let [list, row, x, y] = p[..] {
                                let row = row.parse().unwrap_or(0);
                                s.set_sel_list(ss(list));
                                s.set_sel_index(row);
                                s.invoke_row_menu(ss(list), row, x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0));
                            }
                        }
                        Some(("find", q)) => {
                            s.set_find(ss(q));
                            c.set_find(q);
                        }
                        Some(("expand", panel)) => {
                            s.set_np_panel(ss(panel));
                            s.set_np_expanded(true);
                        }
                        Some(("restore", file)) => actions::restore_backup(c, Some(file.to_string())),
                        Some(("m3u", file)) => actions::import_playlists(c, Some(vec![file.to_string()])),
                        Some(("queue-move", p)) => {
                            if let Some((a, b)) = p.split_once(':') {
                                s.invoke_queue_move(a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                            }
                        }
                        Some(("pick", id)) => s.invoke_menu_pick(ss(id.replace('=', ":"))),
                        Some(("seek", ms)) => actions::seek_to(c, ms.parse().unwrap_or(0)),
                        Some(("toggle-setting", t)) => {
                            if let Some((name, v)) = t.split_once(':') {
                                s.invoke_set_toggle(ss(name), v == "on");
                            }
                        }
                        Some(("link", uri)) => actions::sys(c, crate::system::SysCmd::OpenUri(uri.replace("%3A", ":"))),
                        Some(("card", id)) => pages::play_card(c, Card { kind: CardKind::Playlist, id: id.into(), uri: format!("spotify:playlist:{id}"), title: String::new(), subtitle: String::new(), art: Art::None }),
                        Some(("page", p)) => {
                            let (page, section) = p.split_once(':').unwrap_or((p, ""));
                            match page {
                                "settings" if !section.is_empty() => s.set_settings_section(ss(section)),
                                "local" if !section.is_empty() => s.set_local_tab(ss(section)),
                                _ => {}
                            }
                            let pg = match page {
                                "search" => Page::Search,
                                "library" => Page::Library,
                                "local" => Page::Local,
                                "settings" => Page::Settings,
                                "liked" => Page::Liked(liked::Shelf::parse(section)),
                                "wrapped" => Page::Wrapped,
                                "games" => Page::Games,
                                "downloads" => Page::Downloads,
                                _ => Page::Home,
                            };
                            c.navigate(pg, true);
                        }
                        Some(("localalbum", a)) => {
                            if let Some((artist, album)) = a.split_once('/') {
                                c.navigate(Page::LocalAlbum(format!("{artist}\u{1f}{album}")), true);
                            }
                        }
                        Some(("click", at)) | Some(("press", at)) | Some(("release", at)) | Some(("move", at)) => {
                            use slint::platform::{PointerEventButton, WindowEvent};
                            let Some((x, y)) = at.split_once(':').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))) else { return };
                            let position = slint::LogicalPosition::new(x, y);
                            let w = ui.window();
                            w.dispatch_event(WindowEvent::PointerMoved { position });
                            // (As the window's own hook does with a real one: the windows that
                            // come out of where it was pressed.)
                            s.set_pointer_in(true);
                            s.set_pointer_x(super::input::across(w, x));
                            s.set_pointer_y(y);
                            let kind = what.split(':').next().unwrap_or("");
                            if kind == "click" || kind == "press" {
                                super::input::close_beside(&ui, super::input::across(w, x), y);
                                w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                            }
                            if kind == "click" || kind == "release" {
                                w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                            }
                        }
                        Some(("drag", spec)) | Some(("path", spec)) => {
                            // x1:y1:x2:y2:ms — eased; drag presses at the start
                            // and releases at the end, path only moves.
                            let n: Vec<f32> = spec.split(':').filter_map(|v| v.parse().ok()).collect();
                            if n.len() == 5 {
                                test_pointer_path(what.starts_with("drag"), [n[0], n[1], n[2], n[3]], n[4] as u64);
                            }
                        }
                        Some(("wheel", spec)) => {
                            let n: Vec<f32> = spec.split(':').filter_map(|v| v.parse().ok()).collect();
                            if n.len() == 3 {
                                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(n[0], n[1]), delta_x: 0.0, delta_y: n[2] });
                            }
                        }
                        Some(("hover", at)) => {
                            if let Some((x, y)) = at.split_once(':').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))) {
                                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
                            }
                        }
                        Some(("toast", text)) => c.toast(text, false),
                        Some(("key", name)) => {
                            use slint::platform::{Key, WindowEvent};
                            let text: slint::SharedString = match name {
                                "up" => Key::UpArrow.into(),
                                "down" => Key::DownArrow.into(),
                                "left" => Key::LeftArrow.into(),
                                "right" => Key::RightArrow.into(),
                                "ctrl" => Key::Control.into(),
                                "esc" => Key::Escape.into(),
                                t => t.into(),
                            };
                            // (Not from in here: the key's handler needs `c` itself.)
                            let hold = name == "ctrl";
                            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                                ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                                if !hold {
                                    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
                                }
                            });
                        }
                        Some(("snap", path)) => {
                            if let Ok(shot) = ui.window().take_snapshot() {
                                let r = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).map(|img| img.save(path));
                                log::info!("test snapshot {path}: {:?}", r.map(|r| r.is_ok()));
                            }
                        }
                        _ => match what.as_str() {
                            "play" => s.invoke_detail_play(),
                            "shuffleplay" => s.invoke_detail_shuffle(),
                            "smartplay" => s.invoke_pick_detail_shuffle(400.0, 300.0),
                            "shuffles" => s.invoke_pick_shuffle(400.0, 716.0),
                            "shuffle" => s.invoke_toggle_shuffle(),
                            "touch" => s.set_touch(true),
                            "languages" => s.invoke_pick_lyrics_language(900.0, 120.0),
                            "repeat" => s.invoke_cycle_repeat(),
                            "next" => s.invoke_next(),
                            "new-playlist" => s.invoke_new_playlist(),
                            "login" => s.invoke_login(),
                            "recheck" => s.invoke_recheck_plan(),
                            "logout" => s.invoke_logout(),
                            "prev" => s.invoke_prev(),
                            // The player bar's play/pause button.
                            "toggle" => s.invoke_toggle_play(),
                            // What the window's focus or pointer does (see install_input_hook).
                            "prewarm" => {
                                let player = c.svc.player.clone();
                                c.svc.rt.spawn(async move { player.prewarm().await });
                            }
                            "expand" => s.set_np_expanded(true),
                            "collapse" => s.set_np_expanded(false),
                            // Settings → Account → Set up your phone → Show code.
                            "pair" => s.invoke_pair_phone(),
                            // The loading state of a song on its way (spinners).
                            "busy" => {
                                s.set_np_active(true);
                                s.set_np_buffering(true);
                            }
                            "export" => s.invoke_detail_export(),
                            "quit" => actions::quit(),
                            _ => {}
                        },
                    }
                })
            });
        }
    }
    // LIQUIFY_TEST_PLAYAT=<list>#<row>@<ms>[,<row>@<ms>…]: play rows of a list
    // already on screen (a double-click on the row; no navigation).
    if let Some((list, plan)) = var("LIQUIFY_TEST_PLAYAT").and_then(|v| v.split_once('#').map(|(l, p)| (l.to_string(), p.to_string()))) {
        let list: &'static str = Box::leak(list.into_boxed_str());
        for item in plan.split(',') {
            if let Some((row, ms)) = item.split_once('@')
                && let (Ok(row), Ok(ms)) = (row.parse::<usize>(), ms.parse::<u64>())
            {
                slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || on(move |c| actions::play_row(c, list, row)));
            }
        }
    }
    // LIQUIFY_TEST_SCROLL=<delay ms>,<steps>,<interval ms>,<dy px>[,<shot every n>,<dir>]:
    // wheel events at the window's centre, as a mouse wheel sends them,
    // optionally saving a snapshot every n steps (scroll artefacts).
    if let Some(spec) = var("LIQUIFY_TEST_SCROLL") {
        let p: Vec<String> = spec.split(',').map(str::to_string).collect();
        let num = |i: usize, d: f32| p.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(d);
        let (delay, steps, every, dy) = (num(0, 2500.0) as u64, num(1, 40.0) as u32, num(2, 16.0) as u64, num(3, -40.0));
        let shot_every = num(4, 0.0) as u32;
        let dir = p.get(5).cloned();
        slint::Timer::single_shot(std::time::Duration::from_millis(delay), move || test_scroll(0, steps, every, dy, shot_every, dir.clone()));
    }
    if var("LIQUIFY_TEST_EXPAND").is_some() {
        // After any navigation the other hooks make (navigating closes it).
        slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
            on(move |c| {
                let panel = std::env::var("LIQUIFY_TEST_PANEL").unwrap_or_default();
                if !panel.is_empty() {
                    actions::set_panel(c, &panel);
                } else if let Some(ui) = c.ui() {
                    ui.global::<State>().set_np_expanded(true);
                }
            })
        });
    }
    if let Some(cycles) = var("LIQUIFY_TEST_ANIMATE").and_then(|v| v.parse::<u32>().ok()) {
        animate_step(0, cycles * 7);
    }
    // LIQUIFY_TEST_NAVLOOP=<n>: Home and Local Music alternately, n times,
    // 700 ms apart, then quit (profiling page switches).
    if let Some(n) = var("LIQUIFY_TEST_NAVLOOP").and_then(|v| v.parse::<u32>().ok()) {
        fn nav(i: u32, n: u32) {
            slint::Timer::single_shot(std::time::Duration::from_millis(700), move || {
                on(move |c| {
                    if i >= n {
                        let _ = slint::quit_event_loop();
                        return;
                    }
                    c.navigate(if i % 2 == 0 { Page::Home } else { Page::Local }, true);
                    nav(i + 1, n);
                })
            });
        }
        nav(0, n);
    }
    // LIQUIFY_TEST_HIDE=<ms>: close the window to the tray then, as the
    // close button does with close-to-tray on (measuring the tray state).
    if let Some(ms) = var("LIQUIFY_TEST_HIDE").and_then(|v| v.parse::<u64>().ok()) {
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    let _ = ui.window().hide();
                    log::info!("test hide");
                }
            })
        });
    }
    // LIQUIFY_TEST_TRIM=<ms>: hand freed heap back to the OS then (measuring).
    if let Some(ms) = var("LIQUIFY_TEST_TRIM").and_then(|v| v.parse::<u64>().ok()) {
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), || {
            let r = trim_heap();
            log::info!("test trim: {r}");
        });
    }
    // LIQUIFY_TEST_AVATAR=<image file>: signed in as "Test Listener" with
    // that profile picture (the sidebar chip and Settings → Account).
    if let Some(path) = var("LIQUIFY_TEST_AVATAR") {
        on(move |c| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            if let Ok(img) = slint::Image::load_from_path(std::path::Path::new(&path)) {
                s.set_user_avatar(img);
                s.set_has_user_avatar(true);
            }
            s.set_user_name(ss("Test Listener"));
            s.set_plan(ss("Premium"));
            s.set_logged_in(true);
        });
    }
    if let Some(path) = var("LIQUIFY_TEST_SNAPSHOT") {
        let ms = var("LIQUIFY_TEST_SNAPSHOT_MS").and_then(|v| v.parse().ok()).unwrap_or(3000);
        let quit = var("LIQUIFY_TEST_QUIT").is_some();
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            on(move |c| {
                let Some(ui) = c.ui() else { return };
                match ui.window().take_snapshot() {
                    Ok(shot) => {
                        let saved = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).map(|img| img.save(&path));
                        log::info!("test snapshot {path}: {:?}", saved.map(|r| r.is_ok()));
                    }
                    Err(e) => log::warn!("test snapshot failed: {e}"),
                }
                if quit {
                    let _ = slint::quit_event_loop();
                }
            })
        });
    }
}

/// A pointer moving from one point to another over `ms` (ease in-out, one
/// step per 16 ms), pressed on the way when `press` (a drag).
pub(super) fn test_pointer_path(press: bool, p: [f32; 4], ms: u64) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let steps = (ms / 16).max(1) as u32;
    fn step(i: u32, steps: u32, press: bool, p: [f32; 4]) {
        on(move |c| {
            let Some(ui) = c.ui() else { return };
            let w = ui.window();
            let t = i as f32 / steps as f32;
            let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
            let position = slint::LogicalPosition::new(p[0] + (p[2] - p[0]) * e, p[1] + (p[3] - p[1]) * e);
            w.dispatch_event(WindowEvent::PointerMoved { position });
            if i == 0 && press {
                w.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            }
            if i >= steps {
                if press {
                    w.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                }
                return;
            }
            slint::Timer::single_shot(std::time::Duration::from_millis(16), move || step(i + 1, steps, press, p));
        });
    }
    step(0, steps, press, p);
}

pub(super) fn test_drag(step: u32, c4: Vec<f32>, shot: Option<String>) {
    use slint::platform::{PointerEventButton, WindowEvent};
    on(move |c| {
        let Some(ui) = c.ui() else { return };
        let w = ui.window();
        let t = step as f32 / 12.0;
        let pos = slint::LogicalPosition::new(c4[0] + (c4[2] - c4[0]) * t, c4[1] + (c4[3] - c4[1]) * t);
        match step {
            0 => {
                w.dispatch_event(WindowEvent::PointerMoved { position: pos });
                w.dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Left });
            }
            1..=12 => w.dispatch_event(WindowEvent::PointerMoved { position: pos }),
            _ => {
                if let Some(path) = shot.as_ref()
                    && let Ok(s) = w.take_snapshot()
                    && let Some(img) = image::RgbaImage::from_raw(s.width(), s.height(), s.as_bytes().to_vec())
                {
                    let _ = img.save(path);
                }
                w.dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Left });
                return;
            }
        }
        let shot = shot.clone();
        let c4 = c4.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(30), move || test_drag(step + 1, c4, shot));
    });
}

pub(super) fn test_scroll(step: u32, steps: u32, every: u64, dy: f32, shot_every: u32, dir: Option<String>) {
    on(move |c| {
        let Some(ui) = c.ui() else { return };
        let w = ui.window();
        let size = w.size().to_logical(w.scale_factor());
        let fy = std::env::var("LIQUIFY_TEST_SCROLL_Y").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.5);
        let pos = slint::LogicalPosition::new(size.width * 0.55, size.height * fy);
        if step == 0 {
            w.dispatch_event(slint::platform::WindowEvent::PointerMoved { position: pos });
        }
        if step >= steps {
            if std::env::var_os("LIQUIFY_TEST_QUIT").is_some() {
                slint::Timer::single_shot(std::time::Duration::from_millis(600), || {
                    let _ = slint::quit_event_loop();
                });
            }
            return;
        }
        w.dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: pos, delta_x: 0.0, delta_y: dy });
        if shot_every > 0
            && step % shot_every == 0
            && let Some(d) = dir.as_ref()
            && let Ok(shot) = w.take_snapshot()
            && let Some(img) = image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec())
        {
            let _ = img.save(format!("{d}/scroll-{step:03}.png"));
        }
        let dir = dir.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(every), move || test_scroll(step + 1, steps, every, dy, shot_every, dir));
    });
}

/// LIQUIFY_TEST_ANIMATE=<cycles>: glass-heavy transitions one after another
/// (the sidebar lens and pages, the Now Playing sheet and its panel), for
/// frame timing with LIQUIFY_FRAME_STATS=1; quits after the last.
pub(super) fn animate_step(step: u32, total: u32) {
    slint::Timer::single_shot(std::time::Duration::from_millis(1100), move || {
        on(move |c| {
            if step >= total {
                let _ = slint::quit_event_loop();
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            log::info!("animate step {step}");
            match step % 7 {
                0 => c.navigate(Page::Search, true),
                1 => c.navigate(Page::Local, true),
                2 => c.navigate(Page::Settings, true),
                3 => s.set_np_expanded(true),
                4 => s.set_np_panel(ss("queue")),
                5 => {
                    s.set_np_panel(ss(""));
                    s.set_np_expanded(false);
                }
                _ => c.navigate(Page::Home, true),
            }
            animate_step(step + 1, total);
        })
    });
}

/// LIQUIFY_TEST_PLAY: wait for the playlist's rows, then play `row`.
pub(super) fn test_play_row(list: &'static str, row: usize, tries: u32) {
    slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
        on(move |c| {
            let ready = c.rows(list).is_some_and(|(r, _)| r.len() > row);
            if ready {
                actions::play_row(c, list, row);
                // Testing: open a Now Playing panel once playback has started.
                if let Ok(panel) = std::env::var("LIQUIFY_TEST_PANEL")
                    && std::env::var_os("LIQUIFY_TEST_EXPAND").is_none()
                {
                    slint::Timer::single_shot(std::time::Duration::from_secs(15), move || on(move |c| actions::set_panel(c, &panel)));
                }
            } else if tries < 60 {
                test_play_row(list, row, tries + 1);
            }
        })
    });
}
