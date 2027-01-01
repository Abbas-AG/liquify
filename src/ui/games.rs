//! First Notes and the cover puzzle (ui/games.slint), and what the keyboard has hidden.

use super::slint_ui::{GameOption, Games as UiGames, State};
use super::{Ctx, Page, on, ss, ts};
use crate::core::model::Track;
use crate::core::puzzle::Puzzle;
use crate::core::tune::{self, Game, HINTS_MS};
use crate::core::youtube;
use crate::playback::local::LocalAudio;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

/// A song that won't sound is passed over for another, so many times in a row.
const TRIES: u32 = 5;

#[derive(Default)]
pub(crate) struct Games {
    tune: Option<Game>,
    /// The openings' own sound: the queue, the history and the system's media controls (which
    /// would name the song) hear nothing of them.
    clip: Option<LocalAudio>,
    file: PathBuf,
    /// The next song, got ready while this one is played.
    ready: Option<(Track, PathBuf)>,
    /// ... and it's on its way.
    loading: bool,
    /// Counts the games: an answer to an older one's question doesn't count.
    turn: u64,
    /// Counts the openings played: only the last one's timer ends it.
    sounds: u64,
    /// The music was playing, and goes on afterwards.
    resume: bool,
    puzzle: Option<Puzzle>,
}

fn ui_games(c: &Ctx, f: impl FnOnce(UiGames)) {
    if let Some(ui) = c.ui() {
        f(ui.global::<UiGames>());
    }
}

pub(crate) fn wire(ui: &super::AppWindow) {
    let g = ui.global::<UiGames>();
    g.set_most(Game::best_possible() as i32);
    g.set_rounds(tune::ROUNDS as i32);
    g.on_tune_start(|| on(start));
    g.on_tune_play(|| on(sound));
    g.on_tune_more(|| {
        on(|c| {
            if c.games.tune.as_mut().is_some_and(Game::more) {
                sound(c);
                show_round(c);
            }
        })
    });
    g.on_tune_pick(|i| on(move |c| pick(c, i.max(0) as usize)));
    g.on_tune_next(|| on(next));
    g.on_leave(|| on(leave));
    g.on_puzzle_start(|side| on(move |c| puzzle(c, side.clamp(3, 4) as usize)));
    g.on_puzzle_slide(|i| on(move |c| slid(c, |p| p.slide(i.max(0) as usize))));
}

/// The page opened: both games.
pub(crate) fn open(c: &mut Ctx) {
    let best = crate::core::config::load_settings().tune_best;
    let name = if c.np.active() && !c.np.title.is_empty() { c.np.title.clone() } else { "The Liked Songs cover".into() };
    ui_games(c, |g| {
        g.set_best(best as i32);
        g.set_cover_name(ts(name));
    });
    if let Some(ui) = c.ui() {
        ui.global::<State>().set_loading(false);
    }
}

/// Out of a game (its page left too): the music goes on where it was.
pub(crate) fn leave(c: &mut Ctx) {
    c.games.turn += 1;
    (c.games.tune, c.games.puzzle, c.games.ready, c.games.loading) = (None, None, None, false);
    quiet(c);
    ui_games(c, |g| g.set_stage(ss("")));
    if std::mem::take(&mut c.games.resume) && !c.np.playing {
        let p = c.svc.player.clone();
        c.spawn(async move { p.play().await }, |c, r| {
            if let Err(e) = r {
                c.player_error(e);
            }
        });
    }
}

/// The player started something: an opening doesn't sound over it.
pub(crate) fn music_started(c: &mut Ctx) {
    if c.games.tune.is_some() {
        c.games.resume = false;
        quiet(c);
    }
}

fn quiet(c: &mut Ctx) {
    if let Some(clip) = &c.games.clip {
        clip.stop();
    }
    ui_games(c, |g| g.set_sounding(false));
}

// ------------------------------------------------------------ First Notes

