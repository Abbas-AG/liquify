//! Playing from the page in view (rows, Play, Shuffle and what it mixes in), the player's
//! buttons, and the queue's.

use super::*;

pub(super) fn wire_play(s: &State) {
    s.on_play_row(|list, i| on(move |c| play_row(c, &list, i as usize)));
    s.on_pick_sleep(|x, y| on(move |c| open_sleep_picker(c, x, y)));
    s.on_detail_play(|| on(move |c| detail_start(c, None)));
    s.on_detail_shuffle(|| on(move |c| detail_start(c, Some(detail_mix(c)))));
    s.on_pick_detail_shuffle(|x, y| on(move |c| open_shuffle_picker(c, false, x, y)));
    s.on_pick_shuffle(|x, y| on(move |c| open_shuffle_picker(c, true, x, y)));
    s.on_pick_lyrics_language(|x, y| on(move |c| open_lyrics_picker(c, x, y)));
    s.on_detail_save(|| on(detail_save));
    s.on_detail_download(|| on(|c| detail_jobs(c, crate::ui::jobs::Job::Download)));
    s.on_downloads_play(|shuffle| on(move |c| downloads_play(c, shuffle)));
    s.on_toggle_play(|| on(toggle_play));
    s.on_swipe(|dir| player_cmd_swipe(dir));
    s.on_next(|| {
        on(move |c| {
            if crate::ui::jam::control(c, Ask::Next) {
                return;
            }
            c.np_dir = (1, Some(Instant::now()));
            player_cmd!(c, |p| p.next())
        })
    });
    s.on_prev(|| {
        on(move |c| {
            if crate::ui::jam::control(c, Ask::Prev) {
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
            let v = v.clamp(0, louder::most() as i32) as u8;
            // (100 is easy to hit: past it the sound is no longer just as it was made.)
            set_volume(c, if louder::most() > 100 && v.abs_diff(100) < 4 { 100 } else { v });
        });
    });
    s.on_toggle_mute(|| on(toggle_mute));
    s.on_toggle_shuffle(|| on(toggle_shuffle));
    s.on_cycle_repeat(|| on(cycle_repeat));
    s.on_like_current(|| {
        on(|c| {
            if let Some(t) = crate::ui::hearts::playing(c) {
                let at = crate::ui::hearts::hot_at(c);
                crate::ui::hearts::press(c, "", t, at);
            }
        })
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
}

pub(crate) fn play_row(c: &mut Ctx, list: &str, idx: usize) {
    // (From a search field: Space and the rest are the player's again.)
    if let Some(ui) = c.ui() {
        ui.invoke_focus_root();
    }
    // (A guest's click adds the song: there's one music in a Jam.)
    if crate::ui::jam::guest() {
        if list == "queue" {
            crate::ui::jam::taken(c);
        } else if let Some(t) = c.rows(list).and_then(|(r, _)| r.get(idx)).cloned() {
            crate::ui::jam::add(c, &t);
        }
        return;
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
pub(super) fn play_queued(c: &mut Ctx, i: usize) {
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
pub(super) fn shuffle_start(rows: &[crate::core::model::Track], candidates: &[usize], playing: &str) -> Option<usize> {
    let others: Vec<usize> = candidates.iter().copied().filter(|&i| playing.is_empty() || rows[i].target() != playing).collect();
    let pool = if others.is_empty() { candidates } else { &others };
    (!pool.is_empty()).then(|| pool[rand::random_range(0..pool.len())])
}

/// A choice of shuffle, in the menu.
fn mix_label(mix: Mix) -> &'static str {
    match mix {
        Mix::List => "Only this list",
        Mix::Spotify => "Spotify smart shuffle",
        Mix::YouTube => "YouTube mix",
        Mix::Both => "Spotify + YouTube mix",
        Mix::Library => "With similar songs",
    }
}

/// ... and on a list's Shuffle button.
fn mix_name(mix: Mix) -> &'static str {
    match mix {
        Mix::List => "Shuffle",
        Mix::Spotify => "Smart shuffle",
        Mix::YouTube => "YouTube mix",
        Mix::Both => "Both mixes",
        Mix::Library => "Shuffle mix",
    }
}

/// The shuffle chosen last, if it's one of `mixes`; else only the list.
fn chosen_mix(mixes: &[Mix]) -> Mix {
    let mix = Mix::parse(&config::load_settings().shuffle_mix);
    if mixes.contains(&mix) { mix } else { Mix::List }
}

fn detail_mixes(c: &Ctx, rows: &[crate::core::model::Track]) -> Vec<Mix> {
    let mut mixes = c.svc.player.mixes(rows, !pages::not_logged_in(c), pages::premium(c));
    // (Spotify's player has it for one's own playlists and Liked Songs.)
    if !c.svc.player.youtube_all() && !c.detail.editable && !c.detail.uri.ends_with(":collection") {
        mixes.retain(|m| *m != Mix::Spotify);
    }
    mixes
}

fn detail_mix(c: &Ctx) -> Mix {
    chosen_mix(&detail_mixes(c, c.rows("detail").map(|(r, _)| r).unwrap_or_default()))
}

/// The open list's Shuffle button says what it does, and offers the others when there are any.
pub(crate) fn show_detail_mix(c: &Ctx, rows: &[crate::core::model::Track]) {
    let Some(ui) = c.ui() else { return };
    let mixes = detail_mixes(c, rows);
    let (s, mix) = (ui.global::<State>(), chosen_mix(&mixes));
    s.set_d_mixes(mixes.len() > 1);
    s.set_d_mix_name(ss(mix_name(mix)));
    s.set_d_mix_label(ts(mix_label(mix)));
}

/// Shuffle's choices, for what plays (`playing`) or the open list. With one there's nothing
/// to choose: it goes on or off.
pub(super) fn open_shuffle_picker(c: &mut Ctx, playing: bool, x: f32, y: f32) {
    let Some(ui) = c.ui() else { return };
    let (s, ic) = (ui.global::<State>(), icons(&ui));
    let mixes = if playing { mixes_now(c) } else { detail_mixes(c, c.rows("detail").map(|(r, _)| r).unwrap_or_default()) };
    if mixes.len() < 2 {
        return if playing { toggle_shuffle(c) } else { detail_start(c, Some(Mix::List)) };
    }
    let to = if playing { "now" } else { "list" };
    // (Suggestions that found nothing aren't on.)
    let on = if !playing { Some(chosen_mix(&mixes)) } else if !s.get_shuffle() { None } else if s.get_smart_shuffle() { Some(chosen_mix(&mixes)) } else { Some(Mix::List) };
    let mut entries: Vec<_> = mixes
        .iter()
        .map(|m| menu_choice(&format!("mix:{to}:{}", m.id()), mix_label(*m), if *m == Mix::List { ic.get_shuffle() } else { ic.get_shuffle_smart() }, on == Some(*m)))
        .collect();
    if playing && s.get_shuffle() {
        entries.push(menu_entry("mix:now:off", "Shuffle off", ic.get_close(), false));
    }
    c.menu_target = None;
    c.menu_mode = "picker".into();
    // (What plays is at the window's foot: the menu stands on the given line, however short.)
    let y = if playing { y - crate::ui::interaction::menu_height(entries.len()) } else { y };
    show_menu(c, if playing { "Shuffle" } else { "Shuffle this list" }.into(), entries, x, y);
}

/// `pick`: "now:<mix>", "now:off" or "list:<mix>" (see [`open_shuffle_picker`]). Remembered.
pub(super) fn pick_mix(c: &mut Ctx, pick: &str) {
    let Some((to, id)) = pick.split_once(':') else { return };
    if id == "off" {
        return shuffle_now(c, None);
    }
    let mix = Mix::parse(id);
    update_settings(c, |s| s.shuffle_mix = mix.id().into());
    let rows = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
    show_detail_mix(c, &rows);
    if to == "now" { shuffle_now(c, Some(mix)) } else { detail_start(c, Some(mix)) }
}

/// The open list's Play (`shuffle`: None) and Shuffle, as Apple Music has them: Play plays it
/// in order from the top (shuffle off), Shuffle plays it shuffled from a
/// random song (never the one already playing). Both always do exactly
/// that, whatever shuffle was left at before (the player bar's toggle, or
/// Spotify's own per-list setting, which made Play shuffle after the first
/// song). The button shows that it's starting until the music does, and a
/// second press meanwhile is taken as the same press.
pub(super) fn detail_start(c: &mut Ctx, mix: Option<Mix>) {
    if crate::ui::jam::taken(c) {
        return;
    }
    let (shuffle, smart) = (mix.is_some(), mix.is_some_and(|m| m != Mix::List));
    let kind = if shuffle { "shuffle" } else { "play" };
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
    want_shuffle(c, shuffle, smart);
    if all_local || (uri.is_empty() && !rows.is_empty()) {
        // (Spotify's Smart Shuffle starts with one of Spotify's.)
        let all: Vec<usize> = (0..rows.len()).filter(|&i| mix != Some(Mix::Spotify) || !crate::core::youtube::is_streamed(&rows[i].uri)).collect();
        let start = if shuffle { shuffle_start(&rows, &all, &playing).unwrap_or(0) } else { 0 };
        // (Shuffled, the order it's shown in doesn't matter: the rest of a long list joins.)
        let uri = if shuffle && all_local { c.detail.uri.clone() } else { uri };
        let p = c.svc.player.clone();
        starting(c, key, kind, async move { p.play_list_as(rows, start, Some(uri).filter(|u| !u.is_empty()), mix).await });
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
            starting(c, key, kind, async move { p.play_list_as(rows, start, Some(uri), mix).await });
            return;
        }
    }
    let p = c.svc.player.clone();
    starting(c, key, kind, async move { p.play_context(&uri, mix).await });
}

/// Every song of the open list downloaded (or saved as MP3): the whole list, also the part
/// not shown yet (Liked Songs: the whole library of saved songs).
pub(super) fn detail_jobs(c: &mut Ctx, job: crate::ui::jobs::Job) {
    use crate::core::youtube;
    let uri = c.detail.uri.clone();
    let rows = c.rows("detail").map(|(r, _)| r.to_vec()).unwrap_or_default();
    if uri.is_empty() {
        return crate::ui::jobs::add(c, job, rows);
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
            Ok(all) => crate::ui::jobs::add(c, job, all),
            // (The songs shown, at least.)
            Err(e) if !rows.is_empty() => {
                log::info!("all of {uri}: {e:#}");
                crate::ui::jobs::add(c, job, rows)
            }
            Err(e) => c.error(e),
        },
    );
}

/// Downloads' Play and Shuffle: the downloaded songs in Liquify's own queue (Shuffle starts
/// anywhere but the song playing).
pub(super) fn downloads_play(c: &mut Ctx, shuffle: bool) {
    let rows = crate::core::youtube::downloads();
    if rows.is_empty() || crate::ui::jam::taken(c) {
        return;
    }
    let playing = if c.np.active() { c.np.target.clone() } else { String::new() };
    let all: Vec<usize> = (0..rows.len()).collect();
    let start = if shuffle { shuffle_start(&rows, &all, &playing).unwrap_or(0) } else { 0 };
    want_shuffle(c, shuffle, false);
    let p = c.svc.player.clone();
    c.spawn(async move { p.play_list_as(rows, start, None, shuffle.then_some(Mix::List)).await }, |c, r| {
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
        Page::Liked(shelf) => if *shelf == crate::ui::liked::Shelf::All { "liked".into() } else { format!("liked:{}", shelf.name()) },
        Page::Artist(id) => format!("artist:{id}"),
        Page::LocalAlbum(k) => format!("local-album:{k}"),
        Page::LocalPlaylist(n) => format!("local-playlist:{n}"),
        _ => String::new(),
    }
}

/// Run a Play/Shuffle start, with the button showing it until the music
/// starts (nowplaying.rs clears it), it fails, or 15 s pass.
pub(super) fn starting(c: &mut Ctx, key: String, kind: &'static str, fut: impl std::future::Future<Output = anyhow::Result<()>> + Send + 'static) {
    let at = Instant::now();
    c.starting = Some((key, kind, at));
    crate::ui::show_starting(c);
    c.spawn(fut, move |c, r| {
        if let Err(e) = r {
            if c.starting.as_ref().is_some_and(|s| s.2 == at) {
                c.starting = None;
                crate::ui::show_starting(c);
            }
            c.player_error(e);
        }
    });
    slint::Timer::single_shot(std::time::Duration::from_secs(15), move || {
        on(move |c| {
            if c.starting.as_ref().is_some_and(|s| s.2 == at) {
                c.starting = None;
                crate::ui::show_starting(c);
            }
        })
    });
}

pub(super) fn detail_save(c: &mut Ctx) {
    let uri = c.detail.uri.clone();
    if uri.is_empty() {
        return;
    }
    let Some(ui) = c.ui() else { return };
    let saved = !ui.global::<State>().get_d_saved();
    ui.global::<State>().set_d_saved(saved);
    let sp = c.svc.spotify.clone();
    let page = uri.clone();
    c.spawn(async move { catalog::library_set(&sp, &uri, saved).await }, move |c, r| match r {
        Ok(()) => c.toast(if saved { "Saved to your Spotify library" } else { "Removed from your Spotify library" }, false),
        Err(e) => {
            // (Another page by now has its own heart.)
            if let Some(ui) = c.ui().filter(|_| c.detail.uri == page) {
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
    if crate::ui::jam::control(c, if want { Ask::Play } else { Ask::Pause }) {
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
    if crate::ui::jam::control(c, Ask::Seek(ms)) {
        return;
    }
    c.intents.want_seek(ms, Instant::now());
    crate::ui::nowplaying::set_position(c, &s, ms);
    player_cmd!(c, |p| p.seek(ms));
}

pub(super) fn seek_by(c: &mut Ctx, delta: i64) {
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

pub(super) fn send_volume(c: &mut Ctx) {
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
fn mixes_now(c: &Ctx) -> Vec<Mix> {
    c.svc.player.mixes_now(!pages::not_logged_in(c), pages::premium(c))
}

/// Shuffle shows as asked at once (held until the player says so).
fn want_shuffle(c: &mut Ctx, shuffle: bool, smart: bool) {
    c.intents.want_shuffle(shuffle, Instant::now());
    c.intents.want_smart(smart, Instant::now());
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_shuffle(shuffle);
        ui.global::<State>().set_smart_shuffle(smart);
    }
}

/// What plays is shuffled with `mix`, or not (None).
fn shuffle_now(c: &mut Ctx, mix: Option<Mix>) {
    want_shuffle(c, mix.is_some(), mix.is_some_and(|m| m != Mix::List));
    match mix {
        Some(mix) => player_cmd!(c, |p| p.set_mix(mix)),
        None => player_cmd!(c, |p| p.set_shuffle(false)),
    }
}

/// On as last chosen, or off (the S key, and where there's nothing to choose).
pub(super) fn toggle_shuffle(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let mix = (!ui.global::<State>().get_shuffle()).then(|| chosen_mix(&mixes_now(c)));
    shuffle_now(c, mix);
}

pub(super) fn cycle_repeat(c: &mut Ctx) {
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

pub(super) fn toggle_mute(c: &mut Ctx) {
    let cur = c.ui().map(|ui| ui.global::<State>().get_volume().clamp(0, louder::most() as i32) as u8).unwrap_or(c.np.volume);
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
pub(super) fn player_cmd_swipe(dir: i32) {
    on(move |c| {
        if crate::ui::jam::control(c, if dir > 0 { Ask::Next } else { Ask::Prev }) {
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

/// What the lyrics are translated into: the system's language first, then all of them.
fn open_lyrics_picker(c: &mut Ctx, x: f32, y: f32) {
    use crate::core::lyrics::{LANGUAGES, language_of};
    let Some(ui) = c.ui() else { return };
    let (now, globe) = (config::load_settings().lyrics_language, icons(&ui).get_globe());
    let own = language_of(&sys_locale::get_locale().unwrap_or_default());
    let mut all = LANGUAGES.to_vec();
    all.sort_by_key(|l| l.0 != own);
    let entries = std::iter::once(("", "No translation")).chain(all).map(|(code, name)| menu_choice(&format!("lyrics:{code}"), name, globe.clone(), code == now)).collect();
    c.menu_target = None;
    c.menu_mode = "picker".into();
    show_menu(c, Head { title: crate::core::lang::t("Translate lyrics"), sub: "With Google Translate".into(), ..Default::default() }, entries, x, y);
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
    // (What's next for a guest is the Jam's.)
    if p == "queue" && crate::ui::jam::guest() {
        return ui.global::<crate::ui::slint_ui::Jam>().invoke_show();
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
