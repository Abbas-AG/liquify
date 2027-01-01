//! Page loaders: fetch data off the UI thread, then fill the UI models.

mod detail;
mod home;
mod library;
mod reco;
mod search;
mod wrapped;

use super::slint_ui::{Section as UiSection, State};
use super::{Ctx, Page, ss, ts, with};
use crate::core::catalog;
use crate::core::library::LocalTrack;
use crate::core::model::{self, Art, Card, CardKind, Track};
use crate::core::{scaccount, youtube};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
pub(crate) use detail::*;
use home::*;
pub(crate) use home::home_again;
pub(crate) use library::*;
pub(crate) use reco::*;
pub(crate) use search::*;
pub(crate) use wrapped::*;

pub(crate) fn local_track(t: &LocalTrack) -> Track {
    t.to_track()
}

pub(crate) use crate::core::library::album_key;

pub(crate) fn load(c: &mut Ctx, page: Page) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_loading(true);
    // Spotify Free: the hidden web player opens the same list meanwhile, so
    // a song clicked here starts without waiting for Spotify's page to load.
    let ahead = match &page {
        Page::Album(id) => Some(format!("spotify:album:{id}")),
        Page::Playlist(id) => Some(format!("spotify:playlist:{id}")),
        Page::Liked(_) => Some("spotify:user:me:collection".to_string()),
        _ => None,
    };
    if let Some(uri) = ahead.filter(|u| !u.contains(youtube::PREFIX)) {
        let p = c.svc.player.clone();
        c.svc.rt.spawn(async move { p.web_prefetch(uri).await });
    }
    match page {
        Page::Home => home(c),
        Page::Search => {
            s.set_loading(false);
            let q = s.get_search_text().to_string();
            show_recent_searches(c);
            if !q.is_empty() {
                search(c, q);
            }
        }
        Page::Library => library(c),
        Page::Local => local(c),
        Page::Wrapped => wrapped(c, None),
        Page::Games => super::games::open(c),
        Page::Downloads => downloads(c),
        Page::Settings => {
            s.set_loading(false);
            super::actions::load_settings_into_ui_ctx(c);
            super::actions::know_browser(c);
        }
        Page::Album(id) => album(c, id),
        Page::Playlist(id) => playlist(c, id),
        Page::Liked(shelf) => super::liked::open(c, shelf),
        Page::Artist(id) => artist(c, id),
        Page::LocalAlbum(key) => local_album(c, key),
        Page::LocalPlaylist(id) => local_playlist(c, id),
    }
}

/// Home and Search take their music from YouTube Music (State.music-source).
pub(crate) fn youtube_source(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<State>().get_music_source() == "youtube")
}

pub(crate) fn radio_source(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<State>().get_music_source() == "radio")
}

pub(crate) fn soundcloud_source(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<State>().get_music_source() == "soundcloud")
}

/// They take it from a catalogue Liquify streams itself, no account needed.
pub(crate) fn streamed_source(c: &Ctx) -> bool {
    youtube_source(c) || soundcloud_source(c) || radio_source(c)
}

pub(crate) fn premium(c: &Ctx) -> bool {
    c.me.as_ref().is_some_and(|m| m.product == "premium")
}

pub(crate) fn not_logged_in(c: &Ctx) -> bool {
    !c.svc.spotify.has_refresh_token()
}

pub(crate) fn refresh_me(c: &mut Ctx) {
    if not_logged_in(c) {
        return;
    }
    let sp = c.svc.spotify.clone();
    let me = async move {
        sp.check_owner().await?;
        catalog::me(&sp).await
    };
    c.spawn(me, |c, r| {
        if not_logged_in(c) {
            return; // signed out meanwhile
        }
        if let Ok(me) = r {
            // Another account than the one shown so far: its likes aren't these.
            if c.me.as_ref().is_some_and(|m| !m.id.eq_ignore_ascii_case(&me.id)) {
                super::hearts::signed_out(c, crate::core::likes::Place::Spotify);
                super::hearts::load(c);
            }
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_user_name(ss(&me.name));
                s.set_logged_in(true);
                if me.avatar.is_none() {
                    s.set_has_user_avatar(false);
                }
                if !me.product.is_empty() && s.get_plan().is_empty() {
                    s.set_plan(ss(super::plan_label(&me.product)));
                }
            }
            let avatar = me.avatar.clone();
            let changed = c.me.as_ref().is_none_or(|m| m.avatar != avatar);
            c.me = Some(me);
            if changed {
                load_avatar(c, avatar);
            }
        }
    });
    follow_plan(c);
}

