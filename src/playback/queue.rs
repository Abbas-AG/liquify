//! Play queue for local files: the list being played (album, playlist,
//! search results …), an "up next" list of manually queued tracks, shuffle
//! (a stable random order that keeps the current track first) and repeat.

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
    pub repeat: Repeat,
}

impl Queue {
    /// Replace the list and start at `start`.
    pub fn set(&mut self, items: Vec<Track>, start: usize) {
        self.items = items;
        self.playing_up_next = None;
        self.rebuild_order(start.min(self.items.len().saturating_sub(1)));
    }

    fn rebuild_order(&mut self, current_item: usize) {
        let n = self.items.len();
        self.order = (0..n).collect();
        if self.shuffle && n > 1 {
            let mut rest: Vec<usize> = (0..n).filter(|&i| i != current_item).collect();
            rest.shuffle(&mut rand::rng());
            self.order = std::iter::once(current_item).chain(rest).collect();
            self.pos = 0;
        } else {
            self.pos = current_item;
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
        let cur = self.order.get(self.pos).copied().unwrap_or(0);
        if !self.items.is_empty() {
            self.rebuild_order(cur);
        }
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
