//! What a phone has of its own (ui/phone.slint): its sheets for the playing song, the open
//! list, the person and whose music this is, and what Back closes. A pick in a sheet comes
//! back through `actions::menu_pick`, which asks `pick` first.

use super::actions::{Head, open_row_menu, show_menu};
use super::slint_ui::{Jam, State};
use super::{Ctx, Page, icons, menu_choice, menu_entry, ss};
use crate::core::model::share_link;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

pub(super) const SOURCES: [(&str, &str); 3] = [("spotify", "Spotify"), ("youtube", "YouTube Music"), ("soundcloud", "SoundCloud")];

/// The playing song's: what a row offers for it, then the player's own.
pub(super) fn playing(c: &mut Ctx) {
    if let Some(t) = super::hearts::playing(c) {
        let _ = c.set_rows("np-current", vec![t], None);
        open_row_menu(c, "np-current", 0, 0.0, 0.0);
    } else {
        show_menu(c, "Playing now".into(), vec![], 0.0, 0.0);
    }
    let Some(ui) = c.ui() else { return };
    let (s, ic) = (ui.global::<State>(), icons(&ui));
    let sleep = s.get_sleep_at();
    let mut e: Vec<_> = s.get_menu_entries().iter().collect();
    let own = [
        menu_entry("np:sleep", &if sleep.is_empty() { "Sleep timer…".to_string() } else { format!("Sleep timer: pauses at {sleep}") }, ic.get_moon(), false),
        menu_entry("np:jam", if ui.global::<Jam>().get_active() { "Your Jam" } else { "Listen together (Jam)" }, ic.get_people(), false),
        menu_entry("np:sound", "Equalizer and effects", ic.get_bars(), false),
    ];
    e.extend(own);
    e.sort_by_key(|m| rank(&m.id));
    s.set_menu_entries(ModelRc::new(VecModel::from(e)));
}

/// Where an entry stands in a phone's sheet: what's asked for most first; what leaves Liquify
/// or takes something away last.
pub(super) fn rank(id: &str) -> usize {
    const ORDER: [&str; 19] = [
        "like", "next", "queue", "add-spotify", "add-local", "np:sleep", "album", "artist", "radio", "share", "download", "mp3", "np:sound", "np:jam", "heart", "open-web", "open-youtube", "open-soundcloud",
        "youtube-music",
    ];
    ORDER.iter().position(|o| *o == id).unwrap_or(ORDER.len())
}

/// The open list's: everything its page has no button for.
pub(super) fn list(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let (s, ic) = (ui.global::<State>(), icons(&ui));
    let mut e = vec![];
    if c.rows("detail").is_some_and(|(songs, _)| songs.iter().any(|t| c.svc.player.can_play_next(t))) {
        e.push(menu_entry("list:next", "Play next", ic.get_next(), false));
        e.push(menu_entry("list:queue", "Add to queue", ic.get_queue(), false));
    }
    if s.get_d_can_smart() {
        e.push(menu_entry("list:smart", "Smart Shuffle: with songs that fit", ic.get_shuffle_smart(), false));
    }
    if s.get_find_can() {
        e.push(menu_entry("list:find", "Find in this list", ic.get_search(), false));
        e.push(menu_entry("list:sort", "Sort…", ic.get_sort(), false));
    }
    if share_link(&c.detail.uri).is_some() {
        e.push(menu_entry("list:share", "Share…", ic.get_share(), false));
    }
    if s.get_d_can_rename() {
        e.push(menu_entry("list:rename", "Rename…", ic.get_edit(), false));
    }
    if s.get_d_can_export() {
        e.push(menu_entry("list:export", "Save as a playlist file", ic.get_import(), false));
    }
    if s.get_d_can_delete() {
        e.push(menu_entry("list:delete", "Delete…", ic.get_trash(), true));
    }
    if e.is_empty() {
        e.push(menu_entry("list:play", "Play", ic.get_play(), false));
    }
    show_menu(c, list_head(&s), e, 0.0, 0.0);
}

fn list_head(s: &State) -> Head {
    Head { title: s.get_d_title().into(), sub: s.get_d_subtitle().into(), image: s.get_d_has_image().then(|| s.get_d_image()) }
}

/// The person's: everything that isn't a list of music.
pub(super) fn me(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let (s, ic) = (ui.global::<State>(), icons(&ui));
    let name = [s.get_user_name(), s.get_yt_name()].into_iter().find(|n| !n.is_empty());
    let nobody = name.is_none();
    let head = Head { title: name.map_or("Liquify".into(), |n| n.into()), sub: String::new(), image: s.get_has_user_avatar().then(|| s.get_user_avatar()) };
    let mut e = vec![
        menu_entry("go:settings", "Settings", ic.get_settings(), false),
        menu_entry("np:jam", if ui.global::<Jam>().get_active() { "Your Jam" } else { "Listen together (Jam)" }, ic.get_people(), false),
        menu_entry("go:wrapped", "Wrapped", ic.get_bars(), false),
        menu_entry("go:games", "Games", ic.get_game(), false),
    ];
    if nobody {
        e.insert(0, menu_entry("go:account", "Sign in", ic.get_artist(), false));
    }
    show_menu(c, head, e, 0.0, 0.0);
}