/// The profile picture, at the size it's drawn largest (40 px in Settings;
/// 32 px in the sidebar), from a Spotify rendition at least that large.
fn load_avatar(c: &mut Ctx, art: Art) {
    if art.is_none() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let size = super::px(&ui, 40.0);
    let cache = c.svc.art.clone();
    let a2 = art.for_px(size);
    c.spawn(async move { cache.load(&a2, size).await }, move |c, r| {
        // Still that account's picture (no sign-out or switch meanwhile).
        if c.me.as_ref().is_none_or(|m| m.avatar != art) {
            return;
        }
        match r {
            Ok(p) => {
                if let Some(ui) = c.ui() {
                    let s = ui.global::<State>();
                    s.set_user_avatar(super::to_image(&p));
                    s.set_has_user_avatar(true);
                }
            }
            Err(e) => log::debug!("profile picture: {e:#}"),
        }
    });
}

/// A plan that changed since Liquify last saw it (an upgrade to Premium, a
/// lapsed subscription): Spotify's player and the plan shown follow it
/// without a Re-check plan.
fn follow_plan(c: &mut Ctx) {
    let (sp, engine) = (c.svc.spotify.clone(), c.svc.player.engine.clone());
    c.spawn(
        async move {
            let plan = sp.plan_now().await?;
            let known = crate::core::config::load_settings().last_tier;
            if plan == known {
                return Ok(None);
            }
            log::info!("Spotify plan changed: {known:?} → {plan:?}");
            engine.start(None, Some(plan.clone())).await?;
            Ok::<_, anyhow::Error>(Some((plan, !known.is_empty())))
        },
        |c, r| match r {
            Ok(Some((plan, changed))) => {
                if let Some(ui) = c.ui() {
                    ui.global::<State>().set_plan(ss(super::plan_label(&plan)));
                }
                if changed {
                    c.toast(format!("Your plan is now Spotify {}", super::plan_label(&plan)), false);
                }
            }
            Ok(None) => {}
            Err(e) => log::info!("couldn't check the Spotify plan: {e:#}"),
        },
    );
}

/// Classify a failure for the UI: "limited" (Spotify rate limit), "offline", or "other".
pub(crate) fn error_kind(msg: &str) -> &'static str {
    if msg.contains("busy for every app") || msg.contains("rate") {
        "limited"
    } else if ["Can't reach", "Couldn't reach", "connection", "cut off"].iter().any(|x| msg.contains(x)) {
        "offline"
    } else {
        "other"
    }
}

pub(crate) fn set_error(c: &mut Ctx, msg: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_error(ts(msg));
    s.set_error_kind(ss(if msg.is_empty() { "" } else { error_kind(msg) }));
    // Remember to reload this page automatically once Spotify answers again.
    c.page_failed = !msg.is_empty() && error_kind(msg) != "other";
    if !msg.is_empty() && error_kind(msg) == "offline" {
        super::net::lost(c);
    }
    super::actions::session_ended(c, msg);
}

#[cfg(test)]
mod tests;

/// Open a card (album/playlist/artist/…).
pub(crate) fn open_card(c: &mut Ctx, kind: &str, id: &str) {
    let page = match CardKind::parse(kind) {
        Some(CardKind::Album) => Page::Album(id.into()),
        Some(CardKind::Playlist) => Page::Playlist(id.into()),
        Some(CardKind::Artist) => Page::Artist(id.into()),
        Some(CardKind::LocalAlbum) => Page::LocalAlbum(id.into()),
        Some(CardKind::LocalPlaylist) => match id.parse() {
            Ok(n) => Page::LocalPlaylist(n),
            Err(_) => return,
        },
        Some(CardKind::Liked) => Page::Liked(super::liked::Shelf::All),
        // A YouTube Music or SoundCloud song on a shelf: it plays, with its radio after it.
        Some(CardKind::Track) if youtube::is_streamed(id) || crate::core::radio::is_radio(id) => {
            return play_card(c, Card { kind: CardKind::Track, id: id.into(), uri: id.into(), ..Default::default() });
        }
        _ => return,
    };
    if matches!(page, Page::Album(_) | Page::Playlist(_) | Page::Artist(_)) && !youtube::is_streamed(id) && not_logged_in(c) {
        c.toast_link("Sign in with Spotify to open this.", "Sign in", super::SPOTIFY_SIGNIN.to_string());
        return;
    }
    c.navigate(page, true);
}

