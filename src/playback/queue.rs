//! Play queue for local files: the list being played (album, playlist,
//! search results …), an "up next" list of manually queued tracks, shuffle
//! (a stable random order that keeps the current track first), Smart
//! Shuffle (recommended songs mixed into the shuffled order) and repeat.

use crate::core::model::Track;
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

#[derive(Debug, Clone, Default)]
pub struct Queue {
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
    /// Smart Shuffle: the last `picks` entries of `items` are recommended
    /// songs, one played after every three of the list's own.
    pub smart: bool,
    picks: usize,
    pub repeat: Repeat,
}

/// Smart Shuffle plays one recommended song after this many of the list's.
pub const SMART_EVERY: usize = 3;

impl Queue {
    /// Replace the list and start at `start`.
    /// (Smart Shuffle's picks go with the old list: [`Queue::set_smart`] adds new ones.)
    pub fn set(&mut self, items: Vec<Track>, start: usize) {
        self.items = items;
        self.picks = 0;
        self.playing_up_next = None;
        self.rebuild_order(start.min(self.items.len().saturating_sub(1)));
    }

    fn rebuild_order(&mut self, current_item: usize) {
        let n = self.items.len();
        let base = n - self.picks;
        self.order = (0..base).collect();
        if self.shuffle && n > 1 {
            let mut rest: Vec<usize> = (0..base).filter(|&i| i != current_item).collect();
            rest.shuffle(&mut rand::rng());
            let mut picks: Vec<usize> = if self.smart { (base..n).filter(|&i| i != current_item).collect() } else { vec![] };
            picks.shuffle(&mut rand::rng());
            let mut order = Vec::with_capacity(n);
            order.push(current_item);
            let mut picks = picks.into_iter();
            for (k, i) in rest.into_iter().enumerate() {
                order.push(i);
                if (k + 1) % SMART_EVERY == 0 && let Some(p) = picks.next() {
                    order.push(p);
                }
            }
            order.extend(picks);
            self.order = order;
            self.pos = 0;
        } else if (base..n).contains(&current_item) {
            // (One of Smart Shuffle's picks plays as it's turned off: it stays, then the list.)
            self.order.insert(0, current_item);
            self.pos = 0;
        } else {
            self.pos = current_item.min(base.saturating_sub(1));
        }
    }

    /// Smart Shuffle on (with `picks`, the recommended songs to mix in;
    /// shuffle comes on with it) or off (the picks leave the order). The
    /// song playing stays, even a pick.
    pub fn set_smart(&mut self, on: bool, picks: Vec<Track>) {
        let cur = self.order.get(self.pos).copied();
        let base = self.items.len() - self.picks;
        let playing_pick = cur.filter(|&i| i >= base).map(|i| self.items[i].clone());
        self.items.truncate(base);
        let mut kept = 0;
        if let Some(p) = playing_pick.clone() {
            self.items.push(p);
            kept = 1;
        }
        if on {
            let have: std::collections::HashSet<String> = self.items.iter().map(|t| t.target().to_string()).collect();
            let mut fresh: Vec<Track> = picks.into_iter().filter(|t| !have.contains(t.target())).collect();
            fresh.dedup_by(|a, b| a.target() == b.target());
            self.items.extend(fresh);
        }
        self.picks = self.items.len() - base;
        self.smart = on && self.picks > kept;
        if on {
            self.shuffle = true;
        }
        let cur_item = match (playing_pick, cur) {
            (Some(_), _) => base,
            (None, Some(i)) => i,
            (None, None) => 0,
        };
        if !self.items.is_empty() {
            self.rebuild_order(cur_item.min(self.items.len() - 1));
        }
    }

    /// A recommended song Smart Shuffle added (not one of the list's).
    pub fn is_pick(&self, t: &Track) -> bool {
        self.items[self.items.len() - self.picks..].iter().any(|p| p.target() == t.target())
    }

    /// The list's own songs (without Smart Shuffle's picks).
    pub fn list(&self) -> &[Track] {
        &self.items[..self.items.len() - self.picks]
    }

    /// The queued songs (the one playing first), and where in the list they play.
    pub fn queued(&self) -> (usize, Vec<Track>) {
        let at = self.order.get(self.pos).map_or(0, |i| i + 1).min(self.list().len());
        (at, self.playing_up_next.iter().chain(&self.up_next).cloned().collect())
    }