pub(super) fn source(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let (now, icon) = (ui.global::<State>().get_music_source(), icons(&ui).get_note());
    // (A library is an account's: SoundCloud has none here, its songs are Spotify's Library's.)
    let accounts = c.page == Page::Library;
    let e = SOURCES
        .iter()
        .filter(|(id, _)| !accounts || *id != "soundcloud")
        .map(|(id, name)| menu_choice(&format!("src:{id}"), name, icon.clone(), now == *id || (accounts && *id == "spotify" && now == "soundcloud")))
        .collect();
    show_menu(c, "Show music from".into(), e, 0.0, 0.0);
}

/// One of these sheets' entries was picked; false: it's another menu's.
pub(super) fn pick(c: &mut Ctx, id: &str) -> bool {
    let Some(ui) = c.ui() else { return false };
    let s = ui.global::<State>();
    match id {
        "go:settings" => {
            s.set_settings_list(true);
            c.navigate(Page::Settings, true);
        }
        "go:wrapped" => c.navigate(Page::Wrapped, true),
        "go:games" => c.navigate(Page::Games, true),
        "np:sleep" => super::actions::open_sleep_picker(c, 0.0, 0.0),
        "np:jam" => ui.global::<Jam>().invoke_show(),
        "np:sound" | "go:account" => {
            s.set_settings_section(ss(if id == "np:sound" { "sound" } else { "account" }));
            s.set_settings_list(false);
            c.navigate(Page::Settings, true);
        }
        "list:play" => s.invoke_detail_play(),
        "list:next" | "list:queue" if crate::ui::jam::guest() => c.toast("Songs join a Jam one by one: press + beside a song.", false),
        "list:next" | "list:queue" => {
            let songs = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
            let next = id == "list:next";
            match (c.svc.player.queue_list(songs, next), next) {
                (0, _) => {}
                (1, true) => c.toast("Plays next", false),
                (n, true) => c.toast(format!("{n} songs play next"), false),
                (1, false) => c.toast("Added to the queue", false),
                (n, false) => c.toast(format!("{n} songs added to the queue"), false),
            }
        }
        "list:share" => {
            if let Some(link) = share_link(&c.detail.uri) {
                crate::share(&link);
            }
        }
        "list:smart" => s.invoke_detail_smart(),
        "list:find" => s.set_find_wanted(true),
        "list:sort" => s.invoke_sort_menu(0.0, 0.0),
        "list:rename" => s.invoke_detail_rename(),
        "list:export" => s.invoke_detail_export(),
        // There's no undo: it's asked once more.
        "list:delete" => {
            let head = Head { title: format!("Delete “{}”?", s.get_d_title()), sub: "This can't be undone".into(), ..list_head(&s) };
            let e = vec![menu_entry("list:deleted", "Delete it", icons(&ui).get_trash(), true), menu_entry("list:keep", "Keep it", icons(&ui).get_back(), false)];
            show_menu(c, head, e, 0.0, 0.0);
        }
        "list:deleted" => s.invoke_detail_delete(),
        "list:keep" => {}
        _ => match id.strip_prefix("src:") {
            Some(v) => s.invoke_set_music_source(ss(v)),
            None => return false,
        },
    }
    true
}

/// How long this phone's graphics chip took for a frame with see-through glass on it, against
/// the time a frame has (android.rs asks once). Too slow: glass is only its rim from now on.
#[cfg(target_os = "android")]
pub(crate) fn glass_took(ms: f64, frame: f64) {
    super::on(move |c| {
        // (A chip that keeps up lowers its clock until it just does: only longer than a frame is slow.)
        let slow = ms > frame;
        log::info!("see-through glass takes {ms:.1} of a frame's {frame:.1} ms: {}", if slow { "rim glass from now on" } else { "fine" });
        super::actions::update_settings(c, |s| s.lite_glass = Some(slow));
        if let Some(ui) = c.ui() {
            ui.global::<State>().set_lite_glass(slow);
        }
    });
}

/// The three places of a phone's dock, each with what lies in it: the way back from any of
/// them is Home, then out.
pub(super) fn is_place(p: &Page) -> bool {
    matches!(p, Page::Home | Page::Search | Page::Library | Page::Local | Page::Downloads)
}
