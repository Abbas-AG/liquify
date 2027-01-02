//! Settings: showing them, changing them, the effects and device pickers, the music folders.

use super::*;

pub(super) fn wire_settings(s: &State) {
    s.on_pick_device(|x, y| on(move |c| open_device_picker(c, x, y)));
    s.on_pick_language(|x, y| on(move |c| open_language_picker(c, x, y)));
    s.on_pick_fx_preset(|x, y| on(move |c| open_fx_preset_picker(c, x, y)));
    s.on_fx_band(|i, db, done| {
        on(move |c| {
            FX.with(|f| {
                let mut f = f.borrow_mut();
                if let Some(g) = f.eq.get_mut(i as usize) {
                    *g = db.clamp(-12.0, 12.0);
                }
                f.preset = "custom".into();
            });
            apply_fx(c, done);
        })
    });
    s.on_fx_value(|name, v, done| {
        on(move |c| {
            FX.with(|f| {
                let mut f = f.borrow_mut();
                match name.as_str() {
                    "bass" => f.bass = (v * 2.0).round() / 2.0,
                    "width" => f.width = if (v - 1.0).abs() < 0.04 { 1.0 } else { v },
                    "reverb-mix" => f.reverb_mix = v,
                    "reverb" => f.reverb = v.round().clamp(0.0, 3.0) as u8,
                    "slow-speed" => f.slow.speed = (v * 200.0).round() / 200.0,
                    "slow-wet" => f.slow.wet = (v * 100.0).round() / 100.0,
                    "slow-decay" => f.slow.decay = (v * 10.0).round() / 10.0,
                    "slow-predelay" => f.slow.predelay = v.round(),
                    "slow-low-cut" => f.slow.low_cut = (v / 5.0).round() * 5.0,
                    "slow-high-cut" => f.slow.high_cut = (v / 50.0).round() * 50.0,
                    _ => {}
                }
            });
            apply_fx(c, done);
        })
    });
    s.on_fx_reset(|| {
        on(move |c| {
            FX.with(|f| {
                let enabled = f.borrow().enabled;
                *f.borrow_mut() = crate::playback::effects::EffectsSettings { enabled, ..Default::default() };
            });
            apply_fx(c, true);
        })
    });
    s.on_fx_slow_reset(|| {
        on(move |c| {
            FX.with(|f| f.borrow_mut().slow.reset());
            apply_fx(c, true);
        })
    });
    s.on_pick_bitrate(|x, y| on(move |c| open_bitrate_picker(c, x, y)));
    s.on_set_appearance(|i| {
        on(move |c| {
            update_settings(c, |s| s.appearance = i.clamp(0, 2) as u8);
            apply_appearance(c);
        })
    });
    s.on_set_theme(|i, x, y| on(move |c| crate::ui::themes::pick(c, i.max(0) as usize, x, y)));
    s.on_set_music_source(|v| {
        on(move |c| {
            let v = match v.as_str() {
                "youtube" => "youtube",
                "soundcloud" => "soundcloud",
                "radio" => "radio",
                _ => "spotify",
            };
            update_settings(c, |s| s.music_source = v.to_string());
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_music_source(ss(v));
                s.set_error_kind(ss(""));
            }
            c.svc.player.set_youtube_first(v != "spotify");
            c.home_spotify = Default::default();
            (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
            c.home_youtube.clear();
            c.reload();
        })
    });
    s.on_set_device(|i| {
        on(move |c| {
            let name = if i <= 0 { String::new() } else { c.devices.get(i as usize - 1).map(|d| d.name.clone()).unwrap_or_default() };
            update_settings(c, |s| s.output_device = name.clone());
            c.svc.player.set_output_device(name);
            restart_engine_if_premium(c);
        });
    });
    s.on_set_bitrate(|i| {
        on(move |c| {
            let b = [96u16, 160, 320].get(i.max(0) as usize).copied().unwrap_or(320);
            update_settings(c, |s| s.bitrate = b);
            restart_engine_if_premium(c);
        });
    });
    s.on_set_toggle(|name, v| {
        on(move |c| {
            update_settings(c, |s| match name.as_str() {
                "normalisation" => s.normalisation = v,
                "louder" => s.louder = v,
                "match-rate" => s.match_sample_rate = v,
                "pause-on-sleep" => s.pause_on_sleep = v,
                "close-to-tray" => s.close_to_tray = v,
                "notifications" => s.notifications = v,
                "blur" => s.window_blur = v,
                "reduce-transparency" => s.reduce_transparency = v,
                "real-glass" => s.lite_glass = Some(!v),
                "reduce-motion" => s.reduce_motion = v,
                "bass-viz" => s.bass_visualizer = v,
                "frozen" => s.frozen_theme = v,
                "snowfall" => s.snowfall = v,
                "free-web-player" => s.free_web_player = v,
                "block-ads" => s.block_ads = v,
                "youtube-fallback" => s.youtube_fallback = v,
                "youtube-all" => s.youtube_all = v,
                "youtube-adblock" => s.youtube_adblock = v,
                "effects" => s.effects.enabled = v,
                "slow" => s.effects.slow.on = v,
                "crossfade" => s.crossfade_on = v,
                "discord" => s.discord_status = v,
                "keep-playing" => s.keep_playing = v,
                "update-checks" => s.update_checks = v,
                _ => {}
            });
            match name.as_str() {
                "block-ads" => {
                    let p = c.svc.player.clone();
                    run(c, async move { p.set_adblock(v).await });
                }
                "youtube-adblock" => c.svc.player.ytm.settings_changed(),
                "youtube-all" => {
                    let p = c.svc.player.clone();
                    run(c, async move { p.set_youtube_all(v).await });
                }
                "effects" => {
                    FX.with(|f| f.borrow_mut().enabled = v);
                    apply_fx(c, true);
                }
                "slow" => {
                    FX.with(|f| f.borrow_mut().slow.on = v);
                    apply_fx(c, true);
                }
                "crossfade" => c.svc.player.set_crossfade(config::load_settings().crossfade()),
                "keep-playing" => {
                    let _rt = c.svc.rt.enter();
                    c.svc.player.set_keep_playing(v);
                }
                #[cfg(not(target_os = "android"))]
                "discord" => crate::system::discord::set_enabled(v),
                _ => {}
            }
            if name == "free-web-player" {
                if v {
                    c.svc.player.engine.emit_status();
                } else {
                    c.svc.player.engine.stop_webplayer();
                }
            }
            match name.as_str() {
                "match-rate" => c.svc.player.set_match_rate(v),
                "normalisation" => {
                    c.svc.player.set_even_loudness(v);
                    restart_engine_if_premium(c);
                },
                "blur" => c.toast("The translucent window applies the next time Liquify starts", false),
                _ => {}
            }
            load_settings_into_ui_ctx(c);
            if name == "bass-viz" {
                crate::ui::visualizer::refresh(c);
            }
            if name == "frozen"
                && let Some(ui) = c.ui()
            {
                ui.global::<State>().set_greeting(ts(crate::ui::home_greeting()));
            }
        });
    });
    s.on_set_number(|name, v| {
        on(move |c| {
            update_settings(c, |s| match name.as_str() {
                "idle" => s.webplayer_idle_minutes = v.max(0) as u32,
                "cache" => s.cache_size_mb = v.max(0) as u32,
                "crossfade" => s.crossfade_seconds = v.clamp(1, 12) as u8,
                _ => {}
            });
            if name == "crossfade" {
                c.svc.player.set_crossfade(config::load_settings().crossfade());
            }
            load_settings_into_ui_ctx(c);
        });
    });
    s.on_set_text(|name, v| {
        on(move |c| {
            if name.as_str() == "device-name" && !v.trim().is_empty() {
                update_settings(c, |s| s.device_name = v.trim().to_string());
                restart_engine_if_premium(c);
            }
        });
    });
    s.on_add_music_dir(|| {
        on(move |c| {
            c.spawn(async { crate::system::portal::choose("Add music folder", true, true).await }, |c, r| match r {
                Ok(dirs) if !dirs.is_empty() => {
                    update_settings(c, |s| {
                        for d in &dirs {
                            if !s.music_dirs.contains(d) {
                                s.music_dirs.push(d.clone());
                            }
                        }
                    });
                    load_settings_into_ui_ctx(c);
                    rescan(c);
                }
                Ok(_) => {}
                Err(e) => c.error(format!("Couldn't open the folder picker: {e}")),
            });
        });
    });
    s.on_remove_music_dir(|i| {
        on(move |c| {
            let mut dir = None;
            update_settings(c, |s| {
                if (i as usize) < s.music_dirs.len() {
                    dir = Some(s.music_dirs.remove(i as usize));
                }
            });
            load_settings_into_ui_ctx(c);
            let Some(dir) = dir else { return };
            let lib = c.svc.library.clone();
            let task = move || {
                let st = config::load_settings();
                lib.lock().forget_folder(&dir, &[st.music_dirs, vec![st.import_dir]].concat())
            };
            c.spawn(async move { tokio::task::spawn_blocking(task).await? }, |c, r| {
                if let Err(e) = r {
                    c.error(e);
                }
                rescan(c);
            });
        });
    });
    s.on_rescan(|| on(rescan));
    s.on_listens_token(|| crate::open_url("https://listenbrainz.org/settings/"));
    s.on_listens_sign_in(|| {
        on(|c| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_prompt_title(ts("Your ListenBrainz token"));
            s.set_prompt_text(ss(""));
            s.set_prompt_action(ts("Connect"));
            c.prompt = Some(PromptFor::ListenBrainz);
            s.set_prompt_open(true);
        })
    });
    s.on_listens_sign_out(|| {
        on(|c| {
            if let Err(e) = crate::core::listens::sign_out() {
                c.error(e);
            }
            load_settings_into_ui_ctx(c);
        })
    });
    s.on_backup(|| {
        on(|c| {
            let lib = c.svc.library.clone();
            c.spawn(async move { tokio::task::spawn_blocking(move || crate::core::backup::save(&lib.lock(), &crate::core::backup::dir())).await? }, |c, r| match r {
                Ok(file) => {
                    let (name, dir) = (file.file_name().unwrap_or_default().to_string_lossy(), file.parent().unwrap_or(&file).to_string_lossy());
                    c.toast_link(format!("Saved as “{name}”. Keep a copy on another device."), "Show", dir.into_owned());
                }
                Err(e) => c.error(e),
            });
        })
    });
    s.on_restore(|| on(|c| restore_backup(c, None)));
    s.on_import_files(|move_files| {
        on(move |c| {
            let lib = c.svc.library.clone();
            c.spawn(
                async move {
                    let files = crate::system::portal::choose("Import music", false, true).await?;
                    if files.is_empty() {
                        return Ok(None);
                    }
                    let root = std::path::PathBuf::from(config::load_settings().import_dir);
                    let rep = tokio::task::spawn_blocking(move || crate::core::library::import(&lib, &files, &root, move_files)).await??;
                    anyhow::Ok(Some(rep))
                },
                |c, r| match r {
                    Ok(Some(rep)) => {
                        c.toast(format!("Imported {} file(s){}", rep.added_or_updated, if rep.errors.is_empty() { String::new() } else { format!(", {} failed", rep.errors.len()) }), !rep.errors.is_empty());
                        pages::refresh_local_if_open(c);
                    }
                    Ok(None) => {}
                    Err(e) => c.error(e),
                },
            );
        });
    });
    s.on_choose_import_dir(|| {
        on(move |c| {
            c.spawn(async { crate::system::portal::choose("Import destination", true, false).await }, |c, r| {
                if let Ok(Some(d)) = r.map(|v| v.into_iter().next()) {
                    update_settings(c, |s| s.import_dir = d.clone());
                    load_settings_into_ui_ctx(c);
                }
            });
        });
    });
}

