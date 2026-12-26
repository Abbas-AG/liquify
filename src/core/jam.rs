//! Liquify Jam: one person hosts, the others listen along, each on their own Liquify and
//! account, or only add songs to what the host's speakers play. The relay (relay/worker.js)
//! passes messages on; no music goes through it. This is the part without network or
//! interface: codes, what is sent, the shared clock, and what a guest must do to keep up.

use super::model::{Art, Track};
use rand::Rng;
use serde::{Deserialize, Serialize};

/// No 0/O or 1/I: codes are read out loud. (31^8 or more: not to be guessed.)
const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub fn new_code() -> String {
    let mut r = rand::rng();
    (0..8).map(|_| LETTERS[r.random_range(0..LETTERS.len())] as char).collect()
}

/// The code in what was typed, pasted or scanned: a bare code, `…/j/<code>` or
/// `liquify://jam?c=<code>`.
pub fn parse_code(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.split_once("jam?c=").or_else(|| s.split_once("/j/")).map_or(s, |(_, c)| c);
    let code: String = s.chars().filter(|c| !matches!(c, ' ' | '-')).collect::<String>().to_ascii_uppercase();
    (code.len() == 8 && code.bytes().all(|b| LETTERS.contains(&b))).then_some(code)
}

/// What the host plays. `at`: the relay's clock (ms) when the song was at `pos`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Playing {
    pub track: Option<Track>,
    pub pos: u64,
    pub at: i64,
    pub playing: bool,
    pub next: Vec<Track>,
    /// Guests may add songs; guests may pause and skip.
    pub can_add: bool,
    pub can_control: bool,
}

impl Playing {
    /// Where the song is at `now` (the relay's clock).
    pub fn pos_at(&self, now: i64) -> u64 {
        let p = if self.playing { self.pos + (now - self.at).max(0) as u64 } else { self.pos };
        self.track.as_ref().filter(|t| t.duration_ms > 0).map_or(p, |t| p.min(t.duration_ms))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Add(Box<Track>),
    Play,
    Pause,
    Next,
    Prev,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub host: bool,
    pub listening: bool,
}

/// A song as others may see it: nothing of this computer's folders.
pub fn shared(t: &Track) -> Track {
    Track { path: String::new(), quality: String::new(), position: None, art: if matches!(t.art, Art::File(_)) { Art::None } else { t.art.clone() }, id: if t.is_local() { String::new() } else { t.id.clone() }, ..t.clone() }
}

/// A song from someone else: only what can be played or looked up, never a file here.
pub fn received(t: Track) -> Option<Track> {
    let known = t.uri.is_empty() || t.uri.starts_with("spotify:track:") || super::youtube::is_youtube(&t.uri);
    let art = match &t.art {
        Art::Url(u) if u.starts_with("https://") => t.art.clone(),
        _ => Art::None,
    };
    (known && !t.title.is_empty() && t.title.len() < 1000).then(|| Track { path: String::new(), art, playable: true, ..t })
}

/// The relay's clock, from pings: the quickest round trip says it best.
#[derive(Debug, Default)]
pub struct Clock {
    best: Option<(i64, i64)>, // (round trip, relay - here)
}

impl Clock {
    pub fn pong(&mut self, sent: i64, relay: i64, now: i64) {
        let trip = now - sent;
        // (Slowly forgotten: a clock here can be set or drift.)
        let old = self.best.map(|(t, o)| (t + 5, o));
        self.best = if trip >= 0 && old.is_none_or(|(t, _)| trip <= t) { Some((trip, relay - (sent + trip / 2))) } else { old };
    }
    pub fn relay(&self, now: i64) -> i64 {
        now + self.best.map_or(0, |(_, o)| o)
    }
}

/// What a listening guest does next.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Nothing,
    Load,
    Seek(u64),
    Play,
    Pause,
    /// The guest plays something else of their own: they step out.
    Astray,
}

/// How far apart two rooms may be before a guest jumps: a jump is heard, this hardly.
const APART: i64 = 500;
/// The same while a song only just starts here, when a jump isn't noticed.
const APART_AT_FIRST: i64 = 120;
/// Further apart than any slow player: the host jumped.
const JUMPED: i64 = 3000;
/// After a jump the player gets this long to settle before it's judged again.
const SETTLE: i64 = 6000;

/// Keeps one guest beside the host.
#[derive(Debug, Default)]
pub struct Follower {
    loaded: Option<String>,
    jumped: i64,
    /// How late this player starts after a jump: the next one aims that much ahead.
    lead: i64,
    judged: bool,
    /// The host was paused: this player starts again with them.
    waiting: bool,
    /// The guest paused here: nothing starts until they play again.
    paused: bool,
}

