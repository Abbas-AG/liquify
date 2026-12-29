//! The covers of the playing song and the ones either side, as tiles on a strip.
//!
//! A tile is one song's for as long as it can be seen: its picture comes in (none, the small
//! one its row showed, the sharp one), but it never becomes another song's. A change of song
//! moves the strip to another tile; it never puts the new picture in the old one's place.
//! (Two shared picture slots used to do this: the cover sliding away took on the new song's
//! picture, or the old one stood under the new title until the new one had loaded.)

use super::slint_ui::Cover as UiCover;
use crate::core::art::{Palette, Pixels};
use crate::core::model::Art;
use slint::{Model, VecModel};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a swipe's song may take to be reported before the strip goes by the report again.
pub(crate) const HOLD: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Song {
    pub target: String,
    pub title: String,
    pub artist: String,
    pub art: Art,
}

impl Song {
    fn same(&self, o: &Song) -> bool {
        (!self.target.is_empty() && self.target == o.target) || (self.title == o.title && self.artist == o.artist)
    }
}

/// What lies on one side of the playing song.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Side {
    /// Nothing: a swipe that way gives like a rubber band.
    #[default]
    None,
    /// A song, but which one isn't known here (Spotify shuffles).
    Unknown,
    Song(Song),
}

struct Tile {
    id: u32,
    at: i32,
    song: Option<Song>,
    /// The window's light under this cover.
    light: Option<(Pixels, Palette)>,
    asked: bool,
    sharp: bool,
}

/// A picture to load for a tile.
pub(crate) struct Wanted {
    pub id: u32,
    pub art: Art,
    /// The playing song's: it's waited for.
    pub now: bool,
}

#[derive(Default)]
pub(crate) struct Strip {
    /// In step with `model`.
    tiles: Vec<Tile>,
    pub model: Rc<VecModel<UiCover>>,
    at: i32,
    ids: u32,
    sides: [Side; 2],
    /// A swipe moved on (its direction), and until when a report of the song it left is old news.
    left: Option<(i32, Instant)>,
}

impl Strip {
    pub fn at(&self) -> i32 {
        self.at
    }

    /// Whether there's a tile before and after.
    pub fn reaches(&self) -> (bool, bool) {
        (self.find(self.at - 1).is_some(), self.find(self.at + 1).is_some())
    }

    /// The playing song's cover and the light it gives, once it's here.
    pub fn light(&self) -> Option<(Art, Pixels, Palette)> {
        let t = &self.tiles[self.find(self.at)?];
        let (wash, palette) = t.light.clone()?;
        Some((t.song.as_ref()?.art.clone(), wash, palette))
    }

    /// The song a swipe that way goes to.
    pub fn target(&self, dir: i32) -> Option<String> {
        self.tiles[self.find(self.at + dir)?].song.as_ref().map(|s| s.target.clone())
    }

    /// The tile that shows `art`, sharp.
    fn sharp(&self, art: &Art) -> Option<usize> {
        self.tiles.iter().position(|t| t.sharp && t.song.as_ref().is_some_and(|s| s.art == *art))
    }

    pub fn shows(&self, art: &Art) -> bool {
        self.sharp(art).is_some()
    }

    /// The tiles still without `art`, their songs' picture.
    pub fn waiting(&self, art: &Art) -> Vec<u32> {
        self.tiles.iter().filter(|t| !t.sharp && t.song.as_ref().is_some_and(|s| s.art == *art)).map(|t| t.id).collect()
    }

    /// The playing song's picture, once the sharp one is here.
    pub fn now_sharp(&self) -> Option<&Art> {
        self.tiles.get(self.find(self.at)?).filter(|t| t.sharp)?.song.as_ref().map(|s| &s.art)
    }

    /// Whether the playing song has a picture on its way or here.
    pub fn has_art(&self) -> bool {
        self.find(self.at).is_some_and(|i| self.tiles[i].song.as_ref().is_some_and(|s| !s.art.is_none()))
    }

