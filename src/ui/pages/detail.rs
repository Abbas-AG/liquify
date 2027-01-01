//! The detail page: an album, a playlist, an artist, Liked Songs, a local album or playlist.

use super::*;

pub(crate) fn clear_detail(c: &mut Ctx, kind: &str, title: &str) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_d_gen(s.get_d_gen().wrapping_add(1));
    s.set_d_kind(ss(kind));
    s.set_d_title(ss(title));
    s.set_d_liked(ss(""));
    s.set_d_subtitle(ss(""));
    s.set_d_meta(ss(""));
    s.set_d_has_image(false);
    s.set_d_round(kind == "Artist");
    s.set_d_can_save(false);
    s.set_d_saved(false);
    s.set_d_can_shuffle(true);
    s.set_d_editable(false);
    s.set_d_can_rename(false);
    s.set_d_can_export(false);
    s.set_d_can_delete(false);
    s.set_d_rows_title(ss(""));
    s.set_d_cards_title(ss(""));
    s.set_d_reco_title(ss(""));
    s.set_d_reco_loading(false);
    s.set_d_can_download(matches!(kind, "Album" | "Playlist"));
    // (Until there's a cover: the colour that's everywhere.)
    s.set_d_tint(s.get_base());
    s.set_d_glow(s.get_accent());
    let m = c.set_rows("detail", vec![], None);
    s.set_d_rows(m);
    let m = c.set_cards("detail-cards", vec![]);
    s.set_d_cards(m);
    let m = c.set_rows("reco", vec![], None);
    s.set_d_reco(m);
    c.detail = Default::default();
    c.hearts.merged.clear();
    c.hearts.shown = None;
}

/// Header artwork + tint colour from its palette.
pub(super) fn header_art(c: &mut Ctx, art: Art) {
    if art.is_none() {
        return;
    }
    let cache = c.svc.art.clone();
    let size = c.thumb_px(240.0);
    let art = art.for_px(size);
    c.spawn_page(
        async move { cache.header(&art, size).await },
        |c, got| {
            let (Some(ui), Ok((img, palette))) = (c.ui(), got) else { return };
            let s = ui.global::<State>();
            s.set_d_image(crate::ui::to_image(&img));
            s.set_d_has_image(true);
            tint(&s, palette);
        },
    );
}

pub(super) fn tint(s: &State, palette: crate::core::art::Palette) {
    let [r, g, b] = palette.accent;
    s.set_d_tint(slint::Color::from_rgb_u8(r, g, b).darker(0.35));
    s.set_d_glow(slint::Color::from_rgb_u8(r, g, b).brighter(0.15));
}

/// What's known of the page just opened, from the card or the song it was opened with: its
/// name, picture and colour are there at once, and what its service says goes over them.
pub(crate) fn known(c: &Ctx, title: &str, image: Option<slint::Image>) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    if s.get_d_title().is_empty() {
        s.set_d_title(ss(title));
    }
    if let Some(image) = image.filter(|_| !s.get_d_has_image()) {
        if let Some(p) = image.to_rgba8() {
            tint(&s, crate::core::art::palette_of(p.as_bytes(), p.width(), p.height()));
        }
        s.set_d_image(image);
        s.set_d_has_image(true);
    }
}

/// A YouTube Music album, playlist or artist (`uri`: ytmusic:<kind>:<id>). Its songs play
/// on Liquify's own queue.
pub(super) fn youtube_page(c: &mut Ctx, uri: String) {
    let kind = uri.split(':').nth(1).unwrap_or("").to_string();
    clear_detail(c, match kind.as_str() {
        "artist" => "Artist",
        "playlist" => "Playlist",
        _ => "Album",
    }, "");
    c.detail.album_numbers = kind == "album";
    let yt = c.svc.player.youtube.clone();
    let k = kind.clone();
    c.spawn_page(
        async move {
            match k.as_str() {
                "artist" => yt.artist(&uri).await,
                "playlist" => yt.playlist(&uri).await.map(|(h, t)| (h, t, vec![])),
                _ => yt.album(&uri).await.map(|(h, t)| (h, t, vec![])),
            }
        },
        move |c, r| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            match r {
                Ok((h, tracks, cards)) => {
                    s.set_d_kind(ss(&h.kind));
                    s.set_d_title(ss(&h.title));
                    s.set_d_subtitle(ts(&h.subtitle));
                    s.set_d_meta(ts(&h.meta));
                    s.set_d_can_save(false);
                    if kind == "artist" {
                        s.set_d_rows_title(ts(if tracks.is_empty() { "" } else { "Popular" }));
                        s.set_d_cards_title(ts(if cards.is_empty() { "" } else { "Discography" }));
                    }
                    c.detail.uri = h.uri.clone();
                    if h.uri == youtube::LIKED_MUSIC {
                        for t in &tracks {
                            c.likes.heard(&t.uri, true);
                        }
                        s.set_d_image(crate::ui::liked_cover());
                        s.set_d_has_image(true);
                    }
                    // Play starts with its first song: its audio is found now.
                    if let Some(t) = tracks.first() {
                        c.svc.player.warm(t);
                    }
                    let m = c.set_rows("detail", tracks, None);
                    s.set_d_rows(m);
                    let m = c.set_cards("detail-cards", cards);
                    s.set_d_cards(m);
                    header_art(c, h.art);
                }
                Err(e) => set_error(c, &e.to_string()),
            }
        },
    );
}

