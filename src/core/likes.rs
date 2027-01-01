//! Where a liked song is kept.
//!
//! A heart can put a song in: Spotify's Liked Songs, the YouTube Music or SoundCloud account's
//! likes, and this device (Liquify's own library: no account, no network). [`Likes`] knows
//! which songs are where, which changes haven't reached their account yet, and what one press
//! of a heart will do, so the heart can say it before and after.
//!
//! A song's key is [`Track::target`]: its Spotify or YouTube Music URI, or a file's path.

use super::lang;
use super::model::Track;
use super::youtube;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Spotify,
    YouTube,
    Device,
    SoundCloud,
}

impl Place {
    pub const ALL: [Place; 4] = [Place::Spotify, Place::YouTube, Place::SoundCloud, Place::Device];

    pub fn bit(self) -> u8 {
        1 << self as u8
    }
    pub fn from_bit(bit: i32) -> Option<Place> {
        Place::ALL.into_iter().find(|p| p.bit() as i32 == bit)
    }
    /// Its exact name, as it stands in a sentence.
    pub fn name(self) -> &'static str {
        match self {
            Place::Spotify => "Spotify Liked Songs",
            Place::YouTube => "YouTube Music likes",
            Place::SoundCloud => "SoundCloud likes",
            Place::Device => "this device",
        }
    }
    /// How the keys of its songs begin (the two whose likes the library keeps).
    pub fn prefix(self) -> &'static str {
        if self == Place::SoundCloud { "soundcloud:" } else { "ytmusic:" }
    }
    /// The account whose likes hold `key` (a file has none).
    pub fn account_of(key: &str) -> Option<Place> {
        if key.starts_with("spotify:") && !key.starts_with("spotify:local:") {
            Some(Place::Spotify)
        } else if youtube::is_youtube(key) {
            Some(Place::YouTube)
        } else if super::soundcloud::is_soundcloud(key) {
            Some(Place::SoundCloud)
        } else {
            None
        }
    }
}

/// A set of places, as bits (the UI's too, ui/hearts.slint): 1 Spotify, 2 YouTube Music, 4
/// this device, 8 SoundCloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Places(pub u8);

impl Places {
    pub fn of(list: &[Place]) -> Self {
        Self(list.iter().fold(0, |b, p| b | p.bit()))
    }
    pub fn has(self, p: Place) -> bool {
        self.0 & p.bit() != 0
    }
    pub fn set(&mut self, p: Place, on: bool) {
        self.0 = if on { self.0 | p.bit() } else { self.0 & !p.bit() };
    }
    pub fn any(self) -> bool {
        self.0 != 0
    }
    pub fn iter(self) -> impl Iterator<Item = Place> {
        Place::ALL.into_iter().filter(move |p| self.has(*p))
    }
    /// "Spotify Liked Songs, YouTube Music likes and this device".
    pub fn names(self) -> String {
        self.listed("this device")
    }

    fn listed(self, device: &str) -> String {
        let n: Vec<String> = self.iter().map(|p| lang::t(if p == Place::Device { device } else { p.name() })).collect();
        match n.split_last() {
            Some((last, rest)) if !rest.is_empty() => lang::with("{} and {}", &[&rest.join(&lang::t(", ")), last]),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }
}

/// What a heart says of itself (its tooltip and its name for a screen reader): before a
/// press where the like goes, after it where it is. `only`: on that account's own list.
pub fn describe(places: Places, liked: bool, waiting: bool, only: Option<Place>) -> String {
    let accounts = Places(places.0 & !Place::Device.bit());
    match (liked, waiting) {
        (false, false) if places == Places::of(&[Place::Device]) => "Like: stays on this device".into(),
        (false, false) => format!("Like: goes to {}", places.names()),
        (false, true) => "Being removed. The account hasn't confirmed it yet".into(),
        (true, true) if accounts.any() => format!("On its way to {}", accounts.names()),
        (true, true) => "On this device. An account hasn't confirmed your change yet".into(),
        (true, false) => {
            let several = places.iter().count() > 1;
            let press = match only {
                Some(p) if several => format!("remove from {} only", p.name()),
                None if several => "choose which to remove".into(),
                _ => "remove".into(),
            };
            format!("In {}. Press to {press}", places.listed("this device's likes"))
        }
    }
}

/// The message after a change to `places`, once it's in.
pub fn done(added: Places, removed: Places) -> String {
    let mut out = vec![];
    if added.any() {
        out.push(if added == Places::of(&[Place::Device]) { lang::t("Liked on this device") } else { lang::t(&format!("Added to {}", added.names())) });
    }
    if removed.any() {
        out.push(lang::t(&format!("Removed from {}", removed.names())));
    }
    out.join(". ")
}

/// ... and while an account (`waiting`) hasn't answered: what is true so far.
pub fn not_yet(adding: bool, waiting: Places, offline: bool) -> String {
    let when = if offline { "when you're back online" } else { "as soon as it answers" };
    if adding { format!("Not in {} yet. Liquify adds it {when}", waiting.names()) } else { format!("Still in {}. Liquify removes it {when}", waiting.names()) }
}

/// Where new hearts go (Settings → Library).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rule {
    /// The account the song comes from; this device for files, and while signed out.
    #[default]
    Match,
    /// ... and this device too.
    Both,
    /// Only this device: nothing is sent to an account.
    Device,
}

