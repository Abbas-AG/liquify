//! Building the interface: the window, its context, and what runs as long as it does.

use super::*;

/// The window's frame on the desktop (ui/app.slint AppWindow `framed`): KWin's shadow around
/// its round corners unless it's maximized or the mini player, and with the translucent
/// window on, the blur behind it in its shape. Set when that changes, not on every resize.
#[cfg(target_os = "linux")]
pub(crate) fn frame(window: &winit::window::Window, mini: bool, translucent: bool) {
    // The window's corner radius in ui/app.slint (AppWindow frame-r).
    let radius = themes::CORNER.load(std::sync::atomic::Ordering::Relaxed) as f64;
    thread_local! {
        static LAST: std::cell::RefCell<Option<(bool, bool, f64, Option<crate::system::window_glass::Shape>)>> = const { std::cell::RefCell::new(None) };
    }
    let framed = !mini && !window.is_maximized() && window.fullscreen().is_none();
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let blur = (translucent && !mini).then(|| (0.0, 0.0, size.width, size.height, if framed { radius } else { 0.0 }));
    let now = (mini, framed, radius, blur);
    let before = LAST.with(|l| l.replace(Some(now)));
    if before.is_some_and(|(m, f, r, _)| m == mini && f == framed && r == radius) {
        // (Only the blur's shape follows a resize.)
        if before.is_some_and(|(_, _, _, b)| b != blur) && blur.is_some() {
            crate::system::window_glass::set(window, blur);
        }
        return;
    }
    crate::system::window_glass::shadow(window, framed.then_some(radius));
    if !mini {
        crate::system::window_glass::set(window, blur);
    }
}