    fn find(&self, at: i32) -> Option<usize> {
        self.tiles.iter().position(|t| t.at == at)
    }

    fn is(&self, at: i32, song: &Song) -> bool {
        self.find(at).and_then(|i| self.tiles[i].song.as_ref()).is_some_and(|s| s.same(song))
    }

    fn remove(&mut self, i: usize) {
        self.tiles.remove(i);
        self.model.remove(i);
    }

    fn put(&mut self, at: i32, song: Option<Song>) {
        if let Some(i) = self.find(at) {
            self.remove(i);
        }
        self.ids += 1;
        self.model.push(UiCover { at, ..Default::default() });
        self.tiles.push(Tile { id: self.ids, at, song: None, light: None, asked: true, sharp: false });
        if let Some(song) = song {
            self.tell(self.tiles.len() - 1, song);
        }
    }

    /// What tile `i`'s song is, or what's new about it (the same song: its picture stays until
    /// a better one comes).
    fn tell(&mut self, i: usize, song: Song) {
        // (An album's songs have one picture: it's on the strip already.)
        let same = self.sharp(&song.art).filter(|j| *j != i).and_then(|j| Some((self.model.row_data(j)?, self.tiles[j].light.clone())));
        let t = &mut self.tiles[i];
        if t.song.as_ref() == Some(&song) {
            return;
        }
        let mut row = self.model.row_data(i).unwrap_or_default();
        row.title = song.title.as_str().into();
        row.artist = super::nowplaying::artists_once(&song.artist).into();
        if t.song.as_ref().map(|s| &s.art) != Some(&song.art) {
            t.asked = song.art.is_none();
            t.sharp = false;
            if song.art.is_none() {
                (row.has, row.image, row.small) = Default::default();
                t.light = None;
            } else if let Some((other, light)) = same {
                (row.has, row.image, row.small) = (true, other.image, other.small);
                (t.asked, t.sharp, t.light) = (true, true, light);
            }
        }
        t.song = Some(song);
        self.model.set_row_data(i, row);
    }

    /// A finger let go past the point: on to the tile that way at once. `beyond`: what lies
    /// after it, as far as it's known (another swipe may follow before the player says anything).
    pub fn swiped(&mut self, dir: i32, beyond: Side, now: Instant) {
        if self.find(self.at + dir).is_none() {
            self.put(self.at + dir, None);
        }
        let behind = self.find(self.at).and_then(|i| self.tiles[i].song.clone()).map_or(Side::Unknown, Side::Song);
        self.sides = if dir > 0 { [behind, beyond] } else { [beyond, behind] };
        self.at += dir;
        self.left = Some((dir, now + HOLD));
        self.beside(self.sides.clone(), false);
    }

    /// The player couldn't: the next report takes the strip back.
    pub fn refused(&mut self) {
        self.left = None;
    }

    /// The song that plays, as the player reports it; `dir`: which way a change went.
    pub fn playing(&mut self, song: Song, dir: i32, now: Instant) {
        if let Some(i) = self.find(self.at)
            && self.tiles[i].song.as_ref().is_none_or(|s| s.same(&song))
            // (An empty tile a swipe went to isn't the song it left.)
            && !(self.tiles[i].song.is_none() && self.left.is_some_and(|(d, _)| self.is(self.at - d, &song)))
        {
            self.left = None;
            return self.tell(i, song);
        }
        if self.left.is_some_and(|(d, until)| now < until && self.is(self.at - d, &song)) {
            return;
        }
        self.left = None;
        let dir = if dir == 0 { 1 } else { dir };
        let step = [dir, -dir].into_iter().find(|d| self.is(self.at + d, &song)).unwrap_or(dir);
        self.at += step;
        match self.find(self.at) {
            Some(i) if self.tiles[i].song.as_ref().is_none_or(|s| s.same(&song)) => self.tell(i, song),
            _ => self.put(self.at, Some(song)),
        }
    }

