//! UI callbacks: navigation, playback, menus, settings, keyboard, window.

use super::slint_ui::{Card as UiCard, State};
use super::nowplaying;
use super::pages;
use super::{AppWindow, Ctx, Page, PromptFor, icons, interaction, menu_choice, menu_entry, on, ss, with};
use crate::core::jam::Ask;
use crate::playback::Repeat;
use std::time::Instant;
use crate::core::catalog;
use crate::core::config;
use crate::core::likes::Place;
use crate::core::sorting;
use crate::core::model::{Card, CardKind};
use crate::playback::Source;
use crate::system::SysCmd;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

fn card_from_ui(c: &UiCard) -> Card {
    Card {
        kind: CardKind::parse(&c.kind).unwrap_or_default(),
        id: c.id.to_string(),
        uri: c.uri.to_string(),
        title: c.title.to_string(),
        subtitle: c.subtitle.to_string(),
        art: Default::default(),
    }
}

fn run(c: &Ctx, fut: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static) {
    c.spawn(fut, |c, r| {
        if let Err(e) = r {
            c.player_error(e);
        }
    });
}

macro_rules! player_cmd {
    ($c:expr, |$p:ident| $body:expr) => {{
        let $p = $c.svc.player.clone();
        run($c, async move { $body.await });
    }};
}

fn search_for(c: &mut Ctx, q: &str) {
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_search_text(ss(q));
    }
    c.navigate(Page::Search, true);
}

/// An artist's page: by its id when the song knows it, else the one YouTube Music finds by
/// that name (local files, songs from elsewhere), else a search for the name.
fn open_artist(c: &mut Ctx, name: &str, id: &str) {
    if !id.is_empty() {
        let id = crate::core::model::split_uri(id).filter(|(k, _)| *k == "artist").map_or(id, |(_, i)| i);
        c.navigate(Page::Artist(id.to_string()), true);
        return pages::known(c, name, None);
    }
    let name = name.split(", ").next().unwrap_or("").trim().to_string();
    if name.is_empty() {
        return;
    }
    let yt = c.svc.player.youtube.clone();
    let q = name.clone();
    c.spawn_page(async move { yt.search(&q).await }, move |c, r| {
        let artist = r.ok().and_then(|r| r.top.filter(|t| t.kind == CardKind::Artist).into_iter().chain(r.artists).find(|a| !a.id.is_empty()));
        match artist {
            Some(a) => c.navigate(Page::Artist(a.id), true),
            None => search_for(c, &name),
        }
    });
}

pub(crate) fn wire(ui: &AppWindow) {
    let s = ui.global::<State>();

    s.on_navigate(|p| {
        on(move |c| {
            let page = match p.as_str() {
                "search" => Page::Search,
                "library" => Page::Library,
                "local" => Page::Local,
                "settings" => Page::Settings,
                "wrapped" => Page::Wrapped,
                "games" => Page::Games,
                "downloads" => Page::Downloads,
                _ => Page::Home,
            };
            // Re-selecting the library from the sidebar with another tab reloads it.
            if page == c.page && page == Page::Library {
                c.reload();
            } else {
                c.navigate(page, true);
            }
        });
    });
    s.on_back(|| on(move |c| c.go_back()));
    s.on_forward(|| on(move |c| c.go_forward()));
    s.on_open_card(|card| {
        on(move |c| {
            if card.list.starts_with("search:") {
                remember_current_search(c);
            }
            // (Wrapped knows an artist by name alone when no page came with the song.)
            if card.id.is_empty() && card.list.starts_with("wrapped:") {
                return search_for(c, &card.title);
            }
            let nav = c.nav_gen;
            pages::open_card(c, &card.kind, &card.id);
            if c.nav_gen != nav {
                pages::known(c, &card.title, card.has_image.then_some(card.image.clone()));
            }
        })
    });
    s.on_play_card(|card| {
        on(move |c| {
            let full = c.card(&card.list, card.index as usize).cloned().unwrap_or_else(|| card_from_ui(&card));
            if full.id.is_empty() && card.list.starts_with("wrapped:") {
                return search_for(c, &card.title);
            }
            pages::play_card(c, full);
        });
    });
    s.on_card_art(|list, i, size| on(move |c| c.request_art(&list, i as usize, size)));
    s.on_row_art(|list, i| on(move |c| c.request_art(&list, i as usize, super::ROW_ART)));
    s.on_play_row(|list, i| on(move |c| play_row(c, &list, i as usize)));
    s.on_row_menu(|list, i, x, y| on(move |c| open_row_menu(c, &list, i as usize, x, y)));
    s.on_add_row_to_playlist(|list, i, x, y| {
        on(move |c| {
            let i = i.max(0) as usize;
            let account = c.rows(&list).and_then(|(r, _)| r.get(i)).is_some_and(|t| in_account(c, t));
            add_to_playlist_picker(c, &list, i, account, x, y);
        })
    });
    s.on_add_current_to_playlist(|x, y| {
        on(move |c| {
            // The song playing, as a one-row list for the picker (see `menu_pick`).
            let Some(t) = super::hearts::playing(c) else { return };
            let account = in_account(c, &t);
            let _ = c.set_rows("np-current", vec![t], None);
            add_to_playlist_picker(c, "np-current", 0, account, x, y);
        });
    });
    s.on_row_hover(|list, i| {
        on(move |c| {
            let key = (list.to_string(), i as usize);
            c.hovered = Some(key.clone());
            // Resting there a moment (not passing over it): its audio address is found.
            slint::Timer::single_shot(std::time::Duration::from_millis(220), move || {
                on(move |c| {
                    if c.hovered.as_ref() == Some(&key)
                        && let Some(t) = c.rows(&key.0).and_then(|(r, _)| r.get(key.1))
                    {
                        c.svc.player.warm(t);
                    }
                })
            });
        })
    });
    s.on_like_row(|list, i| {
        on(move |c| {
            if let Some(t) = c.rows(&list).and_then(|(r, _)| r.get(i as usize)).cloned() {
                let at = super::hearts::hot_at(c);
                super::hearts::press(c, &list, t, at);
            }
        });
    });
    s.on_sort_menu(|x, y| {
        on(move |c| {
            let Some(ui) = c.ui() else { return };
            let ic = icons(&ui);
            let icon = |by| match by {
                sorting::By::List => ic.get_playlist(),
                sorting::By::Last => ic.get_refresh(),
                sorting::By::Title => ic.get_note(),
                sorting::By::Artist => ic.get_artist(),
                sorting::By::Album => ic.get_album(),
                sorting::By::Shortest => ic.get_clock(),
            };
            let entries = sorting::By::ALL.iter().map(|(by, id, label)| menu_choice(&format!("sort:{id}"), label, icon(*by), *by == c.sort)).collect();
            c.menu_mode = "sort".into();
            show_menu(c, "Sort by".into(), entries, x, y);
        })
    });
    s.on_set_liked_tab(|tab| {
        on(move |c| {
            // (In place: Back leaves Liked Songs, not its tabs one by one.)
            c.navigate(Page::Liked(super::liked::Shelf::parse(&tab)), false);
        })
    });
    s.on_menu_pick(|id| on(move |c| menu_pick(c, &id)));
    s.on_np_menu(|| on(super::phone::playing));
    s.on_detail_menu(|| on(super::phone::list));
    s.on_me_menu(|| on(super::phone::me));
    s.on_source_menu(|| on(super::phone::source));
    s.on_find_in_list(|q| on(move |c| c.set_find(&q)));
    s.on_pick_sleep(|x, y| on(move |c| open_sleep_picker(c, x, y)));
    s.on_pick_device(|x, y| on(move |c| open_device_picker(c, x, y)));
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
    s.on_set_theme(|i, x, y| on(move |c| super::themes::pick(c, i.max(0) as usize, x, y)));
    s.on_set_wrapped_period(|p| on(move |c| pages::wrapped(c, Some(p.to_string()))));
    s.on_search(|q| on(move |c| pages::search(c, q.to_string())));
    s.on_set_music_source(|v| {
        on(move |c| {
            let v = match v.as_str() {
                "youtube" => "youtube",
                "soundcloud" => "soundcloud",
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
    s.on_search_recent(|q| {
        on(move |c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_search_text(q.clone());
            }
            pages::remember_search(c, &q);
            pages::search(c, q.to_string());
        })
    });
    s.on_search_forget(|q| on(move |c| pages::forget_search(c, Some(&q))));
    s.on_search_clear_recent(|| on(|c| pages::forget_search(c, None)));
    s.on_detail_play(|| on(move |c| detail_play(c, false)));
    s.on_detail_shuffle(|| on(move |c| detail_play(c, true)));
    s.on_detail_smart(|| on(detail_smart));
    s.on_reco_add(|i| on(move |c| super::pages::reco_add(c, i.max(0) as usize)));
    s.on_reco_refresh(|| on(|c| super::pages::load_reco(c, true)));
    s.on_detail_save(|| on(detail_save));
    s.on_detail_download(|| on(|c| detail_jobs(c, super::jobs::Job::Download)));
    s.on_downloads_play(|shuffle| on(move |c| downloads_play(c, shuffle)));
    s.on_downloads_export(|| on(|c| super::jobs::add(c, super::jobs::Job::Mp3, crate::core::youtube::downloads())));
    s.on_downloads_folder(|| {
        let dir = crate::core::mp3::export_dir();
        let _ = std::fs::create_dir_all(&dir);
        crate::open_url(&dir.to_string_lossy());
    });
    s.on_dl_stop(|| on(super::jobs::stop));
    s.on_set_library_tab(|t| {
        on(move |c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_library_tab(t.clone());
            }
            if c.page == Page::Library {
                pages::library(c);
            }
        });
    });
    s.on_set_local_tab(|t| {
        on(move |c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_local_tab(t);
            }
            pages::local(c);
        });
    });

    // ---- transport
    s.on_toggle_play(|| on(toggle_play));
    s.on_swipe(|dir| player_cmd_swipe(dir));
    s.on_haptic(|kind| {
        #[cfg(target_os = "android")]
        i_slint_backend_android_activity::haptic(kind);
        #[cfg(not(target_os = "android"))]
        let _ = kind;
    });
    s.on_next(|| {
        on(move |c| {
            if super::jam::control(c, Ask::Next) {
                return;
            }
            c.np_dir = (1, Some(Instant::now()));
            player_cmd!(c, |p| p.next())
        })
    });
    s.on_prev(|| {
        on(move |c| {
            if super::jam::control(c, Ask::Prev) {
                return;
            }
            c.np_dir = (-1, Some(Instant::now()));
            player_cmd!(c, |p| p.prev())
        })
    });
    s.on_seek(|ms| on(move |c| seek_to(c, ms.max(0) as u64)));
    s.on_seek_by(|d| on(move |c| seek_by(c, d as i64)));
    s.on_set_volume(|v| {
        on(move |c| {
            c.muted_from = None;
            set_volume(c, v.clamp(0, 100) as u8);
        });
    });
    s.on_toggle_mute(|| on(toggle_mute));
    s.on_toggle_shuffle(|| on(toggle_shuffle));
    s.on_cycle_repeat(|| on(cycle_repeat));
    s.on_like_current(|| {
        on(|c| {
            if let Some(t) = super::hearts::playing(c) {
                let at = super::hearts::hot_at(c);
                super::hearts::press(c, "", t, at);
            }
        })
    });
    s.on_open_np_album(|| {
        on(move |c| {
            let np = c.np.clone();
            let page = if crate::core::youtube::is_streamed(&np.album_uri) {
                Page::Album(np.album_uri)
            } else if let Some(("album", id)) = crate::core::model::split_uri(&np.album_uri) {
                Page::Album(id.to_string())
            } else if np.source == Source::Local && !np.album_uri.is_empty() {
                Page::LocalAlbum(np.album_uri)
            } else {
                return;
            };
            c.navigate(page, true);
            let art = c.ui().filter(|ui| ui.global::<State>().get_np_has_art()).map(|ui| ui.global::<State>().get_np_art());
            pages::known(c, &np.album, art);
        });
    });
    s.on_open_np_artist(|| {
        on(move |c| {
            let (uri, name) = (c.np.artist_uri.clone(), if c.np.main_artist.is_empty() { c.np.artist.clone() } else { c.np.main_artist.clone() });
            // (A YouTube Music artist's page takes its whole uri.)
            let id = if crate::core::youtube::is_streamed(&uri) || uri.starts_with("spotify:artist:") { uri } else { String::new() };
            open_artist(c, &name, &id);
        });
    });
    s.on_open_row_artist(|list, i| {
        on(move |c| {
            let Some(t) = c.rows(&list).and_then(|(r, _)| r.get(i.max(0) as usize)).cloned() else { return };
            let (name, id) = t.artists.first().cloned().unwrap_or_else(|| (t.artist_names(), String::new()));
            open_artist(c, &name, &id);
        });
    });
    s.on_set_panel(|p| on(move |c| set_panel(c, &p)));
    s.on_lyric_seek(|ms| on(move |c| seek_to(c, ms.max(0) as u64)));
    s.on_queue_play(|i| {
        on(move |c| {
            play_queued(c, i.max(0) as usize);
        });
    });
    s.on_queue_remove(|i| on(move |c| c.svc.player.local_remove(i as usize)));
    s.on_queue_move(|from, to| on(move |c| c.svc.player.local_move(from.max(0) as usize, to.max(0) as usize)));
    s.on_queue_clear(|| on(move |c| c.svc.player.local_clear()));
    s.on_toggle_mini(|| on(toggle_mini));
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
    s.on_show_spotify_window(|| on(login));
    s.on_check_updates(|| on(|c| super::updates::check(c, true)));
    s.on_install_update(|| on(super::updates::install));
    s.on_open_instagram(|| {
        crate::open_url("https://www.instagram.com/agyt___/");
    });

    // ---- account
    s.on_login(|| on(login));
    s.on_yt_login(|| on(youtube_sign_in));
    s.on_yt_logout(|| on(youtube_sign_out));
    s.on_save_log(|| {
        on(|c| match crate::system::logbuf::save("Liquify", env!("CARGO_PKG_VERSION")) {
            Ok(path) => {
                log::info!("problem report saved to {}", path.display());
                // (No other app can open a file of Liquify's there: it's sent.)
                #[cfg(target_os = "android")]
                if let Err(e) = crate::android_web::send_report(&path.file_name().unwrap_or_default().to_string_lossy()) {
                    c.error(e);
                }
                #[cfg(not(target_os = "android"))]
                c.toast_link("Problem report saved", "Open", url::Url::from_file_path(&path).map(String::from).unwrap_or_default());
            }
            Err(e) => c.error(anyhow::anyhow!("Couldn't save the log: {e}")),
        })
    });
    s.on_login_player(|| on(|c| sign_in(c, SignInVia::Window)));
    s.on_pair_phone(|| on(pair_phone));
    #[cfg(target_os = "android")]
    s.on_scan_code(|| {
        if let Err(e) = crate::android_web::scan_code() {
            on(move |c| c.error(e));
        }
    });
    s.on_pair_close(|| on(pair_close));
    s.on_logout(|| on(logout));
    // The plan as Spotify reports it for the account. (This used to forget
    // the plan and log in a playback session to find it again: for a Free
    // account that stopped Spotify's player mid-song and failed.)
    s.on_recheck_plan(|| {
        on(move |c| {
            let (sp, e) = (c.svc.spotify.clone(), c.svc.player.engine.clone());
            c.spawn(
                async move {
                    let plan = sp.plan_now().await?;
                    e.start(None, Some(plan.clone())).await?;
                    Ok::<_, anyhow::Error>(plan)
                },
                |c, r| match r {
                    Ok(p) => {
                        if let Some(ui) = c.ui() {
                            ui.global::<State>().set_plan(ss(super::plan_label(&p)));
                        }
                        c.toast(format!("Your plan: Spotify {}", super::plan_label(&p)), false)
                    }
                    Err(e) => c.error(e),
                },
            );
        });
    });
    s.on_new_playlist(|| {
        on(move |c| {
            let local = c.page == Page::Local || pages::not_logged_in(c) || pages::youtube_source(c);
            ask_playlist_name(c, if local { PromptFor::LocalPlaylist(None) } else { PromptFor::SpotifyPlaylist });
        });
    });
    s.on_detail_rename(|| {
        on(move |c| {
            let local = c.detail.local_playlist.is_some();
            c.prompt = Some(if local { PromptFor::RenameLocal } else { PromptFor::RenameSpotify });
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_prompt_title(ss("Rename playlist"));
                s.set_prompt_text(s.get_d_title());
                s.set_prompt_action(ss("Save"));
                s.set_prompt_open(true);
            }
        })
    });
    s.on_detail_export(|| {
        on(move |c| {
            let Some(id) = c.detail.local_playlist else { return };
            let lib = c.svc.library.clone();
            // Beside the MP3s Liquify saves, in the Music folder.
            let dir = crate::core::mp3::export_dir().with_file_name("Playlists");
            c.spawn(async move { tokio::task::spawn_blocking(move || crate::core::m3u::export(&lib, id, &dir)).await? }, |c, r| match r {
                Ok(file) => {
                    let msg = format!("Saved as {}", file.display());
                    if cfg!(target_os = "android") {
                        return c.toast(msg, false);
                    }
                    c.toast_link(msg, "Show", file.parent().unwrap_or(&file).to_string_lossy().into_owned());
                }
                Err(e) => c.error(e),
            });
        })
    });
    s.on_import_playlist(|| on(|c| import_playlists(c, None)));
    s.on_detail_delete(|| {
        on(move |c| {
            let Some(id) = c.detail.local_playlist else { return };
            let lib = c.svc.library.clone();
            c.spawn(async move { tokio::task::spawn_blocking(move || lib.lock().delete_playlist(id)).await? }, |c, r| match r {
                Ok(()) => {
                    c.toast("Playlist deleted", false);
                    let Some(ui) = c.ui() else { return };
                    let s = ui.global::<State>();
                    // (A phone's Library lists them, too: back to wherever it was opened.)
                    if s.get_phone() {
                        return c.go_back();
                    }
                    s.set_local_tab(ss("playlists"));
                    c.navigate(Page::Local, false);
                }
                Err(e) => c.error(e),
            });
        })
    });
    s.on_prompt_cancel(|| {
        on(move |c| {
            c.prompt = None;
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_prompt_open(false);
                ui.invoke_focus_root();
            }
        });
    });
    s.on_prompt_accept(|text| on(move |c| prompt_accept(c, text.trim().to_string())));

    // ---- settings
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
    ui.global::<State>().on_squiggle(|width, played, drift, height| super::themes::squiggle(width, played, drift, height).into());
    ui.global::<super::slint_ui::Visual>().on_turn(|by| on(move |c| super::visuals::turn(c, by)));
    s.on_set_toggle(|name, v| {
        on(move |c| {
            update_settings(c, |s| match name.as_str() {
                "normalisation" => s.normalisation = v,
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
                super::visualizer::refresh(c);
            }
            if name == "frozen"
                && let Some(ui) = c.ui()
            {
                ui.global::<State>().set_greeting(ss(super::home_greeting()));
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
    s.on_dismiss_toast(|| {
        on(move |c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_toast_visible(false);
            }
        });
    });
    s.on_quit(quit);
    s.on_open_in_spotify(|section| {
        on(move |_c| {
            // Spotify's own app (or the user's browser) via the desktop:
            // Liquify's built-in Spotify player has no window to show.
            let path = match section.as_str() {
                "playlists" => "collection/playlists",
                "albums" => "collection/albums",
                "artists" => "collection/artists",
                "liked" => "collection/tracks",
                "search" => "search",
                _ => "",
            };
            crate::open_url(&format!("https://open.spotify.com/{path}"));
        })
    });
    s.on_toast_act(|| {
        on(move |c| {
            if let Some(link) = c.toast_link_shown.take() {
                if link == super::hearts::UNDO {
                    super::hearts::undo(c);
                    return; // (Its own message follows.)
                }
                #[cfg(target_os = "android")]
                if link == super::ME {
                    if let Some(ui) = c.ui() {
                        ui.global::<State>().set_toast_visible(false);
                    }
                    return super::phone::me(c);
                }
                if link == super::SPOTIFY_SIGNIN {
                    login(c);
                } else if link == super::SPOTIFY_PLAYER_SIGNIN {
                    sign_in(c, SignInVia::Window);
                } else if link == super::SPOTIFY_BROWSER_SIGNIN {
                    sign_in(c, SignInVia::Browser);
                } else if link == super::updates::INSTALL {
                    super::updates::install(c);
                } else if link == super::updates::RESTART {
                    super::updates::restart();
                } else {
                    crate::open_url(&link);
                }
            }
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_toast_visible(false);
            }
        })
    });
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
        // remember the window size (not the mini player's)
        if let Some(ui) = c.ui() {
            let mini = ui.global::<State>().get_mini_mode();
            let size = if mini { c.saved_size } else { Some(ui.window().size().to_logical(ui.window().scale_factor())) };
            if let Some(sz) = size {
                update_settings(c, |s| {
                    s.window_width = sz.width.round() as u32;
                    s.window_height = sz.height.round() as u32;
                });
            }
        }
    });
    let _ = slint::quit_event_loop();
}

