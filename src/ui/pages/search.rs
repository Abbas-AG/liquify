//! Search, in Spotify, YouTube Music, SoundCloud and the local music, and recent searches.

use super::*;

/// Spotify's songs for a search, with the ones it keeps from this country that Liquify has
/// seen (`hidden`: Spotify's search leaves them out) first. They play from another release,
/// a copy in Local Music or YouTube Music, and can be liked and added to playlists.
pub(super) fn with_hidden(hidden: &[Track], tracks: Vec<Track>) -> Vec<Track> {
    let mut out: Vec<Track> = hidden.to_vec();
    out.extend(tracks.into_iter().filter(|t| !hidden.iter().any(|h| h.uri == t.uri)));
    out
}

pub(crate) fn search(c: &mut Ctx, q: String) {
    use std::sync::atomic::Ordering;
    let g = c.search_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let q = q.trim().to_string();
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    s.set_search_note(ss(""));
    if q.is_empty() {
        for list in ["search:tracks", "search:local-tracks", "search:library-tracks", "search:browsed"] {
            let m = c.set_rows(list, vec![], None);
            match list {
                "search:tracks" => s.set_search_tracks(m),
                "search:local-tracks" => s.set_search_local_tracks(m),
                "search:library-tracks" => s.set_search_library_tracks(m),
                _ => s.set_search_browsed(m),
            }
        }
        for list in ["search:top", "search:artists", "search:albums", "search:playlists", "search:local", "search:library-albums", "search:library-artists"] {
            let m = c.set_cards(list, vec![]);
            match list {
                "search:top" => s.set_search_top(m),
                "search:artists" => s.set_search_artists(m),
                "search:albums" => s.set_search_albums(m),
                "search:playlists" => s.set_search_playlists(m),
                "search:local" => s.set_search_local(m),
                "search:library-albums" => s.set_search_library_albums(m),
                _ => s.set_search_library_artists(m),
            }
        }
        s.set_search_busy(false);
        show_recent_searches(c);
        return;
    }
    let yt = streamed_source(c);
    let sc = soundcloud_source(c) || crate::core::soundcloud::is_link(&q);
    let radio = radio_source(c) && !sc;
    let yt = yt || sc;
    s.set_search_busy(true);
    let sp = c.svc.spotify.clone();
    let lib = c.svc.library.clone();
    // Spotify is only asked once typing pauses, for queries of 2+ characters;
    // a newer keystroke cancels the request before it is sent.
    let remote_ok = (yt || !not_logged_in(c)) && q.chars().count() >= 2;
    // Free: Spotify's own search page in the web player answers (its
    // limits are the account's own; the public Web API's shared quota is
    // what kept answering "busy"). The Web API stays the fallback.
    // (Not when everything plays from YouTube Music: it would start that player, ~450 MB,
    // for the search alone.)
    let all_youtube = c.svc.player.youtube_all();
    let web = remote_ok && !yt && !all_youtube && c.svc.player.engine.is_webplayer();
    // Its songs may play in Spotify's place, so they may be found there too.
    let tube = all_youtube || crate::core::config::load_settings().youtube_fallback;
    let player = c.svc.player.clone();
    let ytm = c.svc.player.youtube.clone();
    let current = c.search_gen.clone();
    c.spawn(
        async move {
            // At once, from disk: matches in your library (no network, no waiting).
            let (q2, sp2) = (q.clone(), sp.clone());
            let (saved, local) = tokio::task::spawn_blocking(move || {
                let saved = if yt { Default::default() } else { catalog::search_saved(&sp2, &q2) };
                let files = lib.lock().tracks(Some(&q2)).unwrap_or_default();
                let mut albums = local_albums(&files);
                albums.truncate(12);
                (saved, (files.iter().take(10).map(local_track).collect::<Vec<Track>>(), albums))
            })
            .await
            .unwrap_or_default();
            let library = saved.library;
            let _ = slint::invoke_from_event_loop(move || crate::ui::on(move |c| show_saved(c, g, library)));
            let saved = (saved.browsed, saved.hidden);
            if !remote_ok {
                return Some((q, local, saved, None, None));
            }
            // The page answers in ~1 s, so it is asked sooner than the API was.
            // (YouTube Music's own search has no shared quota to spare: sooner still.)
            tokio::time::sleep(std::time::Duration::from_millis(if yt { 220 } else if web { 280 } else { 450 })).await;
            if current.load(Ordering::SeqCst) != g {
                return None; // superseded: nothing sent to Spotify
            }
            // (Songs on this device don't wait for a slow answer.)
            let files = local.clone();
            let late = tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                let _ = slint::invoke_from_event_loop(move || crate::ui::on(move |c| show_files(c, g, files)));
            });
            let mut more = None;
            let mut remote = None;
            if web {
                // Asked again once when Spotify's page answers nothing or shows nothing at all:
                // seen right after its page loads (its app didn't draw the search yet). The Web
                // API, the fallback after that, is often busy.
                for attempt in 0..2 {
                    if current.load(Ordering::SeqCst) != g {
                        return None;
                    }
                    match player.web_search(&q).await {
                        Ok(mut rx) => match tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await {
                            // (An empty overview still waits for the songs tab, which follows.)
                            Ok(Some(m)) if m["error"].is_null() => {
                                remote = Some(Ok(catalog::from_web_search(&m["results"])));
                                more = Some(rx);
                                break;
                            }
                            other => {
                                log::info!("web search gave no answer ({:?}){}", other.map(|m| m.map(|m| m["error"].clone())), if attempt == 0 { "; asking again" } else { "; trying the Web API" });
                                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            }
                        },
                        Err(e) => {
                            log::info!("web search unavailable ({e:#}); trying the Web API");
                            break;
                        }
                    }
                }
            }
            if remote_ok && yt {
                remote = Some(if radio { crate::core::radio::search(&q).await } else if sc { ytm.search_soundcloud(&q).await } else { ytm.search(&q).await });
            } else if remote_ok && remote.is_none() {
                let spotify = catalog::search(&sp, &q);
                remote = Some(if tube { first_found(spotify, ytm.search(&q)).await } else { spotify.await });
            }
            late.abort();
            Some((q, local, saved, remote, more))
        },
        move |c, r| {
            let Some((q, local, (browsed, hidden), remote, more)) = r else { return };
            if c.search_gen.load(Ordering::SeqCst) != g || c.page != Page::Search {
                return;
            }
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_search_busy(false);
            show_files(c, g, local);
            match remote {
                Some(Ok(r)) => {
                    set_error(c, "");
                    if let Some(t) = r.tracks.first() {
                        c.svc.player.warm(t);
                    }
                    let m = c.set_rows("search:tracks", with_hidden(&hidden, r.tracks), None);
                    s.set_search_tracks(m);
                    c.load_liked_flags("search:tracks", None);
                    let m = c.set_cards("search:top", r.top.into_iter().collect());
                    s.set_search_top(m);
                    let m = c.set_cards("search:artists", r.artists);
                    s.set_search_artists(m);
                    let m = c.set_cards("search:albums", r.albums);
                    s.set_search_albums(m);
                    let m = c.set_cards("search:playlists", r.playlists);
                    s.set_search_playlists(m);
                    // The full songs tab follows the overview's first songs.
                    if let Some(mut rx) = more {
                        let hidden = hidden.clone();
                        c.spawn(
                            async move {
                                match tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await {
                                    Ok(Some(m)) if m["phase"] == 2 => Some(catalog::from_web_search(&m["results"]).tracks),
                                    _ => None,
                                }
                            },
                            move |c, tracks| {
                                let Some(tracks) = tracks.filter(|t| !t.is_empty()) else { return };
                                if c.search_gen.load(Ordering::SeqCst) != g {
                                    return;
                                }
                                let Some(ui) = c.ui() else { return };
                                // The songs tab (with albums) first, then the
                                // overview's other songs.
                                let mut tracks = tracks;
                                if let Some((shown, _)) = c.rows("search:tracks") {
                                    let have: std::collections::HashSet<String> = tracks.iter().map(|t| t.uri.clone()).collect();
                                    tracks.extend(shown.iter().filter(|t| !have.contains(&t.uri)).cloned());
                                }
                                let m = c.set_rows("search:tracks", with_hidden(&hidden, tracks), None);
                                ui.global::<State>().set_search_tracks(m);
                                c.load_liked_flags("search:tracks", None);
                            },
                        );
                    }
                    // A search whose results stayed on screen is worth remembering.
                    slint::Timer::single_shot(std::time::Duration::from_millis(2500), move || {
                        crate::ui::on(move |c| {
                            if c.search_gen.load(Ordering::SeqCst) == g {
                                remember_search(c, &q);
                            }
                        })
                    });
                }
                Some(Err(e)) => {
                    let msg = e.to_string();
                    let kind = error_kind(&msg);
                    if kind == "other" {
                        set_error(c, &msg);
                        return;
                    }
                    // Spotify can't answer right now: say so calmly, show what
                    // Liquify has, and search again by itself when Spotify is back.
                    let m = c.set_rows("search:browsed", browsed, None);
                    s.set_search_browsed(m);
                    c.load_liked_flags("search:browsed", None);
                    // (What the last words found isn't what these did.)
                    let m = c.set_rows("search:tracks", hidden.clone(), None);
                    s.set_search_tracks(m);
                    c.load_liked_flags("search:tracks", None);
                    s.set_search_top(c.set_cards("search:top", vec![]));
                    s.set_search_artists(c.set_cards("search:artists", vec![]));
                    s.set_search_albums(c.set_cards("search:albums", vec![]));
                    s.set_search_playlists(c.set_cards("search:playlists", vec![]));
                    let found = ["search:browsed", "search:tracks", "search:library-tracks", "search:local-tracks"].iter().any(|l| c.rows(l).is_some_and(|(r, _)| !r.is_empty()))
                        || ["search:local", "search:library-albums", "search:library-artists"].iter().any(|l| c.card(l, 0).is_some());
                    s.set_search_note(ts(match (kind, found) {
                        ("offline", true) => "You're offline. These are matches from your library and songs you've browsed.",
                        ("offline", false) => "You're offline, and nothing kept here matches. Liquify searches again when the connection is back.",
                        _ if yt => "YouTube Music didn't answer. Liquify searches again by itself.",
                        (_, true) => "Spotify's search is busy right now. Here are matches from your library and songs you've browsed; Spotify's results appear on their own when it answers.",
                        _ => "Spotify's search is busy right now. Its results appear on their own when it answers.",
                    }));
                    c.page_failed = true;
                    if kind == "offline" {
                        crate::ui::net::lost(c);
                    }
                }
                None => {}
            }
        },
    );
}