/// A backup's playlists, hearts, history and settings into this device; None: asks which file.
pub(crate) fn restore_backup(c: &mut Ctx, file: Option<String>) {
    let lib = c.svc.library.clone();
    c.spawn(
        async move {
            let file = match file {
                Some(f) => Some(f),
                None => crate::system::portal::choose("Restore a Liquify backup", false, false).await?.into_iter().next(),
            };
            let Some(file) = file else { return Ok(None) };
            tokio::task::spawn_blocking(move || crate::core::backup::restore(&lib.lock(), std::path::Path::new(&file)).map(Some)).await?
        },
        |c, r: anyhow::Result<Option<crate::core::backup::Restored>>| match r {
            Ok(None) => {}
            Ok(Some(d)) => {
                let mut what = vec![];
                use crate::core::lang::count;
                if d.playlists > 0 {
                    what.push(count(d.playlists, "{n} playlist", "{n} playlists"));
                }
                if d.songs > 0 {
                    what.push(crate::core::model::songs(d.songs));
                }
                if d.hearts > 0 {
                    what.push(count(d.hearts, "{n} heart", "{n} hearts"));
                }
                if d.plays > 0 {
                    what.push(count(d.plays, "{n} play", "{n} plays"));
                }
                let added = if what.is_empty() { "Your settings are back; everything else was here already".to_string() } else { format!("Restored: {}", what.join(", ")) };
                let gone = if d.missing > 0 { format!(". {} not on this device: copy the files over and restore again", crate::core::model::songs(d.missing)) } else { String::new() };
                // (The settings are read all over at the start.)
                c.toast_link(crate::core::lang::t(&added) + &crate::core::lang::t(&gone), "Restart", crate::ui::updates::RESTART.into());
            }
            Err(e) => c.error(e),
        },
    );
}