    /// The songs before and after. While the strip moves (`still` false) a tile already there
    /// stays as it is: it may be in sight ([`Strip::settle`] follows).
    pub fn beside(&mut self, sides: [Side; 2], still: bool) {
        self.sides = sides;
        for (step, side) in [-1, 1].into_iter().zip(self.sides.clone()) {
            let at = self.at + step;
            let i = self.find(at);
            match (side, i) {
                (Side::Song(s), Some(i)) if self.tiles[i].song.as_ref().is_none_or(|t| t.same(&s)) => self.tell(i, s),
                (Side::Unknown, Some(i)) if self.tiles[i].song.is_none() => {}
                (_, Some(_)) if !still => {}
                (Side::None, Some(i)) => self.remove(i),
                (Side::None, None) => {}
                (Side::Unknown, _) => self.put(at, None),
                (Side::Song(s), _) => self.put(at, Some(s)),
            }
        }
    }

    /// The strip has come to rest: tiles further away than the neighbours go, and the
    /// neighbours are the ones wanted.
    pub fn settle(&mut self) {
        while let Some(i) = self.tiles.iter().position(|t| (t.at - self.at).abs() > 1) {
            self.remove(i);
        }
        self.beside(self.sides.clone(), true);
    }

    /// Nothing is loaded.
    pub fn clear(&mut self) {
        if !self.tiles.is_empty() {
            self.tiles.clear();
            self.model.set_vec(vec![]);
        }
        (self.sides, self.left) = Default::default();
    }

    /// The pictures nobody asked for yet, the playing song's first.
    pub fn wanted(&mut self) -> Vec<Wanted> {
        let at = self.at;
        let mut w: Vec<Wanted> = self
            .tiles
            .iter_mut()
            .filter_map(|t| {
                let new = !std::mem::replace(&mut t.asked, true);
                Some(Wanted { id: t.id, art: t.song.as_ref()?.art.clone(), now: t.at == at }).filter(|_| new)
            })
            .collect();
        w.sort_by_key(|w| !w.now);
        w
    }

    /// Asks again for a tile's picture (it failed).
    pub fn ask_again(&mut self, id: u32) {
        if let Some(t) = self.tiles.iter_mut().find(|t| t.id == id && !t.sharp) {
            t.asked = false;
        }
    }

