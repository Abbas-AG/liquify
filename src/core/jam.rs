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
    /// Who added `track`, then each of `next` (empty: the host's own list).
    pub by: Vec<String>,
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
    Seek(u64),
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub host: bool,
    pub listening: bool,
    /// Their account's picture (an address), if it has one.
    pub pic: String,
}

/// A picture's address, if it's one of Spotify's, Google's or SoundCloud's: an address of someone's own
/// would tell them who looks.
pub fn picture(url: &str) -> Option<&str> {
    let host = url.strip_prefix("https://")?.split('/').next()?;
    let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    let theirs = [".scdn.co", ".spotifycdn.com", ".googleusercontent.com", ".ggpht.com", ".ytimg.com", ".sndcdn.com"].iter().any(|h| host.ends_with(h));
    (url.len() < 500 && plain && theirs).then_some(url)
}

/// A song as others may see it: nothing of this computer's folders.
pub fn shared(t: &Track) -> Track {
    Track { path: String::new(), quality: String::new(), position: None, art: if matches!(t.art, Art::File(_)) { Art::None } else { t.art.clone() }, id: if t.is_local() { String::new() } else { t.id.clone() }, ..t.clone() }
}

/// A song from someone else: only what can be played or looked up, never a file here.
pub fn received(t: Track) -> Option<Track> {
    let known = t.uri.is_empty() || t.uri.starts_with("spotify:track:") || super::youtube::is_streamed(&t.uri);
    let art = match &t.art {
        Art::Url(u) if picture(u).is_some() => t.art.clone(),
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

// How far apart (ms) two rooms may be. A jump is heard, and a player going up to 1 % faster
// or slower isn't: a guest jumps while a song only just starts, then glides the rest.
/// While a song starts, for a player that can glide, and one that can't.
const AT_FIRST: (i64, i64) = (50, 150);
/// Later on.
const APART: (i64, i64) = (400, 300);
/// Further apart than any slow player: the host jumped.
const JUMPED: i64 = 3000;
/// So many jumps while a song starts.
const TRIES: u32 = 3;
/// A jump's outcome shows after this long,
const LANDS: (i64, i64) = (700, 1500);
/// and a player that did something else is left alone this long.
const SETTLE: i64 = 6000;
/// What's apart is made up for over this long (never faster than 1 %: a sixth of a semitone).
const GLIDE: f64 = 4000.0;

/// Keeps one guest beside the host.
#[derive(Debug, Default)]
pub struct Follower {
    loaded: Option<String>,
    jumped: i64,
    /// How late this player starts after a jump: the next one aims that much ahead.
    lead: i64,
    /// Jumps since the song (or the host's own jump) began here.
    tries: u32,
    /// How late it is, evened out.
    late: Option<f64>,
    /// The speed to play at until the next step (1 is the song's own).
    pub pace: f32,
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
    /// What's heard (ms).
    pub pos: i64,
    pub playing: bool,
    pub buffering: bool,
    pub can_seek: bool,
    /// The speed can be changed a little.
    pub can_glide: bool,
    /// After a jump, sound takes this long (ms) to come out.
    pub delay: i64,
}

/// A song by its name: its address differs between accounts and engines (relinked, found
/// on YouTube Music), and the first artist is all that every one of them agrees on.
pub fn name(title: &str, artists: &str) -> String {
    let first = artists.split(", ").next().unwrap_or("");
    format!("{title}\u{1f}{first}").to_lowercase()
}
pub fn name_of(t: &Track) -> String {
    name(&t.title, &t.artist_names())
}

impl Follower {
    pub fn step(&mut self, host: &Playing, own: &Own, now: i64) -> Step {
        self.pace = 1.0;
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
            self.started(now);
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
            self.started(now);
            return Step::Play;
        }
        self.waiting = false;
        let late = want as i64 - own.pos;
        let of = |(glides, jumps): (i64, i64)| if own.can_glide { glides } else { jumps };
        let since = now - self.jumped;
        if since < of(LANDS) {
            return Step::Nothing;
        }
        let far = late.abs() >= JUMPED;
        if far {
            self.tries = 0;
        }
        let first = far || (self.tries < TRIES && since < SETTLE);
        if own.can_seek && late.abs() > of(if first { AT_FIRST } else { APART }) && (first || since >= SETTLE) {
            // (The first jump's error is the network's or the host's, not this player's.)
            if self.tries > 0 {
                // (With a player that glides, part of it is luck: when the output next asked.)
                self.lead = (self.lead + if own.can_glide { late / 2 } else { late }).clamp(-1000, JUMPED);
            }
            (self.tries, self.jumped, self.late) = (self.tries + 1, now, None);
            return Step::Seek((want as i64 + own.delay + self.lead).max(0) as u64);
        }
        if own.can_glide {
            let l = self.late.map_or(late as f64, |l| l + (late as f64 - l) * 0.3);
            self.late = Some(l);
            if l.abs() > 3.0 {
                self.pace = (1.0 + (l / GLIDE).clamp(-0.01, 0.01)) as f32;
            }
        }
        Step::Nothing
    }

    /// Something starts here now: it may jump again to land beside the host.
    fn started(&mut self, now: i64) {
        (self.jumped, self.tries, self.late) = (now, 0, None);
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
        let own = |pos, playing| Own { song: song_a.clone(), pos, playing, can_seek: true, ..Default::default() };
        assert_eq!(f.step(&h, &own(0, false), 0), Step::Load);
        assert_eq!(f.step(&h, &own(0, false), 1000), Step::Nothing); // still starting
        assert_eq!(f.step(&h, &own(200, true), 2000), Step::Seek(32_000));
        // The player took 1.2 s to jump: the next one aims that much ahead.
        assert_eq!(f.step(&h, &own(31_800, true), 3000), Step::Nothing);
        assert_eq!(f.step(&h, &own(32_800, true), 4000), Step::Seek(35_200));
        assert_eq!(f.step(&h, &own(39_950, true), 10_000), Step::Nothing);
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

    /// A player as real ones are: 180 ms from mixed to heard, 90 ms late after a jump, a
    /// crystal a little slow, its place read a few ms off. It ends up within 10 ms, by ear.
    #[test]
    fn a_guest_glides_beside_the_host() {
        let (mut f, h) = (Follower::default(), host(30_000, 0, true));
        assert_eq!(f.step(&h, &Own::default(), 0), Step::Load);
        let (mut pos, mut jumps, mut worst) = (-180.0f64, 0, 0.0f64);
        for i in 1..=160 {
            let now = i * 250;
            pos += 250.0 * 0.9999 * f.pace as f64;
            let read = pos + [0.0, 6.0, -5.0, 3.0][i as usize % 4];
            match f.step(&h, &Own { song: name("A", ""), pos: read as i64, playing: true, can_seek: true, can_glide: true, delay: 180, ..Default::default() }, now) {
                Step::Seek(to) => {
                    jumps += 1;
                    pos = to as f64 - 180.0 - 90.0;
                }
                s => assert_eq!(s, Step::Nothing),
            }
            assert!((0.989..=1.011).contains(&f.pace));
            if now > 15_000 {
                worst = worst.max((30_000.0 + now as f64 - pos).abs());
            }
        }
        assert!(jumps <= 3 && worst < 10.0, "{jumps} jumps, {worst} ms");
    }

    #[test]
    fn pictures_come_from_accounts_only() {
        assert!(picture("https://i.scdn.co/image/ab67").is_some());
        assert!(picture("https://lh3.googleusercontent.com/a/x=s88").is_some());
        assert!(picture("https://i.ytimg.com/vi/x/hq720.jpg").is_some());
        for u in ["https://evil.example/i.scdn.co/a.png", "https://evil.example?x.scdn.co/a", "https://evil.example#x.scdn.co/a", "https://evil.example\\@x.scdn.co/a", "https://evil.example:1@x.scdn.co/a", "http://i.scdn.co/a"] {
            assert!(picture(u).is_none(), "{u}");
        }
        assert!(picture("http://i.scdn.co/image/ab67").is_none());
    }

    #[test]
    fn a_guests_own_pause_stays() {
        let mut f = Follower::default();
        let on = |pos, playing| Own { song: name("A", ""), pos, playing, can_seek: true, ..Default::default() };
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
        let on_b = Own { song: name("B", ""), pos: 300, playing: true, can_seek: true, ..Default::default() };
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