/// What search `g` found in the Spotify library kept here.
fn show_saved(c: &mut Ctx, g: u64, found: catalog::SearchResults) {
    let Some(ui) = c.ui().filter(|_| c.search_gen.load(std::sync::atomic::Ordering::SeqCst) == g) else { return };
    let s = ui.global::<State>();
    for t in &found.tracks {
        c.likes.heard(&t.uri, true);
    }
    s.set_search_library_tracks(c.set_rows("search:library-tracks", found.tracks, None));
    s.set_search_library_albums(c.set_cards("search:library-albums", found.albums));
    s.set_search_library_artists(c.set_cards("search:library-artists", found.artists));
    s.set_search_browsed(c.set_rows("search:browsed", vec![], None));
}

/// ... and among the files on this device: songs and albums.
fn show_files(c: &mut Ctx, g: u64, (songs, albums): (Vec<Track>, Vec<Card>)) {
    let Some(ui) = c.ui().filter(|_| c.search_gen.load(std::sync::atomic::Ordering::SeqCst) == g) else { return };
    let s = ui.global::<State>();
    s.set_search_local_tracks(c.set_rows("search:local-tracks", songs, None));
    s.set_search_local(c.set_cards("search:local", albums));
}

/// What Spotify finds. When it's busy, away or just slow: whoever answers first, it or YouTube
/// Music (asked only then).
pub(crate) async fn first_found<T>(spotify: impl Future<Output = anyhow::Result<T>>, tube: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    use futures_util::future::{Either, select};
    const PATIENCE: std::time::Duration = std::time::Duration::from_millis(900);
    let (mut spotify, tube) = (std::pin::pin!(spotify), std::pin::pin!(tube));
    let failed = match tokio::time::timeout(PATIENCE, &mut spotify).await {
        Ok(Ok(found)) => return Ok(found),
        Ok(Err(e)) => e,
        Err(_) => match select(spotify, tube).await {
            Either::Left((Ok(found), _)) | Either::Right((Ok(found), _)) => return Ok(found),
            Either::Left((Err(e), tube)) => return tube.await.map_err(|_| e),
            Either::Right((Err(_), spotify)) => return spotify.await,
        },
    };
    log::info!("Spotify's search: {failed:#}; YouTube Music's instead");
    tube.await.map_err(|_| failed)
}