pub(crate) fn play_row(c: &mut Ctx, list: &str, idx: usize) {
    // (From a search field: Space and the rest are the player's again.)
    if let Some(ui) = c.ui() {
        ui.invoke_focus_root();
    }
    c.np_dir = (0, Some(Instant::now()));
    if list.starts_with("search:") {
        remember_current_search(c);
    }
    if list == "queue" {
        return play_queued(c, idx);
    }
    let Some((items, idx, ctx)) = c.in_order(list, idx) else { return };
    // (A song Spotify keeps from this country plays from elsewhere: Player::play_index.)
    player_cmd!(c, |p| p.play_index(items, idx, ctx));
}

/// The `i`-th song of the queue shown plays now, and what's after it follows.
fn play_queued(c: &mut Ctx, i: usize) {
    if c.np.own_queue {
        c.svc.player.local_jump(i);
    } else {
        player_cmd!(c, |p| p.list_jump(i));
    }
}

/// YouTube Music's search for `t` (the listener's own YouTube Music, in its app or site).
pub(crate) fn youtube_music_link(t: &crate::core::model::Track) -> String {
    crate::playback::elsewhere::youtube_music_link(t)
}

/// Shuffle's first song: any of `candidates` (indices into `rows`) but the
/// one playing now, when there's another to choose (shuffling the list
/// you're listening to should change the song).
fn shuffle_start(rows: &[crate::core::model::Track], candidates: &[usize], playing: &str) -> Option<usize> {
    let others: Vec<usize> = candidates.iter().copied().filter(|&i| playing.is_empty() || rows[i].target() != playing).collect();
    let pool = if others.is_empty() { candidates } else { &others };
    (!pool.is_empty()).then(|| pool[rand::random_range(0..pool.len())])
}

/// The open list's Play and Shuffle, as Apple Music has them: Play plays it
/// in order from the top (shuffle off), Shuffle plays it shuffled from a
/// random song (never the one already playing). Both always do exactly
/// that, whatever shuffle was left at before (the player bar's toggle, or
/// Spotify's own per-list setting, which made Play shuffle after the first
/// song). The button shows that it's starting until the music does, and a
/// second press meanwhile is taken as the same press.
fn detail_play(c: &mut Ctx, shuffle: bool) {
    detail_start(c, shuffle, false);
}

/// The open list in Smart Shuffle: shuffled, with recommended songs mixed
/// in (Spotify's own for its lists; songs from the library for local ones).
fn detail_smart(c: &mut Ctx) {
    detail_start(c, true, true);
}

