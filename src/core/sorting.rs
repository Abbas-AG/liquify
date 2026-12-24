//! The order a list is shown and played in, when it isn't its own.

use super::model::Track;
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum By {
    /// The list's own.
    #[default]
    List,
    Last,
    Title,
    Artist,
    Album,
    Shortest,
}

impl By {
    pub const ALL: [(By, &'static str, &'static str); 6] =
        [(By::List, "list", "List order"), (By::Last, "last", "Last to first"), (By::Title, "title", "Title"), (By::Artist, "artist", "Artist"), (By::Album, "album", "Album"), (By::Shortest, "shortest", "Shortest first")];

    pub fn parse(id: &str) -> By {
        Self::ALL.iter().find(|x| x.1 == id).map_or(By::List, |x| x.0)
    }
}

/// As people file names: case and accents aside, "The Beatles" under B.
fn filed(s: &str) -> String {
    // shortcut: only the accents of Western European names; add unicode-normalization when
    // others are missed.
    let plain = |c: char| match c {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    };
    let s: String = s.chars().flat_map(char::to_lowercase).map(plain).collect();
    let s = s.trim_start_matches(|c: char| !c.is_alphanumeric());
    s.strip_prefix("the ").unwrap_or(s).to_string()
}

/// `tracks`' places in `by`'s order. (Stable: an album stays in the order it had. Songs
/// without the name asked for come last.)
pub fn order(tracks: &[Track], by: By) -> Vec<usize> {
    let mut out: Vec<usize> = (0..tracks.len()).collect();
    let named = |f: &dyn Fn(&Track) -> String| -> Vec<(bool, String)> { tracks.iter().map(|t| filed(&f(t))).map(|s| (s.is_empty(), s)).collect() };
    match by {
        By::List => {}
        By::Last => out.reverse(),
        By::Shortest => out.sort_by_key(|&i| (tracks[i].duration_ms == 0, tracks[i].duration_ms)),
        By::Title | By::Artist | By::Album => {
            let title = named(&|t| t.title.clone());
            let artist = named(&|t| t.artists.first().map(|a| a.0.clone()).unwrap_or_default());
            let album = named(&|t| t.album.clone());
            out.sort_by(|&a, &b| {
                let cmp = |v: &Vec<(bool, String)>| v[a].cmp(&v[b]);
                match by {
                    By::Title => cmp(&title).then_with(|| cmp(&artist)),
                    By::Artist => cmp(&artist).then_with(|| cmp(&album)),
                    By::Album => cmp(&album),
                    _ => Ordering::Equal,
                }
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_put_in_order_and_keeps_an_albums_songs_as_they_were() {
        let t = |title: &str, artist: &str, album: &str, s: u64| Track { title: title.into(), artists: vec![(artist.into(), String::new())], album: album.into(), duration_ms: s * 1000, ..Default::default() };
        let v = [t("zebra", "The Beta", "Two", 90), t("Écho", "alpha", "One", 0), t("apple", "Beta", "Two", 30), t("(Mid)", "", "", 60)];
        assert_eq!(order(&v, By::List), [0, 1, 2, 3]);
        assert_eq!(order(&v, By::Last), [3, 2, 1, 0]);
        assert_eq!(order(&v, By::Title), [2, 1, 3, 0]);
        assert_eq!(order(&v, By::Artist), [1, 0, 2, 3], "The Beta and Beta are filed together, no name last");
        assert_eq!(order(&v, By::Album), [1, 0, 2, 3]);
        assert_eq!(order(&v, By::Shortest), [2, 3, 0, 1], "an unknown length last");
        assert!(By::ALL.iter().all(|x| By::parse(x.1) == x.0));
    }
}