pub(crate) fn show_recent_searches(c: &mut Ctx) {
    let recent = crate::core::config::load_settings().recent_searches;
    if let Some(ui) = c.ui() {
        let m: Vec<slint::SharedString> = recent.iter().map(ss).collect();
        ui.global::<State>().set_recent_searches(slint::ModelRc::new(slint::VecModel::from(m)));
    }
}

/// Newest first, no repeats (case-insensitive), at most 8.
pub(crate) fn push_recent(list: &mut Vec<String>, q: &str) {
    let q = q.trim();
    if q.chars().count() < 2 {
        return;
    }
    list.retain(|x| !x.eq_ignore_ascii_case(q));
    list.insert(0, q.to_string());
    list.truncate(8);
}

pub(crate) fn remember_search(c: &mut Ctx, q: &str) {
    let _ = crate::core::config::change_settings(|st| push_recent(&mut st.recent_searches, q));
    show_recent_searches(c);
}

pub(crate) fn forget_search(c: &mut Ctx, q: Option<&str>) {
    let _ = crate::core::config::change_settings(|st| match q {
        Some(q) => st.recent_searches.retain(|x| x != q),
        None => st.recent_searches.clear(),
    });
    show_recent_searches(c);
}

#[cfg(test)]
mod search_tests {
    use super::push_recent;

