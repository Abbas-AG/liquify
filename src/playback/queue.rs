//! Play queue for Liquify's own engine: the list being played (album, playlist,
//! search results …), an "up next" list of manually queued tracks, shuffle
//! (a stable, evenly mixed order that keeps the current track first), songs
//! suggested for the list mixed into it if asked for ([`Mix`]), the radio that
//! goes on after the list, and repeat.
//!
//! The list's own songs, the suggested ones and the radio's are kept apart: turning
//! shuffle on shuffles the list, never what was added to it.

use crate::core::model::Track;
use rand::Rng;
use rand::seq::SliceRandom;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    pub fn cycle(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

/// What shuffle plays: the list alone, or songs suggested for it as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mix {
    #[default]
    List,
    /// Spotify's suggestions (its Smart Shuffle).
    Spotify,
    /// YouTube Music's.
    YouTube,
    Both,
    /// The listener's own files that suit a list of files.
    Library,
}

impl Mix {
    const ALL: [(Mix, &'static str); 5] = [(Mix::List, "list"), (Mix::Spotify, "spotify"), (Mix::YouTube, "youtube"), (Mix::Both, "both"), (Mix::Library, "library")];
    /// As kept in the settings.
    pub fn id(self) -> &'static str {
        Self::ALL.iter().find(|(m, _)| *m == self).map_or("list", |(_, id)| id)
    }
    pub fn parse(id: &str) -> Self {
        Self::ALL.iter().find(|(_, i)| *i == id).map_or(Mix::List, |(m, _)| *m)
    }
}

/// Where a song of the queue comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    List,
    Suggested,
    Radio,
}

#[derive(Debug, Clone, Default)]
pub struct Queue {
    /// The list's own songs, then the suggested ones, then the radio's.
    items: Vec<Track>,
    /// Play order: indices into `items`.
    order: Vec<usize>,
    /// Position in `order`.
    pos: usize,
    /// Manually queued tracks, played before the rest of the list.
    up_next: Vec<Track>,
    /// Currently playing a manually queued track (not from `items`).
    playing_up_next: Option<Track>,
    pub shuffle: bool,
    /// Suggested songs are mixed in: `picks` of them, one played after every
    /// three of the list's own.
    pub smart: bool,
    /// They're Spotify's alone: the list's songs from other services sit out while `smart`.
    pub only_spotify: bool,
    picks: usize,
    /// Songs that go on after the list (the last `radio` entries of `items`).
    radio: usize,
    pub repeat: Repeat,
}

/// Smart Shuffle plays one recommended song after this many of the list's.
pub const SMART_EVERY: usize = 3;

impl Queue {
    /// Replace the list and start at `start`.
    /// (Suggested songs go with the old list: [`Queue::set_smart`] adds new ones.)
    pub fn set(&mut self, items: Vec<Track>, start: usize) {
        self.items = items;
        (self.picks, self.radio) = (0, 0);
        self.playing_up_next = None;
        self.rebuild_order(start.min(self.items.len().saturating_sub(1)));
    }

    /// How many songs are the list's own.
    fn own(&self) -> usize {
        self.items.len() - self.picks - self.radio
    }

    fn from_at(&self, item: usize) -> Origin {
        match item {
            i if i < self.own() => Origin::List,
            i if i < self.items.len() - self.radio => Origin::Suggested,
            _ => Origin::Radio,
        }
    }

    /// A song of the list that isn't played with Spotify's Smart Shuffle.
    fn sits_out(&self, item: usize) -> bool {
        self.smart && self.only_spotify && self.picks > 0 && self.from_at(item) == Origin::List && crate::core::youtube::is_streamed(&self.items[item].uri)
    }

    /// `own` songs of the list, evenly mixed, a suggested one (`picks`) after every three.
    fn mixed(&self, own: Vec<usize>, mut picks: Vec<usize>) -> Vec<usize> {
        picks.shuffle(&mut rand::rng());
        let mut picks = picks.into_iter();
        let mut order = Vec::with_capacity(own.len() + picks.len());
        for (k, i) in evenly(&self.items, own).into_iter().enumerate() {
            order.push(i);
            if (k + 1) % SMART_EVERY == 0 && let Some(p) = picks.next() {
                order.push(p);
            }
        }
        order.extend(picks);
        order
    }

    fn rebuild_order(&mut self, current: usize) {
        let (own, radio) = (self.own(), self.items.len() - self.radio..self.items.len());
        let from = self.from_at(current);
        if self.shuffle {
            // (The radio playing: the list lies behind it.)
            let first = (from != Origin::Radio && !self.items.is_empty()).then_some(current);
            let rest = |r: std::ops::Range<usize>| r.filter(|i| Some(*i) != first).collect::<Vec<_>>();
            let picks = if self.smart { rest(own..radio.start) } else { vec![] };
            let list = rest(0..own).into_iter().filter(|i| !self.sits_out(*i)).collect();
            self.order = first.into_iter().chain(self.mixed(list, picks)).collect();
        } else {
            // (A suggested song plays as they're turned off: it stays, then the list.)
            self.order = Some(current).filter(|_| from == Origin::Suggested).into_iter().chain(0..own).collect();
        }
        self.order.extend(radio);
        self.pos = self.order.iter().position(|i| *i == current).unwrap_or(0);
    }

