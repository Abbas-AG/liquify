//! "Recommended songs" under a playlist.

use super::*;

/// Recommendations shown at a time under a list; as many again are kept to
/// replace songs that get added.
pub(super) const RECO_SHOWN: usize = 10;

/// "Recommended songs" under the open list: Spotify's own picks for a
/// Spotify list (as its apps show under a playlist), songs from the library
/// for local music. Once per visit; Refresh (`refresh`) brings others, the
/// ones already shown are skipped.
pub(crate) fn load_reco(c: &mut Ctx, refresh: bool) {
    let key = crate::ui::actions::detail_key(c);
    if key.is_empty() || key.starts_with("artist:") || (!refresh && c.detail.reco_key == key) {
        return;
    }
    let rows = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
    if rows.is_empty() {
        return;
    }
    let local = rows.iter().all(|t| t.is_local());
    if !local && (not_logged_in(c) || matches!(c.page, super::super::Page::LocalPlaylist(_))) {
        return;
    }
    c.detail.reco_key = key.clone();
    if !refresh {
        c.detail.reco_shown.clear();
    }
    let mut skip: Vec<String> = rows.iter().map(|t| t.target().to_string()).collect();
    skip.extend(c.detail.reco_shown.iter().cloned());
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let sub = match key.split(':').next().unwrap_or("") {
        "playlist" => "Based on what's in this playlist",
        "liked" => "Based on your liked songs",
        "album" => "Based on this album",
        "local-album" => "From your music, based on this album",
        _ => "From your music, based on this playlist",
    };
    s.set_d_reco_title(ts("Recommended songs"));
    s.set_d_reco_sub(ts(sub));
    s.set_d_reco_add(c.detail.editable && (c.detail.local_playlist.is_some() || !c.detail.playlist_id.is_empty()));
    s.set_d_reco_loading(true);
    let n = RECO_SHOWN * 2;
    if local {
        let lib = c.svc.library.clone();
        c.spawn_page(
            async move {
                tokio::task::spawn_blocking(move || {
                    let (all, plays) = {
                        let l = lib.lock();
                        (l.tracks(None).unwrap_or_default(), l.play_counts().unwrap_or_default())
                    };
                    let paths: std::collections::HashSet<&str> = rows.iter().map(|t| t.path.as_str()).collect();
                    let seeds: Vec<LocalTrack> = all.iter().filter(|t| paths.contains(t.path.as_str())).cloned().collect();
                    let skip = skip.into_iter().collect();
                    crate::core::recommend::local_picks(&all, &seeds, &skip, &plays, n, rand::random()).iter().map(local_track).collect::<Vec<Track>>()
                })
                .await
                .unwrap_or_default()
            },
            move |c, picks| show_reco(c, &key, Ok(picks)),
        );
        return;
    }
    let sp = c.svc.spotify.clone();
    let ctx = c.detail.uri.clone();
    let ctx = if ctx.starts_with("spotify:playlist:") { ctx } else { String::new() };
    // Liked Songs: the newest likes say most about taste now.
    let seeds: Vec<String> = rows.iter().filter(|t| t.uri.starts_with("spotify:track:")).map(|t| t.uri.clone()).take(50).collect();
    c.spawn_page(async move { catalog::recommended(&sp, &ctx, &seeds, &skip, n).await }, move |c, r| show_reco(c, &key, r));
}

pub(super) fn show_reco(c: &mut Ctx, key: &str, r: anyhow::Result<Vec<Track>>) {
    if crate::ui::actions::detail_key(c) != key {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_d_reco_loading(false);
    let mut picks = match r {
        Ok(p) => p,
        Err(e) => {
            log::info!("recommended songs unavailable: {e:#}");
            vec![]
        }
    };
    if picks.is_empty() {
        // Nothing new: what's shown stays (a refresh); none at all, no section.
        if c.rows("reco").is_none_or(|(r, _)| r.is_empty()) {
            s.set_d_reco_title(ss(""));
        } else {
            c.toast("No other recommendations right now", false);
        }
        return;
    }
    c.detail.reco_spare = picks.split_off(picks.len().min(RECO_SHOWN));
    c.detail.reco_shown.extend(picks.iter().map(|t| t.target().to_string()));
    let m = c.set_rows("reco", picks, None);
    s.set_d_reco(m);
    c.load_liked_flags("reco", None);
}

/// "Add" on a recommended song: into the open list (at its end), shown at
/// once; a spare recommendation takes its place.
pub(crate) fn reco_add(c: &mut Ctx, i: usize) {
    let Some((reco, _)) = c.rows("reco") else { return };
    let mut reco = reco.to_vec();
    if i >= reco.len() {
        return;
    }
    let mut t = reco.remove(i);
    if !c.detail.reco_spare.is_empty() {
        let spare = c.detail.reco_spare.remove(0);
        c.detail.reco_shown.push(spare.target().to_string());
        reco.push(spare);
    }
    let (mut rows, ctx) = c.rows("detail").map(|(r, x)| (r.to_vec(), x.cloned())).unwrap_or_default();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let name = s.get_d_title().to_string();
    if let Some(id) = c.detail.local_playlist {
        let (lib, song) = (c.svc.library.clone(), t.clone());
        c.spawn(async move { tokio::task::spawn_blocking(move || lib.lock().playlist_add_song(id, &song)).await? }, |c, r| {
            if let Err(e) = r {
                c.toast(format!("Couldn't add the song: {e:#}"), true);
            }
        });
    } else if !c.detail.playlist_id.is_empty() {
        let (sp, id, uri) = (c.svc.spotify.clone(), c.detail.playlist_id.clone(), t.uri.clone());
        c.spawn(async move { catalog::playlist_add(&sp, &id, &[uri]).await }, |c, r| {
            if let Err(e) = r {
                c.toast(format!("Couldn't add the song: {e:#}"), true);
            }
        });
        t.position = Some(rows.len() as u32);
    } else {
        return;
    }
    rows.push(t);
    let ms: u64 = rows.iter().map(|t| t.duration_ms).sum();
    s.set_d_meta(ss(format!("{} · {}", model::songs(rows.len()), model::fmt_total(ms))));
    let m = c.set_rows("detail", rows, ctx.clone());
    s.set_d_rows(m);
    c.load_liked_flags("detail", None);
    let m = c.set_rows("reco", reco, None);
    s.set_d_reco(m);
    c.load_liked_flags("reco", None);
    c.toast(format!("Added to {name}"), false);
}