impl Rule {
    pub fn parse(s: &str) -> Rule {
        match s {
            "both" => Rule::Both,
            "device" => Rule::Device,
            _ => Rule::Match,
        }
    }
}

/// One change to make: `key` in or out of `place`.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub place: Place,
    pub key: String,
    pub on: bool,
}

/// What the heart shows of a song: where it is, and whether an account still has to hear of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heart {
    pub places: Places,
    pub waiting: bool,
}

#[derive(Default, Clone)]
pub struct Likes {
    /// The services' songs: in their own account's likes?
    account: HashMap<String, bool>,
    device: HashSet<String>,
    /// Changes their account hasn't confirmed, and what they'll make of it.
    waiting: HashMap<String, bool>,
    /// Changed by the person this session: an answer asked for before mustn't undo it.
    touched: HashSet<String>,
    /// The same song under its key elsewhere, both ways: liked in the other service from
    /// this song's card.
    twins: HashMap<String, Vec<String>>,
    /// Counts what changed: the same number, the same likes.
    stamp: u64,
}

impl Likes {
    pub fn stamp(&self) -> u64 {
        self.stamp
    }
    /// What an account says of `key`; the person's own change since then wins.
    pub fn heard(&mut self, key: &str, liked: bool) {
        if !self.touched.contains(key) && self.account.get(key) != Some(&liked) {
            self.account.insert(key.to_string(), liked);
            self.stamp += 1;
        }
    }
    /// Whether the account's answer for `key` is known.
    pub fn known(&self, key: &str) -> bool {
        self.account.contains_key(key)
    }
    pub fn in_account(&self, key: &str) -> bool {
        self.account.get(key).copied().unwrap_or(false)
    }
    pub fn on_device(&self, key: &str) -> bool {
        self.device.contains(key)
    }
    pub fn set_device(&mut self, key: &str, on: bool) {
        let changed = if on { self.device.insert(key.to_string()) } else { self.device.remove(key) };
        self.stamp += changed as u64;
    }
    pub fn pair(&mut self, a: &str, b: &str) {
        for (x, y) in [(a, b), (b, a)] {
            let v = self.twins.entry(x.to_string()).or_default();
            if x != y && !v.iter().any(|k| k == y) {
                v.push(y.to_string());
                self.stamp += 1;
            }
        }
    }