fn detail_start(c: &mut Ctx, shuffle: bool, smart: bool) {
    let kind = if smart { "smart" } else if shuffle { "shuffle" } else { "play" };
    let key = detail_key(c);
    if let Some((k, what, at)) = &c.starting
        && *k == key
        && *what == kind
        && at.elapsed() < std::time::Duration::from_millis(1500)
    {
        return;
    }
    let rows = c.in_order("detail", 0).map(|(r, ..)| r).unwrap_or_default();
    let playing = if c.np.active() { c.np.target.clone() } else { String::new() };
    // (In an order of its own, no longer Spotify's list.)
    let uri = if c.sort == Default::default() { c.detail.uri.clone() } else { String::new() };
    // Local files and YouTube Music (Spotify's lists too, when it plays everything):
    // Liquify's own queue.
    let all_local = !rows.is_empty() && (c.svc.player.youtube_all() || rows.iter().all(|t| t.is_local() || crate::core::youtube::is_streamed(&t.uri)));
    // The player bar's shuffle shows the new state at once.
    c.intents.want_shuffle(shuffle, Instant::now());
    c.intents.want_smart(smart, Instant::now());
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_shuffle(shuffle);
        ui.global::<State>().set_smart_shuffle(smart);
    }
    if all_local || (uri.is_empty() && !rows.is_empty()) {
        let all: Vec<usize> = (0..rows.len()).collect();
        let start = if shuffle { shuffle_start(&rows, &all, &playing).unwrap_or(0) } else { 0 };
        let p = c.svc.player.clone();
        starting(c, key, kind, async move {
            p.play_list_as(rows, start, Some(uri).filter(|u| !u.is_empty()), shuffle, smart).await
        });
        return;
    }
    if uri.is_empty() {
        return;
    }
    // Spotify Free (the web player): a list shown here starts at a row, as
    // a song clicked in it does: exact, shown at once, and "Up next" known.
    // (The page's own play button would pause a list that's already
    // playing, and with Spotify's per-list shuffle on it starts anywhere.)
    let list = uri.starts_with("spotify:playlist:") || uri.starts_with("spotify:album:") || uri.ends_with(":collection");
    if list && c.svc.player.engine.is_webplayer() {
        let playable: Vec<usize> = rows.iter().enumerate().filter(|(_, t)| !t.is_local() && t.playable).map(|(i, _)| i).collect();
        if !playable.is_empty() {
            let start = if shuffle { shuffle_start(&rows, &playable, &playing).unwrap_or(playable[0]) } else { playable[0] };
            let p = c.svc.player.clone();
            starting(c, key, kind, async move {
                p.play_list(rows, start, Some(uri)).await?;
                // Spotify keeps shuffle per list: set once this one is in
                // (the web player waits for the start).
                if smart { p.set_smart_shuffle(true).await } else { p.set_shuffle(shuffle).await }
            });
            return;
        }
    }
    let p = c.svc.player.clone();
    starting(c, key, kind, async move {
        p.play_context(&uri, shuffle).await?;
        if smart { p.set_smart_shuffle(true).await } else { Ok(()) }
    });
}

/// Every song of the open list downloaded (or saved as MP3): the whole list, also the part
/// not shown yet (Liked Songs: the whole library of saved songs).
fn detail_jobs(c: &mut Ctx, job: super::jobs::Job) {
    use crate::core::youtube;
    let uri = c.detail.uri.clone();
    let rows = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
    if uri.is_empty() {
        return super::jobs::add(c, job, rows);
    }
    c.toast("Getting the list's songs…", false);
    let (sp, yt, list) = (c.svc.spotify.clone(), c.svc.player.youtube.clone(), uri.clone());
    c.spawn(
        async move {
            let uri = list;
            if youtube::is_streamed(&uri) {
                yt.tracks_of(&uri).await
            } else {
                catalog::tracks_of(&sp, &uri).await
            }
        },
        move |c, r| match r {
            Ok(all) => super::jobs::add(c, job, all),
            // (The songs shown, at least.)
            Err(e) if !rows.is_empty() => {
                log::info!("all of {uri}: {e:#}");
                super::jobs::add(c, job, rows)
            }
            Err(e) => c.error(e),
        },
    );
}

/// Downloads' Play and Shuffle: the downloaded songs in Liquify's own queue (Shuffle starts
/// anywhere but the song playing).
fn downloads_play(c: &mut Ctx, shuffle: bool) {
    let rows = crate::core::youtube::downloads();
    if rows.is_empty() {
        return;
    }
    let playing = if c.np.active() { c.np.target.clone() } else { String::new() };
    let all: Vec<usize> = (0..rows.len()).collect();
    let start = if shuffle { shuffle_start(&rows, &all, &playing).unwrap_or(0) } else { 0 };
    c.intents.want_shuffle(shuffle, Instant::now());
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_shuffle(shuffle);
    }
    let p = c.svc.player.clone();
    c.spawn(async move { p.play_list_as(rows, start, None, shuffle, false).await }, |c, r| {
        if let Err(e) = r {
            c.player_error(e);
        }
    });
}

/// Which list the detail page shows ("" on other pages).
pub(crate) fn detail_key(c: &Ctx) -> String {
    match &c.page {
        Page::Album(id) => format!("album:{id}"),
        Page::Playlist(id) => format!("playlist:{id}"),
        Page::Liked(shelf) => if *shelf == super::liked::Shelf::All { "liked".into() } else { format!("liked:{}", shelf.name()) },
        Page::Artist(id) => format!("artist:{id}"),
        Page::LocalAlbum(k) => format!("local-album:{k}"),
        Page::LocalPlaylist(n) => format!("local-playlist:{n}"),
        _ => String::new(),
    }
}

/// Run a Play/Shuffle start, with the button showing it until the music
/// starts (nowplaying.rs clears it), it fails, or 15 s pass.
fn starting(c: &mut Ctx, key: String, kind: &'static str, fut: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static) {
    let at = Instant::now();
    c.starting = Some((key, kind, at));
    super::show_starting(c);
    c.spawn(fut, move |c, r| {
        if let Err(e) = r {
            if c.starting.as_ref().is_some_and(|s| s.2 == at) {
                c.starting = None;
                super::show_starting(c);
            }
            c.player_error(e);
        }
    });
    slint::Timer::single_shot(std::time::Duration::from_secs(15), move || {
        on(move |c| {
            if c.starting.as_ref().is_some_and(|s| s.2 == at) {
                c.starting = None;
                super::show_starting(c);
            }
        })
    });
}

fn detail_save(c: &mut Ctx) {
    let uri = c.detail.uri.clone();
    if uri.is_empty() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let saved = !ui.global::<State>().get_d_saved();
    ui.global::<State>().set_d_saved(saved);
    let sp = c.svc.spotify.clone();
    c.spawn(async move { catalog::library_set(&sp, &uri, saved).await }, move |c, r| match r {
        Ok(()) => c.toast(if saved { "Saved to your Spotify library" } else { "Removed from your Spotify library" }, false),
        Err(e) => {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_d_saved(!saved);
            }
            c.error(e);
        }
    });
}

// ------------------------------------------------------------------ transport
// Each control acts on what it shows: the click asks for the opposite of
// the displayed state, which appears at once and is held (interaction.rs)
// until the engine reports it. Asking the engine to "toggle" its own last
// report made a click right after a change do nothing visible.

pub(crate) fn toggle_play(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if !s.get_np_active() {
        player_cmd!(c, |p| p.toggle());
        return;
    }
    let want = !s.get_np_playing();
    if super::jam::control(c, if want { Ask::Play } else { Ask::Pause }) {
        return;
    }
    log::debug!("play/pause pressed: {}", if want { "play" } else { "pause" });
    c.intents.want_playing(want, Instant::now());
    s.set_np_playing(want);
    nowplaying::retick(c);
    if want {
        player_cmd!(c, |p| p.play());
    } else {
        player_cmd!(c, |p| p.pause());
    }
}

pub(crate) fn seek_to(c: &mut Ctx, ms: u64) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let dur = s.get_np_duration_ms().max(0) as u64;
    let ms = if dur > 0 { ms.min(dur) } else { ms };
    if super::jam::control(c, Ask::Seek(ms)) {
        return;
    }
    c.intents.want_seek(ms, Instant::now());
    super::nowplaying::set_position(c, &s, ms);
    player_cmd!(c, |p| p.seek(ms));
}

fn seek_by(c: &mut Ctx, delta: i64) {
    let Some(ui) = c.ui() else { return };
    let pos = ui.global::<State>().get_np_position_ms() as i64;
    seek_to(c, (pos + delta).max(0) as u64);
}

/// Volume: shown at once; sends are coalesced so a drag keeps one command
/// in flight, and the value is saved once the drag settles.
pub(crate) fn set_volume(c: &mut Ctx, v: u8) {
    c.intents.want_volume(v, Instant::now());
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_volume(v as i32);
    }
    c.volume_pending = Some(v);
    if !c.volume_sending {
        send_volume(c);
    }
}

fn send_volume(c: &mut Ctx) {
    let Some(v) = c.volume_pending.take() else {
        c.volume_sending = false;
        return;
    };
    c.volume_sending = true;
    let p = c.svc.player.clone();
    c.spawn(async move { p.set_volume_persist(v, false).await }, move |c, r| {
        if let Err(e) = r {
            c.player_error(e);
        }
        if c.volume_pending.is_some() {
            send_volume(c);
        } else {
            c.volume_sending = false;
            c.spawn(
                async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if config::load_settings().local_volume != v {
                            let _ = config::change_settings(|st| st.local_volume = v);
                        }
                    })
                    .await;
                },
                |_, _| {},
            );
        }
    });
}

/// The shuffle button, as in Spotify's apps: off → shuffle → Smart Shuffle
/// (where the list allows it) → off.
fn toggle_shuffle(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let now = Instant::now();
    let (shuffle, smart) = (s.get_shuffle(), s.get_smart_shuffle());
    let to_smart = shuffle && !smart && s.get_can_smart_shuffle();
    let want = !shuffle || to_smart;
    c.intents.want_shuffle(want, now);
    c.intents.want_smart(to_smart, now);
    s.set_shuffle(want);
    s.set_smart_shuffle(to_smart);
    if to_smart {
        player_cmd!(c, |p| p.set_smart_shuffle(true));
    } else {
        player_cmd!(c, |p| p.set_shuffle(want));
    }
}

fn cycle_repeat(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let shown = match s.get_repeat().as_str() {
        "all" => Repeat::All,
        "one" => Repeat::One,
        _ => Repeat::Off,
    };
    let next = shown.cycle();
    c.intents.want_repeat(next, Instant::now());
    s.set_repeat(ss(match next {
        Repeat::Off => "off",
        Repeat::All => "all",
        Repeat::One => "one",
    }));
    player_cmd!(c, |p| p.set_repeat(next));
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
    let dark = super::themes::dark(ui.global::<super::slint_ui::Skin>().get_now().appearance, dark);
    s.set_s_appearance(st.appearance.min(2) as i32);
    s.set_dark(dark);
    s.set_s_reduce_motion_system(c.system_reduce_motion);
    s.set_reduce_motion(st.reduce_motion || c.system_reduce_motion);
}

fn open_device_picker(c: &mut Ctx, x: f32, y: f32) {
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

/// The sleep timer's choices, at (x, y).
pub(super) fn open_sleep_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let label = |m: u64| match m {
        60 => "1 hour".to_string(),
        120 => "2 hours".to_string(),
        m => format!("{m} minutes"),
    };
    let mut entries: Vec<_> = [15, 30, 45, 60, 120].into_iter().map(|m| menu_entry(&format!("sleep:{m}"), &label(m), ic.get_clock(), false)).collect();
    if c.sleep.is_some() {
        entries.push(menu_entry("sleep:0", "Turn off the timer", ic.get_close(), true));
    }
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Pause the music in".into(), entries, x, y);
}

/// Waits `long` by the clock on the wall, looking every `step`: timers stand still while the
/// computer is suspended.
async fn wait_awake_or_not(long: std::time::Duration, step: std::time::Duration, clock: impl Fn() -> std::time::SystemTime) {
    let (from, end) = (std::time::Instant::now(), clock() + long);
    while clock() < end && from.elapsed() < long {
        tokio::time::sleep(step.min(long - from.elapsed().min(long))).await;
    }
}

/// Pause the music in `minutes` (0: never mind).
fn set_sleep(c: &mut Ctx, minutes: u64) {
    if let Some(old) = c.sleep.take() {
        old.abort();
    }
    let Some(ui) = c.ui() else { return };
    ui.global::<State>().set_sleep_at(ss(""));
    if minutes == 0 {
        return c.toast("Sleep timer off", false);
    }
    let at = super::clock_in(minutes);
    ui.global::<State>().set_sleep_at(ss(&at));
    c.toast(format!("The music pauses at {at}"), false);
    let p = c.svc.player.clone();
    // (Paused from the timer itself: a phone with its screen off may not run the UI.)
    let task = c.svc.rt.spawn(async move {
        wait_awake_or_not(std::time::Duration::from_secs(minutes * 60), std::time::Duration::from_secs(5), std::time::SystemTime::now).await;
        if let Err(e) = p.pause().await {
            log::warn!("sleep timer: {e:#}");
        }
        let _ = slint::invoke_from_event_loop(|| {
            on(|c| {
                c.sleep = None;
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_sleep_at(ss(""));
                }
            })
        });
    });
    c.sleep = Some(task.abort_handle());
}

thread_local! {
    /// The effects as shown (saved when a drag ends, applied as it moves).
    static FX: std::cell::RefCell<crate::playback::effects::EffectsSettings> = std::cell::RefCell::new(config::load_settings().effects);
}

fn fx_preset_label(id: &str) -> &'static str {
    crate::playback::effects::PRESETS.iter().find(|p| p.0 == id).map(|p| p.1).unwrap_or("Custom")
}