    /// Suggested songs in (`picks`, to be mixed in; shuffle comes on with them) or out. The
    /// song playing stays, even a suggested one. In with the radio playing (the list is over):
    /// the list plays again after this song.
    pub fn set_smart(&mut self, on: bool, picks: Vec<Track>) {
        let cur = self.order.get(self.pos).copied();
        let playing = cur.map(|i| (self.from_at(i), i));
        let radio_at = self.items.len() - self.radio;
        let own = radio_at - self.picks;
        let stays = |f: Origin| f == Origin::Suggested || (on && f == Origin::Radio);
        let kept = playing.filter(|(f, _)| stays(*f)).map(|(_, i)| self.items[i].clone());
        let mut radio = self.items.split_off(radio_at);
        if on && self.only_spotify {
            radio.clear(); // (YouTube Music's.)
        } else if let Some((Origin::Radio, i)) = playing.filter(|_| on) {
            radio.remove(i - radio_at);
        }
        self.radio = radio.len();
        self.items.truncate(own);
        self.items.extend(kept.clone());
        if on {
            let mut have: std::collections::HashSet<String> = self.items.iter().chain(&radio).map(|t| t.target().to_string()).collect();
            self.items.extend(picks.into_iter().filter(|t| have.insert(t.target().to_string())));
            self.shuffle = true;
        }
        self.picks = self.items.len() - own;
        self.smart = on && self.picks > kept.iter().len();
        let cur = match playing {
            Some((f, _)) if stays(f) => own,
            Some((Origin::Radio, i)) => i - radio_at + self.items.len(),
            Some((_, i)) => i,
            None => 0,
        };
        self.items.extend(radio);
        if !self.items.is_empty() {
            self.rebuild_order(cur.min(self.items.len() - 1));
        }
    }

    /// The list's own songs (without suggested ones and the radio's).
    pub fn list(&self) -> &[Track] {
        &self.items[..self.own()]
    }

    /// Everything in it but the queued songs: the list's, suggested and the radio's.
    pub fn all(&self) -> &[Track] {
        &self.items
    }

    /// The radio's songs, played ones too.
    pub fn radio(&self) -> &[Track] {
        &self.items[self.items.len() - self.radio..]
    }

    /// The last `n` songs of the list are the radio's (as saved: see [`Queue::queued`]).
    pub fn set_radio(&mut self, n: usize) {
        self.radio = n.min(self.items.len() - self.picks);
    }

    /// The radio's songs go, but for the one playing (the list is repeated, or is to end
    /// where it ends).
    pub fn drop_radio(&mut self) {
        while let Some(p) = (0..self.order.len()).rev().find(|p| *p != self.pos && self.from_at(self.order[*p]) == Origin::Radio) {
            self.take_out(p);
            self.pos -= usize::from(p < self.pos);
        }
    }

    /// What's saved for the next start: the list, and the radio's songs behind it.
    pub fn list_and_radio(&self) -> Vec<Track> {
        [self.list(), self.radio()].concat()
    }

    /// The queued songs (the one playing first), and where they play in [`Queue::list_and_radio`].
    pub fn queued(&self) -> (usize, Vec<Track>) {
        let own = self.own();
        let at = self.order.get(self.pos).map_or(0, |&i| match self.from_at(i) {
            Origin::List => i + 1,
            Origin::Suggested => own,
            Origin::Radio => i - self.picks + 1,
        });
        (at, self.playing_up_next.iter().chain(&self.up_next).cloned().collect())
    }

    /// The shuffled order, and the place in it, for the next start, of the list with the queued
    /// songs in it (where [`Queue::queued`] says); None with suggested songs in it (it's
    /// shuffled anew then).
    pub fn shuffled(&self) -> Option<(Vec<usize>, usize)> {
        if !self.shuffle || self.picks > 0 {
            return None;
        }
        let (at, queued) = self.queued();
        let mut order: Vec<usize> = self.order.iter().map(|&i| if i >= at { i + queued.len() } else { i }).collect();
        let next = (self.pos + 1).min(order.len());
        order.splice(next..next, at..at + queued.len());
        Some((order, if self.playing_up_next.is_some() { next } else { self.pos }))
    }

    /// Back to that order, when it's one of this list and has the same song at `pos`.
    pub fn set_shuffled(&mut self, order: Vec<usize>, pos: usize) {
        let mut sorted = order.clone();
        sorted.sort_unstable();
        let here = |o: &[usize], p: usize| o.get(p).and_then(|&i| self.items.get(i)).map(|t| t.target().to_string());
        if self.shuffle && sorted.into_iter().eq(0..self.items.len()) && here(&order, pos).is_some() && here(&order, pos) == here(&self.order, self.pos) {
            (self.order, self.pos) = (order, pos);
        }
    }

    pub fn current(&self) -> Option<&Track> {
        if let Some(t) = &self.playing_up_next {
            return Some(t);
        }
        self.order.get(self.pos).and_then(|&i| self.items.get(i))
    }

    pub fn set_shuffle(&mut self, on: bool) {
        if self.shuffle == on {
            return;
        }
        self.shuffle = on;
        if !on && self.smart {
            // Smart Shuffle goes with shuffle.
            self.set_smart(false, vec![]);
            return;
        }
        let cur = self.order.get(self.pos).copied().unwrap_or(0);
        if !self.items.is_empty() {
            self.rebuild_order(cur);
        }
    }

    /// More of the list playing (a long one loads page by page): after its songs, or
    /// anywhere in what's still to come when shuffled. The radio stays behind it.
    pub fn extend(&mut self, more: Vec<Track>) {
        let (own, n) = (self.own(), more.len());
        self.items.splice(own..own, more);
        self.order.iter_mut().filter(|o| **o >= own).for_each(|o| *o += n);
        let ahead = self.order.split_off((self.pos + 1).min(self.order.len()));
        let (radio, ahead): (Vec<_>, Vec<_>) = ahead.into_iter().partition(|i| self.from_at(*i) == Origin::Radio);
        let ahead: Vec<usize> = if self.shuffle {
            // (The next one stays: it's being got ready.)
            let next = ahead.first().copied();
            let (picks, mut own_ahead): (Vec<_>, Vec<_>) = ahead.into_iter().skip(1).partition(|i| self.from_at(*i) == Origin::Suggested);
            own_ahead.extend((own..own + n).filter(|i| !self.sits_out(*i)));
            next.into_iter().chain(self.mixed(own_ahead, picks)).collect()
        } else {
            ahead.into_iter().chain(own..own + n).collect()
        };
        self.order.extend(ahead);
        self.order.extend(radio);
    }

    /// The radio's songs, to go on with after everything else, in their order.
    pub fn go_on_with(&mut self, more: Vec<Track>) {
        let from = self.items.len();
        self.radio += more.len();
        self.items.extend(more);
        self.order.extend(from..self.items.len());
    }

    /// Only `next` comes after the song playing.
    pub fn follow_with(&mut self, next: Vec<Track>) {
        let Some(t) = self.current().cloned() else { return };
        self.up_next.clear();
        self.set(std::iter::once(t).chain(next).collect(), 0);
    }