    /// The keys a song goes by: its own, `others` (a merged row's) and all their twins.
    pub fn keys<'a>(&'a self, key: &'a str, others: &'a [String]) -> Vec<&'a str> {
        let mut keys = vec![key];
        keys.extend(others.iter().map(String::as_str).filter(|k| *k != key));
        let mut i = 0;
        while let Some(k) = keys.get(i).copied() {
            for t in self.twins.get(k).into_iter().flatten() {
                if !keys.contains(&t.as_str()) {
                    keys.push(t);
                }
            }
            i += 1;
        }
        keys
    }

    /// Every copy of the song that is liked: (place, key).
    pub fn copies<'a>(&'a self, key: &'a str, others: &'a [String]) -> Vec<(Place, &'a str)> {
        let mut out = vec![];
        for k in self.keys(key, others) {
            if self.in_account(k) && let Some(p) = Place::account_of(k) {
                out.push((p, k));
            }
            if self.on_device(k) {
                out.push((Place::Device, k));
            }
        }
        out
    }

    pub fn heart(&self, key: &str, others: &[String]) -> Heart {
        // (Most songs, on every refresh of a list: no allocation.)
        if others.is_empty() && !self.twins.contains_key(key) {
            let mut places = Places::default();
            if self.in_account(key) && let Some(p) = Place::account_of(key) {
                places.set(p, true);
            }
            places.set(Place::Device, self.on_device(key));
            return Heart { places, waiting: self.waiting.contains_key(key) };
        }
        let mut h = Heart::default();
        self.copies(key, others).iter().for_each(|(p, _)| h.places.set(*p, true));
        h.waiting = self.keys(key, others).iter().any(|k| self.waiting.contains_key(*k));
        h
    }

    /// Where a press on an empty heart puts `key`. `signed`: the accounts signed in.
    pub fn destination(key: &str, rule: Rule, signed: Places) -> Places {
        let mut to = Places::default();
        if rule != Rule::Device && let Some(p) = Place::account_of(key).filter(|p| signed.has(*p)) {
            to.set(p, true);
        }
        if rule != Rule::Match || !to.any() {
            to.set(Place::Device, true);
        }
        to
    }

    /// What a press on the heart changes: in to the rule's places, or, liked, out of the one
    /// place it's in (an account that's signed out keeps its own). `only`: in the list of that
    /// place alone, the press is about that place. None: it's in several, and which of them
    /// to leave is the person's to say.
    pub fn press(&self, key: &str, others: &[String], rule: Rule, signed: Places, only: Option<Place>) -> Option<Vec<Change>> {
        let mut copies = self.copies(key, others);
        if let Some(p) = only {
            copies.retain(|(q, _)| *q == p);
            if copies.is_empty() {
                return Some(vec![Change { place: p, key: key.to_string(), on: true }]);
            }
        }
        if Places::of(&copies.iter().map(|(p, _)| *p).collect::<Vec<_>>()).iter().count() > 1 {
            return None;
        }
        Some(self.changes(key, copies, rule, signed))
    }

    fn changes(&self, key: &str, copies: Vec<(Place, &str)>, rule: Rule, signed: Places) -> Vec<Change> {
        if copies.is_empty() {
            return Self::destination(key, rule, signed).iter().map(|place| Change { place, key: key.to_string(), on: true }).collect();
        }
        copies.into_iter().filter(|(p, _)| *p == Place::Device || signed.has(*p)).map(|(place, k)| Change { place, key: k.to_string(), on: false }).collect()
    }

    /// Applies `ch` here at once, as chosen by the person.
    pub fn apply(&mut self, ch: &Change) {
        match ch.place {
            Place::Device => self.set_device(&ch.key, ch.on),
            _ => {
                self.touched.insert(ch.key.clone());
                self.account.insert(ch.key.clone(), ch.on);
                self.stamp += 1;
            }
        }
    }

    /// An account refused `key`'s change: as it was.
    pub fn refused(&mut self, key: &str, asked: bool) {
        self.waiting.remove(key);
        self.account.insert(key.to_string(), !asked);
        self.stamp += 1;
    }

    /// All of `place`'s likes as its account has them now; the person's own changes win.
    pub fn account_read(&mut self, place: Place, keys: &[String]) {
        let new: HashSet<&str> = keys.iter().map(String::as_str).collect();
        let (touched, before) = (&self.touched, self.account.len());
        self.account.retain(|k, on| Place::account_of(k) != Some(place) || touched.contains(k) || (*on && new.contains(k.as_str())));
        self.stamp += (self.account.len() != before) as u64;
        keys.iter().for_each(|k| self.heard(k, true));
    }

    pub fn any_of(&self, place: Place) -> bool {
        self.account.iter().any(|(k, on)| *on && Place::account_of(k) == Some(place))
    }
    pub fn any_on_device(&self) -> bool {
        !self.device.is_empty()
    }

    pub fn waiting_for(&self, place: Place) -> usize {
        self.waiting.keys().filter(|k| Place::account_of(k) == Some(place)).count()
    }
    pub fn is_waiting(&self, key: &str) -> bool {
        self.waiting.contains_key(key)
    }
    /// The changes of `place` not confirmed yet, as its queue has them now.
    pub fn set_waiting(&mut self, place: Place, now: impl IntoIterator<Item = (String, bool)>) {
        let before = self.waiting.len();
        self.waiting.retain(|k, _| Place::account_of(k) != Some(place));
        self.stamp += (self.waiting.len() != before) as u64;
        for (k, on) in now {
            self.stamp += 1;
            // (After a restart too: the heart shows what was asked for.)
            self.account.insert(k.clone(), on);
            self.touched.insert(k.clone());
            self.waiting.insert(k, on);
        }
    }

    /// `place`'s account signed out: its likes are no longer known here.
    pub fn forget_account(&mut self, place: Place) {
        let theirs = |k: &String| Place::account_of(k) == Some(place);
        self.stamp += 1;
        self.account.retain(|k, _| !theirs(k));
        self.touched.retain(|k| !theirs(k));
        self.waiting.retain(|k, _| !theirs(k));
    }
}