/// Dark, light or the system's, and Reduce Motion from the setting or the
/// desktop.
pub(crate) fn apply_appearance(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let st = config::load_settings();
    let s = ui.global::<State>();
    let dark = match std::env::var("LIQUIFY_TEST_APPEARANCE").ok().as_deref() {
        Some("light") => false,
        Some("dark") => true,
        _ => match st.appearance {
            1 => false,
            2 => c.system_dark,
            _ => true,
        },
    };
    s.set_s_dark(dark);
    let dark = crate::ui::themes::dark(ui.global::<crate::ui::slint_ui::Skin>().get_now().appearance, dark);
    s.set_s_appearance(st.appearance.min(2) as i32);
    s.set_dark(dark);
    s.set_s_reduce_motion_system(c.system_reduce_motion);
    s.set_reduce_motion(st.reduce_motion || c.system_reduce_motion);
}

pub(super) fn open_device_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let current = s.get_device_index();
    let ic = icons(&ui);
    let entries = s
        .get_device_labels()
        .iter()
        .enumerate()
        .map(|(i, label)| menu_choice(&format!("device:{i}"), &label, ic.get_speaker(), i as i32 == current))
        .collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Play on".into(), entries, x, y);
}

/// The name of a language by its code; empty is the system's.
fn language_name(code: &str) -> slint::SharedString {
    match crate::core::lang::all().into_iter().find(|(c, _)| c == code) {
        Some((_, name)) => ss(name),
        None => ts("System"),
    }
}

