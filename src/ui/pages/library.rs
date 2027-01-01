//! The library: the account's, the music on this device, and Downloads.

use super::*;

/// Group local tracks into album cards, in the order of each album's first song.
pub(crate) fn local_albums(tracks: &[LocalTrack]) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    // (All those seen, not only the last: a blank album artist or a name written two ways mixes albums.)
    let mut seen = std::collections::HashSet::new();
    for t in tracks {
        let key = album_key(t);
        if seen.insert(key.clone()) {
            let artist = if t.album_artist.is_empty() { t.artist.clone() } else { t.album_artist.clone() };
            out.push(Card {
                kind: CardKind::LocalAlbum,
                id: key,
                uri: String::new(),
                title: if t.album.is_empty() { "Unknown album".into() } else { t.album.clone() },
                subtitle: match t.year {
                    Some(y) => format!("{y} · {artist}"),
                    None => artist,
                },
                art: Art::File(t.path.clone()),
            });
        }
    }
    out
}

pub(crate) fn library(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let tab = s.get_library_tab().to_string();
    let m = c.set_cards("grid", vec![]);
    s.set_grid_cards(m);
    s.set_grid_empty(ss(""));
    let signed_out = not_logged_in(c);
    let sp = c.svc.spotify.clone();
    let t2 = tab.clone();
    // (YouTube Music's or SoundCloud's, else Spotify's.)
    let (other, from_soundcloud, radio) = (streamed_source(c), soundcloud_source(c), radio_source(c));
    if other {
        crate::ui::actions::know_browser(c);
    }
    let ytm = c.svc.player.youtube.clone();
    // (A phone's Library is all there is; the desktop has them under Local Music.)
    let here = (tab == "playlists" && s.get_phone()).then(|| c.svc.library.clone());
    let stations = radio.then(|| c.svc.library.clone());
    c.spawn_page(
        async move {
            // What's liked, wherever it's kept, and the playlists kept here (no account needed).
            let mut kept: Vec<Card> = (t2 == "playlists").then(crate::ui::liked::card).into_iter().collect();
            if let Some(lib) = here {
                let mut mine = tokio::task::spawn_blocking(move || device_playlists(&lib.lock())).await.unwrap_or_default();
                mine.iter_mut().for_each(|p| p.subtitle.push_str(" · on this phone"));
                kept.extend(mine);
            }
            let asked = async {
                if let Some(lib) = stations {
                    let mine = tokio::task::spawn_blocking(move || super::home::liked_stations(&lib.lock())).await.unwrap_or_default();
                    let card = |t: Track| Card { kind: CardKind::Track, id: t.uri.clone(), subtitle: t.artist_names(), art: t.art, title: t.title, uri: t.uri };
                    return Ok((mine.into_iter().map(card).collect(), vec![]));
                }
                if from_soundcloud {
                    let all = if scaccount::current().is_some() { crate::core::soundcloud::library(ytm.http(), &t2).await? } else { vec![] };
                    return Ok((all, vec![]));
                }
                if other {
                    let mut all = if ytm.account().is_some() { ytm.library(&t2).await? } else { vec![] };
                    // (Its Liked Music is a tab of Liked Songs.)
                    all.retain(|c| c.uri != youtube::LIKED_MUSIC);
                    return Ok((all, vec![]));
                }
                if signed_out {
                    return Ok((vec![], vec![]));
                }
                match t2.as_str() {
                    "albums" => catalog::saved_albums(&sp, 500).await.map(|v| (v, vec![])),
                    "artists" => catalog::followed_artists(&sp).await.map(|v| (v, vec![])),
                    _ => catalog::my_playlists(&sp, 500).await.map(|v| (v.iter().map(|(c, _)| c.clone()).collect(), v)),
                }
            };
            let r = asked.await;
            (kept, r)
        },
        move |c, (mut kept, r)| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            // Another tab was picked meanwhile: its own answer fills the page.
            if s.get_library_tab().as_str() != tab {
                if tab == "playlists" && !other && let Ok((_, pl)) = r {
                    c.my_playlists = pl;
                }
                return;
            }
            s.set_loading(false);
            match r {
                Ok((cards, pl)) => {
                    if tab == "playlists" && !other {
                        c.my_playlists = pl;
                    }
                    set_error(c, "");
                    s.set_grid_empty(ts(match tab.as_str() {
                        "albums" => "No saved albums yet. Tap ♥ on an album to save it.",
                        "artists" => "You don't follow any artists yet.",
                        _ => "No playlists yet.",
                    }));
                    kept.extend(cards);
                    let m = c.set_cards("grid", kept);
                    s.set_grid_cards(m);
                }
                // (What's kept here needs no answer.)
                Err(e) => {
                    let e = e.to_string();
                    set_error(c, &e);
                    // (The desktop's page says why beside it.)
                    if s.get_phone() && !kept.is_empty() && error_kind(&e) != "offline" {
                        c.toast(&e, true);
                    }
                    let m = c.set_cards("grid", kept);
                    s.set_grid_cards(m);
                }
            }
        },
    );
}

