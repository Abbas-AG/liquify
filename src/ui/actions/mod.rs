//! UI callbacks: navigation, playback, menus, settings, keyboard, window.

mod accounts;
mod menus;
mod pairing;
mod play;
mod settings;
mod signin;
mod sleep;
mod window;

use super::slint_ui::{Card as UiCard, Minis, State};
use super::nowplaying;
use super::pages;
use super::{AppWindow, Ctx, Page, PromptFor, icons, interaction, menu_choice, menu_entry, menu_named, on, ss, ts, with};
use crate::core::jam::Ask;
use crate::playback::{Mix, Repeat, louder};
use std::time::Instant;
use crate::core::catalog;
use crate::core::config;
use crate::core::likes::Place;
use crate::core::sorting;
use crate::core::model::{Card, CardKind};
use crate::playback::Source;
use crate::system::SysCmd;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
pub(crate) use accounts::*;
pub(crate) use menus::*;
pub(crate) use pairing::*;
pub(crate) use play::*;
pub(crate) use settings::*;
pub(crate) use signin::*;
pub(crate) use sleep::*;
pub(crate) use window::*;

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
pub(super) use player_cmd;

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
    wire_play(&s);
    wire_menus(&s);
    wire_settings(&s);
    wire_signin(&s);
    wire_accounts(&s);
    wire_pairing(&s);
    wire_window(ui, &s);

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
    s.on_set_liked_tab(|tab| {
        on(move |c| {
            // (In place: Back leaves Liked Songs, not its tabs one by one.)
            c.navigate(Page::Liked(super::liked::Shelf::parse(&tab)), false);
        })
    });
    s.on_find_in_list(|q| on(move |c| c.set_find(&q)));
    s.on_set_wrapped_period(|p| on(move |c| pages::wrapped(c, Some(p.to_string()))));
    s.on_search(|q| on(move |c| pages::search(c, q.to_string())));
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
    s.on_reco_add(|i| on(move |c| super::pages::reco_add(c, i.max(0) as usize)));
    s.on_reco_refresh(|| on(|c| super::pages::load_reco(c, true)));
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
    s.on_haptic(|kind| {
        #[cfg(target_os = "android")]
        i_slint_backend_android_activity::haptic(kind);
        #[cfg(not(target_os = "android"))]
        let _ = kind;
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
    s.on_check_updates(|| on(|c| super::updates::check(c, true)));
    s.on_install_update(|| on(super::updates::install));
    s.on_open_instagram(|| {
        crate::open_url("https://www.instagram.com/agyt___/");
    });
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
    ui.global::<State>().on_squiggle(|width, played, drift, height| super::themes::squiggle(width, played, drift, height).into());
    ui.global::<super::slint_ui::Visual>().on_turn(|by| on(move |c| super::visuals::turn(c, by)));
    s.on_dismiss_toast(|| {
        on(move |c| {
            if let Some(ui) = c.ui() {
                ui.global::<State>().set_toast_visible(false);
            }
        });
    });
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
                if link == crate::ui::jam::LEAVE {
                    return crate::ui::jam::leave_now(c);
                }
                #[cfg(target_os = "android")]
                if link == super::ME {
                    if let Some(ui) = c.ui() {
                        ui.global::<State>().set_toast_visible(false);
                    }
                    return super::phone::me(c);
                }
                if follow_sign_in(c, &link) {
                } else if link == super::SPOTIFY_SIGNIN {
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
}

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
        _ if crate::ui::jam::taken(c) => {}
        _ => {
            let p = c.svc.player.clone();
            run(c, async move { p.play_uri(&uri).await });
        }
    }
}

/// Commands from MPRIS, the tray, logind and second launches.
pub(crate) fn sys(c: &mut Ctx, cmd: SysCmd) {
    if crate::ui::jam::sys(c, &cmd) {
        return;
    }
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