/// Show the effects as set, apply them to the running filter, and save
/// them when `done` (a drag's end, a click).
fn apply_fx(c: &mut Ctx, done: bool) {
    let fx = FX.with(|f| f.borrow().clone().sanitized());
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_fx_enabled(fx.enabled);
        s.set_fx_preset_label(ss(fx_preset_label(&fx.preset)));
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
                ui.global::<State>().set_fx_status(ss(&format!("Couldn't start the effects: {e}")));
                c.error(format!("Sound effects: {e}"));
            }
            Err(e) => log::warn!("effects: {e:#}"),
        }
    });
}

/// Slowed + reverb's controls (Settings → Sound).
fn show_slow(s: &State, w: &crate::playback::effects::SlowReverb) {
    s.set_fx_slow(w.on);
    s.set_fx_slow_speed(w.speed);
    s.set_fx_slow_wet(w.wet);
    s.set_fx_slow_decay(w.decay);
    s.set_fx_slow_predelay(w.predelay);
    s.set_fx_slow_low_cut(w.low_cut);
    s.set_fx_slow_high_cut(w.high_cut);
}

fn open_fx_preset_picker(c: &mut Ctx, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    let current = FX.with(|f| f.borrow().preset.clone());
    let entries = crate::playback::effects::PRESETS.iter().map(|(id, label, _)| menu_choice(&format!("fxp:{id}"), label, ic.get_sparkle(), *id == current)).collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, "Equalizer preset".into(), entries, x, y);
}

fn open_bitrate_picker(c: &mut Ctx, x: f32, y: f32) {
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

/// Signs in to the person's own YouTube Music, on Google's page (playback/ytlogin.rs).
fn youtube_sign_in(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_yt_signing_in() {
        return;
    }
    s.set_yt_signing_in(true);
    let yt = c.svc.player.youtube.clone();
    c.spawn(
        async move {
            let session = crate::playback::ytlogin::sign_in().await?;
            yt.sign_in(&session).await
        },
        |c, r| {
            // (The account first: the button never goes back to "Sign in" in between.)
            show_youtube_account(c);
            let Some(ui) = c.ui() else { return };
            ui.global::<State>().set_yt_signing_in(false);
            match r {
                Ok(name) => {
                    c.toast(if name.is_empty() { "Signed in to YouTube Music".to_string() } else { format!("Signed in to YouTube Music as {name}") }, false);
                    super::hearts::load_account(c);
                    super::hearts::send_youtube(c);
                    c.refresh_rows();
                    // Its pages are the account's from here on.
                    (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
                    c.home_youtube.clear();
                    if matches!(c.page, Page::Home | Page::Library) {
                        c.reload();
                    }
                }
                Err(e) if e.to_string() == crate::playback::ytlogin::CLOSED => {}
                Err(e) => c.toast(format!("YouTube Music sign-in: {e:#}"), true),
            }
        },
    );
}

fn youtube_sign_out(c: &mut Ctx) {
    c.svc.player.youtube.sign_out();
    (c.home_youtube_at, c.home_youtube_shelves) = (None, vec![]);
    c.home_youtube.clear();
    show_youtube_account(c);
    let lost = super::hearts::signed_out(c, Place::YouTube);
    c.toast(super::hearts::signed_out_text("Signed out of YouTube Music", lost), false);
}

fn show_youtube_account(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let account = c.svc.player.youtube.account();
    s.set_yt_signed_in(account.is_some());
    s.set_yt_name(ss(account.map(|a| a.0).unwrap_or_default()));
}

fn toggle_mute(c: &mut Ctx) {
    let cur = c.ui().map(|ui| ui.global::<State>().get_volume().clamp(0, 100) as u8).unwrap_or(c.np.volume);
    let target = match c.muted_from.take().filter(|_| cur == 0) {
        Some(v) => v,
        None if cur > 0 => {
            c.muted_from = Some(cur);
            0
        }
        None => 50,
    };
    set_volume(c, target);
}

/// A swipe on the playing song (see Player::swipe).
fn player_cmd_swipe(dir: i32) {
    on(move |c| {
        if super::jam::control(c, if dir > 0 { Ask::Next } else { Ask::Prev }) {
            return;
        }
        nowplaying::swiped(c, dir);
        let p = c.svc.player.clone();
        c.spawn(async move { p.swipe(dir).await }, |c, r| {
            if let Err(e) = r {
                c.covers.refused();
                nowplaying::follow_covers(c);
                c.player_error(e);
            }
        });
    });
}

pub(crate) fn set_panel(c: &mut Ctx, p: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_np_expanded() && s.get_np_panel() == p {
        s.set_np_panel(ss(""));
        // (The position ticks follow lyrics only while they're shown.)
        nowplaying::retick(c);
        return;
    }
    s.set_np_panel(ss(p));
    s.set_np_expanded(true);
    match p {
        "lyrics" => nowplaying::load_lyrics(c, false),
        "queue" => nowplaying::load_queue(c),
        _ => {}
    }
    nowplaying::retick(c);
}

// ------------------------------------------------------------------ context menu

pub(super) fn open_row_menu(c: &mut Ctx, list: &str, idx: usize, x: f32, y: f32) {
    let Some(t) = c.rows(list).and_then(|(r, _)| r.get(idx)).cloned() else { return };
    let Some(ui) = c.ui() else { return };
    let ic = icons(&ui);
    // (A phone: a tap on the row plays it, its heart is right there; and there's no folder to
    // show.)
    let phone = ui.global::<State>().get_phone();
    let mut e = vec![];
    if list == "np-current" {
        // It's playing already.
    } else if list != "queue" {
        if !phone {
            e.push(menu_entry("play", "Play", ic.get_play(), false));
        }
        if c.svc.player.can_play_next(&t) {
            e.push(menu_entry("next", "Play next", ic.get_next(), false));
        }
        e.push(menu_entry("queue", "Add to queue", ic.get_queue(), false));
    } else if c.np.own_queue {
        if idx > 0 {
            e.push(menu_entry("next", "Play next", ic.get_next(), false));
        }
        e.push(menu_entry("queue-remove", "Remove from queue", ic.get_close(), true));
    }
    let on_album = [Page::Album(t.album_id.clone()), Page::LocalAlbum(t.album_id.clone())].contains(&c.page);
    if t.is_local() {
        if !on_album {
            e.push(menu_entry("album", "Go to album", ic.get_album(), false));
        }
        if !phone {
            e.push(menu_entry("folder", "Show in folder", ic.get_folder(), false));
        }
    } else if crate::core::youtube::is_streamed(&t.uri) {
        e.push(menu_entry("radio", "Start radio", ic.get_radio(), false));
        if !t.album_id.is_empty() && !on_album {
            e.push(menu_entry("album", "Go to album", ic.get_album(), false));
        }
        if t.artists.first().is_some_and(|(_, id)| !id.is_empty() && c.page != Page::Artist(id.clone())) {
            e.push(menu_entry("artist", "Go to artist", ic.get_artist(), false));
        }
        if crate::core::soundcloud::is_soundcloud(&t.uri) {
            e.push(menu_entry("open-soundcloud", "Open in SoundCloud", ic.get_globe(), false));
        } else {
            e.push(menu_entry("open-youtube", "Open in YouTube Music", ic.get_globe(), false));
        }
    } else {
        if !t.album_id.is_empty() && !on_album {
            e.push(menu_entry("album", "Go to album", ic.get_album(), false));
        }
        if t.artists.first().is_some_and(|(_, id)| !id.is_empty() && c.page != Page::Artist(id.clone())) {
            e.push(menu_entry("artist", "Go to artist", ic.get_artist(), false));
        }
        e.push(menu_entry("open-web", "Open in Spotify web", ic.get_globe(), false));
        // Kept from this country by Spotify: the listener's YouTube Music has it.
        if !t.playable && !c.svc.player.plays_elsewhere(&t) {
            e.push(menu_entry("youtube-music", "Find on YouTube Music", ic.get_globe(), false));
        }
    }
    // Any song goes into a playlist kept here; a Spotify one into the account's too.
    let account = in_account(c, &t);
    if account {
        e.push(menu_entry("add-spotify", "Add to playlist…", ic.get_playlist(), false));
    }
    if !(account && phone) {
        let label = if account { "Add to local playlist…" } else { "Add to playlist…" };
        e.push(menu_entry("add-local", label, ic.get_playlist(), false));
    }
    if list == "detail" && c.detail.editable && (c.detail.local_playlist.is_some() || !c.detail.playlist_id.is_empty()) {
        e.push(menu_entry("remove", "Remove from this playlist", ic.get_close(), true));
    }
    // (A finger has no right click on the heart: here is the way to its card, too. With no
    // account a like has one place to be.)
    let signed = super::hearts::signed(c);
    if !phone || list.starts_with("home:") {
        let (liked, _, _) = c.heart_of(list, t.target(), signed);
        e.push(menu_entry("like", if liked { "Remove like" } else { "Like" }, if liked { ic.get_heart_fill() } else { ic.get_heart() }, false));
    }
    if !phone || signed.any() {
        e.push(menu_entry("heart", "Where it's liked…", ic.get_library(), false));
    }
    if phone && crate::core::model::share_link(&t.uri).is_some() {
        e.push(menu_entry("share", "Share…", ic.get_share(), false));
    }
    // Any song but a file already here (a Spotify one through its match on YouTube Music).
    if crate::core::youtube::can_download(&t) {
        let kept = crate::core::youtube::is_downloaded(&t.uri);
        e.push(menu_entry("mp3", "Save as MP3", ic.get_file(), false));
        e.push(menu_entry("download", if kept { "Remove download" } else { "Download" }, if kept { ic.get_close() } else { ic.get_import() }, kept));
    }
    if phone {
        e.sort_by_key(|m| (m.danger, super::phone::rank(&m.id)));
    }
    c.menu_target = Some((list.to_string(), idx));
    c.menu_mode = "row".into();
    let head = song_head(c, list, idx, &t, None);
    show_menu(c, head, e, x, y);
}

/// Whether `t` can go into a playlist of the Spotify account.
fn in_account(c: &Ctx, t: &crate::core::model::Track) -> bool {
    t.uri.starts_with("spotify:track:") && c.ui().is_some_and(|ui| ui.global::<State>().get_logged_in())
}

/// The playlists a song can go into, as a menu at (x, y): the account's own (`account`), or
/// those kept on this device. A pick adds it (`menu_pick`).
fn add_to_playlist_picker(c: &mut Ctx, list: &str, idx: usize, account: bool, x: f32, y: f32) {
    let Some(t) = c.rows(list).and_then(|(r, _)| r.get(idx)).cloned() else { return };
    c.menu_target = Some((list.to_string(), idx));
    c.menu_mode = "row".into();
    const TITLE: Option<&str> = Some("Add to playlist");
    let Some(ui) = c.ui() else { return };
    let phone = ui.global::<State>().get_phone();
    if !account || phone {
        let (lib, list) = (c.svc.library.clone(), list.to_string());
        c.spawn(async move { tokio::task::spawn_blocking(move || pages::local_playlists(&lib.lock())).await.unwrap_or_default() }, move |c, mut kept| {
            let Some(ui) = c.ui() else { return };
            let ic = icons(&ui);
            let new = if account { "New playlist on this phone…" } else { "New playlist…" };
            let mut entries = vec![menu_entry("lpl:new", new, ic.get_plus(), false)];
            // (A phone has the account's in the same list.)
            let mut cards = if account { account_playlists(c) } else { vec![] };
            entries.extend(cards.iter().map(|p| menu_entry(&format!("pl:{}", p.id), &p.title, ic.get_playlist(), false)));
            entries.extend(kept.iter().map(|p| menu_entry(&format!("lpl:{}", p.id), &p.title, ic.get_playlist(), false)));
            let head = song_head(c, &list, idx, &t, TITLE);
            show_menu(c, head, entries, x, y);
            if phone {
                if account {
                    kept.iter_mut().for_each(|p| p.subtitle.push_str(" · on this phone"));
                }
                cards.insert(0, Card::default());
                cards.extend(kept);
                let m = c.set_cards("menu", cards);
                ui.global::<State>().set_menu_cards(m);
            }
        });
        return;
    }
    let icon = icons(&ui).get_playlist();
    let entries: Vec<_> = account_playlists(c).iter().map(|p| menu_entry(&format!("pl:{}", p.id), &p.title, icon.clone(), false)).collect();
    if entries.is_empty() {
        c.toast("You don't have playlists of your own yet. Create one in Your Library.", true);
        return;
    }
    let head = song_head(c, list, idx, &t, TITLE);
    show_menu(c, head, entries, x, y);
}

/// The account's playlists that are the listener's own, to pick one from.
fn account_playlists(c: &Ctx) -> Vec<Card> {
    let my = c.me.as_ref().map(|m| m.id.clone()).unwrap_or_default();
    c.my_playlists.iter().filter(|(_, owner)| *owner == my).map(|(p, _)| p.clone()).collect()
}

/// What a menu is for, at the head of a phone's sheet: its title, a line under it, a picture.
#[derive(Default)]
pub(super) struct Head {
    pub title: String,
    pub sub: String,
    pub image: Option<slint::Image>,
}

impl From<&str> for Head {
    fn from(title: &str) -> Self {
        Head { title: title.into(), ..Default::default() }
    }
}

/// `title`, over the song it's about.
fn song_head(c: &Ctx, list: &str, idx: usize, t: &crate::core::model::Track, title: Option<&str>) -> Head {
    let artist = t.artist_names();
    let (title, sub) = match title {
        Some(what) => (what.to_string(), if artist.is_empty() { t.title.clone() } else { format!("{} · {artist}", t.title) }),
        None => (t.title.clone(), artist),
    };
    // (An album's songs carry its cover, which stands at the head of its page.)
    let page = || {
        let ui = c.ui().filter(|_| list == "detail" && c.detail.album_numbers)?;
        let s = ui.global::<State>();
        s.get_d_has_image().then(|| s.get_d_image())
    };
    Head { title, sub, image: c.row_picture(list, idx).or_else(page) }
}

pub(super) fn show_menu(c: &mut Ctx, head: Head, entries: Vec<super::slint_ui::MenuEntry>, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_menu_title(ss(head.title));
    s.set_menu_sub(ss(head.sub));
    s.set_menu_has_image(head.image.is_some());
    s.set_menu_image(head.image.unwrap_or_default());
    let size = ui.window().size().to_logical(ui.window().scale_factor());
    // On a phone, clear of the status bar and the gesture bar.
    let rect = interaction::menu_rect_in(x, y, entries.len(), size.width, s.get_safe_top(), size.height - s.get_safe_bottom());
    s.set_menu_entries(ModelRc::new(VecModel::from(entries)));
    s.set_menu_cards(Default::default());
    // Reopening at a new place replays the menu's grow-in.
    s.set_menu_open(false);
    s.set_menu_x(rect.x);
    s.set_menu_y(rect.y);
    s.set_menu_max_h(rect.h);
    s.set_menu_open(true);
}

fn menu_pick(c: &mut Ctx, id: &str) {
    if super::phone::pick(c, id) {
        return;
    }
    if let Some(m) = id.strip_prefix("sleep:").and_then(|m| m.parse().ok()) {
        return set_sleep(c, m);
    }
    if let Some(pid) = id.strip_prefix("fxp:") {
        if let Some(eq) = crate::playback::effects::preset(pid) {
            FX.with(|f| {
                let mut f = f.borrow_mut();
                f.eq = eq;
                f.preset = pid.to_string();
            });
            apply_fx(c, true);
        }
        return;
    }
    if let Some(i) = id.strip_prefix("device:").and_then(|i| i.parse::<i32>().ok()) {
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_device_index(i);
            ui.global::<State>().invoke_set_device(i);
        }
        return;
    }
    if let Some(i) = id.strip_prefix("bitrate:").and_then(|i| i.parse::<i32>().ok()) {
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_bitrate_index(i);
            ui.global::<State>().invoke_set_bitrate(i);
        }
        return;
    }
    if let Some(by) = id.strip_prefix("sort:") {
        return c.set_sort(sorting::By::parse(by));
    }
    let Some((list, idx)) = c.menu_target.clone() else { return };
    let Some(t) = c.rows(&list).and_then(|(r, _)| r.get(idx)).cloned() else { return };
    if let Some(pid) = id.strip_prefix("pl:") {
        let (sp, pid, uri) = (c.svc.spotify.clone(), pid.to_string(), t.uri.clone());
        let name = c.my_playlists.iter().find(|(p, _)| p.id == pid).map(|(p, _)| p.title.clone()).unwrap_or_default();
        c.spawn(async move { catalog::playlist_add(&sp, &pid, &[uri]).await }, move |c, r| match r {
            Ok(()) => c.toast(if name.is_empty() { "Added to playlist".to_string() } else { format!("Added to {name}") }, false),
            Err(e) => c.error(e),
        });
        return;
    }
    if let Some(pid) = id.strip_prefix("lpl:") {
        if pid == "new" {
            return ask_playlist_name(c, PromptFor::LocalPlaylist(Some(t)));
        }
        let Ok(pid) = pid.parse::<i64>() else { return };
        let lib = c.svc.library.clone();
        let add = move || {
            let l = lib.lock();
            l.playlist_add_song(pid, &t)?;
            Ok(l.playlists()?.into_iter().find(|p| p.id == pid).map(|p| p.name).unwrap_or_default())
        };
        c.spawn(async move { tokio::task::spawn_blocking(add).await? }, |c, r: anyhow::Result<String>| match r {
            Ok(name) => c.toast(format!("Added to {name}"), false),
            Err(e) => c.error(e),
        });
        return;
    }
    match id {
        "play" => play_row(c, &list, idx),
        "queue" if super::jam::add(c, &t) => {}
        "queue" => {
            let p = c.svc.player.clone();
            c.spawn(async move { p.add_to_queue(t).await }, |c, r| match r {
                Ok(()) => c.toast("Added to the queue", false),
                Err(e) => c.error(e),
            });
        }
        "next" => {
            c.svc.player.play_next(t, (list == "queue").then_some(idx));
            c.toast("Plays next", false);
        }
        "queue-remove" => c.svc.player.local_remove(idx),
        "album" => {
            let art = song_head(c, &list, idx, &t, None).image;
            c.navigate(if t.is_local() { Page::LocalAlbum(t.album_id.clone()) } else { Page::Album(t.album_id.clone()) }, true);
            pages::known(c, &t.album, art);
        }
        "artist" => {
            let (name, id) = t.artists.first().cloned().unwrap_or_else(|| (t.artist_names(), String::new()));
            open_artist(c, &name, &id);
        }
        "like" => {
            let at = c.ui().map(|ui| (ui.global::<State>().get_menu_x(), ui.global::<State>().get_menu_y()));
            super::hearts::press(c, &list, t, at);
        }
        "heart" => {
            // (A phone's sheet isn't beside a heart: its card is in the middle.)
            let at = c.ui().and_then(|ui| {
                let s = ui.global::<State>();
                (!s.get_phone()).then(|| (s.get_menu_x(), s.get_menu_y()))
            });
            super::hearts::open_card(c, &list, idx, at);
        }
        "download" if crate::core::youtube::is_downloaded(&t.uri) => {
            crate::core::youtube::remove_download(&t.uri);
            c.sync_downloads();
            c.toast("Removed from Downloads", false);
            if c.page == Page::Downloads {
                c.reload();
            }
        }
        "share" => {
            if let Some(link) = crate::core::model::share_link(&t.uri) {
                crate::share(&link);
            }
        }
        "download" => super::jobs::add(c, super::jobs::Job::Download, vec![t]),
        "mp3" => super::jobs::add(c, super::jobs::Job::Mp3, vec![t]),
        "folder" => {
            if let Some(dir) = std::path::Path::new(&t.path).parent() {
                crate::open_url(&dir.to_string_lossy());
            }
        }
        "open-web" => {
            if let Some((kind, tid)) = crate::core::model::split_uri(&t.uri) {
                crate::open_url(&format!("https://open.spotify.com/{kind}/{tid}"));
            }
        }
        "youtube-music" => crate::open_url(&youtube_music_link(&t)),
        "open-soundcloud" => {
            if let Some(n) = crate::core::youtube::video_id(&t.uri).and_then(crate::core::soundcloud::number) {
                crate::open_url(&format!("https://w.soundcloud.com/player/?url=https%3A//api.soundcloud.com/tracks/{n}"));
            }
        }
        "open-youtube" => {
            if let Some(v) = crate::core::youtube::video_id(&t.uri) {
                crate::open_url(&format!("https://music.youtube.com/watch?v={v}"));
            }
        }
        "radio" => {
            let card = Card { kind: CardKind::Track, id: t.uri.clone(), uri: t.uri.clone(), ..Default::default() };
            pages::play_card(c, card);
        }
        "add-spotify" | "add-local" => {
            let Some(ui) = c.ui() else { return };
            let (x, y) = (ui.global::<State>().get_menu_x(), ui.global::<State>().get_menu_y());
            add_to_playlist_picker(c, &list, idx, id == "add-spotify", x, y);
        }
        "remove" => {
            if let Some(lp) = c.detail.local_playlist {
                let lib = c.svc.library.clone();
                c.spawn(async move { tokio::task::spawn_blocking(move || lib.lock().playlist_remove_at(lp, idx)).await? }, |c, r| match r {
                    Ok(()) => c.reload(),
                    Err(e) => c.error(e),
                });
            } else {
                // Spotify's public interface removes every copy of a song at
                // once; don't let one click delete more than the row clicked.
                let copies = c.rows(&list).map(|(r, _)| r.iter().filter(|x| x.uri == t.uri).count()).unwrap_or(1);
                if copies > 1 {
                    c.toast(format!("This song is in the playlist {copies} times. Spotify would remove every copy, so remove it in Spotify's app to keep the others."), true);
                    return;
                }
                let (sp, pid, uri, snap) = (c.svc.spotify.clone(), c.detail.playlist_id.clone(), t.uri.clone(), c.detail.snapshot.clone());
                // Shown at once; the queue delivers it (and survives restarts).
                if let Some((rows, _)) = c.rows(&list) {
                    let mut rest = rows.to_vec();
                    rest.remove(idx);
                    let tail = rest.split_off(idx);
                    c.patch_rows(&list, idx, tail, true);
                }
                c.spawn(async move { catalog::playlist_remove(&sp, &pid, &uri, &snap).await }, |c, r| match r {
                    Ok(()) => c.toast("Removed from playlist", false),
                    Err(e) => c.error(e),
                });
            }
        }
        _ => {}
    }
}