    #[test]
    fn recent_searches_are_newest_first_unique_and_capped() {
        let mut v = vec![];
        for q in ["daft", "Muse", "x", "DAFT", "a1", "a2", "a3", "a4", "a5", "a6", "a7"] {
            push_recent(&mut v, q);
        }
        assert_eq!(v.len(), 8);
        assert_eq!(v[0], "a7");
        assert!(v.contains(&"DAFT".to_string()) && !v.contains(&"daft".to_string()));
        assert!(!v.contains(&"x".to_string()), "single letters aren't kept");
    }

    /// Live (0.8): Spotify's search was busy, waited, was busy again: 4 s of nothing.
    #[tokio::test]
    async fn a_search_shows_who_answers_first() {
        use super::first_found;
        async fn after(ms: u64, r: Result<&'static str, &'static str>) -> anyhow::Result<&'static str> {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            r.map_err(|e| anyhow::anyhow!(e))
        }
        let never = || async { panic!("asked for nothing") };
        assert_eq!(first_found(after(50, Ok("s")), never()).await.unwrap(), "s", "quick enough: nobody else is asked");
        let asked = std::time::Instant::now();
        assert_eq!(first_found(after(9000, Ok("s")), after(100, Ok("y"))).await.unwrap(), "y");
        assert_eq!(first_found(after(0, Err("busy")), after(100, Ok("y"))).await.unwrap(), "y");
        assert_eq!(first_found(after(1100, Ok("s")), after(9000, Ok("y"))).await.unwrap(), "s");
        assert!(asked.elapsed().as_secs() < 5);
        // Neither: why Spotify didn't is what's said.
        assert_eq!(first_found(after(1100, Err("busy")), after(50, Err("away"))).await.unwrap_err().to_string(), "busy");
        assert_eq!(first_found(after(0, Err("busy")), after(50, Err("away"))).await.unwrap_err().to_string(), "busy");
    }
}