// ------------------------------------------------------------ everything liked

/// One song of the list of everything liked, with the keys of its other copies.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub track: Track,
    pub others: Vec<String>,
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The same recording in two places: the same title (release notes aside), an artist in
/// common and the same length to 2 s. Unsure is no.
pub fn same_song(a: &Track, b: &Track) -> bool {
    if a.duration_ms == 0 || b.duration_ms == 0 || a.duration_ms.abs_diff(b.duration_ms) > 2_000 {
        return false;
    }
    let title = |t: &Track| letters(&super::native::core_title(&t.title));
    let artists = |t: &Track| -> Vec<String> { t.artists.iter().flat_map(|(n, _)| n.split([',', '&', ';'])).map(letters).filter(|n| !n.is_empty()).collect() };
    let theirs = artists(b);
    !title(a).is_empty() && title(a) == title(b) && artists(a).iter().any(|n| theirs.contains(n))
}

/// Everything liked as one list, newest first: `lists` are (song, when it was liked, 0 =
/// unknown), the copy to play first. A song liked in two places is one row; two songs of the
/// same list never become one (a remaster beside the original stays both).
pub fn merge(lists: [Vec<(Track, i64)>; 4], likes: &Likes) -> Vec<Merged> {
    struct Row {
        m: Merged,
        at: i64,
        /// The lists it came from.
        from: [bool; 4],
    }
    let mut rows: Vec<Row> = vec![];
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
    for (l, list) in lists.into_iter().enumerate() {
        for (t, at) in list {
            let key = t.target().to_string();
            let title = letters(&super::native::core_title(&t.title));
            let known = by_key.get(&key).or_else(|| likes.keys(&key, &[]).iter().find_map(|k| by_key.get(*k))).copied();
            let found = known.or_else(|| by_title.get(&title)?.iter().copied().find(|&i| !rows[i].from[l] && same_song(&rows[i].m.track, &t)));
            match found {
                Some(i) => {
                    let r = &mut rows[i];
                    r.at = r.at.max(at);
                    r.from[l] = true;
                    if r.m.track.target() != key && !r.m.others.contains(&key) {
                        r.m.others.push(key.clone());
                    }
                    by_key.insert(key, i);
                }
                None => {
                    let mut from = [false; 4];
                    from[l] = true;
                    by_key.insert(key, rows.len());
                    by_title.entry(title).or_default().push(rows.len());
                    rows.push(Row { m: Merged { track: t, others: vec![] }, at, from });
                }
            }
        }
    }
    // (Stable: what has no date keeps its account's order, after what has.)
    rows.sort_by_key(|r| std::cmp::Reverse(r.at));
    rows.into_iter().map(|r| r.m).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SP: &str = "spotify:track:a";
    const YT: &str = "ytmusic:track:v";
    const FILE: &str = "/music/a.flac";
    const BOTH_IN: [Place; 2] = [Place::Spotify, Place::YouTube];

    fn track(key: &str, title: &str, artist: &str, secs: u64) -> Track {
        let file = key.starts_with('/');
        Track {
            uri: if file { String::new() } else { key.into() },
            path: if file { key.into() } else { String::new() },
            title: title.into(),
            artists: vec![(artist.into(), String::new())],
            duration_ms: secs * 1000,
            ..Default::default()
        }
    }

    #[test]
    fn an_empty_heart_goes_where_the_rule_says_and_to_this_device_when_signed_out() {
        let all = Places::of(&BOTH_IN);
        let to = |key, rule, signed| Likes::destination(key, rule, signed).names();
        assert_eq!((to(SP, Rule::Match, all), to(YT, Rule::Match, all), to(FILE, Rule::Match, all)), ("Spotify Liked Songs".into(), "YouTube Music likes".into(), "this device".into()));
        assert_eq!((to(SP, Rule::Both, all), to(YT, Rule::Both, all), to(FILE, Rule::Both, all)), ("Spotify Liked Songs and this device".into(), "YouTube Music likes and this device".into(), "this device".into()));
        assert_eq!((to(SP, Rule::Device, all), to(YT, Rule::Device, all)), ("this device".into(), "this device".into()));
        // A SoundCloud song: this device, until that account is signed in too.
        let sc = "soundcloud:track:sc.1";
        assert_eq!((to(sc, Rule::Match, all), to(sc, Rule::Match, Places::of(&Place::ALL))), ("this device".into(), "SoundCloud likes".into()));
        // Never nowhere: signed out, this device has it.
        assert_eq!((to(SP, Rule::Match, Places::default()), to(YT, Rule::Both, Places::default())), ("this device".into(), "this device".into()));
    }

    #[test]
    fn a_press_takes_a_song_out_of_every_place_it_is_in() {
        let mut l = Likes::default();
        let all = Places::of(&BOTH_IN);
        for ch in l.press(SP, &[], Rule::Both, all, None).unwrap() {
            l.apply(&ch);
        }
        assert_eq!(l.heart(SP, &[]).places.names(), "Spotify Liked Songs and this device");
        assert_eq!(l.press(SP, &[], Rule::Match, all, None), None, "in two places: asked, nothing removed");
        for p in [Place::Spotify, Place::Device] {
            assert_eq!(l.press(SP, &[], Rule::Match, all, Some(p)), Some(vec![Change { place: p, key: SP.into(), on: false }]), "its own list takes only its own");
        }
        assert_eq!(l.press(SP, &[], Rule::Device, all, Some(Place::YouTube)).unwrap().len(), 1);
        // Out of Spotify by its own list: still on this device, and that's now all there is.
        l.press(SP, &[], Rule::Match, all, Some(Place::Spotify)).unwrap().iter().for_each(|ch| l.apply(ch));
        assert_eq!(l.heart(SP, &[]).places, Places::of(&[Place::Device]));
        let off = l.press(SP, &[], Rule::Match, all, None).unwrap();
        assert_eq!(off, [Change { place: Place::Device, key: SP.into(), on: false }]);
        off.iter().for_each(|ch| l.apply(ch));
        assert!(!l.heart(SP, &[]).places.any());
        // Signed out of the only place it's in: nothing can go.
        l.apply(&Change { place: Place::Spotify, key: SP.into(), on: true });
        assert_eq!(l.press(SP, &[], Rule::Match, Places::default(), None), Some(vec![]));
    }

    #[test]
    fn a_song_liked_in_the_other_service_too_counts_as_one() {
        let mut l = Likes::default();
        l.pair(SP, YT);
        l.apply(&Change { place: Place::YouTube, key: YT.into(), on: true });
        for key in [SP, YT] {
            assert_eq!(l.heart(key, &[]).places.names(), "YouTube Music likes");
            assert_eq!(l.press(key, &[], Rule::Match, Places::of(&BOTH_IN), None).unwrap(), [Change { place: Place::YouTube, key: YT.into(), on: false }]);
        }
    }

    #[test]
    fn a_late_answer_does_not_undo_a_press_and_a_refusal_does() {
        let mut l = Likes::default();
        l.apply(&Change { place: Place::Spotify, key: SP.into(), on: true });
        l.set_waiting(Place::Spotify, [(SP.to_string(), true)]);
        l.heard(SP, false);
        assert_eq!(l.heart(SP, &[]), Heart { places: Places::of(&[Place::Spotify]), waiting: true });
        l.account_read(Place::Spotify, &["spotify:track:b".into()]);
        assert!(l.in_account(SP) && l.in_account("spotify:track:b"));
        // YouTube Music's queue leaves Spotify's alone.
        l.set_waiting(Place::YouTube, []);
        assert!(l.is_waiting(SP));
        l.refused(SP, true);
        assert_eq!(l.heart(SP, &[]), Heart::default());
    }

    #[test]
    fn signing_out_forgets_that_accounts_likes_only() {
        let mut l = Likes::default();
        l.heard(SP, true);
        l.heard(YT, true);
        l.set_device(SP, true);
        l.forget_account(Place::Spotify);
        assert_eq!((l.heart(SP, &[]).places.names(), l.heart(YT, &[]).places.names()), ("this device".into(), "YouTube Music likes".into()));
    }

    #[test]
    fn everything_liked_is_one_list_without_doubles_or_losses() {
        let l = Likes::default();
        let sp = vec![(track(SP, "Nights - 2016 Remaster", "Frank", 307), 50), (track("spotify:track:b", "Nights", "Frank", 307), 40), (track("spotify:track:c", "Intro", "The xx", 127), 10)];
        let yt = vec![(track(YT, "nights", "Frank", 308), 0), (track("ytmusic:track:live", "Nights", "Frank", 420), 0)];
        let here = vec![(track(FILE, "Intro", "The xx", 127), 90), (track(YT, "nights", "Frank", 308), 20)];
        let m = merge([sp, yt, vec![], here], &l);
        let rows: Vec<(&str, Vec<&str>)> = m.iter().map(|r| (r.track.target(), r.others.iter().map(String::as_str).collect())).collect();
        assert_eq!(rows, [
            ("spotify:track:c", vec![FILE]),        // the file's date: the newest
            (SP, vec![YT]),                          // once, though YT is in two lists
            ("spotify:track:b", vec![]),            // two likes of one list stay two
            ("ytmusic:track:live", vec![]),         // another length: another recording
        ]);
    }

    #[test]
    fn a_heart_says_where_a_like_goes_and_what_is_true_so_far() {
        let (s, d) = (Places::of(&[Place::Spotify]), Places::of(&[Place::Device]));
        let both = Places(s.0 | d.0);
        assert_eq!(Places(7).names(), "Spotify Liked Songs, YouTube Music likes and this device");
        assert_eq!(describe(s, false, false, None), "Like: goes to Spotify Liked Songs");
        assert_eq!(describe(d, false, false, None), "Like: stays on this device");
        // The account hasn't said yes: it never reads as done.
        assert_eq!(describe(both, true, true, None), "On its way to Spotify Liked Songs");
        assert_eq!(describe(both, true, false, None), "In Spotify Liked Songs and this device's likes. Press to choose which to remove");
        assert_eq!(describe(both, true, false, Some(Place::Spotify)), "In Spotify Liked Songs and this device's likes. Press to remove from Spotify Liked Songs only");
        assert_eq!(describe(s, true, false, Some(Place::Spotify)), "In Spotify Liked Songs. Press to remove");
        assert_eq!(done(both, Places::default()), "Added to Spotify Liked Songs and this device");
        assert_eq!(done(Places::default(), s), "Removed from Spotify Liked Songs");
        assert_eq!(not_yet(true, s, true), "Not in Spotify Liked Songs yet. Liquify adds it when you're back online");
        assert_eq!(Place::from_bit(2), Some(Place::YouTube));
        assert_eq!(Place::from_bit(3), None);
        assert_eq!(Places(15).names(), "Spotify Liked Songs, YouTube Music likes, SoundCloud likes and this device");
    }
}