fn ask_playlist_name(c: &mut Ctx, which: PromptFor) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_prompt_title(ss(match which {
        PromptFor::SpotifyPlaylist => "New Spotify playlist",
        _ if s.get_phone() => "New playlist on this phone",
        _ => "New local playlist",
    }));
    c.prompt = Some(which);
    s.set_prompt_text(ss(""));
    s.set_prompt_action(ss("Create"));
    s.set_prompt_open(true);
}

fn prompt_accept(c: &mut Ctx, name: String) {
    let which = c.prompt.take();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_prompt_open(false);
        ui.invoke_focus_root();
    }
    if name.is_empty() {
        return;
    }
    match which {
        Some(PromptFor::LocalPlaylist(song)) => {
            let lib = c.svc.library.clone();
            let with = song.is_some();
            let make = move || {
                let lib = lib.lock();
                let id = lib.create_playlist(&name)?;
                song.map_or(Ok(()), |t| lib.playlist_add_song(id, &t))
            };
            c.spawn(async move { tokio::task::spawn_blocking(make).await? }, move |c, r| match r {
                Ok(()) => {
                    c.toast(if with { "Playlist created, with the song in it" } else { "Playlist created" }, false);
                    match c.page {
                        Page::Local => pages::local(c),
                        Page::Library => pages::library(c),
                        _ => {}
                    }
                }
                Err(e) => c.error(e),
            });
        }
        Some(PromptFor::SpotifyPlaylist) => {
            let sp = c.svc.spotify.clone();
            c.spawn(async move { catalog::create_playlist(&sp, &name).await }, |c, r| match r {
                Ok(card) => {
                    c.toast(format!("Created “{}”", card.title), false);
                    if c.page == Page::Library {
                        pages::library(c);
                    }
                }
                Err(e) => c.error(e),
            });
        }
        Some(PromptFor::RenameLocal) => {
            let Some(id) = c.detail.local_playlist else { return };
            let lib = c.svc.library.clone();
            c.spawn(async move { tokio::task::spawn_blocking(move || lib.lock().rename_playlist(id, &name)).await? }, |c, r| match r {
                Ok(()) => c.reload(),
                Err(e) => c.error(e),
            });
        }
        Some(PromptFor::RenameSpotify) => {
            let (sp, id) = (c.svc.spotify.clone(), c.detail.playlist_id.clone());
            c.spawn(async move { catalog::rename_playlist(&sp, &id, &name).await }, |c, r| match r {
                Ok(()) => c.reload(),
                Err(e) => c.error(e),
            });
        }
        None => {}
    }
}

// ------------------------------------------------------------------ account