fn start(c: &mut Ctx) {
    c.games.turn += 1;
    let turn = c.games.turn;
    quiet(c);
    ui_games(c, |g| {
        g.set_stage(ss("getting"));
        g.set_round(1);
        g.set_score(0);
        g.set_options(Default::default());
    });
    if c.np.playing {
        c.games.resume = true;
        let p = c.svc.player.clone();
        c.spawn(async move { p.pause().await }, |_, r| {
            if let Err(e) = r {
                log::info!("pausing for the game: {e:#}");
            }
        });
    }
    // Everything the listener knows: their files, downloads and likes.
    let (lib, sp) = (c.svc.library.clone(), c.svc.spotify.clone());
    c.spawn(
        async move {
            tokio::task::spawn_blocking(move || {
                let mut pool: Vec<Track> = youtube::downloads();
                {
                    let l = lib.lock();
                    pool.extend(l.tracks(None).unwrap_or_default().iter().map(|t| t.to_track()));
                    pool.extend(l.device_likes().unwrap_or_default().into_iter().chain(l.account_likes().unwrap_or_default()).map(|(t, _)| t));
                }
                pool.extend(crate::core::catalog::liked_known(&sp));
                pool.retain(|t| t.playable || !t.is_local());
                Game::new(pool)
            })
            .await
            .ok()
            .flatten()
        },
        move |c, game| {
            if c.games.turn != turn {
                return;
            }
            let Some(game) = game else {
                leave(c);
                return ui_games(c, |g| g.set_stage(ss("few")));
            };
            c.games.tune = Some(game);
            (c.games.ready, c.games.loading) = (None, false);
            get_ready(c, TRIES);
        },
    );
}

/// Finds a song whose sound is there. It's asked at once when one is waited for, else kept.
fn get_ready(c: &mut Ctx, tries: u32) {
    let turn = c.games.turn;
    let Some(song) = c.games.tune.as_mut().and_then(|g| g.draw(&mut rand::rng())) else { return ready_failed(c) };
    c.games.loading = true;
    let (yt, t) = (c.svc.player.youtube.clone(), song.clone());
    c.spawn(
        async move {
            if t.is_local() {
                return std::path::Path::new(&t.path).is_file().then(|| PathBuf::from(&t.path));
            }
            let id = yt.match_song(&t).await.ok().flatten()?;
            tokio::time::timeout(Duration::from_secs(20), yt.audio_start(&id)).await.ok()?.ok()
        },
        move |c, file| {
            if c.games.turn != turn || c.games.tune.is_none() {
                return;
            }
            c.games.loading = false;
            match file {
                Some(file) => {
                    c.games.ready = Some((song, file));
                    if waiting(c) {
                        ask(c);
                    }
                }
                None if tries > 1 => get_ready(c, tries - 1),
                None => ready_failed(c),
            }
        },
    );
}

fn waiting(c: &Ctx) -> bool {
    c.ui().is_some_and(|ui| ui.global::<UiGames>().get_stage() == "getting")
}

fn ready_failed(c: &mut Ctx) {
    // (While a round is on it's tried again at the next one.)
    if waiting(c) {
        leave(c);
        c.toast("Couldn't get a song to play. Songs on this device work without a connection.", true);
    }
}

fn ask(c: &mut Ctx) {
    let (Some((song, file)), Some(g)) = (c.games.ready.take(), c.games.tune.as_mut()) else { return };
    g.ask(song, &mut rand::rng());
    let more = g.rounds.len() < tune::ROUNDS;
    c.games.file = file;
    ui_games(c, |g| g.set_stage(ss("listen")));
    show_round(c);
    sound(c);
    if more {
        get_ready(c, TRIES);
    }
}

fn show_round(c: &mut Ctx) {
    let Some(g) = &c.games.tune else { return };
    let Some(r) = g.round() else { return };
    let options: Vec<GameOption> = r
        .options
        .iter()
        .enumerate()
        .map(|(i, t)| GameOption {
            title: ss(&t.title),
            artist: ss(t.artist_names()),
            state: match r.picked {
                None => 0,
                Some(_) if i == r.right => 1,
                Some(p) if p == i => 2,
                _ => 3,
            },
        })
        .collect();
    let (hint, n, score) = (r.hint, g.rounds.len(), g.score);
    ui_games(c, |u| {
        u.set_options(ModelRc::new(VecModel::from(options)));
        u.set_hint(hint as i32);
        u.set_round(n as i32);
        u.set_score(score as i32);
    });
}

/// The opening, from the start, for as long as its hint is.
fn sound(c: &mut Ctx) {
    let Some(hint) = c.games.tune.as_ref().and_then(Game::round).filter(|r| r.picked.is_none()).map(|r| r.hint) else { return };
    let ms = HINTS_MS[hint];
    let clip = c.games.clip.get_or_insert_with(|| c.svc.player.clip());
    clip.volume(if cfg!(target_os = "android") { 100 } else { c.np.volume });
    clip.load(c.games.file.clone(), 0, true);
    c.games.sounds += 1;
    let sounds = c.games.sounds;
    ui_games(c, |g| {
        g.set_sounding(false);
        g.set_sound_for(ms as i64);
        g.set_sounding(true);
    });
    slint::Timer::single_shot(Duration::from_millis(ms), move || {
        on(move |c| {
            if c.games.sounds == sounds {
                quiet(c);
            }
        })
    });
}