fn open_language_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let now = config::load_settings().language;
    let codes = std::iter::once(String::new()).chain(crate::core::lang::all().into_iter().map(|l| l.0));
    let entries = codes.map(|l| crate::ui::slint_ui::MenuEntry { checked: l == now, ..crate::ui::menu_named(&format!("language:{l}"), &language_name(&l), ic.get_globe()) }).collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Language".into(), entries, x, y);
}

pub(super) fn set_language(c: &mut Ctx, code: &str) {
    if code == config::load_settings().language {
        return;
    }
    update_settings(c, |s| s.language = code.to_string());
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_language_name(language_name(code));
    }
    c.toast_link("The language changes the next time Liquify starts", "Restart", crate::ui::updates::RESTART.into());
}

thread_local! {
    /// The effects as shown (saved when a drag ends, applied as it moves).
    pub(super) static FX: std::cell::RefCell<crate::playback::effects::EffectsSettings> = std::cell::RefCell::new(config::load_settings().effects);
}

pub(super) fn fx_preset_label(id: &str) -> &'static str {
    crate::playback::effects::PRESETS.iter().find(|p| p.0 == id).map(|p| p.1).unwrap_or("Custom")
}

/// Show the effects as set, apply them to the running filter, and save
/// them when `done` (a drag's end, a click).
pub(super) fn apply_fx(c: &mut Ctx, done: bool) {
    let fx = FX.with(|f| f.borrow().clone().sanitized());
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_fx_enabled(fx.enabled);
        s.set_fx_preset_label(ts(fx_preset_label(&fx.preset)));
        s.set_fx_eq(ModelRc::new(VecModel::from(fx.eq.to_vec())));
        s.set_fx_bass(fx.bass);
        s.set_fx_width(fx.width);
        s.set_fx_reverb(fx.reverb as i32);
        s.set_fx_reverb_mix(fx.reverb_mix);
        show_slow(&s, &fx.slow);
    }
    if done {
        let saved = fx.clone();
        update_settings(c, move |s| s.effects = saved);
    }
    // Moves while dragging only change the running filter's controls;
    // switching on, off or the room rebuilds it (off the UI thread).
    let p = c.svc.player.clone();
    let structural = done;
    c.spawn(async move { p.set_effects(fx).await }, move |c, r| {
        let Some(ui) = c.ui() else { return };
        match r {
            Ok(()) => ui.global::<State>().set_fx_status(ss("")),
            Err(e) if structural => {
                ui.global::<State>().set_fx_status(ts(&format!("Couldn't start the effects: {e}")));
                c.error(format!("Sound effects: {e}"));
            }
            Err(e) => log::warn!("effects: {e:#}"),
        }
    });
}