    pub fn add_next(&mut self, t: Track) {
        self.up_next.push(t);
    }

    /// `t` plays right after the current track; `from`: it's that entry of
    /// [`Queue::upcoming`], moved up.
    pub fn play_next(&mut self, t: Track, from: Option<usize>) {
        if let Some(i) = from {
            self.remove_upcoming(i);
        }
        self.up_next.insert(0, t);
    }

    /// A whole list, in its order: right after the current track (`first`), or behind what was
    /// added before.
    pub fn add_list(&mut self, list: Vec<Track>, first: bool) {
        let at = if first { 0 } else { self.up_next.len() };
        self.up_next.splice(at..at, list);
    }

    /// The files of the local albums playing in order: the one of the song playing, and of the
    /// next (a song counts as part of its album when the one before or after it is, too).
    pub fn albums(&self) -> Vec<Vec<std::path::PathBuf>> {
        let mut out: Vec<Vec<std::path::PathBuf>> = vec![];
        if self.shuffle {
            return out;
        }
        let at = |p: usize| self.order.get(p).and_then(|&i| self.items.get(i)).filter(|t| t.is_local() && !t.album.is_empty());
        for p in [self.pos, self.pos + 1] {
            let Some(t) = at(p) else { continue };
            let same = |o: Option<&Track>| o.is_some_and(|o| o.album_id == t.album_id);
            if same(at(p + 1)) || p.checked_sub(1).is_some_and(|b| same(at(b))) {
                let mut files: Vec<_> = self.items.iter().filter(|o| o.is_local() && o.album_id == t.album_id).map(|o| o.path.clone().into()).collect();
                files.sort();
                files.dedup();
                if !out.contains(&files) {
                    out.push(files);
                }
            }
        }
        out
    }

    /// Track that would play after the current one (for gapless preloading).
    pub fn peek_next(&self) -> Option<&Track> {
        if self.repeat == Repeat::One {
            return self.current();
        }
        if let Some(t) = self.up_next.first() {
            return Some(t);
        }
        match self.order.get(self.pos + 1) {
            Some(&i) => self.items.get(i),
            None if self.repeat == Repeat::All => self.order.first().and_then(|&i| self.items.get(i)),
            None => None,
        }
    }

    /// The song that many Nexts on (below 0: Previouses back) by hand, without moving.
    pub fn there(&self, steps: isize) -> Option<&Track> {
        let len = self.order.len() as isize;
        let (at, round) = if steps > 0 {
            if let Some(t) = self.up_next.get(steps as usize - 1) {
                return Some(t);
            }
            (self.pos as isize + steps - self.up_next.len() as isize, self.repeat != Repeat::Off)
        } else {
            // (Back from a queued song is the list's own place.)
            (self.pos as isize + steps + isize::from(self.playing_up_next.is_some()), self.repeat == Repeat::All)
        };
        let at = if round && len > 0 { at.rem_euclid(len) } else { at };
        self.order.get(usize::try_from(at).ok()?).and_then(|&i| self.items.get(i))
    }

    /// The last song before the end, once at most one more comes after the current one (with
    /// repeat on there's no end).
    pub fn ending(&self) -> Option<&Track> {
        let rest = self.order.get(self.pos + 1..).unwrap_or_default();
        if self.repeat != Repeat::Off || self.up_next.len() + rest.len() > 1 {
            return None;
        }
        rest.last().and_then(|&i| self.items.get(i)).or(self.up_next.last()).or(self.current())
    }

    /// Advance. `auto` = the previous track ended by itself (repeat-one
    /// replays then); a user "next" always moves on.
    pub fn next(&mut self, auto: bool) -> Option<&Track> {
        if auto && self.repeat == Repeat::One && self.current().is_some() {
            return self.current();
        }
        if !self.up_next.is_empty() {
            self.playing_up_next = Some(self.up_next.remove(0));
            return self.playing_up_next.as_ref();
        }
        if self.pos + 1 < self.order.len() {
            self.pos += 1;
        } else if self.repeat != Repeat::Off && !self.order.is_empty() {
            self.pos = 0;
            if self.radio < self.items.len() {
                self.drop_radio(); // (forget the radio: it's the list that's repeated)
            }
        } else {
            return None; // (a queued song that ended last stays the current one)
        }
        self.playing_up_next = None;
        self.current()
    }

    pub fn prev(&mut self) -> Option<&Track> {
        if self.playing_up_next.take().is_some() {
            return self.current();
        }
        if self.pos > 0 {
            self.pos -= 1;
        } else if self.repeat == Repeat::All && !self.order.is_empty() {
            self.pos = self.order.len() - 1;
        }
        self.current()
    }

    /// Jump to the i-th entry of [`Queue::upcoming`].
    pub fn jump(&mut self, upcoming_index: usize) -> Option<&Track> {
        if upcoming_index < self.up_next.len() {
            let t = self.up_next.remove(upcoming_index);
            self.up_next.drain(..upcoming_index);
            self.playing_up_next = Some(t);
            return self.playing_up_next.as_ref();
        }
        let k = upcoming_index - self.up_next.len();
        self.up_next.clear();
        self.playing_up_next = None;
        if self.pos + 1 + k < self.order.len() {
            self.pos += 1 + k;
        }
        self.current()
    }

    /// Remove the i-th entry of [`Queue::upcoming`].
    pub fn remove_upcoming(&mut self, upcoming_index: usize) {
        if upcoming_index < self.up_next.len() {
            self.up_next.remove(upcoming_index);
            return;
        }
        let k = self.pos + 1 + (upcoming_index - self.up_next.len());
        if k < self.order.len() {
            self.take_out(k);
        }
    }

    /// The song at `place` in the order leaves the queue.
    fn take_out(&mut self, place: usize) {
        let item = self.order.remove(place);
        match self.from_at(item) {
            Origin::List => {}
            Origin::Suggested => self.picks -= 1,
            Origin::Radio => self.radio -= 1,
        }
        self.items.remove(item);
        self.order.iter_mut().filter(|o| **o > item).for_each(|o| *o -= 1);
    }