/// Build the window, wire callbacks and start background sync.
pub fn build(svc: Services, np_rx: tokio::sync::watch::Receiver<NowPlaying>, notices: tokio::sync::mpsc::UnboundedReceiver<crate::playback::Notice>) -> anyhow::Result<AppWindow> {
    let settings = crate::core::config::load_settings();
    // (Before there is a window: nothing asks again later.)
    use crate::core::lang;
    lang::init(&settings.language);
    let _ = i_slint_core::translations::TRANSLATOR.set(lang::for_slint);
    i_slint_core::mirror::set(lang::right_to_left());
    let ui = AppWindow::new()?;
    ui.global::<crate::ui::slint_ui::Lang>().on_t(|s| ts(s));
    ui.global::<crate::ui::slint_ui::Lang>().set_rtl(lang::right_to_left());
    {
        let s = ui.global::<State>();
        s.set_version(ss(env!("CARGO_PKG_VERSION").replace("-beta", " beta")));
        s.set_windows(cfg!(windows));
        s.set_translucent(settings.window_blur);
        // Launch: the glass settles into place once the window is up (see AppWindow `boot`).
        if !settings.reduce_motion {
            s.set_launched(false);
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(90), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<State>().set_launched(true);
                }
            });
        }
        s.set_grain(to_image(&crate::core::art::grain_tile()));
        #[cfg(target_os = "android")]
        nowplaying::last_light(&s);
        s.set_volume(settings.local_volume as i32);
        s.set_greeting(ts(home_greeting()));
        s.set_logged_in(svc.spotify.has_refresh_token());
        if !settings.last_tier.is_empty() {
            s.set_plan(ss(plan_label(&settings.last_tier)));
            s.set_free_plan(!crate::playback::spotify_engine::tier_uses_librespot(Some(&settings.last_tier)));
        }
    }
    let ctx = Ctx {
        ui: ui.as_weak(),
        svc,
        page: Page::Home,
        back: vec![],
        fwd: vec![],
        nav_gen: 0,
        lists: HashMap::new(),
        art_inflight: HashSet::new(),
        card_px: HashMap::new(),
        art_queue: Vec::new(),
        art_missed: Vec::new(),
        art_running: [0; 2],
        images: ImageCache::default(),
        covered: HashMap::new(),
        me: None,
        detail: DetailCtx::default(),
        menu_target: None,
        menu_mode: String::new(),
        menu_lists: vec![],
        prompt: None,
        np: NowPlaying::default(),
        lyrics: vec![],
        lyrics_for: String::new(),
        muted_from: None,
        bg_slot_a: true,
        art_serial: 0,
        search_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        page_failed: false,
        home_spotify: Default::default(),
        home_local: vec![],
        home_shown: Vec::new(),
        home_youtube: vec![],
        hovered: None,
        home_youtube_shelves: vec![],
        home_youtube_at: None,
        queue_from: Default::default(),
        home_pending: 0,
        home_failures: vec![],
        covers: Default::default(),
        np_dir: (1, None),
        toast_gen: 0,
        toast_link: None,
        toast_link_shown: None,
        saved_size: None,
        free_size: None,
        #[cfg(not(target_os = "android"))]
        saved_pos: None,
        my_playlists: vec![],
        likes: Default::default(),
        hearts: Default::default(),
        games: Default::default(),
        sort: Default::default(),
        starting: None,
        update: None,
        downloaded: crate::core::youtube::downloaded_uris(),
        find: String::new(),
        sleep: None,
        devices: vec![],
        intents: interaction::Intents::default(),
        volume_pending: None,
        volume_sending: false,
        system_dark: true,
        system_reduce_motion: false,
        jobs: Default::default(),
    };
    ui.global::<State>().set_covers(ctx.covers.model.clone().into());
    CTX.with(|c| *c.borrow_mut() = Some(ctx));
    actions::wire(&ui);
    hearts::wire(&ui);
    games::wire(&ui);
    jam::wire(&ui);
    install_input_hook(&ui);
    wake_snow(&ui.global::<State>());
    watch_system_preferences();
    nowplaying::start(&ui, np_rx, notices);
    net::start();
    actions::load_settings_into_ui();
    if let Some(rt) = with(|c| c.svc.rt.clone()) {
        updates::start(&rt);
    }
    with(|c| {
        if c.svc.library.lock().rescued {
            c.toast("Your library's file was damaged. Liquify saved what it could read of your playlists and history, and kept the old file.", true);
        }
        if c.svc.library.lock().unsaved {
            c.toast("Your library can't be saved: is the drive full? What you change now is gone when Liquify closes.", true);
        }
        c.svc.rt.spawn(async {
            // (Out of the start's way.)
            tokio::time::sleep(std::time::Duration::from_secs(90)).await;
            let path = crate::core::config::data_dir().join("library.sqlite3");
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || crate::core::library::check_file(&path)).await {
                log::warn!("the library's file couldn't be checked: {e:#}");
            }
        });
        hearts::load(c);
        // The song played last, paused, when it was from Liquify's own queue (YouTube
        // Music or local music; Spotify's player restores its own).
        let last = c.svc.library.lock().history_recent(1).ok().and_then(|h| h.into_iter().next());
        if let Some(h) = last {
            c.svc.player.restore_queue(&h.target);
        }
        c.navigate(Page::Home, false);
        pages::refresh_me(c);
        jobs::resume(c);
        #[cfg(target_os = "android")]
        if crate::android_web::was_signing_in() && !c.svc.spotify.has_refresh_token() {
            c.toast_link("Android closed Liquify while you were signing in. Your browser knows you now, so it takes one more tap.", "Sign in", crate::ui::SPOTIFY_SIGNIN.to_string());
        }
        // Signed out by Spotify (not by the person: their sign-out clears
        // the saved session), e.g. while Liquify was closed: sign in again
        // quietly. Never in tests, which run on their own profiles.
        if !c.svc.spotify.has_refresh_token() && !crate::core::config::load_settings().signed_out && std::env::var_os("LIQUIFY_TEST_NO_SIGNIN").is_none() {
            actions::sign_in(c, actions::SignInVia::Silent);
        }
        // Incremental: only files whose mtime changed are re-read.
        actions::rescan(c);
        // Testing: start on Search with a query (screenshots without typing).
        if let Some(q) = std::env::var("LIQUIFY_TEST_SEARCH").ok().filter(|q| !q.is_empty()) {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_search_text(ss(&q));
            }
            c.navigate(Page::Search, true);
        }
        test_hooks(c);
        // Testing: open a playlist and play one of its rows, exactly as a
        // click on that row does (`spotify:playlist:<id>#<row>`).
        if let Some((uri, row)) = std::env::var("LIQUIFY_TEST_PLAY").ok().and_then(|v| {
            let (u, r) = v.split_once('#')?;
            Some((u.to_string(), r.parse::<usize>().ok()?))
        }) && let Some((_, id)) = crate::core::model::split_uri(&uri)
        {
            c.navigate(Page::Playlist(id.to_string()), true);
            test_play_row("detail", row, 0);
        }
        // Testing: `local#<row>` plays a row of Local Music's song list.
        if let Some(row) = std::env::var("LIQUIFY_TEST_PLAY").ok().and_then(|v| v.strip_prefix("local#")?.parse::<usize>().ok()) {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_local_tab(ss("tracks"));
            }
            c.navigate(Page::Local, true);
            test_play_row("grid-rows", row, 0);
        }
        // Testing: `local#<row>@<seconds>` switches to a local song later
        // (Spotify to local music, as a click on that row does).
        if let Some((row, secs)) = std::env::var("LIQUIFY_TEST_SWITCH").ok().and_then(|v| {
            let (r, s) = v.strip_prefix("local#")?.split_once('@')?;
            Some((r.parse::<usize>().ok()?, s.parse::<u64>().ok()?))
        }) {
            slint::Timer::single_shot(std::time::Duration::from_secs(secs), move || {
                on(move |c| {
                    if let Some(ui) = c.ui() {
                        ui.global::<State>().set_local_tab(ss("tracks"));
                    }
                    c.navigate(Page::Local, true);
                    test_play_row("grid-rows", row, 0);
                })
            });
        }
        // Testing: open the context menu of Local Music's song `<row>`.
        if let Some(row) = std::env::var("LIQUIFY_TEST_MENU").ok().and_then(|v| v.parse::<usize>().ok()) {
            slint::Timer::single_shot(std::time::Duration::from_millis(1800), move || {
                on(move |c| {
                    if let Some(ui) = c.ui() {
                        let s = ui.global::<State>();
                        s.set_sel_list(ss("grid-rows"));
                        s.set_sel_index(row as i32);
                        s.invoke_row_menu(ss("grid-rows"), row as i32, 560.0, 260.0 + row as f32 * 56.0);
                    }
                })
            });
        }
    });
    Ok(ui)
}