fn pick(c: &mut Ctx, i: usize) {
    let Some(g) = c.games.tune.as_mut() else { return };
    let worth = g.round().map_or(0, |r| r.worth());
    let Some(right) = g.answer(i) else { return };
    let song = g.round().map(|r| r.song.clone()).unwrap_or_default();
    let verdict = if right { crate::core::lang::count(worth as u64, "Right, {n} point", "Right, {n} points") } else { "Not this time".to_string() };
    // It plays on while the answer is up (the timer of its opening no longer counts).
    c.games.sounds += 1;
    if let Some(clip) = &c.games.clip {
        clip.load(c.games.file.clone(), 0, true);
    }
    show_round(c);
    let rows = c.set_rows("game:songs", vec![song], None);
    c.load_liked_flags("game:songs", None);
    ui_games(c, |g| {
        g.set_verdict(ts(verdict));
        g.set_songs(rows);
        g.set_sounding(true);
        g.set_stage(ss("answer"));
    });
    if let Some(ui) = c.ui() {
        ui.global::<State>().invoke_haptic(if right { 1 } else { 3 });
    }
}

fn next(c: &mut Ctx) {
    quiet(c);
    let Some(g) = &c.games.tune else { return };
    if g.over() {
        return result(c);
    }
    ui_games(c, |u| {
        u.set_stage(ss("getting"));
        u.set_round(g.rounds.len() as i32 + 1);
        u.set_options(Default::default());
    });
    if c.games.ready.is_some() {
        ask(c);
    } else if !c.games.loading {
        get_ready(c, TRIES);
    }
}

fn result(c: &mut Ctx) {
    let Some(g) = &c.games.tune else { return };
    let (score, songs) = (g.score, g.rounds.iter().map(|r| r.song.clone()).collect::<Vec<_>>());
    let right = g.rounds.iter().filter(|r| r.picked == Some(r.right)).count();
    let before = crate::core::config::load_settings().tune_best;
    if score > before {
        super::actions::update_settings(c, |s| s.tune_best = score);
    }
    let n = songs.len();
    let verdict = if score == Game::best_possible() {
        "Every song, from its first two seconds. There is nothing left to teach you.".to_string()
    } else {
        format!("{right} of {n} songs right.{}", if score > before && before > 0 { " Your best so far." } else { "" })
    };
    let rows = c.set_rows("game:songs", songs, None);
    c.load_liked_flags("game:songs", None);
    ui_games(c, |u| {
        u.set_best(score.max(before) as i32);
        u.set_score(score as i32);
        u.set_verdict(ts(verdict));
        u.set_songs(rows);
        u.set_stage(ss("result"));
    });
}

// ------------------------------------------------------------ the cover puzzle

fn puzzle(c: &mut Ctx, side: usize) {
    let at = c.covers.at();
    let art = c.covers.model.iter().find(|t| t.at == at).map(|t| t.image).unwrap_or_default();
    let known = c.np.active() && art.size().width > 0;
    c.games.puzzle = Some(Puzzle::new(side, &mut rand::rng()));
    ui_games(c, |g| {
        // (The cover it began with, also when the song changes.)
        if g.get_stage() != "puzzle" {
            g.set_numbers(!known);
            g.set_cover(if known { art } else { super::liked_cover() });
        }
        // (A square's place is its item's value: another number of squares is another model.)
        g.set_tiles(Default::default());
        g.set_side(side as i32);
        g.set_stage(ss("puzzle"));
    });
    show_puzzle(c);
}

fn slid(c: &mut Ctx, f: impl FnOnce(&mut Puzzle) -> bool) {
    if let Some(p) = c.games.puzzle.as_mut().filter(|p| !p.solved())
        && f(p)
    {
        show_puzzle(c);
    }
}

fn show_puzzle(c: &mut Ctx) {
    let Some(p) = &c.games.puzzle else { return };
    // Where each square of the cover is.
    let mut at = vec![0; p.tiles.len()];
    p.tiles.iter().enumerate().for_each(|(i, t)| at[*t] = i as i32);
    ui_games(c, |g| {
        let m = g.get_tiles();
        if m.row_count() == at.len() {
            // In place, so that they slide.
            at.iter().enumerate().filter(|(t, a)| m.row_data(*t) != Some(**a)).for_each(|(t, a)| m.set_row_data(t, *a));
        } else {
            g.set_tiles(ModelRc::new(VecModel::from(at)));
        }
        g.set_moves(p.moves as i32);
        g.set_solved(p.solved());
    });
}