pub(super) fn album(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Album", "");
    c.detail.album_numbers = true;
    let sp = c.svc.spotify.clone();
    c.spawn_page(async move { catalog::album(&sp, &id).await }, |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok((h, tracks)) => {
                s.set_d_kind(ss(&h.kind));
                s.set_d_title(ss(&h.title));
                s.set_d_subtitle(ts(&h.subtitle));
                s.set_d_meta(ts(&h.meta));
                s.set_d_can_save(true);
                c.detail.uri = h.uri.clone();
                let m = c.set_rows("detail", tracks, Some(h.uri.clone()));
                s.set_d_rows(m);
                header_art(c, h.art);
                c.load_liked_flags("detail", Some(h.uri));
                load_reco(c, false);
            }
            Err(e) => set_error(c, &e.to_string()),
        }
    });
}

pub(super) fn playlist(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Playlist", "");
    let sp = c.svc.spotify.clone();
    let my_id = c.me.as_ref().map(|m| m.id.clone()).unwrap_or_default();
    // 1. At once: the playlist as the last visit stored it (disk only).
    let cached = catalog::playlist_cached(&sp, &id, &my_id);
    let mut shown = String::new();
    if let Some(v) = &cached {
        playlist_header(c, &v.header, &id);
        if !v.tracks.is_empty() {
            let rows = c.set_rows("detail", v.tracks.clone(), Some(v.header.uri.clone()));
            if let Some(ui) = c.ui() {
                let s = ui.global::<State>();
                s.set_d_rows(rows);
                s.set_loading(false);
            }
            c.load_liked_flags("detail", (!v.header.own).then(|| v.header.uri.clone()));
            shown = v.revision.clone();
            load_reco(c, false);
        }
    }
    // 2. Spotify's current version. Rows that didn't change aren't touched.
    let id2 = id.clone();
    let t0 = std::time::Instant::now();
    c.spawn_page(async move { catalog::playlist_open(&sp, &id2, &my_id).await }, move |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok(v) => {
                log::debug!("playlist {id}: {} of {} rows in {:?} (cached revision {})", v.tracks.len(), v.total, t0.elapsed(), if shown == v.revision { "current" } else { "old/none" });
                playlist_header(c, &v.header, &id);
                let last = v.tracks.len() >= v.total;
                let n = v.tracks.len();
                if shown.is_empty() || !c.patch_rows("detail", 0, v.tracks.clone(), last) {
                    let rows = c.set_rows("detail", v.tracks, Some(v.header.uri.clone()));
                    s.set_d_rows(rows);
                }
                if shown.is_empty() {
                    c.load_liked_flags("detail", (!v.header.own).then(|| v.header.uri.clone()));
                }
                load_reco(c, false);
                // 3. The rest of a long list, in order, from the same revision.
                if !last {
                    playlist_rest(c, id, v.revision, n, v.total, c.nav_gen);
                }
            }
            Err(e) if shown.is_empty() => set_error(c, &e.to_string()),
            Err(e) => log::info!("playlist {id}: showing the saved copy ({e:#})"),
        }
    });
}

pub(super) fn playlist_header(c: &mut Ctx, h: &catalog::Header, id: &str) {
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_title(ss(&h.title));
        s.set_d_subtitle(ts(&h.subtitle));
        s.set_d_meta(ts(&h.meta));
        s.set_d_can_save(!h.own);
        s.set_d_editable(h.own);
        s.set_d_can_rename(h.own);
    }
    let art_changed = c.detail.uri != h.uri || c.detail.snapshot != h.snapshot;
    c.detail.uri = h.uri.clone();
    c.detail.playlist_id = id.to_string();
    c.detail.snapshot = h.snapshot.clone();
    c.detail.editable = h.own;
    if art_changed {
        header_art(c, h.art.clone());
    }
}