    /// The `from`-th entry of [`Queue::upcoming`] goes to the `to`-th place in it.
    pub fn move_upcoming(&mut self, from: usize, to: usize) {
        let n = self.up_next.len() + self.order.len().saturating_sub(self.pos + 1);
        let Some(t) = self.upcoming(usize::MAX).get(from).map(|t| (*t).clone()) else { return };
        let (to, queued) = (to.min(n - 1), self.up_next.len());
        if from == to {
            return;
        }
        // Within a shuffled list only the order changes: the list stays as it is.
        if self.shuffle && from >= queued && to >= queued {
            let at = |i: usize| self.pos + 1 + i - queued;
            let item = self.order.remove(at(from));
            return self.order.insert(at(to), item);
        }
        let radio = from >= queued && self.from_at(self.order[self.pos + 1 + from - queued]) == Origin::Radio;
        self.remove_upcoming(from);
        let queued = self.up_next.len();
        // (Origin the list to just behind the queued songs it stays in the list, and the other
        // way round it stays queued: a queued song plays even when the list is changed.)
        if to < queued || (to == queued && from < queued + 1) {
            return self.up_next.insert(to, t);
        }
        let place = (self.pos + 1 + to - queued).min(self.order.len());
        // Among the radio's songs it's one of them, anywhere else the list's.
        let is_radio = |o: Option<&usize>| o.is_some_and(|i| self.from_at(*i) == Origin::Radio);
        let next = self.order.get(place);
        let among = (is_radio(next) || (next.is_none() && self.radio > 0)) && (radio || is_radio(self.order.get(place - 1)));
        let item = match next {
            _ if among => next.copied().unwrap_or(self.items.len()),
            Some(&i) if !self.shuffle && self.from_at(i) == Origin::List => i,
            _ => self.own(),
        };
        self.radio += usize::from(among);
        self.items.insert(item, t);
        for o in &mut self.order {
            if *o >= item {
                *o += 1;
            }
        }
        self.order.insert(place, item);
    }

    pub fn clear_upcoming(&mut self) {
        self.up_next.clear();
        let mut gone = vec![false; self.items.len()];
        self.order.drain((self.pos + 1).min(self.order.len())..).for_each(|i| gone[i] = true);
        let left = |r: std::ops::Range<usize>| gone[r].iter().filter(|g| !**g).count();
        let (own, radio) = (self.own(), self.items.len() - self.radio);
        (self.picks, self.radio) = (left(own..radio), left(radio..self.items.len()));
        // Where each song that stays is, once the others are out.
        let mut left = 0usize;
        let place: Vec<usize> = gone.iter().map(|g| { left += !g as usize; left.saturating_sub(1) }).collect();
        self.order.iter_mut().for_each(|o| *o = place[*o]);
        let mut gone = gone.into_iter();
        self.items.retain(|_| !gone.next().unwrap_or(false));
    }

    /// What plays after the current track, in order (up to `max`).
    pub fn upcoming(&self, max: usize) -> Vec<&Track> {
        self.upcoming_from(max).into_iter().map(|(t, _)| t).collect()
    }

    /// [`Queue::upcoming`], each song with where it comes from.
    pub fn upcoming_from(&self, max: usize) -> Vec<(&Track, Origin)> {
        let queued = self.up_next.iter().map(|t| (t, Origin::List));
        let rest = self.order.iter().skip(self.pos + 1).filter_map(|&i| Some((self.items.get(i)?, self.from_at(i))));
        queued.chain(rest).take(max).collect()
    }
}