    /// `art`'s picture for tile `id`. Whether it's the playing song's.
    pub fn picture(&mut self, id: u32, art: &Art, image: slint::Image, small: slint::Image, light: (Pixels, Palette), sharp: bool) -> bool {
        let Some(i) = self.tiles.iter().position(|t| t.id == id && t.song.as_ref().is_some_and(|s| s.art == *art)) else { return false };
        let t = &mut self.tiles[i];
        if t.sharp {
            return false;
        }
        (t.sharp, t.light) = (sharp, Some(light));
        let row = self.model.row_data(i).unwrap_or_default();
        self.model.set_row_data(i, UiCover { image, small, has: true, ..row });
        t.at == self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(n: &str) -> Song {
        Song { target: format!("t:{n}"), title: n.into(), artist: "x".into(), art: Art::Url(format!("https://a/{n}")) }
    }
    fn dot() -> Pixels {
        Pixels { width: 1, height: 1, rgba: std::sync::Arc::new(vec![0; 4]) }
    }
    /// Loads what's wanted; every picture is its song's title's length wide.
    fn load(s: &mut Strip) {
        for w in s.wanted() {
            let Art::Url(u) = &w.art else { panic!() };
            let n = u.rsplit('/').next().unwrap().len() as u32;
            let img = slint::Image::from_rgba8(slint::SharedPixelBuffer::new(n, 1));
            s.picture(w.id, &w.art, img.clone(), img, (dot(), Palette::default()), true);
        }
    }
    /// Every tile: its place, title, and whether its picture is its own song's (or none yet).
    fn seen(s: &Strip) -> Vec<(i32, String)> {
        let mut v: Vec<(i32, String)> = s.model.iter().map(|t| {
            assert!(!t.has || t.image.size().width as usize == t.title.len(), "{} shows another song's picture", t.title);
            (t.at - s.at, t.title.to_string())
        }).collect();
        v.sort();
        v
    }
    fn at(v: &[(i32, &str)]) -> Vec<(i32, String)> {
        v.iter().map(|(a, t)| (*a, t.to_string())).collect()
    }
    fn beside(p: &str, n: &str) -> [Side; 2] {
        [p, n].map(|s| if s.is_empty() { Side::None } else { Side::Song(song(s)) })
    }

    #[test]
    fn a_swipe_moves_to_the_next_songs_own_tile_and_a_late_report_doesnt_move_it_back() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside(beside("a", "ccc"), true);
        load(&mut s);
        assert_eq!(seen(&s), at(&[(-1, "a"), (0, "bb"), (1, "ccc")]));
        s.swiped(1, Side::Unknown, now);
        assert_eq!(seen(&s), at(&[(-2, "a"), (-1, "bb"), (0, "ccc"), (1, "")]));
        // The player still reports the song before (a tick, a pause): nothing moves.
        s.playing(song("bb"), 1, now);
        assert_eq!(seen(&s)[2], (0, "ccc".into()));
        s.playing(song("ccc"), 1, now);
        s.beside(beside("bb", "dddd"), false);
        load(&mut s);
        assert_eq!(seen(&s), at(&[(-2, "a"), (-1, "bb"), (0, "ccc"), (1, "dddd")]), "the tile leaving stays while it's in sight");
        s.settle();
        assert_eq!(seen(&s), at(&[(-1, "bb"), (0, "ccc"), (1, "dddd")]));
        assert!(s.light().is_some());
    }