/// The playlists kept on this device, each with its first song's picture.
pub(crate) fn local_playlists(l: &crate::core::library::Library) -> Vec<Card> {
    let first = |id| l.playlist(id).unwrap_or_default().into_iter().next().map(|t| t.art).unwrap_or_default();
    let all = l.playlists().unwrap_or_default().into_iter();
    all.map(|p| Card { kind: CardKind::LocalPlaylist, id: p.id.to_string(), art: first(p.id), title: p.name, subtitle: model::songs(p.track_count), ..Default::default() }).collect()
}

/// The playlists that keep themselves (core/smart.rs): those with songs in them.
fn smart_playlists(l: &crate::core::library::Library) -> Vec<Card> {
    let card = |(id, name, _): (i64, &str, &str)| {
        let songs = l.playlist(id).unwrap_or_default();
        let art = songs.first()?.art.clone();
        Some(Card { kind: CardKind::LocalPlaylist, id: id.to_string(), art, title: name.into(), subtitle: format!("{} · updates itself", model::songs(songs.len())), ..Default::default() })
    };
    crate::core::smart::LISTS.into_iter().filter_map(card).collect()
}

/// A device's playlists as its own page shows them: the ones that keep themselves first.
fn device_playlists(l: &crate::core::library::Library) -> Vec<Card> {
    smart_playlists(l).into_iter().chain(local_playlists(l)).collect()
}

pub(crate) fn local(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let tab = s.get_local_tab().to_string();
    let lib = c.svc.library.clone();
    let t2 = tab.clone();
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                match t2.as_str() {
                    "playlists" => (device_playlists(&l), vec![], false),
                    "tracks" => {
                        let t = l.tracks(None).unwrap_or_default();
                        let empty = t.is_empty();
                        (vec![], t.iter().map(local_track).collect(), empty)
                    }
                    _ => {
                        let t = l.tracks(None).unwrap_or_default();
                        (local_albums(&t), vec![], t.is_empty())
                    }
                }
            })
            .await
            .unwrap_or_default()
        },
        move |c, (cards, rows, empty)| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            if s.get_local_tab().as_str() != tab {
                return;
            }
            s.set_loading(false);
            s.set_grid_empty(ts(if empty {
                if cfg!(target_os = "android") { "Songs in this phone's Music and Download folders show up here (MP3, FLAC, Opus, M4A …)." } else { "No music found yet. Add the folders that hold your music (FLAC, MP3, WAV, Ogg, Opus, M4A …)." }
            } else if tab == "playlists" && cards.is_empty() {
                if s.get_phone() { "Create one, then add songs to it from their menu." } else { "Create one, then add songs to it with their + button." }
            } else {
                ""
            }));
            let m = c.set_cards("grid", cards);
            s.set_grid_cards(m);
            let m = c.set_rows("grid-rows", rows, None);
            s.set_grid_rows(m);
        },
    );
}

/// Downloads, a page of its own (as Wrapped): how much is here, the songs (in the order they
/// came: an album as it is), Save as MP3, and what's downloading now (the pill's, larger).
pub(crate) fn downloads(c: &mut Ctx) {
    let tracks = youtube::downloads();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_loading(false);
    s.set_dl_empty(tracks.is_empty());
    s.set_dl_can_open(cfg!(not(target_os = "android")));
    let ms: u64 = tracks.iter().map(|t| t.duration_ms).sum();
    s.set_dl_count(ss(model::thousands(tracks.len() as u64)));
    s.set_dl_count_label(ts(if tracks.len() == 1 { "song downloaded" } else { "songs downloaded" }));
    let long = model::fmt_total(ms);
    s.set_dl_summary(ts(if s.get_phone() { long } else { format!("{long} of music that plays without a connection") }));
    let spotify = tracks.iter().filter(|t| t.uri.starts_with("spotify:")).count();
    let soundcloud = tracks.iter().filter(|t| crate::core::soundcloud::is_soundcloud(&t.uri)).count();
    let youtube = tracks.len() - spotify - soundcloud;
    let m = c.set_rows("downloads", tracks, None);
    s.set_dl_songs(m);
    c.load_liked_flags("downloads", None);
    // (Off the UI thread: a file size for each song, and a folder read.)
    c.spawn_page(
        async move { tokio::task::spawn_blocking(move || (youtube::downloads_bytes(), crate::core::mp3::saved())).await.unwrap_or_default() },
        move |c, (bytes, mp3s)| {
            let Some(ui) = c.ui() else { return };
            let fact = |label: &str, value: String, note: &str| crate::ui::slint_ui::WrappedFact { label: ts(label), value: ts(value), note: ts(note) };
            let size = if bytes >= 1 << 30 { format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64) } else { format!("{} MB", (bytes + (1 << 19)) >> 20) };
            let facts = vec![
                fact("On this device", size, "out of the cache's reach"),
                fact("Saved as MP3", model::thousands(mp3s as u64), "in Music/Liquify"),
                fact("From YouTube Music", model::thousands(youtube as u64), if youtube == 1 { "song" } else { "songs" }),
                fact("From Spotify", model::thousands(spotify as u64), "through YouTube Music"),
            ];
            let facts = facts.into_iter().chain((soundcloud > 0).then(|| fact("From SoundCloud", model::thousands(soundcloud as u64), if soundcloud == 1 { "song" } else { "songs" }))).collect::<Vec<_>>();
            ui.global::<State>().set_dl_facts(ModelRc::new(VecModel::from(facts)));
        },
    );
}