/// Someone touched or pointed at Liquify: the snow falls (again), for 20 s from now.
pub(super) fn wake_snow(s: &State) {
    if !s.get_snow_awake() {
        s.set_snow_awake(true);
    }
    // The timer restarts at most once a second (a drag sends many events).
    let now = std::time::Instant::now();
    if SNOW_WOKEN.with(|w| w.get().is_some_and(|t| now.duration_since(t) < std::time::Duration::from_secs(1))) {
        return;
    }
    SNOW_WOKEN.with(|w| w.set(Some(now)));
    SNOW_SLEEP.with(|t| {
        t.start(slint::TimerMode::SingleShot, std::time::Duration::from_secs(20), || {
            on(|c| {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_snow_awake(false);
                }
            })
        })
    });
}

/// The person is at Liquify (Android: back in it, or a finger on it): Spotify's player
/// starts ahead of play if it was stopped (asked at most every 5 s; the player decides).
#[cfg(target_os = "android")]
pub(crate) fn prewarm_now() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static ASKED: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if now.saturating_sub(ASKED.load(Ordering::Relaxed)) < 5 {
        return;
    }
    ASKED.store(now, Ordering::Relaxed);
    if let Some((rt, player)) = with(|c| (c.svc.rt.clone(), c.svc.player.clone())) {
        rt.spawn(async move { player.prewarm_if(true).await });
    }
}

/// Android: the phone's dark theme (its night mode, read at start by `android_main`).
#[cfg(target_os = "android")]
pub(super) fn watch_system_preferences() {
    let dark = crate::android::night_mode();
    on(move |c| {
        if let Some(d) = dark {
            c.system_dark = d;
        }
        actions::apply_appearance(c);
    });
}

/// Windows' light/dark and "animation effects" settings: now, and when Windows says one
/// changed (windows_shell.rs).
#[cfg(windows)]
pub(super) fn watch_system_preferences() {
    follow_windows_preferences();
}

#[cfg(windows)]
pub fn follow_windows_preferences() {
    on(|c| {
        (c.system_dark, c.system_reduce_motion) = crate::system::windows_shell::preferences();
        actions::apply_appearance(c);
    });
}

/// Follows the desktop's light/dark preference and its "no animations"
/// setting through the XDG settings portal, at start and as they change.
#[cfg(target_os = "linux")]
pub(super) fn watch_system_preferences() {
    let Some(rt) = with(|c| c.svc.rt.clone()) else { return };
    rt.spawn(async move {
        use futures_util::StreamExt;
        let Ok(conn) = zbus::Connection::session().await else { return };
        let Ok(proxy) = zbus::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings").await else { return };
        let read = |ns: &'static str, key: &'static str| {
            let proxy = proxy.clone();
            async move {
                let v: zbus::zvariant::OwnedValue = proxy.call("ReadOne", &(ns, key)).await.ok()?;
                Some(v)
            }
        };
        let dark = read("org.freedesktop.appearance", "color-scheme").await.and_then(|v| u32::try_from(&v).ok()).map(|v| v != 2);
        // KDE's portal may hand the factor over as a number or as text.
        let factor = |v: &zbus::zvariant::OwnedValue| -> Option<f64> {
            f64::try_from(v).ok().or_else(|| String::try_from(v.try_clone().ok()?).ok()?.trim().parse().ok())
        };
        let reduce = match read("org.kde.kdeglobals.KDE", "AnimationDurationFactor").await.as_ref().and_then(factor) {
            Some(f) => Some(f <= 0.0),
            None => std::fs::read_to_string(dirs::config_dir().unwrap_or_default().join("kdeglobals")).ok().map(|t| interaction::kde_animations_off(&t)),
        };
        let apply = move |dark: Option<bool>, reduce: Option<bool>| {
            let _ = slint::invoke_from_event_loop(move || {
                on(move |c| {
                    if let Some(d) = dark {
                        c.system_dark = d;
                    }
                    if let Some(r) = reduce {
                        c.system_reduce_motion = r;
                    }
                    actions::apply_appearance(c);
                })
            });
        };
        apply(dark, reduce);
        let Ok(mut changes) = proxy.receive_signal("SettingChanged").await else { return };
        while let Some(msg) = changes.next().await {
            let Ok((ns, key, value)) = msg.body().deserialize::<(String, String, zbus::zvariant::OwnedValue)>() else { continue };
            match (ns.as_str(), key.as_str()) {
                ("org.freedesktop.appearance", "color-scheme") => apply(u32::try_from(&value).ok().map(|v| v != 2), None),
                ("org.kde.kdeglobals.KDE", "AnimationDurationFactor") => apply(None, factor(&value).map(|f| f <= 0.0)),
                _ => {}
            }
        }
    });
}
