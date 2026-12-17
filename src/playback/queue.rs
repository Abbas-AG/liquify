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

    pub fn add_next(&mut self, t: Track) {
        self.up_next.push(t);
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

    /// Track a step back would play (what [`Queue::prev`] goes to), without moving.
    pub fn peek_prev(&self) -> Option<&Track> {
        if self.playing_up_next.is_some() {
            return self.order.get(self.pos).and_then(|&i| self.items.get(i));
        }
        match self.pos.checked_sub(1) {
            Some(p) => self.order.get(p).and_then(|&i| self.items.get(i)),
            None if self.repeat == Repeat::All => self.order.last().and_then(|&i| self.items.get(i)),
            None => None,
        }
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
        self.playing_up_next = None;
        if self.pos + 1 < self.order.len() {
            self.pos += 1;
        } else if self.repeat != Repeat::Off && !self.order.is_empty() {
            self.pos = 0;
        } else {
            return None;
        }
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

    pub fn clear_upcoming(&mut self) {
        self.up_next.clear();
        let keep = self.pos + 1;
        let removed: Vec<usize> = self.order.drain(keep.min(self.order.len())..).collect();
        let mut sorted = removed;
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        for item in sorted {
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
}