fn login(c: &mut Ctx) {
    // One sign-in, on Spotify's page in Liquify's window: it signs in Liquify and
    // Spotify's player (the one music plays through) together. A browser sign-in signs
    // in Liquify only, and the player then needs a second one, so the browser is only the
    // fallback, offered when the window is closed without signing in (Spotify's check
    // doesn't always let people through in an app's window).
    sign_in(c, SignInVia::Window);
}

/// Where a Spotify sign-in happens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SignInVia {
    /// Signing in to Liquify: Spotify's page in the person's own browser,
    /// which passes Spotify's reCAPTCHA and often has Spotify's login
    /// already. (In Liquify's window the captcha never let some people
    /// through, reported Nov 2026.) The authorisation comes back through
    /// Liquify's loopback address. Library, browsing and Premium playback
    /// need nothing more.
    Browser,
    /// Spotify Free's player: Spotify's page in Liquify's sign-in window,
    /// which signs in the player's own profile (the web player Free plays
    /// through) and authorises Liquify as well.
    Window,
    /// A quiet check of the player profile's saved session: no window,
    /// and nothing said if it needs the person.
    Silent,
}

/// Until when a Free player that turns out signed out gets its sign-in
/// window at once (the next step of a sign-in in the browser) instead of
/// a toast offering it.
static PLAYER_SIGNIN_NEXT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// The player's sign-in opens by itself if Spotify's player turns out
/// signed out in the next two minutes (it just took over playback).
pub(crate) fn arm_player_signin() {
    *PLAYER_SIGNIN_NEXT.lock().unwrap() = Some(Instant::now() + std::time::Duration::from_secs(120));
}

/// Whether the player's sign-in should open now, as the second step of a
/// browser sign-in (true once). `logged_in`: the player is signed in, so
/// there's no second step.
pub(crate) fn player_signin_next(logged_in: bool) -> bool {
    let mut next = PLAYER_SIGNIN_NEXT.lock().unwrap();
    let due = !logged_in && next.is_some_and(|t| Instant::now() < t);
    if due || logged_in {
        *next = None;
    }
    due
}

/// The Spotify page a browser sign-in waits on, to open again from the
/// Sign in button (a closed tab, a browser on another workspace).
static BROWSER_SIGNIN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Opens `url` in the person's browser. False when nothing could open it
/// (no xdg-open, or no browser set up for web links).
/// Android: the person's browser, by an intent (see `crate::open_url`).
#[cfg(target_os = "android")]
async fn open_in_browser(url: &str) -> bool {
    crate::open_url(url);
    true
}

#[cfg(windows)]
async fn open_in_browser(url: &str) -> bool {
    use crate::system::windows_shell::open;
    let url = url.to_string();
    // (No default browser set: Edge, which is always there.)
    tokio::task::spawn_blocking(move || open(&url).join().unwrap_or(false) || open(&format!("microsoft-edge:{url}")).join().unwrap_or(false)).await.unwrap_or(false)
}

#[cfg(target_os = "linux")]
async fn open_in_browser(url: &str) -> bool {
    let child = tokio::process::Command::new("xdg-open").arg(url).stdin(std::process::Stdio::null()).spawn();
    let mut child = match child {
        Ok(ch) => ch,
        Err(e) => {
            log::warn!("couldn't run xdg-open: {e}");
            return false;
        }
    };
    // xdg-open returns once the browser has the page; one that keeps
    // running (some open the browser in the foreground) is a browser.
    match tokio::time::timeout(std::time::Duration::from_secs(8), child.wait()).await {
        Ok(Ok(status)) if !status.success() => {
            log::warn!("xdg-open couldn't open the sign-in page ({status})");
            false
        }
        _ => true,
    }
}

/// The sign-in's progress, for the Sign in buttons.
fn set_login_stage(stage: &'static str) {
    let _ = slint::invoke_from_event_loop(move || {
        on(move |c| {
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                if s.get_logging_in() {
                    s.set_login_stage(ss(stage));
                }
            }
        })
    });
}

/// How a sign-in ended without signing in.
enum SignInEnd {
    /// The window was closed: not an error.
    Cancelled,
    /// A silent attempt found no live Spotify session.
    NeedsUser,
    /// A silent attempt made way for the person's own (they pressed Sign in meanwhile).
    Superseded,
    Failed(anyhow::Error),
}

/// How long a silent sign-in may take before it counts as needing the person: Spotify's
/// page with a live session redirects in a few seconds; one that hangs (no network, a
/// stalled page) must not hold the Sign in buttons.
const SILENT_SIGNIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The person pressed Sign in while a silent sign-in ran: theirs, once that one ends.
static SIGNIN_NEXT: std::sync::Mutex<Option<SignInVia>> = std::sync::Mutex::new(None);
/// Ends a silent sign-in early (see SIGNIN_NEXT).
static SIGNIN_YIELD: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Remembers whether the person signed out themselves (then Liquify doesn't sign in again
/// by itself when it starts).
fn set_signed_out(on: bool) {
    if config::load_settings().signed_out != on
        && let Err(e) = config::change_settings(|st| st.signed_out = on)
    {
        log::warn!("saving settings failed: {e}");
    }
}

/// Signs in to Spotify (see [`SignInVia`]). The account sign-in happens in
/// the person's browser; Spotify's own page in a small window of Liquify's
/// Spotify component signs in the web player Free plays through (and
/// opens nothing at all when the session saved there is still live).
pub(crate) fn sign_in(c: &mut Ctx, via: SignInVia) {
    // Windows: no sign-in window of Liquify's own (nor a session in it to look for).
    #[cfg(windows)]
    let via = match via {
        SignInVia::Silent => return,
        _ => SignInVia::Browser,
    };
    let silent = via == SignInVia::Silent;
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let engine = c.svc.player.engine.clone();
    if s.get_logging_in() {
        if silent {
            return;
        }
        // A quiet sign-in is running (Liquify just started, or Spotify ended the saved
        // login): it makes way for the person's own at once.
        if s.get_login_stage() == "silent" {
            *SIGNIN_NEXT.lock().unwrap() = Some(via);
            SIGNIN_YIELD.notify_waiters();
            s.set_login_stage(ss("opening"));
            return;
        }
        // A second click: Spotify's page is somewhere; bring it forward.
        let reopen = (s.get_login_stage() == "browser").then(|| BROWSER_SIGNIN.lock().unwrap().clone()).flatten();
        if let Some(url) = reopen {
            crate::open_url(&url);
        } else if !engine.show_signin() {
            c.toast("Signing in to Spotify…", false);
        }
        return;
    }
    if silent && !crate::playback::spotify_engine::web_profile_has_session() {
        return;
    }
    *SIGNIN_NEXT.lock().unwrap() = None;
    s.set_logging_in(true);
    s.set_login_stage(ss(if silent { "silent" } else { "opening" }));
    let sp = c.svc.spotify.clone();
    let all_youtube = c.svc.player.youtube_all();
    c.spawn(
        async move {
            let pending = sp.begin_login().await.map_err(SignInEnd::Failed)?;
            let in_browser = via == SignInVia::Browser && open_in_browser(pending.url()).await;
            if !in_browser && !crate::playback::webplayer::AVAILABLE {
                return Err(SignInEnd::Failed(anyhow::anyhow!("your browser didn't open. Choose a default browser in Windows' settings")));
            }
            log::info!("sign-in: waiting for Spotify's page ({})", if in_browser { "browser" } else if silent { "quietly" } else { "window" });
            let window = if in_browser {
                *BROWSER_SIGNIN.lock().unwrap() = Some(pending.url().to_string());
                set_login_stage("browser");
                None
            } else {
                if via == SignInVia::Browser {
                    log::warn!("no browser to sign in with; using Spotify's window");
                }
                match engine.open_signin(pending.url(), silent).await {
                    Ok(rx) => Some(rx),
                    // No Spotify component (a broken install): the browser.
                    Err(e) if !silent && via != SignInVia::Browser => {
                        log::warn!("sign-in window unavailable ({e:#}); signing in in the browser");
                        crate::open_url(pending.url());
                        *BROWSER_SIGNIN.lock().unwrap() = Some(pending.url().to_string());
                        set_login_stage("browser");
                        None
                    }
                    Err(e) => return Err(SignInEnd::Failed(e)),
                }
            };
            let why = std::sync::Arc::new(std::sync::Mutex::new(None));
            let ended = {
                let why = why.clone();
                async move {
                    let Some(mut rx) = window else { return std::future::pending().await };
                    let watch = async {
                        loop {
                            let st = rx.borrow_and_update().clone();
                            use crate::playback::spotify_engine::SignIn;
                            match st {
                                SignIn::Shown => set_login_stage("window"),
                                // (Its answer comes with it. If it never does, that's said.)
                                SignIn::Redirected => {
                                    set_login_stage("finishing");
                                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                                    let m = "Spotify's answer didn't arrive. Try again.";
                                    return (SignInEnd::Failed(anyhow::anyhow!(m)), m.into());
                                }
                                SignIn::Closed => return (SignInEnd::Cancelled, "Sign-in cancelled".to_string()),
                                SignIn::NeedsUser => return (SignInEnd::NeedsUser, "Spotify needs you to sign in".to_string()),
                                SignIn::Failed(m) => return (SignInEnd::Failed(anyhow::anyhow!("{m}")), m),
                                SignIn::Loading => {}
                            }
                            if rx.changed().await.is_err() {
                                return (SignInEnd::Cancelled, "Sign-in cancelled".to_string());
                            }
                        }
                    };
                    let (end, msg) = if silent {
                        // Registered before the check, so a press at any moment is seen.
                        let yielded = SIGNIN_YIELD.notified();
                        tokio::pin!(yielded);
                        yielded.as_mut().enable();
                        let pressed = SIGNIN_NEXT.lock().unwrap().is_some();
                        tokio::select! {
                            _ = std::future::ready(()), if pressed => (SignInEnd::Superseded, "Making way for your sign-in".to_string()),
                            r = watch => r,
                            _ = yielded => (SignInEnd::Superseded, "Making way for your sign-in".to_string()),
                            _ = tokio::time::sleep(SILENT_SIGNIN_LIMIT) => {
                                log::warn!("sign-in: the quiet sign-in took too long; leaving it to the person");
                                (SignInEnd::NeedsUser, "Spotify's page didn't answer".to_string())
                            }
                        }
                    } else {
                        watch.await
                    };
                    *why.lock().unwrap() = Some(end);
                    msg
                }
            };
            let token = sp.finish_login(pending, ended).await;
            // Done or not, the sign-in component goes; waiting for it lets
            // it write the signed-in profile before the web player uses it.
            engine.close_signin().await;
            let token = match token {
                Ok(t) => t,
                Err(e) => return Err(why.lock().unwrap().take().unwrap_or(SignInEnd::Failed(e))),
            };
            set_login_stage("finishing");
            // Signed in is signed in: the rest (the account's plan, which picks the player, and
            // the player itself, ~10 s in all) goes on behind it. A player that doesn't start
            // now starts on the first play, and says why there.
            tokio::spawn(async move {
                let me = tokio::time::timeout(std::time::Duration::from_secs(10), catalog::me(&sp)).await.ok().and_then(|r| r.ok());
                log::info!("sign-in: account {}, starting playback", me.as_ref().map_or("unknown".into(), |m| m.product.clone()));
                let hint = me.map(|m| m.product).filter(|p| !p.is_empty());
                if let Err(e) = engine.start(Some(token), hint).await {
                    log::warn!("sign-in: the player didn't start yet: {e:#}");
                }
                // Spotify's web player: started now, already signed in, so the first song
                // starts at once. (Not when everything plays from YouTube Music.) Signed in
                // in the browser, the player has its own sign-in still to do: its window
                // comes next.
                if engine.is_webplayer() && !all_youtube {
                    if in_browser {
                        arm_player_signin();
                    }
                    if let Err(err) = engine.use_webplayer().await {
                        log::warn!("starting Spotify's player after sign-in: {err:#}");
                    }
                }
            });
            Ok(())
        },
        move |c, r: Result<(), SignInEnd>| {
            *BROWSER_SIGNIN.lock().unwrap() = None;
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_logging_in(false);
                s.set_login_stage(ss(""));
                s.set_logged_in(c.svc.spotify.has_refresh_token());
            }
            // The person pressed Sign in while this one ran quietly: theirs now (unless
            // this one signed in after all).
            let next = SIGNIN_NEXT.lock().unwrap().take();
            if let (Some(next), false) = (next, r.is_ok()) {
                sign_in(c, next);
                return;
            }
            match r {
                Ok(()) => {
                    set_signed_out(false);
                    if !silent {
                        raise(c);
                    }
                    c.toast("Signed in to Spotify", false);
                    // (Home shows Spotify from now on, unless YouTube Music was chosen.)
                    load_settings_into_ui_ctx(c);
                    pages::refresh_me(c);
                    c.reload();
                }
                Err(SignInEnd::Superseded) => {}
                #[cfg(not(target_os = "android"))]
                Err(SignInEnd::Cancelled) if via == SignInVia::Window => {
                    c.toast_link("Sign-in cancelled. Stuck on Spotify's check?", "Use your browser", super::SPOTIFY_BROWSER_SIGNIN.to_string());
                }
                Err(SignInEnd::Cancelled) if !silent => c.toast("Sign-in cancelled", false),
                Err(SignInEnd::NeedsUser) | Err(SignInEnd::Cancelled) => {
                    c.toast_link("Spotify needs you to sign in again.", "Sign in", super::SPOTIFY_SIGNIN.to_string());
                }
                Err(SignInEnd::Failed(e)) if silent => {
                    log::warn!("signing in again with the saved session failed: {e:#}");
                    c.toast_link("Spotify needs you to sign in again.", "Sign in", super::SPOTIFY_SIGNIN.to_string());
                }
                Err(SignInEnd::Failed(e)) => {
                    log::warn!("sign-in failed: {e:#}");
                    // Another way in, right from the message: the browser on a computer
                    // (Spotify's check there knows the person), the same page again on a phone.
                    #[cfg(not(target_os = "android"))]
                    let (action, link) = if via == SignInVia::Window { ("Use your browser", super::SPOTIFY_BROWSER_SIGNIN) } else { ("Try again", super::SPOTIFY_SIGNIN) };
                    #[cfg(target_os = "android")]
                    let (action, link) = ("Try again", super::SPOTIFY_SIGNIN);
                    c.toast_link(format!("Sign-in didn't finish: {e:#}"), action, link.to_string());
                }
            }
        },
    );
}