/// Slowed + reverb's controls (Settings → Sound).
pub(super) fn show_slow(s: &State, w: &crate::playback::effects::SlowReverb) {
    s.set_fx_slow(w.on);
    s.set_fx_slow_speed(w.speed);
    s.set_fx_slow_wet(w.wet);
    s.set_fx_slow_decay(w.decay);
    s.set_fx_slow_predelay(w.predelay);
    s.set_fx_slow_low_cut(w.low_cut);
    s.set_fx_slow_high_cut(w.high_cut);
}

pub(super) fn open_fx_preset_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let current = FX.with(|f| f.borrow().preset.clone());
    let entries = crate::playback::effects::PRESETS.iter().map(|(id, label, _)| menu_choice(&format!("fxp:{id}"), label, ic.get_sparkle(), *id == current)).collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Equalizer preset".into(), entries, x, y);
}

pub(super) fn open_bitrate_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let current = s.get_bitrate_index();
    let ic = icons(&ui);
    let entries = s
        .get_bitrate_labels()
        .iter()
        .enumerate()
        .map(|(i, label)| menu_choice(&format!("bitrate:{i}"), &label, ic.get_sparkle(), i as i32 == current))
        .collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Sound quality".into(), entries, x, y);
}

pub(crate) fn update_settings(_c: &mut Ctx, f: impl FnOnce(&mut config::Settings)) {
    if let Err(e) = config::change_settings(f) {
        log::warn!("saving settings failed: {e}");
    }
}

pub(super) fn restart_engine_if_premium(c: &mut Ctx) {
    let e = c.svc.player.engine.clone();
    if e.status().backend == "librespot" {
        run(c, async move { e.start(None, None).await });
    }
}

pub(crate) fn rescan(c: &mut Ctx) {
    let lib = c.svc.library.clone();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_s_scan_status(ts("Scanning…"));
    }
    c.spawn(
        async move {
            let dirs = config::load_settings().music_dirs;
            tokio::task::spawn_blocking(move || crate::core::library::scan(&lib, &dirs)).await?
        },
        |c, r| {
            let msg = match &r {
                Ok(rep) => {
                    let mut t = crate::core::lang::count(rep.scanned, "{n} file", "{n} files");
                    for (n, what) in [(rep.added_or_updated, "{} new or changed"), (rep.removed, "{} removed")] {
                        if n > 0 {
                            t += &format!(" · {}", crate::core::lang::with(what, &[&n.to_string()]));
                        }
                    }
                    t
                },
                Err(e) => format!("Scan failed: {e}"),
            };
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_s_scan_status(ts(msg));
            }
            // (Songs that moved took their hearts along.)
            if r.is_ok_and(|rep| rep.removed > 0) {
                let keys = c.svc.library.lock().device_like_keys().unwrap_or_default();
                keys.iter().for_each(|k| c.likes.set_device(k, true));
                c.refresh_rows();
            }
            pages::refresh_local_if_open(c);
        },
    );
}

/// The Frozen look is Liquid Glass's: with another theme it waits, as it was left.
pub(crate) fn show_winter(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let st = config::load_settings();
    let s = ui.global::<State>();
    s.set_s_frozen(st.frozen_theme);
    s.set_frozen(st.winter());
}

pub(crate) fn load_settings_into_ui() {
    with(load_settings_into_ui_ctx);
}