// ------------------------------------------------------------ the keyboard

/// The games' own keys. False: not theirs.
pub(crate) fn key(c: &mut Ctx, text: &str) -> bool {
    use slint::platform::Key;
    if c.page != Page::Games || c.ui().is_none_or(|ui| ui.global::<State>().get_np_expanded()) {
        return false;
    }
    let is = |k: Key| text == char::from(k).to_string();
    if c.games.puzzle.is_some() {
        let way = [(Key::LeftArrow, (-1, 0)), (Key::RightArrow, (1, 0)), (Key::UpArrow, (0, -1)), (Key::DownArrow, (0, 1))].into_iter().find(|(k, _)| is(*k));
        if let Some((_, (dx, dy))) = way {
            slid(c, |p| p.arrow(dx, dy));
            return true;
        }
    }
    if let Some(answered) = c.games.tune.as_ref().and_then(Game::round).map(|r| r.picked.is_some()) {
        match text {
            "1" | "2" | "3" | "4" if !answered => pick(c, text.parse::<usize>().unwrap_or(1) - 1),
            "\n" | "\r" if answered => next(c),
            " " if !answered => sound(c),
            _ => return false,
        }
        return true;
    }
    false
}

/// Up, up, down, down, left, right, left, right, B, A.
const CODE: [&str; 10] = ["up", "up", "down", "down", "left", "right", "left", "right", "b", "a"];

/// Whether `typed` ends in the code, after `key`.
fn typed_code(typed: &mut Vec<&'static str>, key: &str) -> bool {
    match CODE.iter().find(|k| **k == key) {
        Some(k) => typed.push(k),
        None => typed.clear(),
    }
    if typed.len() > CODE.len() {
        typed.remove(0);
    }
    typed[..] == CODE && {
        typed.clear();
        true
    }
}

thread_local! {
    static TYPED: RefCell<Vec<&'static str>> = const { RefCell::new(vec![]) };
    static PARTY: slint::Timer = slint::Timer::default();
}

/// Hears every key that isn't a shortcut, for the code.
pub(crate) fn listen(c: &mut Ctx, text: &str) {
    use slint::platform::Key;
    let named = [(Key::UpArrow, "up"), (Key::DownArrow, "down"), (Key::LeftArrow, "left"), (Key::RightArrow, "right")];
    let name = named.iter().find(|(k, _)| text == char::from(*k).to_string()).map_or(text, |x| x.1);
    if TYPED.with_borrow_mut(|t| typed_code(t, name)) {
        party(c);
    }
}

/// Liquify's colour goes once around the wheel, and back to the cover's.
fn party(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    c.toast("No extra lives in here. Have every colour instead.", false);
    if s.get_reduce_motion() || PARTY.with(slint::Timer::running) {
        return;
    }
    const STEPS: u32 = 120;
    let (own, serial) = (s.get_accent(), c.art_serial);
    let hsv = own.to_hsva();
    let mut n = 0;
    PARTY.with(|t| {
        t.start(slint::TimerMode::Repeated, Duration::from_millis(80), move || {
            n += 1;
            on(move |c| {
                let Some(ui) = c.ui() else { return };
                // (Another song's cover brought its own colour: that one stays.)
                let over = n >= STEPS || c.art_serial != serial;
                if c.art_serial == serial {
                    let hue = (hsv.hue + 360.0 * n as f32 / STEPS as f32) % 360.0;
                    ui.global::<State>().set_accent(if over { own } else { slint::Color::from_hsva(hue, hsv.saturation.max(0.45), hsv.value.max(0.85), 1.0) });
                }
                if over {
                    PARTY.with(slint::Timer::stop);
                }
            })
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_heard_only_whole_and_in_order() {
        let mut t = vec![];
        let mut last = false;
        for k in ["up"].iter().chain(&CODE) {
            last = typed_code(&mut t, k);
        }
        assert!(last, "one up too many before it doesn't matter");
        assert!(t.is_empty());
        for k in &CODE[..9] {
            assert!(!typed_code(&mut t, k));
        }
        assert!(!typed_code(&mut t, "x") && !typed_code(&mut t, "a"));
    }
}