/// Load rows `offset..total` of a playlist step by step (each step is three
/// metadata batches in parallel), patching them into place. They also join the queue when
/// it's playing from there, and for that they go on coming once the page is closed: a long
/// list shuffled from its first rows alone soon came to its end.
pub(super) fn playlist_rest(c: &mut Ctx, id: String, revision: String, offset: usize, total: usize, page: u64) {
    let sp = c.svc.spotify.clone();
    let (id2, rev2) = (id.clone(), revision.clone());
    c.spawn(async move { catalog::playlist_more(&sp, &id2, &rev2, offset).await }, move |c, r| match r {
        Ok(tracks) if !tracks.is_empty() => {
            let next = offset + tracks.len();
            let last = next >= total;
            let playing = c.svc.player.list_grew(&format!("spotify:playlist:{id}"), offset, &tracks);
            let shown = c.nav_gen == page;
            if !shown && !playing {
                return;
            }
            if shown {
                c.patch_rows("detail", offset, tracks, last);
            }
            if last && shown {
                if let (Some(ui), Some((rows, _))) = (c.ui(), c.rows("detail")) {
                    let ms: u64 = rows.iter().map(|t| t.duration_ms).sum();
                    ui.global::<State>().set_d_meta(ss(format!("{} · {}", crate::core::model::songs(rows.len()), crate::core::model::fmt_total(ms))));
                }
            } else if !last {
                playlist_rest(c, id, revision, next, total, page);
            }
        }
        Ok(_) => {}
        Err(e) => log::info!("playlist {id}: rows from {offset} unavailable ({e:#})"),
    });
}

/// Spotify's Liked Songs as Spotify has them, with its own playback and picks.
pub(crate) fn liked(c: &mut Ctx) {
    clear_detail(c, "Playlist", "Liked Songs");
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_subtitle(ss(c.me.as_ref().map(|m| m.name.clone()).unwrap_or_default()));
    }
    let uri = c.me.as_ref().map(|m| format!("spotify:user:{}:collection", m.id)).unwrap_or_default();
    c.detail.uri = uri.clone();
    // At once: the list as last read, newest first.
    // The list always carries the Liked Songs context (for playback), even
    // when nothing is stored yet and the rows arrive from Spotify.
    let ctx = if uri.is_empty() { None } else { Some(uri.clone()) };
    let cached = catalog::liked_cached(&c.svc.spotify, 5000);
    let (tracks, total) = cached.clone().unwrap_or_default();
    for t in &tracks {
        c.likes.heard(&t.uri, true);
    }
    let m = c.set_rows("detail", tracks, ctx);
    if let Some(ui) = c.ui() {
        let s = ui.global::<State>();
        s.set_d_rows(m);
        if cached.is_some() {
            s.set_d_meta(ss(crate::core::model::songs(total)));
            s.set_loading(false);
        }
    }
    load_reco(c, false);
    liked_page(c, uri, 0, c.nav_gen);
}

/// Liked Songs (`uri`) from Spotify, page by page, patched over what's shown, and into the
/// queue playing them (see [`playlist_rest`]).
pub(super) fn liked_page(c: &mut Ctx, uri: String, offset: usize, page: u64) {
    let sp = c.svc.spotify.clone();
    c.spawn(async move { catalog::liked_page(&sp, offset).await }, move |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        let shown = c.nav_gen == page;
        match r {
            Ok((tracks, total, more)) => {
                for t in &tracks {
                    c.likes.heard(&t.uri, true);
                }
                let n = tracks.len();
                let last = !(more && offset + n < 5000 && n > 0);
                let playing = c.svc.player.list_grew(&uri, offset, &tracks);
                if !shown && !playing {
                    return;
                }
                if shown {
                    c.patch_rows("detail", offset, tracks, last);
                    s.set_d_meta(ss(crate::core::model::songs(total)));
                    load_reco(c, false);
                }
                if !last {
                    liked_page(c, uri, offset + n, page);
                } else if shown {
                    s.set_loading(false);
                }
            }
            Err(_) if !shown => {}
            Err(e) => {
                s.set_loading(false);
                if c.rows("detail").is_none_or(|(r, _)| r.is_empty()) {
                    set_error(c, &e.to_string());
                }
            }
        }
    });
}