/// What this guest's own player does.
#[derive(Debug, Clone, Default)]
pub struct Own {
    /// [`name`] of the song.
    pub song: String,
    pub pos: u64,
    pub playing: bool,
    pub buffering: bool,
    pub can_seek: bool,
}

/// A song by its name: its address differs between accounts and engines (relinked, found
/// on YouTube Music), and the first artist is all that every one of them agrees on.
pub fn name(title: &str, artists: &str) -> String {
    let first = artists.split(", ").next().unwrap_or("");
    format!("{title}\u{1f}{first}").to_lowercase()
}
fn name_of(t: &Track) -> String {
    name(&t.title, &t.artist_names())
}

impl Follower {
    pub fn step(&mut self, host: &Playing, own: &Own, now: i64) -> Step {
        let ours = self.loaded.is_some();
        let Some(t) = &host.track else { return if own.playing && ours { Step::Pause } else { Step::Nothing } };
        let k = name_of(t);
        self.waiting |= !host.playing;
        self.paused &= !own.playing;
        if self.paused {
            return Step::Nothing;
        }
        if self.loaded.as_ref() != Some(&k) {
            if !host.playing {
                return if own.playing && ours { Step::Pause } else { Step::Nothing };
            }
            // (This player went on to it by itself: no need to start it again.)
            let there = ours && own.playing && own.song == k;
            self.loaded = Some(k);
            self.waiting = false;
            self.jumped = now;
            self.judged = true; // (the start's delay is the network's, not the player's)
            return if there { Step::Nothing } else { Step::Load };
        }
        if own.playing && !own.buffering && own.song != k && now - self.jumped > SETTLE {
            // Over here a moment sooner, or something the guest picked.
            return if host.next.first().is_some_and(|n| name_of(n) == own.song) || t.duration_ms.saturating_sub(host.pos_at(now)) < 5000 { Step::Nothing } else { Step::Astray };
        }
        if own.buffering || (!own.playing && now - self.jumped < SETTLE) {
            return Step::Nothing;
        }
        if !host.playing {
            return if own.playing { Step::Pause } else { Step::Nothing };
        }
        let want = host.pos_at(now);
        // (Over here a moment sooner or later than there.)
        if t.duration_ms > 0 && want + 2000 >= t.duration_ms {
            return Step::Nothing;
        }
        if !own.playing {
            if !std::mem::take(&mut self.waiting) {
                self.paused = true;
                return Step::Nothing;
            }
            self.jumped = now;
            return Step::Play;
        }
        self.waiting = false;
        let late = want as i64 - own.pos as i64;
        // The song only just began here: straight to the host's place. Else after it settled,
        // or at once when the host jumped.
        let first = self.judged;
        if !own.can_seek || late.abs() <= if first { APART_AT_FIRST } else { APART } {
            return Step::Nothing;
        }
        let jumped = late.abs() >= JUMPED;
        if now - self.jumped < if first { 500 } else if jumped { 2000 } else { SETTLE } {
            return Step::Nothing;
        }
        if !first && !jumped {
            self.lead = (self.lead + late).clamp(0, JUMPED);
        }
        self.judged = false;
        self.jumped = now;
        Step::Seek((want as i64 + self.lead).max(0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(uri: &str) -> Track {
        Track { uri: uri.into(), title: "A".into(), duration_ms: 200_000, ..Default::default() }
    }
    fn host(pos: u64, at: i64, playing: bool) -> Playing {
        Playing { track: Some(song("spotify:track:a")), pos, at, playing, ..Default::default() }
    }

    #[test]
    fn codes_survive_being_typed() {
        let c = new_code();
        assert_eq!(parse_code(&c), Some(c.clone()));
        assert_eq!(parse_code(&format!(" {}-{} ", &c[..4].to_lowercase(), &c[4..])), Some(c.clone()));
        assert_eq!(parse_code(&format!("https://x.dev/j/{c}")), Some(c.clone()));
        assert_eq!(parse_code(&format!("liquify://jam?c={c}")), Some(c));
        assert_eq!(parse_code("hello"), None);
        assert_eq!(parse_code("ABCD123O"), None);
    }

    #[test]
    fn folders_stay_here_and_files_are_never_taken() {
        let t = Track { path: "/home/me/a.flac".into(), id: "/home/me/a.flac".into(), art: Art::File("/home/me/a.flac".into()), quality: "FLAC".into(), ..song("") };
        assert!(!serde_json::to_string(&shared(&t)).unwrap().contains("/home"));
        assert_eq!(received(t).unwrap().path, "");
        assert!(received(song("file:///etc/passwd")).is_none());
        assert!(received(song("spotify:track:a")).is_some());
    }

    #[test]
    fn the_quickest_ping_sets_the_clock() {
        let mut c = Clock::default();
        c.pong(0, 1500, 1000); // 500 there and back wrong way round at worst
        assert_eq!(c.relay(0), 1000);
        c.pong(2000, 3010, 2020);
        assert_eq!(c.relay(0), 1000);
        c.pong(3000, 9000, 5000); // a slow one says nothing
        assert_eq!(c.relay(0), 1000);
    }

    #[test]
    fn a_guest_loads_catches_up_and_stays() {
        let mut f = Follower::default();
        let h = host(30_000, 0, true);
        let song_a = name("A", "");
        let own = |pos, playing| Own { song: song_a.clone(), pos, playing, buffering: false, can_seek: true };
        assert_eq!(f.step(&h, &own(0, false), 0), Step::Load);
        assert_eq!(f.step(&h, &own(0, false), 1000), Step::Nothing); // still starting
        assert_eq!(f.step(&h, &own(200, true), 2000), Step::Seek(32_000));
        // The player took 1.2 s to jump: left to settle, then aimed that much ahead.
        assert_eq!(f.step(&h, &own(32_800, true), 4000), Step::Nothing);
        assert_eq!(f.step(&h, &own(38_800, true), 10_000), Step::Seek(41_200));
        assert_eq!(f.step(&h, &own(46_900, true), 17_000), Step::Nothing);
        // The host jumps: straight there, and nothing learned from it.
        let far = host(100_000, 17_500, true);
        assert_eq!(f.step(&far, &own(47_400, true), 17_500), Step::Seek(101_200));
        assert_eq!(f.lead, 1200);
        // The host pauses, plays, and changes the song.
        let p = host(47_000, 17_500, false);
        assert_eq!(f.step(&p, &own(47_000, true), 18_000), Step::Pause);
        assert_eq!(f.step(&p, &own(47_000, false), 25_000), Step::Nothing);
        assert_eq!(f.step(&host(47_000, 26_000, true), &own(47_000, false), 26_000), Step::Play);
        let n = Playing { track: Some(Track { title: "B".into(), ..song("spotify:track:b") }), ..host(0, 30_000, true) };
        assert_eq!(f.step(&n, &own(50_000, true), 30_100), Step::Load);
        // B again and again here is fine; A, picked by the guest, is stepping out.
        assert_eq!(f.step(&n, &own(9000, true), 39_000), Step::Astray);
    }

    #[test]
    fn a_guests_own_pause_stays() {
        let mut f = Follower::default();
        let on = |pos, playing| Own { song: name("A", ""), pos, playing, buffering: false, can_seek: true };
        let h = host(0, 0, true);
        assert_eq!(f.step(&h, &Own::default(), 0), Step::Load);
        assert_eq!(f.step(&h, &on(10_000, true), 10_000), Step::Nothing);
        assert_eq!(f.step(&h, &on(10_000, false), 11_000), Step::Nothing);
        let b = Playing { track: Some(Track { title: "B".into(), ..song("spotify:track:b") }), ..host(0, 20_000, true) };
        assert_eq!(f.step(&b, &on(10_000, false), 21_000), Step::Nothing);
        assert_eq!(f.step(&b, &on(10_000, true), 22_000), Step::Load);
    }

    #[test]
    fn a_guest_already_on_the_next_song_isnt_restarted() {
        let mut f = Follower::default();
        let b = Track { title: "B".into(), ..song("spotify:track:b") };
        let h = Playing { next: vec![b.clone()], ..host(0, 0, true) };
        assert_eq!(f.step(&h, &Own::default(), 0), Step::Load);
        let on_b = Own { song: name("B", ""), pos: 300, playing: true, buffering: false, can_seek: true };
        assert_eq!(f.step(&h, &on_b, 190_000), Step::Nothing); // sooner than the host
        assert_eq!(f.step(&Playing { track: Some(b), ..host(0, 200_000, true) }, &on_b, 200_300), Step::Nothing);
    }

    #[test]
    fn nothing_starts_for_a_paused_host() {
        let mut f = Follower::default();
        assert_eq!(f.step(&host(5000, 0, false), &Own::default(), 10), Step::Nothing);
        // What the guest plays of their own before the first song goes on.
        assert_eq!(f.step(&Playing::default(), &Own { playing: true, ..Own::default() }, 10), Step::Nothing);
    }
}