/// `songs` (of `items`) in a random order that keeps an artist's songs apart: each artist's lie
/// evenly over the whole of it. (By chance alone, three in a row by one artist are common, and
/// sound as if nothing was shuffled.)
fn evenly(items: &[Track], mut songs: Vec<usize>) -> Vec<usize> {
    let mut rng = rand::rng();
    songs.shuffle(&mut rng);
    let mut artists: std::collections::HashMap<String, Vec<usize>> = Default::default();
    let mut placed: Vec<(f64, usize)> = Vec::with_capacity(songs.len());
    for i in songs {
        match items[i].artists.first().filter(|(name, _)| !name.is_empty()) {
            Some((name, _)) => artists.entry(name.to_lowercase()).or_default().push(i),
            None => placed.push((rng.random(), i)),
        }
    }
    for theirs in artists.into_values() {
        let (n, from) = (theirs.len() as f64, rng.random::<f64>());
        placed.extend(theirs.into_iter().enumerate().map(|(k, i)| ((k as f64 + from + rng.random_range(-0.1..0.1)) / n, i)));
    }
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));
    placed.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(n: usize) -> Vec<Track> {
        (0..n).map(|i| Track { title: format!("t{i}"), path: format!("/m/{i}.flac"), ..Default::default() }).collect()
    }
    fn title(t: Option<&Track>) -> String {
        t.map(|t| t.title.clone()).unwrap_or_else(|| "-".into())
    }

    #[test]
    fn a_jams_guest_goes_on_to_the_hosts_songs_only() {
        let extra = |s: &str| Track { title: s.into(), ..Default::default() };
        let mut q = Queue::default();
        q.set(tracks(4), 2);
        q.add_next(extra("mine"));
        q.follow_with(vec![extra("a"), extra("b")]);
        assert_eq!(title(q.current()), "t2");
        assert_eq!(q.upcoming(9).iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn play_next_goes_before_the_queue_and_moves_a_queued_song_up() {
        let mut q = Queue::default();
        q.set(tracks(4), 0);
        let extra = |s: &str| Track { title: s.into(), ..Default::default() };
        q.add_next(extra("queued"));
        q.play_next(extra("first"), None);
        let up = |q: &Queue| q.upcoming(9).iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        assert_eq!(up(&q), ["first", "queued", "t1", "t2", "t3"]);
        let t3 = q.upcoming(9)[4].clone();
        q.play_next(t3, Some(4));
        assert_eq!(up(&q), ["t3", "first", "queued", "t1", "t2"], "moved, not twice");
        assert_eq!(title(q.next(true)), "t3");
        assert_eq!(title(q.next(true)), "first");
        let (at, queued) = q.queued();
        assert_eq!((at, queued.len()), (1, 2), "saved after t0: the one playing and the one waiting");
        q.add_list(vec![extra("a"), extra("b")], true);
        q.add_list(vec![extra("y"), extra("z")], false);
        assert_eq!(up(&q)[..5], ["a", "b", "queued", "y", "z"]);
    }

    #[test]
    fn a_song_is_moved_to_any_place_in_the_queue() {
        // Every move, unshuffled, shuffled and with recommended songs, against a plain list.
        for (shuffle, picks, queued, radio) in [(false, 0, 0, 0), (false, 0, 2, 0), (true, 0, 0, 0), (true, 0, 2, 0), (true, 2, 1, 0), (false, 0, 2, 2), (true, 2, 1, 2)] {
            for from in 0..10 {
                for to in 0..10 {
                    let mut q = Queue::default();
                    q.set(tracks(7), 2);
                    if shuffle {
                        q.set_shuffle(true);
                    }
                    if picks > 0 {
                        q.set_smart(true, (0..picks).map(|i| Track { title: format!("p{i}"), path: format!("/p/{i}"), ..Default::default() }).collect());
                    }
                    q.next(false);
                    for i in 0..queued {
                        q.add_next(Track { title: format!("q{i}"), path: format!("/q/{i}"), ..Default::default() });
                    }
                    let up = |q: &Queue| q.upcoming(99).iter().map(|t| t.title.clone()).collect::<Vec<_>>();
                    q.go_on_with((0..radio).map(|i| Track { title: format!("r{i}"), path: format!("/r/{i}"), ..Default::default() }).collect());
                    let (mut want, now, listed) = (up(&q), title(q.current()), q.list().len());
                    q.move_upcoming(from, to);
                    if from < want.len() {
                        let t = want.remove(from);
                        want.insert(to.min(want.len()), t);
                    }
                    assert_eq!(up(&q), want, "{from} to {to}, shuffle {shuffle}, {picks} picks, {queued} queued, {radio} radio");
                    assert_eq!(title(q.current()), now);
                    assert!(q.items.iter().enumerate().all(|(i, t)| (q.from_at(i) == Origin::Suggested) == t.title.starts_with('p')), "picks {from} {to}");
                    assert!(q.list().len().abs_diff(listed) <= 1);
                    for w in want {
                        assert_eq!(title(q.next(false)), w);
                    }
                }
            }
        }
        // Unshuffled it's the list itself that changes, so it's the same after a restart.
        let mut q = Queue::default();
        q.set(tracks(4), 0);
        q.move_upcoming(2, 0);
        assert_eq!(q.list().iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["t0", "t3", "t1", "t2"]);
    }

    #[test]
    fn an_album_in_order_is_one_and_a_mix_is_not() {
        let song = |album: &str, n: u32| Track { path: format!("/{album}/{n}"), album: album.into(), album_id: album.into(), ..Default::default() };
        let mut q = Queue::default();
        q.set(vec![song("A", 1), song("A", 2), song("B", 1), song("B", 2), song("A", 9), song("C", 1), song("", 1), song("", 2)], 1);
        let names = |q: &Queue| q.albums().iter().map(|a| a.len()).collect::<Vec<_>>();
        assert_eq!(names(&q), [3, 2], "A until its end, then B");
        q.jump(2);
        assert_eq!(names(&q), [0; 0], "one song of A between others, then one of C");
        q.jump(1);
        assert_eq!(names(&q), [0; 0], "no album at all isn't one");
        q.set(vec![song("A", 1), song("A", 2)], 0);
        q.set_shuffle(true);
        assert_eq!(names(&q), [0; 0]);
    }

    #[test]
    fn the_shuffled_order_comes_back() {
        let mut q = Queue::default();
        q.set(tracks(20), 0);
        q.set_shuffle(true);
        for _ in 0..5 {
            q.next(false);
        }
        let (order, pos) = q.shuffled().unwrap();
        let at = order[pos];
        let restart = || {
            let mut n = Queue::default();
            n.set(tracks(20), at);
            n.set_shuffle(true);
            n
        };
        let mut n = restart();
        n.set_shuffled(order.clone(), pos);
        assert_eq!(n.upcoming(99), q.upcoming(99));
        assert_eq!(title(n.there(-1)), title(q.there(-1)));
        // One that isn't this list's, or is somewhere else in it, is left alone.
        for (o, p) in [(vec![0; 20], pos), (order[1..].to_vec(), 0), (order.clone(), pos + 1), (order, 99)] {
            let mut n = restart();
            n.set_shuffled(o, p);
            assert_eq!((title(n.current()), n.upcoming(99).len()), (format!("t{at}"), 19));
        }
        // Queued songs come back in their place too: waiting, and with one of them playing.
        for title_ in ["x", "y"] {
            q.add_next(Track { title: title_.into(), uri: title_.into(), ..Default::default() });
        }
        for playing in [false, true] {
            if playing {
                assert_eq!(title(q.next(false)), "x");
            }
            let (order, pos) = q.shuffled().unwrap();
            let (at, queued) = q.queued();
            let mut list = q.list_and_radio();
            list.splice(at..at, queued);
            let mut n = Queue::default();
            n.set(list, order[pos]);
            n.set_shuffle(true);
            n.set_shuffled(order, pos);
            assert_eq!(title(n.current()), title(q.current()));
            assert_eq!(n.upcoming(99), q.upcoming(99));
        }
    }

    #[test]
    fn a_queued_song_that_ends_last_stays_the_current_one() {
        let mut q = Queue::default();
        q.set(tracks(1), 0);
        q.play_next(Track { title: "x".into(), ..Default::default() }, None);
        assert_eq!(title(q.next(true)), "x");
        assert!(q.next(true).is_none());
        assert_eq!(title(q.current()), "x");
        q.go_on_with(tracks(1));
        assert_eq!(title(q.next(true)), "t0");
    }

    #[test]
    fn the_radio_goes_on_in_order_and_back() {
        let t = |id: &str| Track { uri: id.into(), ..Default::default() };
        let mut q = Queue::default();
        q.set(vec![t("a"), t("b")], 0);
        q.set_shuffle(true);
        q.next(true);
        assert!(q.peek_next().is_none());
        q.go_on_with(vec![t("r1"), t("r2")]);
        assert_eq!(q.next(true).unwrap().uri, "r1");
        assert_eq!(q.next(true).unwrap().uri, "r2");
        assert_eq!(q.prev().unwrap().uri, "r1", "Previous goes back through the radio");
    }

    /// Plain shuffle is the list, whatever was added to it before (it used to shuffle in the
    /// radio's songs once they had joined the queue).
    #[test]
    fn shuffle_plays_the_list_and_only_then_the_radio() {
        let radio: Vec<Track> = (0..25).map(|i| Track { title: format!("r{i}"), path: format!("/r/{i}"), ..Default::default() }).collect();
        for at in 0..30 {
            let mut q = Queue::default();
            q.set(tracks(5), 3);
            q.go_on_with(radio.clone());
            (0..at).for_each(|_| drop(q.next(false).cloned()));
            let playing = title(q.current());
            q.set_shuffle(true);
            assert_eq!(title(q.current()), playing);
            let up: Vec<String> = q.upcoming(99).iter().map(|t| t.title.clone()).collect();
            let first_radio = up.iter().position(|t| t.starts_with('r')).unwrap_or(up.len());
            assert!(up[first_radio..].iter().all(|t| t.starts_with('r')), "{up:?}");
            if playing.starts_with('t') {
                assert_eq!((first_radio, up.len()), (4, 29), "the list's other songs, each once, then the radio");
            }
            assert!(q.upcoming_from(99).iter().all(|(t, o)| (*o == Origin::Radio) == t.title.starts_with('r')));
            q.set_smart(true, vec![Track { title: "p".into(), path: "/p".into(), ..Default::default() }]);
            assert_eq!(title(q.current()), playing);
            let in_radio = usize::from(playing.starts_with('r'));
            assert_eq!((q.list().len(), q.radio().len(), q.picks), (5, 25 - in_radio, 1 + in_radio));
            let up: Vec<String> = q.upcoming(99).iter().map(|t| t.title.clone()).collect();
            assert!(up.contains(&"p".to_string()) && up.iter().filter(|t| t.starts_with('t')).count() >= 4, "the list plays (again) with them: {up:?}");
            q.repeat = Repeat::All;
            q.drop_radio();
            assert!(q.upcoming(99).iter().all(|t| !t.title.starts_with('r')), "a repeated list has no radio");
        }
    }

    #[test]
    fn shuffle_keeps_an_artists_songs_apart() {
        // 10 artists, 12 songs each, as a list sorted by artist.
        let list: Vec<Track> = (0..120).map(|i| Track { title: format!("t{i}"), path: format!("/{i}"), artists: vec![(format!("A{}", i / 12), String::new())], ..Default::default() }).collect();
        let (mut twice, mut firsts) = (0, std::collections::HashSet::new());
        for _ in 0..200 {
            let order = evenly(&list, (0..120).collect());
            let mut all = order.clone();
            all.sort_unstable();
            assert!(all.into_iter().eq(0..120), "each song once");
            twice += order.windows(2).filter(|w| w[0] / 12 == w[1] / 12).count();
            // Every artist in each third of it.
            for third in order.chunks(40) {
                assert_eq!(third.iter().map(|i| i / 12).collect::<std::collections::HashSet<_>>().len(), 10);
            }
            firsts.insert(order[0]);
        }
        // (By chance alone about 11 times an order.)
        assert!(twice < 200 * 3, "{twice}");
        assert!(firsts.len() > 40, "it starts anywhere: {}", firsts.len());
    }

    #[test]
    fn a_list_still_loading_joins_what_is_to_come() {
        let mut q = Queue::default();
        q.set(tracks(2), 1);
        q.extend(tracks(5).split_off(2));
        assert_eq!(q.upcoming(9).iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["t2", "t3", "t4"]);
        // Shuffled: every song once, the one playing untouched.
        q.set_shuffle(true);
        q.extend(tracks(9).split_off(5));
        assert_eq!(title(q.current()), "t1");
        let mut up: Vec<String> = q.upcoming(99).iter().map(|t| t.title.clone()).collect();
        up.sort();
        assert_eq!(up, ["t0", "t2", "t3", "t4", "t5", "t6", "t7", "t8"]);
        // The radio already there stays behind it, and suggested songs stay in.
        q.go_on_with(vec![Track { title: "r".into(), ..Default::default() }]);
        q.set_smart(true, vec![Track { title: "p".into(), path: "/p".into(), ..Default::default() }]);
        q.extend(tracks(12).split_off(9));
        let up: Vec<&str> = q.upcoming(99).iter().map(|t| t.title.as_str()).collect();
        assert_eq!((up.len(), up.last(), q.list().len()), (13, Some(&"r"), 12));
        assert!(up.contains(&"p") && up.contains(&"t11"));
    }

    #[test]
    fn smart_shuffle_mixes_picks_in_and_out() {
        let mut q = Queue::default();
        q.set(tracks(9), 0);
        let picks: Vec<Track> = (0..5).map(|i| Track { title: format!("p{i}"), path: format!("/r/{i}.flac"), ..Default::default() }).collect();
        q.set_smart(true, picks.clone());
        assert!(q.shuffle && q.smart);
        assert_eq!(title(q.current()), "t0", "the song playing stays");
        let up: Vec<String> = q.upcoming(100).iter().map(|t| t.title.clone()).collect();
        assert_eq!(up.len(), 8 + 5);
        // One pick after every three of the list's songs.
        let kinds: String = up.iter().map(|t| if t.starts_with('p') { 'p' } else { 't' }).collect();
        assert_eq!(kinds, "tttptttpttppp", "{up:?}");
        assert!(q.upcoming_from(100).iter().all(|(t, o)| (*o == Origin::Suggested) == t.title.starts_with('p')));
        assert_eq!(q.list().len(), 9);
        // On to a pick, then Smart Shuffle off: the pick keeps playing, the rest go.
        while !title(q.current()).starts_with('p') {
            q.next(false);
        }
        let playing = title(q.current());
        q.set_smart(false, vec![]);
        assert!(!q.smart && q.shuffle, "plain shuffle stays on");
        assert_eq!(title(q.current()), playing);
        assert!(q.upcoming(100).iter().all(|t| t.title.starts_with('t')));
        // Shuffle off ends Smart Shuffle too.
        q.set_smart(true, picks.clone());
        q.set_shuffle(false);
        assert!(!q.smart && !q.shuffle);
        assert!(q.upcoming(100).iter().all(|t| t.title.starts_with('t')));
        // A new list starts without the old picks.
        q.set_smart(true, picks);
        q.set(tracks(4), 0);
        assert_eq!(q.list().len(), 4);
        assert!(q.upcoming(100).iter().all(|t| t.title.starts_with('t')));
    }

    /// Spotify's Smart Shuffle played the YouTube Music songs of a mixed list, and its radio.
    #[test]
    fn spotifys_smart_shuffle_plays_spotifys_songs_only() {
        let song = |uri: String| Track { title: uri.clone(), uri, ..Default::default() };
        let list = |r: std::ops::Range<usize>| r.map(|i| song(format!("{}:track:{i}", ["spotify", "ytmusic", "soundcloud"][i % 3]))).collect::<Vec<_>>();
        let picks = || (0..4).map(|i| song(format!("spotify:track:p{i}"))).collect::<Vec<_>>();
        let others = |q: &Queue| q.upcoming(999).iter().filter(|t| !t.uri.starts_with("spotify:")).count();
        // From a song of the list (Spotify's or not), and from the radio after it.
        for at in [0, 1, 29, 30, 33] {
            let mut q = Queue::default();
            q.set(list(0..30), 0);
            q.go_on_with((0..9).map(|i| song(format!("ytmusic:track:r{i}"))).collect());
            (0..at).for_each(|_| drop(q.next(false).cloned()));
            let playing = title(q.current());
            q.only_spotify = true;
            q.set_smart(true, picks());
            assert_eq!(title(q.current()), playing);
            let mine = usize::from(playing.starts_with("spotify:"));
            assert_eq!((others(&q), q.upcoming(999).len(), q.list().len()), (0, 10 - mine + 4, 30), "from {at}");
            // The rest of a long list joins: its Spotify songs.
            q.extend(list(30..60));
            assert_eq!((others(&q), q.upcoming(999).len(), q.list().len()), (0, 20 - mine + 4, 60));
            // Off: all of the list's songs are there again.
            q.set_smart(false, vec![]);
            assert_eq!(others(&q), 40 - usize::from(at % 3 != 0 && at < 30));
            // ... and a new list starts with all of its own.
            q.set_smart(true, picks());
            q.set(list(0..30), 0);
            assert_eq!(others(&q), 20);
        }
    }

    #[test]
    fn linear_play_and_end() {
        let mut q = Queue::default();
        q.set(tracks(3), 1);
        assert_eq!(title(q.current()), "t1");
        assert_eq!(title(q.peek_next()), "t2");
        assert_eq!(title(q.next(true)), "t2");
        assert_eq!(q.peek_next(), None);
        assert_eq!(q.next(true), None);
        assert_eq!(title(q.prev()), "t1");
    }

    #[test]
    fn repeat_modes() {
        let mut q = Queue::default();
        q.set(tracks(2), 1);
        q.repeat = Repeat::All;
        assert_eq!(title(q.peek_next()), "t0");
        assert_eq!(title(q.next(true)), "t0");
        q.repeat = Repeat::One;
        assert_eq!(title(q.next(true)), "t0", "auto advance repeats the track");
        assert_eq!(title(q.next(false)), "t1", "user next moves on");
        assert_eq!(Repeat::Off.cycle().cycle().cycle(), Repeat::Off);
    }

    #[test]
    fn shuffle_keeps_current_and_visits_all() {
        let mut q = Queue::default();
        q.set(tracks(50), 7);
        q.set_shuffle(true);
        assert_eq!(title(q.current()), "t7");
        let mut seen = std::collections::HashSet::new();
        seen.insert(q.current().unwrap().title.clone());
        while let Some(t) = q.next(true) {
            seen.insert(t.title.clone());
        }
        assert_eq!(seen.len(), 50);
        let last = q.current().unwrap().title.clone();
        q.set_shuffle(false);
        assert_eq!(title(q.current()), last, "turning shuffle off keeps the current track");
    }

    #[test]
    fn up_next_plays_first_then_resumes() {
        let mut q = Queue::default();
        q.set(tracks(3), 0);
        let mut extra = tracks(1)[0].clone();
        extra.title = "x".into();
        q.add_next(extra);
        assert_eq!(q.upcoming(10).iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["x", "t1", "t2"]);
        assert_eq!(title(q.peek_next()), "x");
        assert_eq!(title(q.next(true)), "x");
        assert_eq!(title(q.next(true)), "t1");
    }

    #[test]
    fn jump_remove_clear() {
        let mut q = Queue::default();
        q.set(tracks(5), 0);
        q.remove_upcoming(1); // removes t2
        assert_eq!(q.upcoming(10).iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["t1", "t3", "t4"]);
        assert_eq!(title(q.jump(1)), "t3");
        q.clear_upcoming();
        assert!(q.upcoming(10).is_empty());
        assert_eq!(title(q.current()), "t3");
    }

    /// Any presses in any order: the queue stays whole, nothing panics, and the song playing
    /// changes only when it should.
    #[test]
    fn it_stays_whole_whatever_is_pressed() {
        use rand::{Rng, SeedableRng};
        for seed in 0..400 {
            let mut r = rand::rngs::StdRng::seed_from_u64(seed);
            let mut q = Queue::default();
            let mut n = 0usize;
            let mut new = |k: usize| -> Vec<Track> { (0..k).map(|_| { n += 1; Track { title: format!("t{n}"), path: format!("/m/{}.flac", n % 23), ..Default::default() } }).collect() };
            q.set(new(3), 0); // (a song always plays: with none, nothing here is asked)
            for step in 0..120 {
                let playing = title(q.current());
                let up = q.upcoming(usize::MAX).len();
                let op = r.random_range(0..18);
                let stays = !matches!(op, 0..=4);
                match op {
                    0 => { let k = r.random_range(1..12); q.set(new(k), r.random_range(0..12)) }
                    1 => { q.next(true); }
                    2 => { q.next(false); }
                    3 => { q.prev(); }
                    4 => { if up > 0 { let want = title(q.upcoming(usize::MAX).get(r.random_range(0..up)).copied()); let i = q.upcoming(usize::MAX).iter().position(|t| t.title == want).unwrap(); assert_eq!(title(q.jump(i)), want, "seed {seed} step {step}"); } }
                    5 => q.set_shuffle(r.random()),
                    6 => { let k = r.random_range(0..6); q.set_smart(r.random(), new(k)) }
                    7 => q.extend(new(2)),
                    8 => q.go_on_with(new(2)),
                    9 => q.add_next(new(1).remove(0)),
                    10 => { let from = (up > 0).then(|| r.random_range(0..up)); q.play_next(new(1).remove(0), from) }
                    11 => q.remove_upcoming(r.random_range(0..up + 2)),
                    12 | 13 => q.move_upcoming(r.random_range(0..up + 2), r.random_range(0..up + 2)),
                    14 => if r.random_range(0..4) == 0 { q.clear_upcoming(); assert!(q.upcoming(9).is_empty()) },
                    15 => q.repeat = q.repeat.cycle(),
                    17 => { q.drop_radio(); assert!(q.repeat != Repeat::Off || q.order[q.pos + 1..].iter().all(|i| q.from_at(*i) != Origin::Radio)) }
                    _ => {
                        // As saved and shown again at the next start.
                        let (at, queued) = q.queued();
                        if let Some((order, pos)) = q.shuffled() {
                            let mut list = q.list_and_radio();
                            list.splice(at..at, queued);
                            let mut again = Queue { shuffle: true, ..Default::default() };
                            again.set(list, order.get(pos).copied().unwrap_or(0));
                            again.set_shuffled(order, pos);
                            assert_eq!(title(again.current()), playing, "seed {seed} step {step}");
                            let left = |q: &Queue| q.upcoming(usize::MAX).iter().map(|t| t.title.clone()).collect::<Vec<_>>();
                            assert_eq!(left(&again), left(&q), "seed {seed} step {step}");
                        }
                    }
                }
                if stays && op != 7 && op != 8 {
                    assert_eq!(title(q.current()), playing, "seed {seed} step {step} op {op}");
                }
                let mut o = q.order.clone();
                o.sort_unstable();
                o.dedup();
                assert_eq!(o.len(), q.order.len(), "a song twice in the order: seed {seed} step {step} op {op}");
                assert!(o.last().is_none_or(|i| *i < q.items.len()) && q.picks + q.radio <= q.items.len(), "seed {seed} step {step} op {op}");
                assert!(q.order.is_empty() || q.pos < q.order.len(), "seed {seed} step {step} op {op}");
                assert_eq!(q.peek_next().map(|t| t.title.clone()), q.clone().next(true).map(|t| t.title.clone()), "what's prepared is what plays: seed {seed} step {step} op {op}");
                q.albums();
            }
        }
    }

    #[test]
    fn a_long_list_is_cleared_at_once() {
        let mut q = Queue { shuffle: true, ..Default::default() };
        q.set(tracks(20_000), 7);
        q.next(false);
        let t = std::time::Instant::now();
        q.clear_upcoming();
        assert!(t.elapsed().as_millis() < 500, "{:?}", t.elapsed());
        assert_eq!((q.items.len(), q.order.len()), (2, 2));
    }

    #[test]
    fn what_lies_ahead_is_what_next_and_previous_play() {
        let extra = |s: &str| Track { title: s.into(), ..Default::default() };
        for repeat in [Repeat::Off, Repeat::All, Repeat::One] {
            for start in 0..5 {
                for queued in 0..3 {
                    for gone in 0..3 {
                        let mut q = Queue::default();
                        q.set(tracks(5), start);
                        q.repeat = repeat;
                        (0..queued).for_each(|i| q.add_next(extra(&format!("q{i}"))));
                        (0..gone).for_each(|_| drop(q.next(false).cloned()));
                        let (mut on, mut back) = (q.clone(), q.clone());
                        for n in 1..5 {
                            let ends = q.there(n).is_none();
                            assert_eq!(on.next(false).map(|t| t.title.clone()), q.there(n).map(|t| t.title.clone()), "{repeat:?} {start} {queued} {gone} on {n}");
                            if ends {
                                break;
                            }
                        }
                        for n in 1..5 {
                            // (Previous at the very start stays on the first song.)
                            let Some(t) = q.there(-n).cloned() else { break };
                            assert_eq!(back.prev().map(|t| t.title.clone()), Some(t.title), "{repeat:?} {start} {queued} {gone} back {n}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_lists_end_is_seen_one_song_before_it() {
        for start in 0..5 {
            for queued in 0..3 {
                for gone in 0..4 {
                    let mut q = Queue::default();
                    q.set(tracks(5), start);
                    (0..queued).for_each(|i| q.add_next(Track { title: format!("q{i}"), ..Default::default() }));
                    (0..gone).for_each(|_| drop(q.next(false).cloned()));
                    let (mut on, mut last, mut left) = (q.clone(), q.current().cloned(), 0);
                    while let Some(t) = on.next(false).cloned() {
                        (last, left) = (Some(t), left + 1);
                    }
                    let title = |t: Option<&Track>| t.map(|t| t.title.clone());
                    assert_eq!(title(q.ending()), title(last.as_ref().filter(|_| left < 2)), "{start} {queued} {gone}");
                    // The radio comes behind all of it, and no other is asked for.
                    q.go_on_with(vec![Track { title: "radio".into(), ..Default::default() }; 3]);
                    assert_eq!(title(q.there(left + 1)), Some("radio".into()), "{start} {queued} {gone}");
                    assert!(q.ending().is_none());
                    let endless = Queue { repeat: Repeat::All, ..on };
                    assert!(endless.ending().is_none());
                }
            }
        }
    }
}
