//! First Notes: a song's opening plays, and it's to be told from three others. The less that
//! was heard, the more it counts. (The page is ui/games.slint, the sound src/ui/games.rs.)

use super::model::Track;
use super::native::core_title;
use rand::seq::IndexedRandom;
use rand::Rng;
use std::collections::HashSet;

pub const ROUNDS: usize = 8;
/// Songs needed for a game: each round's, and others to choose from.
pub const FEWEST: usize = 12;
/// How much of the song each hint plays.
pub const HINTS_MS: [u64; 3] = [2_000, 5_000, 12_000];

pub struct Round {
    pub song: Track,
    /// Four songs, the right one among them.
    pub options: Vec<Track>,
    pub right: usize,
    /// The longest hint heard so far (index into [`HINTS_MS`]).
    pub hint: usize,
    pub picked: Option<usize>,
}

impl Round {
    /// What a right answer is worth now.
    pub fn worth(&self) -> u32 {
        (HINTS_MS.len() - self.hint) as u32
    }
}

pub struct Game {
    pool: Vec<Track>,
    /// Songs asked, or that wouldn't play.
    used: HashSet<String>,
    pub rounds: Vec<Round>,
    pub score: u32,
}

fn name(t: &Track) -> String {
    core_title(&t.title).to_lowercase()
}

impl Game {
    /// From everything there is to ask about; None: too few different songs.
    pub fn new(pool: Vec<Track>) -> Option<Self> {
        let mut seen = HashSet::new();
        let pool: Vec<Track> = pool.into_iter().filter(|t| !t.title.trim().is_empty() && !t.artists.is_empty() && seen.insert(name(t))).collect();
        (pool.len() >= FEWEST).then(|| Self { pool, used: HashSet::new(), rounds: vec![], score: 0 })
    }

    pub const fn best_possible() -> u32 {
        (ROUNDS * HINTS_MS.len()) as u32
    }

    /// A song to ask next, not asked before. (Its sound may not be there: another is drawn.)
    pub fn draw(&mut self, rng: &mut impl Rng) -> Option<Track> {
        let left: Vec<&Track> = self.pool.iter().filter(|t| !self.used.contains(t.target())).collect();
        let t = (*left.choose(rng)?).clone();
        self.used.insert(t.target().to_string());
        Some(t)
    }

    /// The round for `song`, whose sound is ready.
    pub fn ask(&mut self, song: Track, rng: &mut impl Rng) {
        let others: Vec<&Track> = self.pool.iter().filter(|t| name(t) != name(&song)).collect();
        let mut options: Vec<Track> = others.choose_multiple(rng, 3).map(|t| (*t).clone()).collect();
        let right = rng.random_range(0..=options.len());
        options.insert(right, song.clone());
        self.rounds.push(Round { song, options, right, hint: 0, picked: None });
    }

    pub fn round(&self) -> Option<&Round> {
        self.rounds.last()
    }

    /// More of the song, for one point less. False: that was the longest.
    pub fn more(&mut self) -> bool {
        match self.rounds.last_mut() {
            Some(r) if r.picked.is_none() && r.hint + 1 < HINTS_MS.len() => {
                r.hint += 1;
                true
            }
            _ => false,
        }
    }

    /// The answer; None when this round has one already.
    pub fn answer(&mut self, i: usize) -> Option<bool> {
        let r = self.rounds.last_mut().filter(|r| r.picked.is_none() && i < r.options.len())?;
        r.picked = Some(i);
        let right = i == r.right;
        if right {
            self.score += r.worth();
        }
        Some(right)
    }

    pub fn over(&self) -> bool {
        self.rounds.len() >= ROUNDS && self.round().is_some_and(|r| r.picked.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn songs(n: usize) -> Vec<Track> {
        (0..n).map(|i| Track { uri: format!("ytmusic:track:{i}"), title: format!("Song {i}"), artists: vec![("A".into(), String::new())], ..Default::default() }).collect()
    }

    #[test]
    fn a_game_asks_each_song_once_among_four_different_ones() {
        let mut rng = StdRng::seed_from_u64(3);
        let mut pool = songs(20);
        // The same song from another place is no second song (and no wrong answer).
        pool.extend(songs(20).into_iter().map(|t| Track { title: format!("{} - Remastered 2011", t.title), uri: format!("{}b", t.uri), ..t }));
        let mut g = Game::new(pool).unwrap();
        let mut asked = HashSet::new();
        while !g.over() {
            let t = g.draw(&mut rng).unwrap();
            assert!(asked.insert(name(&t)));
            g.ask(t.clone(), &mut rng);
            let r = g.round().unwrap();
            assert_eq!(r.options.len(), 4);
            assert_eq!(r.options[r.right], t);
            assert_eq!(r.options.iter().map(name).collect::<HashSet<_>>().len(), 4);
            let right = r.right;
            assert_eq!(g.answer(right), Some(true));
            assert_eq!(g.answer(right), None, "one answer a round");
        }
        assert_eq!((g.rounds.len(), g.score), (ROUNDS, Game::best_possible()));
    }

    #[test]
    fn hearing_more_costs_a_point_and_a_wrong_answer_is_worth_nothing() {
        let mut rng = StdRng::seed_from_u64(4);
        let mut g = Game::new(songs(FEWEST)).unwrap();
        let t = g.draw(&mut rng).unwrap();
        g.ask(t, &mut rng);
        assert!(g.more() && g.more() && !g.more());
        let right = g.round().unwrap().right;
        g.answer(right);
        assert_eq!(g.score, 1);
        assert!(!g.more(), "answered");
        let t = g.draw(&mut rng).unwrap();
        g.ask(t, &mut rng);
        let wrong = (g.round().unwrap().right + 1) % 4;
        assert_eq!((g.answer(wrong), g.score), (Some(false), 1));
        assert!(Game::new(songs(FEWEST - 1)).is_none());
    }
}