    #[test]
    fn a_swipe_that_nothing_followed_goes_back() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside(beside("", "ccc"), true);
        s.swiped(1, Side::Unknown, now);
        s.playing(song("bb"), 1, now + HOLD);
        assert_eq!(seen(&s)[..2], at(&[(0, "bb"), (1, "ccc")]));
    }

    #[test]
    fn a_song_not_known_ahead_waits_on_a_plain_tile() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside([Side::None, Side::Unknown], true);
        load(&mut s);
        s.swiped(1, Side::Unknown, now);
        assert_eq!(seen(&s), at(&[(-1, "bb"), (0, ""), (1, "")]));
        s.playing(song("bb"), 1, now);
        assert_eq!(seen(&s)[1], (0, "".into()), "an old report isn't the new song");
        s.playing(song("dddd"), 1, now);
        assert!(!s.model.iter().any(|t| t.title == "dddd" && t.has), "no picture until its own is here");
        load(&mut s);
        assert_eq!(seen(&s), at(&[(-1, "bb"), (0, "dddd"), (1, "")]));
    }

    #[test]
    fn another_song_than_the_neighbour_gets_a_new_tile() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside(beside("a", "ccc"), true);
        load(&mut s);
        s.playing(song("eeeee"), 0, now);
        assert_eq!(seen(&s), at(&[(-2, "a"), (-1, "bb"), (0, "eeeee")]));
        // Back by a report alone (no swipe): the strip goes that way.
        s.beside(beside("bb", "ccc"), false);
        s.settle();
        assert_eq!(seen(&s), at(&[(-1, "bb"), (0, "eeeee"), (1, "ccc")]));
        s.playing(song("bb"), 1, now);
        assert_eq!(seen(&s)[0], (0, "bb".into()));
    }

    #[test]
    fn quick_swipes_in_a_row_each_find_a_tile_and_the_reports_fill_them_in() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside(beside("a", "ccc"), true);
        s.swiped(1, Side::Unknown, now);
        assert_eq!(s.reaches(), (true, true));
        s.swiped(1, Side::Unknown, now);
        s.settle(); // (before anything was reported)
        assert_eq!(seen(&s), at(&[(-1, "ccc"), (0, ""), (1, "")]));
        s.playing(song("ccc"), 1, now);
        assert_eq!(seen(&s)[1], (0, "".into()), "the first swipe's song, reported after the second swipe");
        s.playing(song("dddd"), 1, now);
        s.beside(beside("ccc", "eeeee"), false);
        load(&mut s);
        assert_eq!(seen(&s), at(&[(-1, "ccc"), (0, "dddd"), (1, "eeeee")]));
        // One the player can't do.
        s.swiped(1, Side::Unknown, now);
        s.refused();
        s.playing(song("dddd"), 1, now);
        assert_eq!(seen(&s)[1], (0, "dddd".into()));
    }

    #[test]
    fn a_second_swipe_finds_its_song_before_the_first_is_reported() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        s.beside(beside("a", "ccc"), true);
        load(&mut s);
        assert_eq!(s.target(1).as_deref(), Some("t:ccc"));
        s.swiped(1, Side::Song(song("dddd")), now);
        load(&mut s);
        s.swiped(1, Side::Song(song("eeeee")), now);
        assert_eq!(seen(&s)[3..], at(&[(0, "dddd"), (1, "eeeee")]));
        assert!(s.model.iter().any(|t| t.title == "dddd" && t.has));
        // The reports come at last, one after the other: nothing moves.
        s.playing(song("ccc"), 1, now);
        s.beside(beside("bb", "dddd"), false);
        assert_eq!(seen(&s)[3..], at(&[(0, "dddd"), (1, "eeeee")]));
        s.playing(song("dddd"), 1, now);
        s.beside(beside("ccc", "eeeee"), false);
        s.settle();
        assert_eq!(seen(&s), at(&[(-1, "ccc"), (0, "dddd"), (1, "eeeee")]));
    }

    #[test]
    fn an_albums_songs_share_their_picture() {
        let now = Instant::now();
        let mut s = Strip::default();
        let of = |n: &str| Song { art: Art::Url("https://a/bb".into()), ..song(n) };
        s.playing(of("bb"), 1, now);
        s.beside([Side::Song(of("aa")), Side::Song(song("dddd"))], true);
        assert_eq!(s.waiting(&of("x").art).len(), 2, "both of the album's songs");
        load(&mut s);
        s.beside([Side::None, Side::Song(of("cc"))], true);
        assert!(s.wanted().is_empty() && s.model.iter().all(|t| t.has), "asked for again");
        assert!(s.shows(&of("x").art) && s.waiting(&of("x").art).is_empty());
        s.playing(of("cc"), 1, now);
        assert!(s.light().is_some());
    }

    #[test]
    fn the_same_songs_better_picture_replaces_its_own_and_a_late_one_is_dropped() {
        let now = Instant::now();
        let mut s = Strip::default();
        s.playing(song("bb"), 1, now);
        let w = s.wanted().remove(0);
        let img = |n| slint::Image::from_rgba8(slint::SharedPixelBuffer::new(n, 1));
        assert!(s.picture(w.id, &w.art, img(2), img(2), (dot(), Palette::default()), false));
        assert!(s.picture(w.id, &w.art, img(2), img(2), (dot(), Palette::default()), true));
        assert!(!s.picture(w.id, &w.art, img(9), img(9), (dot(), Palette::default()), false), "the small one after the sharp one");
        // The song left the strip before its picture came.
        s.beside(beside("", "ccc"), true);
        let w = s.wanted().remove(0);
        s.beside(beside("", "dddd"), true);
        assert!(!s.picture(w.id, &w.art, img(3), img(3), (dot(), Palette::default()), true));
        assert_eq!(seen(&s), at(&[(0, "bb"), (1, "dddd")]));
        s.clear();
        assert!(seen(&s).is_empty());
    }
}