// ------------------------------------------------------------ set up your phone

thread_local! {
    /// "Set up your phone": the countdown that hides the code again (UI thread).
    static PAIR_TICK: slint::Timer = slint::Timer::default();
}

/// The QR code for `text`: dark modules on white, a two-module quiet zone, 8 px a module.
/// Error correction L: the code is read off a clean screen, and it carries a session.
pub(crate) fn qr_image(text: &str) -> Option<slint::Image> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::L).ok()?;
    let (w, quiet, scale) = (code.width(), 2usize, 8usize);
    let colors = code.to_colors();
    let n = (w + quiet * 2) * scale;
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(n as u32, n as u32);
    let px = buf.make_mut_slice();
    for y in 0..n {
        for x in 0..n {
            let (mx, my) = (x / scale, y / scale);
            let dark = mx >= quiet && my >= quiet && mx < quiet + w && my < quiet + w && colors[(my - quiet) * w + (mx - quiet)] == qrcode::Color::Dark;
            px[y * n + x] = if dark { slint::Rgba8Pixel { r: 0x0b, g: 0x17, b: 0x30, a: 255 } } else { slint::Rgba8Pixel { r: 255, g: 255, b: 255, a: 255 } };
        }
    }
    Some(slint::Image::from_rgba8(buf))
}

fn pair_set(c: &Ctx, stage: &str, error: &str) {
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_stage(ss(stage));
        s.set_pair_error(ss(error));
    }
}

/// Settings → Account → Set up your phone: this computer's Spotify session (its
/// player's sign-in) in a QR code the phone's camera opens (see core/pairing.rs). Shown
/// for a short while only: the code is the sign-in.
fn pair_phone(c: &mut Ctx) {
    pair_close(c);
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_open(true);
        s.set_pair_seconds(crate::core::pairing::SHOWN_FOR.as_secs() as i32);
    }
    pair_set(c, "making", "");
    let engine = c.svc.player.engine.clone();
    c.spawn(
        async move {
            let cookies = engine.export_session().await?;
            crate::core::pairing::code_text(&cookies)
        },
        |c, r: anyhow::Result<String>| {
            let still_open = c.ui().is_some_and(|ui| ui.global::<State>().get_pair_open());
            let text = match r {
                Ok(t) if still_open => t,
                Ok(_) => return,
                Err(e) => {
                    log::warn!("set up your phone: {e:#}");
                    pair_set(c, "error", &format!("{e:#}"));
                    return;
                }
            };
            let Some(img) = qr_image(&text) else {
                pair_set(c, "error", "Couldn't make the code.");
                return;
            };
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_pair_qr(img);
            }
            pair_set(c, "ready", "");
            log::info!("set up your phone: code shown");
            // Tests only: the code's text (it carries the sign-in), for a scripted phone.
            if let Some(out) = std::env::var_os("LIQUIFY_TEST_PAIR_OUT") {
                let _ = std::fs::write(out, &text);
            }
            PAIR_TICK.with(|t| {
                t.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), || {
                    on(|c| {
                        let Some(ui) = c.ui() else { return };
                        let s = ui.global::<State>();
                        let left = s.get_pair_seconds() - 1;
                        s.set_pair_seconds(left.max(0));
                        if left <= 0 {
                            PAIR_TICK.with(|t| t.stop());
                            s.set_pair_qr(slint::Image::default());
                            pair_set(c, "error", "The code is hidden again. Show a new one when your phone is ready.");
                        }
                    })
                });
            });
        },
    );
}

fn pair_close(c: &mut Ctx) {
    PAIR_TICK.with(|t| t.stop());
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_pair_open(false);
        // The code is the sign-in: it doesn't stay around.
        s.set_pair_qr(slint::Image::default());
    }
}

/// The phone side: Liquify was opened by the computer's code (`liquify://pair?s=…`). The
/// session it carries goes to Spotify's player here, and Liquify signs in with it the
/// quiet way (no window, no password).
#[cfg(target_os = "android")]
pub(crate) fn pair_from_link(c: &mut Ctx, link: String) {
    let cookies = match crate::core::pairing::decode_link(&link) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("sign in with your computer: {e:#}");
            c.error(e);
            return;
        }
    };
    c.toast("Signing in with your computer. If Spotify asks, tap Continue.", false);
    c.spawn(
        async move { tokio::task::spawn_blocking(move || crate::android_web::import_session(&cookies)).await? },
        |c, r: anyhow::Result<()>| match r {
            Ok(()) => {
                // Spotify's player is signed in now. Liquify's own authorisation follows on
                // Spotify's page, which comes up only if Spotify wants a tap there (seen: it
                // can ask the person to confirm even with the session in place).
                log::info!("signed in with the computer's session; finishing the sign-in");
                sign_in(c, SignInVia::Window);
            }
            Err(e) => {
                log::warn!("sign in with your computer: {e:#}");
                c.error(e);
            }
        },
    );
}

fn logout(c: &mut Ctx) {
    set_signed_out(true);
    let lost = c.likes.waiting_for(Place::Spotify);
    let engine = c.svc.player.engine.clone();
    let sp = c.svc.spotify.clone();
    show_signed_out(c);
    c.spawn(
        async move {
            engine.logout().await;
            sp.logout().await
        },
        move |c, r| {
            if let Err(e) = r {
                c.error(e);
            }
            // Again: the player's last reports while it was signed out still had the plan,
            // and said so (the Sign in button then only came back after a restart).
            show_signed_out(c);
            c.toast(super::hearts::signed_out_text("Signed out", lost), false);
            load_settings_into_ui_ctx(c);
            c.reload();
        },
    );
}

/// The account's name, picture, plan, likes and playlists go from everywhere.
fn show_signed_out(c: &mut Ctx) {
    c.me = None;
    c.my_playlists.clear();
    c.home_spotify = Default::default();
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_logged_in(false);
        s.set_user_name(ss(""));
        s.set_has_user_avatar(false);
        s.set_user_avatar(slint::Image::default());
        s.set_plan(ss(""));
        s.set_free_plan(false);
        s.set_player_needs_login(false);
        s.set_engine_state(ss(""));
    }
    // (Their hearts too, the playing song's with them: it stayed filled until the next song.)
    super::hearts::signed_out(c, Place::Spotify);
}

// ------------------------------------------------------------------ settings

pub(crate) fn update_settings(_c: &mut Ctx, f: impl FnOnce(&mut config::Settings)) {
    if let Err(e) = config::change_settings(f) {
        log::warn!("saving settings failed: {e}");
    }
}

fn restart_engine_if_premium(c: &mut Ctx) {
    let e = c.svc.player.engine.clone();
    if e.status().backend == "librespot" {
        run(c, async move { e.start(None, None).await });
    }
}

