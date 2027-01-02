//! Menus (a song's, sorting, playlists to add to), what's picked in them, the name prompt, and
//! playlist files.

use super::*;

pub(super) fn wire_menus(s: &State) {
    s.on_row_menu(|list, i, x, y| on(move |c| open_row_menu(c, &list, i as usize, x, y)));
    s.on_add_row_to_playlist(|list, i, x, y| {
        on(move |c| {
            let i = i.max(0) as usize;
            let song = c.rows(&list).and_then(|(r, _)| r.get(i)).cloned();
            if song.as_ref().is_some_and(|t| crate::ui::jam::add(c, t)) {
                return;
            }
            let account = song.and_then(|t| in_account(c, &t));
            add_to_playlist_picker(c, &list, i, account, x, y);
        })
    });
    s.on_add_current_to_playlist(|x, y| {
        on(move |c| {
            // The song playing, as a one-row list for the picker (see `menu_pick`).
            let Some(t) = crate::ui::hearts::playing(c) else { return };
            let account = in_account(c, &t);
            let _ = c.set_rows("np-current", vec![t], None);
            add_to_playlist_picker(c, "np-current", 0, account, x, y);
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
    s.on_menu_pick(|id| on(move |c| menu_pick(c, &id)));
    s.on_np_menu(|| on(crate::ui::phone::playing));
    s.on_detail_menu(|| on(crate::ui::phone::list));
    s.on_me_menu(|| on(crate::ui::phone::me));
    s.on_source_menu(|| on(crate::ui::phone::source));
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
                s.set_prompt_title(ts("Rename playlist"));
                s.set_prompt_text(s.get_d_title());
                s.set_prompt_action(ts("Save"));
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
}

pub(crate) fn open_row_menu(c: &mut Ctx, list: &str, idx: usize, x: f32, y: f32) {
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
        // (In someone else's Jam a song is added, not played.)
        let guest = crate::ui::jam::guest();
        if !phone && !guest {
            e.push(menu_entry("play", "Play", ic.get_play(), false));
        }
        if !guest && c.svc.player.can_play_next(&t) {
            e.push(menu_entry("next", "Play next", ic.get_next(), false));
        }
        e.push(menu_entry("queue", if crate::ui::jam::on_now() { "Add to Jam" } else { "Add to queue" }, ic.get_queue(), false));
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
    } else if !crate::core::radio::is_radio(&t.uri) {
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
    if account.is_some() {
        e.push(menu_entry("add-account", "Add to playlist…", ic.get_playlist(), false));
    }
    if !(account.is_some() && phone) {
        let label = if account.is_some() { "Add to local playlist…" } else { "Add to playlist…" };
        e.push(menu_entry("add-local", label, ic.get_playlist(), false));
    }
    if list == "detail" && c.detail.editable && (c.detail.local_playlist.is_some() || !c.detail.playlist_id.is_empty()) {
        e.push(menu_entry("remove", "Remove from this playlist", ic.get_close(), true));
    }
    // (A finger has no right click on the heart: here is the way to its card, too. With no
    // account a like has one place to be.)
    let signed = crate::ui::hearts::signed(c);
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
        e.sort_by_key(|m| (m.danger, crate::ui::phone::rank(&m.id)));
    }
    c.menu_target = Some((list.to_string(), idx));
    c.menu_mode = "row".into();
    let head = song_head(c, list, idx, &t, None);
    show_menu(c, head, e, x, y);
}

/// The account whose playlists `t` can go into. (None of SoundCloud's: it takes changes only
/// from a browser.)
pub(super) fn in_account(c: &Ctx, t: &crate::core::model::Track) -> Option<Place> {
    Place::account_of(&t.uri).filter(|p| (*p == Place::YouTube || t.uri.starts_with("spotify:track:")) && crate::ui::hearts::signed(c).has(*p))
}

/// The playlists a song can go into, as a menu at (x, y): the `account`'s own, or those kept
/// on this device, and for a song from elsewhere Spotify's too. A pick adds it (`menu_pick`).
pub(super) fn add_to_playlist_picker(c: &mut Ctx, list: &str, idx: usize, account: Option<Place>, x: f32, y: f32) {
    let Some(t) = c.rows(list).and_then(|(r, _)| r.get(idx)).cloned() else { return };
    c.menu_target = Some((list.to_string(), idx));
    c.menu_mode = "row".into();
    const TITLE: Option<&str> = Some("Add to playlist");
    let Some(ui) = c.ui() else { return };
    let phone = ui.global::<State>().get_phone();
    let spotify = account == Some(Place::Spotify);
    // (Once: a YouTube Music song has a menu of its own for the playlists kept here.)
    let mixed = !t.uri.starts_with("spotify:") && !crate::core::radio::is_radio(&t.uri) && crate::ui::hearts::signed(c).has(Place::Spotify) && (account.is_some() || in_account(c, &t).is_none());
    // (Home reads only the first 50, and may not have yet.)
    let known = c.my_playlists.len();
    let ask = (spotify || mixed) && matches!(known, 0 | 50);
    if !spotify || phone || ask {
        let (lib, list, yt, sp) = (c.svc.library.clone(), list.to_string(), c.svc.player.youtube.clone(), c.svc.spotify.clone());
        let youtube = account == Some(Place::YouTube);
        let video = crate::core::youtube::video_id(&t.uri).unwrap_or("").to_string();
        let read = async move {
            // (A phone has the account's and its own in the same list.)
            let kept = if account.is_none() || phone { tokio::task::spawn_blocking(move || pages::local_playlists(&lib.lock())).await.unwrap_or_default() } else { vec![] };
            let all = async { if ask { Some(catalog::my_playlists(&sp, 500).await) } else { None } };
            let theirs = async { if youtube { yt.own_playlists(&video).await } else { Ok(vec![]) } };
            let (all, theirs) = tokio::join!(all, theirs);
            (kept, theirs, all)
        };
        c.spawn(read, move |c, (mut kept, theirs, all)| {
            let missed = match all {
                Some(Ok(all)) => {
                    c.my_playlists = all;
                    None
                }
                Some(Err(e)) if known == 0 => Some(e),
                _ => None,
            };
            // (Another menu was opened meanwhile.)
            if c.menu_target != Some((list.clone(), idx)) || c.rows(&list).and_then(|(r, _)| r.get(idx)).is_none_or(|now| now.target() != t.target()) {
                return;
            }
            if let Some(e) = missed {
                c.error(e);
                if spotify && !phone {
                    return;
                }
            }
            let Some(ui) = c.ui() else { return };
            let ic = icons(&ui);
            let mut entries = vec![];
            let mut cards = match theirs {
                Ok(theirs) => {
                    if youtube {
                        entries.push(menu_entry("ypl:new", if phone { "New playlist on YouTube Music…" } else { "New playlist…" }, ic.get_plus(), false));
                    }
                    c.menu_lists = theirs.clone();
                    if spotify { account_playlists(c) } else { theirs }
                }
                // (Spotify's are still to be had.)
                Err(e) if !phone && !mixed => return c.error(e),
                Err(e) => {
                    c.error(e);
                    vec![]
                }
            };
            if account.is_none() || phone {
                entries.push(menu_entry("lpl:new", if account.is_some() { "New playlist on this phone…" } else { "New playlist…" }, ic.get_plus(), false));
            }
            let new = entries.len();
            if spotify && !phone && cards.is_empty() {
                return c.toast(NO_PLAYLISTS, true);
            }
            let id = if youtube { "ypl" } else { "pl" };
            entries.extend(cards.iter().map(|p| menu_named(&format!("{id}:{}", p.id), &p.title, ic.get_playlist())));
            entries.extend(kept.iter().map(|p| menu_named(&format!("lpl:{}", p.id), &p.title, ic.get_playlist())));
            let mut more = if mixed { account_playlists(c) } else { vec![] };
            entries.extend(more.iter().map(|p| crate::ui::slint_ui::MenuEntry { note: "Spotify".into(), ..menu_named(&format!("pl:{}", p.id), &p.title, ic.get_playlist()) }));
            // (What went wrong has been said.)
            if entries.is_empty() {
                return;
            }
            let head = song_head(c, &list, idx, &t, TITLE);
            show_menu(c, head, entries, x, y);
            if phone {
                if account.is_some() {
                    kept.iter_mut().for_each(|p| p.subtitle.push_str(" · on this phone"));
                }
                cards.splice(0..0, vec![Card::default(); new]);
                cards.extend(kept);
                more.iter_mut().for_each(|p| p.subtitle.push_str(" · Spotify"));
                cards.extend(more);
                let m = c.set_cards("menu", cards);
                ui.global::<State>().set_menu_cards(m);
            }
        });
        return;
    }
    let icon = icons(&ui).get_playlist();
    let entries: Vec<_> = account_playlists(c).iter().map(|p| menu_named(&format!("pl:{}", p.id), &p.title, icon.clone())).collect();
    if entries.is_empty() {
        c.toast(NO_PLAYLISTS, true);
        return;
    }
    let head = song_head(c, list, idx, &t, TITLE);
    show_menu(c, head, entries, x, y);
}

const NO_PLAYLISTS: &str = "You don't have playlists of your own yet. Create one in Your Library.";

/// The account's playlists that are the listener's own, to pick one from.
pub(super) fn account_playlists(c: &Ctx) -> Vec<Card> {
    let my = c.me.as_ref().map(|m| m.id.clone()).unwrap_or_default();
    c.my_playlists.iter().filter(|(_, owner)| *owner == my).map(|(p, _)| p.clone()).collect()
}

/// What a menu is for, at the head of a phone's sheet: its title, a line under it, a picture.
#[derive(Default)]
pub(crate) struct Head {
    pub title: String,
    pub sub: String,
    pub image: Option<slint::Image>,
}

impl From<&str> for Head {
    fn from(title: &str) -> Self {
        Head { title: crate::core::lang::t(title), ..Default::default() }
    }
}

/// `title`, over the song it's about.
pub(super) fn song_head(c: &Ctx, list: &str, idx: usize, t: &crate::core::model::Track, title: Option<&str>) -> Head {
    let artist = t.artist_names();
    let (title, sub) = match title {
        Some(what) => (crate::core::lang::t(what), if artist.is_empty() { t.title.clone() } else { format!("{} · {artist}", t.title) }),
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

pub(crate) fn show_menu(c: &mut Ctx, head: Head, entries: Vec<crate::ui::slint_ui::MenuEntry>, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_menu_title(ss(head.title));
    s.set_menu_sub(ts(head.sub));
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

pub(super) fn menu_pick(c: &mut Ctx, id: &str) {
    if crate::ui::phone::pick(c, id) {
        return;
    }
    if let Some(answer) = id.strip_prefix("signin:") {
        return which(answer);
    }
    if let Some(m) = id.strip_prefix("sleep:").and_then(|m| m.parse().ok()) {
        return set_sleep(c, m);
    }
    if let Some(m) = id.strip_prefix("mix:") {
        return pick_mix(c, m);
    }
    if let Some(to) = id.strip_prefix("lyrics:") {
        super::update_settings(c, |s| s.lyrics_language = to.to_string());
        return crate::ui::nowplaying::translate_lyrics(c, true);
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
    if let Some(code) = id.strip_prefix("language:") {
        return super::settings::set_language(c, code);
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
        let (sp, pid) = (c.svc.spotify.clone(), pid.to_string());
        let name = c.my_playlists.iter().find(|(p, _)| p.id == pid).map(|(p, _)| p.title.clone()).unwrap_or_default();
        let title = t.title.clone();
        let add = async move {
            // (A song from elsewhere: Spotify's own copy of it goes in.)
            let song = if t.uri.starts_with("spotify:track:") { Some(t) } else { catalog::find_song(&sp, &t).await? };
            let Some(song) = song else { return Ok(false) };
            catalog::playlist_add(&sp, &pid, &[song.uri]).await.map(|_| true)
        };
        c.spawn(add, move |c, r: anyhow::Result<bool>| match r {
            Ok(false) => c.toast(format!("“{title}” isn't on Spotify"), true),
            Ok(true) => c.toast(if name.is_empty() { "Added to playlist".to_string() } else { format!("Added to {name}") }, false),
            Err(e) => c.error(e),
        });
        return;
    }
    if let Some(uri) = id.strip_prefix("ypl:") {
        if uri == "new" {
            return ask_playlist_name(c, PromptFor::YouTubePlaylist(t));
        }
        let name = c.menu_lists.iter().find(|p| p.uri == uri).map(|p| p.title.clone()).unwrap_or_default();
        let (yt, uri) = (c.svc.player.youtube.clone(), uri.to_string());
        let to = uri.clone();
        let video = crate::core::youtube::video_id(&t.uri).unwrap_or("").to_string();
        c.spawn(async move { yt.add_to_playlist(&to, &video).await }, move |c, r| match r {
            Ok(new) => {
                c.toast(if new { format!("Added to {name}") } else { format!("It's already in {name}") }, false);
                if new && crate::core::youtube::same_list(&c.detail.uri, &uri) {
                    c.reload();
                }
            }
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
        "queue" if crate::ui::jam::add(c, &t) => {}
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
            crate::ui::hearts::press(c, &list, t, at);
        }
        "heart" => {
            // (A phone's sheet isn't beside a heart: its card is in the middle.)
            let at = c.ui().and_then(|ui| {
                let s = ui.global::<State>();
                (!s.get_phone()).then(|| (s.get_menu_x(), s.get_menu_y()))
            });
            crate::ui::hearts::open_card(c, &list, idx, at);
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
        "download" => crate::ui::jobs::add(c, crate::ui::jobs::Job::Download, vec![t]),
        "mp3" => crate::ui::jobs::add(c, crate::ui::jobs::Job::Mp3, vec![t]),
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
        "add-account" | "add-local" => {
            let Some(ui) = c.ui() else { return };
            let (x, y) = (ui.global::<State>().get_menu_x(), ui.global::<State>().get_menu_y());
            add_to_playlist_picker(c, &list, idx, if id == "add-account" { in_account(c, &t) } else { None }, x, y);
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

pub(super) fn ask_playlist_name(c: &mut Ctx, which: PromptFor) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_prompt_title(ts(match which {
        PromptFor::SpotifyPlaylist => "New Spotify playlist",
        PromptFor::YouTubePlaylist(_) => "New YouTube Music playlist",
        _ if s.get_phone() => "New playlist on this phone",
        _ => "New local playlist",
    }));
    c.prompt = Some(which);
    s.set_prompt_text(ss(""));
    s.set_prompt_action(ts("Create"));
    s.set_prompt_open(true);
}

pub(super) fn prompt_accept(c: &mut Ctx, name: String) {
    let which = c.prompt.take();
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_prompt_open(false);
        ui.invoke_focus_root();
    }
    if name.is_empty() {
        return;
    }
    match which {
        Some(PromptFor::ListenBrainz) => {
            let lib = c.svc.library.clone();
            c.spawn(async move { crate::core::listens::sign_in(lib, &name).await }, |c, r| {
                match r {
                    Ok(name) => c.toast(format!("ListenBrainz counts what you play from now on, as {name}"), false),
                    Err(e) => c.error(e),
                }
                super::settings::load_settings_into_ui_ctx(c);
            });
        }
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
        Some(PromptFor::YouTubePlaylist(t)) => {
            let yt = c.svc.player.youtube.clone();
            let video = crate::core::youtube::video_id(&t.uri).unwrap_or("").to_string();
            c.spawn(async move { yt.create_playlist(&name, &video).await }, |c, r| match r {
                Ok(()) => {
                    c.toast("Playlist created, with the song in it", false);
                    if c.page == Page::Library {
                        pages::library(c);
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
pub(super) fn playlists_imported(c: &mut Ctx, r: anyhow::Result<Vec<crate::core::m3u::Imported>>) {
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
pub(super) fn open_files(c: &mut Ctx, files: Vec<String>) {
    if crate::ui::jam::taken(c) {
        return;
    }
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