/// Play a card directly (hover play button).
pub(crate) fn play_card(c: &mut Ctx, card: Card) {
    if crate::ui::jam::taken(c) {
        return;
    }
    if crate::core::radio::is_radio(&card.uri) {
        // (A station with a heart, in the Library.)
        let all = home::liked_stations(&c.svc.library.lock());
        let at = all.iter().position(|t| t.uri == card.uri).unwrap_or(0);
        let p = c.svc.player.clone();
        c.spawn(async move { p.play_list(all, at, None).await }, |c, r| {
            if let Err(e) = r {
                c.player_error(e);
            }
        });
        return;
    }
    if youtube::is_streamed(&card.uri) {
        let (yt, p, uri) = (c.svc.player.youtube.clone(), c.svc.player.clone(), card.uri.clone());
        c.spawn(
            async move {
                let tracks = yt.tracks_of(&uri).await?;
                if tracks.is_empty() {
                    anyhow::bail!("Nothing to play");
                }
                p.play_list(tracks, 0, None).await
            },
            |c, r| {
                if let Err(e) = r {
                    c.player_error(e);
                }
            },
        );
        return;
    }
    match card.kind {
        CardKind::Album | CardKind::Playlist | CardKind::Artist => {
            let p = c.svc.player.clone();
            let uri = card.uri.clone();
            c.spawn(async move { p.play_context(&uri, None).await }, |c, r| {
                if let Err(e) = r {
                    c.player_error(e);
                }
            });
        }
        CardKind::Liked => {
            let p = c.svc.player.clone();
            if !super::liked::only_spotify(c) {
                let all = super::liked::tracks(c);
                c.spawn(
                    async move {
                        let all = all.await;
                        anyhow::ensure!(!all.is_empty(), "Nothing liked yet");
                        p.play_list(all, 0, None).await
                    },
                    |c, r| {
                        if let Err(e) = r {
                            c.player_error(e);
                        }
                    },
                );
            } else if let Some(uri) = c.me.as_ref().map(|m| format!("spotify:user:{}:collection", m.id)) {
                c.spawn(async move { p.play_context(&uri, None).await }, |c, r| {
                    if let Err(e) = r {
                        c.player_error(e);
                    }
                });
            }
        }
        CardKind::LocalAlbum | CardKind::LocalPlaylist => {
            let lib = c.svc.library.clone();
            let p = c.svc.player.clone();
            c.spawn(
                async move {
                    let tracks = tokio::task::spawn_blocking(move || {
                        let l = lib.lock();
                        if card.kind == CardKind::LocalPlaylist {
                            return card.id.parse().ok().and_then(|id| l.playlist(id).ok()).unwrap_or_default();
                        }
                        let album = card.id.split_once('\u{1f}').map(|(_, b)| b.to_string()).unwrap_or_default();
                        l.tracks(Some(&album)).unwrap_or_default().iter().filter(|t| album_key(t) == card.id).map(local_track).collect()
                    })
                    .await
                    .unwrap_or_default();
                    if tracks.is_empty() {
                        return Err(anyhow::anyhow!("Nothing to play"));
                    }
                    p.play_list(tracks, 0, None).await
                },
                |c, r| {
                    if let Err(e) = r {
                        c.player_error(e);
                    }
                },
            );
        }
        CardKind::Track => {}
    }
}

/// Re-run after a scan/import finished while a local page is open. On Home
/// only the local sections are rebuilt — no Spotify requests.
pub(crate) fn refresh_local_if_open(c: &mut Ctx) {
    match c.page {
        Page::Local | Page::Wrapped | Page::Downloads => c.reload(),
        Page::Home => home_local(c),
        _ => {}
    }
}

#[allow(dead_code)]
pub(crate) fn current_page_is_detail(c: &Ctx) -> bool {
    !matches!(c.page, Page::Home | Page::Search | Page::Library | Page::Local | Page::Settings | Page::Wrapped | Page::Downloads | Page::Games)
}

#[allow(dead_code)]
fn _with_unused() {
    with(|_| ());
}