pub(crate) fn rescan(c: &mut Ctx) {
    let lib = c.svc.library.clone();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_s_scan_status(ss("Scanning…"));
    }
    c.spawn(
        async move {
            let dirs = config::load_settings().music_dirs;
            tokio::task::spawn_blocking(move || crate::core::library::scan(&lib, &dirs)).await?
        },
        |c, r| {
            let msg = match &r {
                Ok(rep) => {
                    let mut t = format!("{} files", rep.scanned);
                    for (n, what) in [(rep.added_or_updated, "new or changed"), (rep.removed, "removed")] {
                        if n > 0 {
                            t += &format!(" · {n} {what}");
                        }
                    }
                    t
                },
                Err(e) => format!("Scan failed: {e}"),
            };
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_s_scan_status(ss(msg));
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
    s.set_s_bass_viz(st.bass_visualizer);
    super::visuals::show(c);
    show_winter(c);
    s.set_snowfall(st.snowfall);
    s.set_s_close_to_tray(st.close_to_tray);
    s.set_s_notifications(st.notifications);
    s.set_s_match_rate(st.match_sample_rate);
    s.set_s_blur(st.window_blur);
    s.set_s_crossfade(st.crossfade_on);
    s.set_s_crossfade_secs(st.crossfade_seconds.clamp(1, 12) as i32);
    s.set_s_discord(st.discord_status);
    s.set_s_pause_on_sleep(st.pause_on_sleep);
    s.set_reduce_transparency(st.reduce_transparency);
    s.set_lite_glass(st.lite_glass == Some(true));
    s.set_s_free_web_player(st.free_web_player);
    s.set_s_block_ads(st.block_ads);
    s.set_s_youtube_fallback(st.youtube_fallback);
    s.set_s_youtube_all(st.youtube_all);
    s.set_s_youtube_adblock(st.youtube_adblock);
    show_youtube_account(c);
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
        s.set_fx_preset_label(ss(fx_preset_label(&fx.preset)));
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
    s.set_bitrate_labels(ModelRc::new(VecModel::from(vec![ss("96 kbps"), ss("160 kbps"), ss("320 kbps")])));
    s.set_bitrate_index(match st.bitrate {
        0..=96 => 0,
        97..=160 => 1,
        _ => 2,
    });
    s.set_memory_usage(ss(rss_mb().map(|m| format!("{m:.0} MB")).unwrap_or_else(|| "?".into())));
    s.set_net_stats(ss(c.svc.spotify.stats.summary()));
    s.set_display_text(ss(match crate::system::display::current(ui.window()) {
        Some(d) => format!("{d} · animations render at up to this rate"),
        None => "Frames follow the compositor's pacing".to_string(),
    }));
    super::themes::apply(c);
    // Output devices (pw-dump) off the UI thread.
    let current = st.output_device.clone();
    c.spawn(async { tokio::task::spawn_blocking(crate::core::devices::list_output_devices).await.unwrap_or_default() }, move |c, devs| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        let mut labels = vec![ss("System default")];
        labels.extend(devs.iter().map(|d| ss(if d.is_default { format!("{} (default)", d.description) } else { d.description.clone() })));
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

// ------------------------------------------------------------------ keyboard

/// Closes what lies over the page, the topmost first (Escape, Android's Back); false: there
/// was nothing.
fn close_top(ui: &AppWindow) -> bool {
    use super::slint_ui::{Games, Jam};
    let s = ui.global::<State>();
    if s.get_menu_open() {
        s.set_menu_open(false);
    } else if ui.global::<Games>().get_keys_open() {
        ui.global::<Games>().set_keys_open(false);
    } else if ui.global::<super::UiHearts>().get_card_open() {
        ui.global::<super::UiHearts>().set_card_open(false);
    } else if s.get_prompt_open() {
        s.invoke_prompt_cancel();
    } else if s.get_pair_open() {
        s.invoke_pair_close();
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

fn key(c: &mut Ctx, text: &str, ctrl: bool, shift: bool, alt: bool) -> bool {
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
        } else if s.get_page() == "games" && ui.global::<super::slint_ui::Games>().get_stage() != "" {
            super::games::leave(c);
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
    if !ctrl && !alt && super::games::key(c, &t) {
        return true;
    }
    match (t.as_str(), ctrl, shift, alt) {
        ("?", false, _, false) => {
            ui.global::<super::slint_ui::Games>().set_keys_open(true);
            true
        }
        ("l", true, false, false) => {
            super::hearts::press_current(c);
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
            c.np_dir = (1, Some(Instant::now()));
            go!(p.next())
        }
        (x, true, false, false) if x == k(Key::LeftArrow) => {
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
            PAST.set(if s.get_volume() >= 100 { PAST.get() + 1 } else { 0 });
            if PAST.get() == 4 {
                PAST.set(0);
                c.toast("This one doesn't go to 11.", false);
            }
            let v = (s.get_volume().clamp(0, 100) as u8 + 5).min(100);
            set_volume(c, v);
            true
        }
        (x, true, _, false) if x == k(Key::DownArrow) => {
            let v = (s.get_volume().clamp(0, 100) as u8).saturating_sub(5);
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
            super::games::listen(c, &t);
            false
        }
        _ => false,
    }
}

// ------------------------------------------------------------------ window

/// A spotify: link from the command line, the file manager or another app.
/// As in Spotify's own app, an album, playlist or artist link opens its page
/// without starting playback; a track or episode link plays.
fn open_link(c: &mut Ctx, uri: String) {
    if let Some(token) = super::jam::spotify_token(&uri) {
        return super::jam::spotify_join(c, token);
    }
    if uri.starts_with("liquify://jam?") {
        return super::jam::open_link(c, &uri);
    }
    if uri == "spotify:collection" {
        c.navigate(Page::Liked(super::liked::Shelf::All), true);
        return;
    }
    match crate::core::model::split_uri(&uri) {
        Some((kind @ ("album" | "playlist" | "artist"), id)) => super::pages::open_card(c, kind, id),
        _ => {
            let p = c.svc.player.clone();
            run(c, async move { p.play_uri(&uri).await });
        }
    }
}

thread_local! {
    /// A switch to (true) or from (false) the mini player, waiting for the window's new size.
    static MINI_PENDING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// The mini player's window: width, height, its glass's inset and corner radius. (Windows'
/// glass is the window: the player is all of it. Wide enough for a volume slider of a useful
/// length beside the transport.)
const MINI: (f32, f32, f32, f32) = if cfg!(windows) { (480.0, 130.0, 0.0, 8.0) } else { (500.0, 150.0, 10.0, 26.0) };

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
    let (mini_w, mini_h, _, _) = MINI;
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

/// The window has a new size (ui/mod.rs, before Slint lays it out): the mini player switch
/// waiting for it happens now, so the first frame at this size is already the new look.
pub(crate) fn mini_resized(c: &mut Ctx, width: f32, height: f32) {
    let Some(mini) = MINI_PENDING.get() else { return };
    let small = width <= MINI.0 + 2.0 && height <= MINI.1 + 2.0;
    if small == mini {
        apply_mini(c, mini);
    }
}

/// The window took the size it asked for (see `toggle_mini`): the switch waiting for it.
fn resized_itself(c: &mut Ctx, mini: bool) {
    if MINI_PENDING.get() == Some(mini) {
        apply_mini(c, mini);
    }
}

/// The switch itself: the look, the system's glass behind the mini player, keep-above.
fn apply_mini(c: &mut Ctx, mini: bool) {
    MINI_PENDING.set(None);
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_mini_mode(mini);
    s.set_mini_size(mini);
    // The desktop softly through the mini player: the system blurs behind it, in its shape
    // (the whole window's blur, a setting on KWin, goes meanwhile: it would show the window).
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        let w = ui.window();
        let (mini_w, mini_h, inset, radius) = MINI;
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
        w.with_winit_window(|w| super::frame(w, mini, s.get_translucent()));
    }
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
}

/// A press on the window's empty top edge (or the mini player's glass): the window follows
/// the pointer; a second press right after maximizes it, or restores it.
fn window_drag(c: &mut Ctx) {
    log::debug!("window drag");
    thread_local! {
        static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    let Some(ui) = c.ui() else { return };
    let again = LAST.with(|l| l.replace(Some(Instant::now())).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400)));
    if again && !ui.global::<State>().get_mini_mode() {
        LAST.with(|l| l.set(None));
        return toggle_maximized(c);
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

fn toggle_maximized(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    // (The system's state: Slint's copy lags, and a maximize from the system, such as
    // Meta+Up, made the button do nothing the first time.)
    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::WinitWindowAccessor;
        ui.window().with_winit_window(|w| w.set_maximized(!w.is_maximized()));
    }
}

/// Playlist files made into local playlists; None: asks which.
pub(crate) fn import_playlists(c: &mut Ctx, files: Option<Vec<String>>) {
    let lib = c.svc.library.clone();
    c.spawn(
        async move {
            let files = match files {
                Some(f) => f,
                None => crate::system::portal::choose("Import playlists (M3U)", false, true).await?,
            };
            tokio::task::spawn_blocking(move || files.iter().map(|f| crate::core::m3u::import(&lib, std::path::Path::new(f))).collect::<Result<Vec<_>, _>>()).await?
        },
        playlists_imported,
    );
}

/// The playlist opens (when it's one), with word of the songs that weren't found.
fn playlists_imported(c: &mut Ctx, r: anyhow::Result<Vec<crate::core::m3u::Imported>>) {
    let done = match r {
        Ok(d) if d.is_empty() => return, // cancelled
        Ok(d) => d,
        Err(e) => {
            pages::refresh_local_if_open(c);
            return c.error(e);
        }
    };
    let (songs, missing) = done.iter().fold((0, 0), |(s, m), d| (s + d.songs, m + d.missing));
    let gone = if missing > 0 { format!("; {missing} not found on this device") } else { String::new() };
    match &done[..] {
        [one] => {
            c.navigate(Page::LocalPlaylist(one.id), true);
            c.toast(format!("“{}” imported: {}{gone}", one.name, crate::core::model::songs(songs)), false);
        }
        many => {
            pages::refresh_local_if_open(c);
            c.toast(format!("{} playlists imported: {}{gone}", many.len(), crate::core::model::songs(songs)), false);
        }
    }
}

/// Local files to play now (opened with Liquify), as one list.
fn open_files(c: &mut Ctx, files: Vec<String>) {
    let (lib, p) = (c.svc.library.clone(), c.svc.player.clone());
    c.spawn(
        async move {
            let tracks = tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                files
                    .iter()
                    .filter_map(|f| {
                        let t = l.track_by_path(f).ok().flatten().or_else(|| crate::core::library::read_track(std::path::Path::new(f)).ok())?;
                        Some(pages::local_track(&t))
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            if tracks.is_empty() {
                anyhow::bail!("Liquify can't play those files");
            }
            p.play_list(tracks, 0, None).await
        },
        |c, r| {
            if let Err(e) = r {
                c.error(e);
            }
        },
    );
}

pub(crate) fn raise(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let _ = ui.show();
    // The position ticker stops while the window is hidden.
    super::nowplaying::retick(c);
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
    if ui.window().is_visible() && window_focused(&ui) {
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

/// Commands from MPRIS, the tray, logind and second launches.
pub(crate) fn sys(c: &mut Ctx, cmd: SysCmd) {
    let p = c.svc.player.clone();
    match cmd {
        SysCmd::Toggle => run(c, async move { p.toggle().await }),
        SysCmd::Play => run(c, async move { p.play().await }),
        SysCmd::Pause | SysCmd::Stop => run(c, async move { p.pause().await }),
        SysCmd::Next => {
            c.np_dir = (1, Some(Instant::now()));
            run(c, async move { p.next().await })
        }
        SysCmd::Prev => {
            c.np_dir = (-1, Some(Instant::now()));
            run(c, async move { p.prev().await })
        }
        SysCmd::SeekBy(d) => run(c, async move { p.seek_by(d).await }),
        SysCmd::SeekTo(ms) => run(c, async move { p.seek(ms).await }),
        SysCmd::Volume(v) => run(c, async move { p.set_volume(v).await }),
        SysCmd::Shuffle(on) => run(c, async move { p.set_shuffle(on).await }),
        SysCmd::Loop(r) => {
            // cycle until it matches (at most two steps)
            let cur = c.np.repeat;
            let steps = if cur == r { 0 } else if cur.cycle() == r { 1 } else { 2 };
            run(c, async move {
                for _ in 0..steps {
                    p.cycle_repeat().await?;
                }
                Ok(())
            });
        }
        SysCmd::Like => {
            super::hearts::press_current(c);
            // (It asks which: that must be seen.)
            if c.ui().is_some_and(|ui| ui.global::<super::UiHearts>().get_card_open()) {
                raise(c);
            }
        }
        SysCmd::Raise => raise(c),
        SysCmd::ShowHide => show_hide(c),
        SysCmd::OpenSpotifyWindow => login(c),
        SysCmd::Quit => quit(),
        SysCmd::Open(files) => {
            // Windows starts Liquify once per file when several are opened at once: the ones
            // that come together play as one list, in their names' order.
            thread_local! {
                static GATHERED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
            }
            let first = GATHERED.with(|g| {
                let mut g = g.borrow_mut();
                let first = g.is_empty();
                g.extend(files);
                first
            });
            if first {
                slint::Timer::single_shot(std::time::Duration::from_millis(350), || {
                    let mut files = GATHERED.with(|g| std::mem::take(&mut *g.borrow_mut()));
                    files.sort();
                    files.dedup();
                    on(move |c| open_files(c, files));
                });
            }
        }
        SysCmd::OpenUri(uri) => open_link(c, uri),
        SysCmd::Sleep(going) => {
            if going {
                if config::load_settings().pause_on_sleep && c.np.playing {
                    run(c, async move { p.pause().await });
                }
            } else {
                // After resume the Spotify session is usually dead: reconnect now
                // instead of waiting for librespot's keep-alive to notice.
                let (sp, e) = (c.svc.spotify.clone(), p.engine.clone());
                if e.status().backend == "librespot" {
                    c.spawn(
                        async move {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                            crate::connect_engine(&sp, &e).await
                        },
                        |_, r| {
                            if let Err(e) = r {
                                log::warn!("reconnect after resume failed: {e}");
                            }
                        },
                    );
                }
            }
        }
    }
}

/// Opening or playing a search result keeps the query in Recent searches.
fn remember_current_search(c: &mut Ctx) {
    let q = c.ui().map(|u| u.global::<State>().get_search_text().to_string()).unwrap_or_default();
    pages::remember_search(c, &q);
}

#[cfg(test)]
mod shuffle_tests {
    use super::shuffle_start;
    use crate::core::model::Track;

    fn rows(n: usize) -> Vec<Track> {
        (0..n).map(|i| Track { uri: format!("spotify:track:{i}"), ..Default::default() }).collect()
    }

    #[test]
    fn shuffle_never_starts_on_the_song_playing_when_another_exists() {
        let r = rows(3);
        for _ in 0..200 {
            assert_ne!(shuffle_start(&r, &[0, 1, 2], "spotify:track:1"), Some(1));
        }
        // the only candidate is the one playing: it's still the start
        assert_eq!(shuffle_start(&r, &[1], "spotify:track:1"), Some(1));
        assert_eq!(shuffle_start(&r, &[], "spotify:track:1"), None);
        // nothing playing: any row
        let seen: std::collections::HashSet<_> = (0..200).filter_map(|_| shuffle_start(&r, &[0, 1, 2], "")).collect();
        assert_eq!(seen.len(), 3);
    }
}

#[cfg(test)]
mod sleep_tests {
    use std::cell::Cell;
    use std::time::{Duration, Instant, SystemTime};

    #[tokio::test]
    async fn the_sleep_timer_counts_the_time_the_computer_was_suspended() {
        let start = Instant::now();
        // The clock on the wall is an hour on when it's looked at the third time.
        let looks = Cell::new(0);
        let clock = || {
            looks.set(looks.get() + 1);
            SystemTime::UNIX_EPOCH + if looks.get() > 2 { Duration::from_secs(3600) } else { start.elapsed() }
        };
        super::wait_awake_or_not(Duration::from_secs(1800), Duration::from_millis(5), clock).await;
        assert!(start.elapsed() < Duration::from_secs(5));
        // A clock set back doesn't make it wait longer.
        super::wait_awake_or_not(Duration::from_millis(30), Duration::from_millis(5), || SystemTime::UNIX_EPOCH).await;
        assert!((Duration::from_millis(30)..Duration::from_secs(5)).contains(&(start.elapsed())));
    }
}