pub(crate) fn load_settings_into_ui_ctx(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let st = config::load_settings();
    let s = ui.global::<State>();
    s.set_s_normalisation(st.normalisation);
    s.set_s_louder(st.louder);
    louder::allow(st.louder);
    s.set_volume_max(louder::most() as i32);
    if s.get_volume() > s.get_volume_max() {
        super::play::set_volume(c, louder::most());
    }
    let listens = crate::core::listens::current();
    s.set_listens_ended(listens.as_ref().is_some_and(|a| a.ended));
    s.set_listens_name(ss(listens.map(|a| a.name).unwrap_or_default()));
    s.set_s_bass_viz(st.bass_visualizer);
    ui.global::<Minis>().set_index(super::window::mini_index(&ui, &st.mini_layout));
    crate::ui::visuals::show(c);
    show_winter(c);
    s.set_snowfall(st.snowfall);
    s.set_s_close_to_tray(st.close_to_tray);
    s.set_s_notifications(st.notifications);
    s.set_s_match_rate(st.match_sample_rate);
    s.set_s_blur(st.window_blur);
    s.set_s_crossfade(st.crossfade_on);
    s.set_s_crossfade_secs(st.crossfade_seconds.clamp(1, 12) as i32);
    s.set_s_discord(st.discord_status);
    s.set_s_keep_playing(st.keep_playing);
    s.set_s_pause_on_sleep(st.pause_on_sleep);
    s.set_reduce_transparency(st.reduce_transparency);
    s.set_lite_glass(st.lite_glass == Some(true));
    s.set_s_free_web_player(st.free_web_player);
    s.set_s_block_ads(st.block_ads);
    s.set_s_youtube_fallback(st.youtube_fallback);
    s.set_s_youtube_all(st.youtube_all);
    s.set_s_youtube_adblock(st.youtube_adblock);
    show_accounts(c);
    // YouTube Music until Spotify is signed in, unless one was chosen.
    let source = match st.music_source.as_str() {
        "" if !c.svc.spotify.has_refresh_token() => "youtube",
        "" => "spotify",
        v => v,
    };
    s.set_music_source(ss(source));
    c.svc.player.set_youtube_first(source != "spotify");
    s.set_s_update_checks(st.update_checks);
    {
        let fx = st.effects.clone().sanitized();
        s.set_fx_enabled(fx.enabled);
        s.set_fx_preset_label(ts(fx_preset_label(&fx.preset)));
        s.set_fx_eq(ModelRc::new(VecModel::from(fx.eq.to_vec())));
        s.set_fx_bass(fx.bass);
        s.set_fx_width(fx.width);
        s.set_fx_reverb(fx.reverb as i32);
        s.set_fx_reverb_mix(fx.reverb_mix);
        show_slow(&s, &fx.slow);
        FX.with(|f| *f.borrow_mut() = fx);
    }
    s.set_s_device_name(ss(&st.device_name));
    s.set_s_cache_mb(st.cache_size_mb as i32);
    s.set_s_idle_minutes(st.webplayer_idle_minutes as i32);
    s.set_s_import_dir(ss(&st.import_dir));
    s.set_s_music_dirs(ModelRc::new(VecModel::from(st.music_dirs.iter().map(ss).collect::<Vec<_>>())));
    // A phone's shared folders by name: /storage/emulated/0/Music is "Music".
    let label = |d: &String| ss(d.strip_prefix("/storage/emulated/0/").filter(|n| !n.is_empty()).unwrap_or(d));
    s.set_s_music_dir_labels(ModelRc::new(VecModel::from(st.music_dirs.iter().map(label).collect::<Vec<_>>())));
    s.set_language_name(language_name(&st.language));
    s.set_bitrate_labels(ModelRc::new(VecModel::from(vec![ss("96 kbps"), ss("160 kbps"), ss("320 kbps")])));
    s.set_bitrate_index(match st.bitrate {
        0..=96 => 0,
        97..=160 => 1,
        _ => 2,
    });
    s.set_memory_usage(ss(rss_mb().map(|m| format!("{m:.0} MB")).unwrap_or_else(|| "?".into())));
    s.set_net_stats(ss(c.svc.spotify.stats.summary()));
    s.set_display_text(ts(match crate::system::display::current(ui.window()) {
        Some(d) => format!("{d} · animations render at up to this rate"),
        None => "Frames follow the compositor's pacing".to_string(),
    }));
    crate::ui::themes::apply(c);
    // Output devices (pw-dump) off the UI thread.
    let current = st.output_device.clone();
    c.spawn(async { tokio::task::spawn_blocking(crate::core::devices::list_output_devices).await.unwrap_or_default() }, move |c, devs| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        let mut labels = vec![ts("System default")];
        labels.extend(devs.iter().map(|d| ss(if d.is_default { crate::core::lang::with("{} (default)", &[&d.description]) } else { d.description.clone() })));
        let idx = devs.iter().position(|d| d.name == current).map(|i| i as i32 + 1).unwrap_or(0);
        s.set_device_labels(ModelRc::new(VecModel::from(labels)));
        s.set_device_index(idx);
        c.devices = devs;
    });
}

#[cfg(windows)]
pub fn rss_mb() -> Option<f64> {
    crate::system::windows_shell::memory().map(|b| b as f64 / 1_048_576.0)
}

#[cfg(not(windows))]
pub fn rss_mb() -> Option<f64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: f64 = s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}