pub(super) fn artist(c: &mut Ctx, id: String) {
    if youtube::is_streamed(&id) {
        return youtube_page(c, id);
    }
    clear_detail(c, "Artist", "");
    let sp = c.svc.spotify.clone();
    c.spawn_page(async move { catalog::artist(&sp, &id).await }, |c, r| {
        let Some(ui) = c.ui() else { return };
        let s = ui.global::<State>();
        s.set_loading(false);
        match r {
            Ok((h, top, albums)) => {
                s.set_d_title(ss(&h.title));
                s.set_d_subtitle(ts(&h.subtitle));
                s.set_d_meta(ts(&h.meta));
                s.set_d_rows_title(ts(if top.is_empty() { "" } else { "Popular" }));
                s.set_d_cards_title(ts("Discography"));
                s.set_d_can_save(false);
                c.detail.uri = h.uri.clone();
                let m = c.set_rows("detail", top, None);
                s.set_d_rows(m);
                let m = c.set_cards("detail-cards", albums.into_iter().take(60).collect());
                s.set_d_cards(m);
                header_art(c, h.art);
                c.load_liked_flags("detail", None);
            }
            Err(e) => set_error(c, &e.to_string()),
        }
    });
}

pub(super) fn local_album(c: &mut Ctx, key: String) {
    let (artist, album) = key.split_once('\u{1f}').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
    clear_detail(c, "Local album", &album);
    c.detail.album_numbers = true;
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let all = lib.lock().tracks(Some(&album)).unwrap_or_default();
                all.into_iter().filter(|t| album_key(t) == key).collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        },
        move |c, tracks| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            let total: u64 = tracks.iter().map(|t| t.duration_ms).sum();
            let year = tracks.iter().find_map(|t| t.year);
            s.set_d_subtitle(ts(match year {
                Some(y) => format!("{artist} · {y}"),
                None => artist.clone(),
            }));
            let fmt = tracks.first().map(|t| local_track(t).quality).unwrap_or_default();
            s.set_d_meta(ss(format!("{} · {} · {}", crate::core::model::songs(tracks.len()), model::fmt_total(total), fmt)));
            let art = tracks.first().map(|t| Art::File(t.path.clone())).unwrap_or_default();
            let rows: Vec<Track> = tracks.iter().map(local_track).collect();
            let m = c.set_rows("detail", rows, None);
            s.set_d_rows(m);
            header_art(c, art);
            load_reco(c, false);
        },
    );
}

pub(super) fn local_playlist(c: &mut Ctx, id: i64) {
    let smart = crate::core::smart::LISTS.iter().find(|(n, ..)| *n == id).copied();
    clear_detail(c, if smart.is_some() { "Smart playlist" } else { "Local playlist" }, "");
    c.detail.local_playlist = smart.is_none().then_some(id);
    let lib = c.svc.library.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                let name = l.playlists().unwrap_or_default().into_iter().find(|p| p.id == id).map(|p| p.name).unwrap_or_default();
                (name, l.playlist(id).unwrap_or_default())
            })
            .await
            .unwrap_or_default()
        },
        move |c, (name, rows)| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            s.set_d_title(smart.map_or_else(|| ss(&name), |(_, name, _)| ts(name)));
            // (What keeps itself isn't edited.)
            let own = smart.is_none();
            s.set_d_editable(own);
            s.set_d_can_rename(own);
            s.set_d_can_delete(own);
            s.set_d_can_export(own && cfg!(not(target_os = "android")));
            c.detail.editable = own;
            let total: u64 = rows.iter().map(|t| t.duration_ms).sum();
            s.set_d_meta(ts(if rows.is_empty() { if own { "No songs yet: add them with their + button".into() } else { "Nothing here yet: it fills as you listen".into() } } else { format!("{}{} · {}", smart.map_or(String::new(), |(_, _, what)| format!("{what} · ")), crate::core::model::songs(rows.len()), model::fmt_total(total)) }));
            s.set_d_can_shuffle(!rows.is_empty());
            s.set_d_can_download(rows.iter().any(youtube::can_download));
            let art = rows.first().map(|t| t.art.clone()).unwrap_or_default();
            let m = c.set_rows("detail", rows, None);
            s.set_d_rows(m);
            header_art(c, art);
            load_reco(c, false);
        },
    );
}