    /// The shuffled order, and the place in it, for the next start, of the list with the queued
    /// songs in it (where [`Queue::queued`] says); None with Smart Shuffle's picks (it's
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
    /// anywhere in what's still to come when shuffled. (Not with Smart Shuffle's picks in.)
    pub fn extend(&mut self, more: Vec<Track>) {
        if self.picks > 0 {
            return;
        }
        let from = self.items.len();
        self.items.extend(more);
        self.order.extend(from..self.items.len());
        if self.shuffle && self.pos + 1 < self.order.len() {
            self.order[self.pos + 1..].shuffle(&mut rand::rng());
        }
    }

    /// Songs to go on with after the list's last one, in their order.
    pub fn go_on_with(&mut self, more: Vec<Track>) {
        if self.picks > 0 {
            // (Smart Shuffle's picks stay the list's tail: see `is_pick`.)
            return self.up_next.extend(more);
        }
        let from = self.items.len();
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
        // (After Smart Shuffle's picks more songs go before the list's own: see `go_on_with`.)
        let left = usize::from(self.picks == 0);
        if self.repeat != Repeat::Off || self.up_next.len() + rest.len() > left {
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
            let item = self.order.remove(k);
            if item >= self.items.len() - self.picks {
                self.picks -= 1;
            }
            self.items.remove(item);
            for o in &mut self.order {
                if *o > item {
                    *o -= 1;
                }
            }
        }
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
        self.remove_upcoming(from);
        let queued = self.up_next.len();
        // (From the list to just behind the queued songs it stays in the list, and the other
        // way round it stays queued: a queued song plays even when the list is changed.)
        if to < queued || (to == queued && from < queued + 1) {
            return self.up_next.insert(to, t);
        }
        let place = (self.pos + 1 + to - queued).min(self.order.len());
        // (Before Smart Shuffle's picks, the list's tail.)
        let item = if self.shuffle { self.items.len() - self.picks } else { place };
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
        let base = self.items.len() - self.picks;
        self.picks -= gone[base..].iter().filter(|g| **g).count();
        // Where each song that stays is, once the others are out.
        let mut left = 0;
        let place: Vec<usize> = gone.iter().map(|g| { left += !g as usize; left.saturating_sub(1) }).collect();
        self.order.iter_mut().for_each(|o| *o = place[*o]);
        let mut gone = gone.into_iter();
        self.items.retain(|_| !gone.next().unwrap_or(false));
    }

    /// What plays after the current track, in order (up to `max`).
    pub fn upcoming(&self, max: usize) -> Vec<&Track> {
        let mut out: Vec<&Track> = self.up_next.iter().collect();
        out.extend(self.order.iter().skip(self.pos + 1).filter_map(|&i| self.items.get(i)));
        out.truncate(max);
        out
    }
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
        for (shuffle, picks, queued) in [(false, 0, 0), (false, 0, 2), (true, 0, 0), (true, 0, 2), (true, 2, 1)] {
            for from in 0..8 {
                for to in 0..8 {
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
                    let (mut want, now, listed) = (up(&q), title(q.current()), q.list().len());
                    q.move_upcoming(from, to);
                    if from < want.len() {
                        let t = want.remove(from);
                        want.insert(to.min(want.len()), t);
                    }
                    assert_eq!(up(&q), want, "{from} to {to}, shuffle {shuffle}, {picks} picks, {queued} queued");
                    assert_eq!(title(q.current()), now);
                    assert_eq!(q.picks, q.items.iter().filter(|t| t.title.starts_with('p')).count(), "picks {from} {to}");
                    assert!(q.items[q.items.len() - q.picks..].iter().all(|t| t.title.starts_with('p')));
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
            let mut list = q.list().to_vec();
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
        assert!(q.is_pick(&picks[0]) && !q.is_pick(&tracks(1)[0]));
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
                let op = r.random_range(0..17);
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
                    _ => {
                        // As saved and shown again at the next start.
                        let (at, queued) = q.queued();
                        if let Some((order, pos)) = q.shuffled() {
                            let mut list = q.list().to_vec();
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
                assert!(o.last().is_none_or(|i| *i < q.items.len()) && q.picks <= q.items.len(), "seed {seed} step {step} op {op}");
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
