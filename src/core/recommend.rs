//! Recommendations for local files: songs from the listener's own library
//! that suit a list, for "Recommended songs" under a local playlist or album
//! and for Smart Shuffle on local music. (Spotify lists use Spotify's own
//! recommendations: [`crate::core::catalog::recommended`].)
//!
//! A song outside the list scores for each list song by the same artist,
//! by the same album artist, in the same genre and from about the same
//! years, and a little for being played often; a small random part keeps
//! each refresh different. At most two picks come from one album and three
//! from one artist.

use crate::core::library::LocalTrack;
use std::collections::{HashMap, HashSet};

/// Lower-case artist names of a credit ("A feat. B & C, D" → a, b, c, d).
fn names(credit: &str) -> Vec<String> {
    let mut s = credit.to_lowercase();
    for sep in [" feat. ", " ft. ", " featuring ", " & ", " x ", " / ", ";", " and "] {
        s = s.replace(sep, ",");
    }
    s.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect()
}

/// Up to `n` songs from `library` for a list of `seeds` (paths in `skip`
/// are never picked). `plays` counts plays per path. `salt` varies the
/// random part (a refresh passes a new one).
pub fn local_picks(library: &[LocalTrack], seeds: &[LocalTrack], skip: &HashSet<String>, plays: &HashMap<String, u32>, n: usize, salt: u64) -> Vec<LocalTrack> {
    if seeds.is_empty() || n == 0 {
        return vec![];
    }
    let mut artists: HashMap<String, f32> = HashMap::new();
    let mut album_artists: HashMap<String, f32> = HashMap::new();
    let mut genres: HashMap<String, f32> = HashMap::new();
    let mut years = vec![];
    for t in seeds {
        for a in names(&t.artist) {
            *artists.entry(a).or_default() += 1.0;
        }
        if !t.album_artist.is_empty() {
            *album_artists.entry(t.album_artist.to_lowercase()).or_default() += 1.0;
        }
        if let Some(g) = t.genre.as_ref().filter(|g| !g.is_empty()) {
            *genres.entry(g.to_lowercase()).or_default() += 1.0;
        }
        if let Some(y) = t.year {
            years.push(y);
        }
    }
    years.sort_unstable();
    let mid_year = years.get(years.len() / 2).copied();
    let total = seeds.len() as f32;
    let seed_paths: HashSet<&str> = seeds.iter().map(|t| t.path.as_str()).collect();
    let mut scored: Vec<(f32, &LocalTrack)> = library
        .iter()
        .filter(|t| !seed_paths.contains(t.path.as_str()) && !skip.contains(&t.path))
        .filter_map(|t| {
            // Shares of the list, so a big list doesn't drown a small one's taste.
            let a: f32 = names(&t.artist).iter().filter_map(|a| artists.get(a)).sum::<f32>() / total;
            let aa = album_artists.get(&t.album_artist.to_lowercase()).copied().unwrap_or(0.0) / total;
            let g = t.genre.as_ref().and_then(|g| genres.get(&g.to_lowercase())).copied().unwrap_or(0.0) / total;
            let relevance = 3.0 * a.min(1.0).sqrt() + 1.5 * aa.min(1.0).sqrt() + 1.5 * g.min(1.0).sqrt();
            if relevance <= 0.0 {
                return None;
            }
            let era = match (mid_year, t.year) {
                (Some(m), Some(y)) if m.abs_diff(y) <= 4 => 0.4,
                _ => 0.0,
            };
            let played = plays.get(&t.path).map(|&p| (p.min(8) as f32).sqrt() * 0.25).unwrap_or(0.0);
            Some((relevance + era + played + 1.2 * jitter(&t.path, salt), t))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (mut per_album, mut per_artist): (HashMap<String, usize>, HashMap<String, usize>) = Default::default();
    let mut out = vec![];
    for (_, t) in scored {
        let album = format!("{}\u{1}{}", t.album.to_lowercase(), t.album_artist.to_lowercase());
        let artist = names(&t.artist).into_iter().next().unwrap_or_default();
        if !t.album.is_empty() && per_album.get(&album).copied().unwrap_or(0) >= 2 {
            continue;
        }
        if per_artist.get(&artist).copied().unwrap_or(0) >= 3 {
            continue;
        }
        *per_album.entry(album).or_default() += 1;
        *per_artist.entry(artist).or_default() += 1;
        out.push(t.clone());
        if out.len() >= n {
            break;
        }
    }
    out
}

/// A stable pseudo-random number in 0..1 for a song and a salt.
fn jitter(path: &str, salt: u64) -> f32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for b in path.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h ^= h >> 33;
    (h % 10_000) as f32 / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, artist: &str, album: &str, genre: &str) -> LocalTrack {
        LocalTrack {
            id: 0,
            path: path.into(),
            title: path.into(),
            artist: artist.into(),
            album: album.into(),
            album_artist: String::new(),
            track_no: None,
            disc_no: None,
            year: None,
            genre: (!genre.is_empty()).then(|| genre.into()),
            duration_ms: 1000,
            codec: String::new(),
            sample_rate: None,
            bit_depth: None,
            bitrate_kbps: None,
            channels: None,
            has_art: false,
        }
    }

    #[test]
    fn picks_related_songs_not_in_the_list() {
        let lib = vec![
            t("a1", "Alpha", "A", "rock"),
            t("a2", "Alpha", "A", "rock"),
            t("a3", "Alpha feat. Beta", "B", "rock"),
            t("b1", "Beta", "C", "rock"),
            t("z1", "Zed", "Z", "jazz"),
        ];
        let seeds = vec![lib[0].clone()];
        let picks = local_picks(&lib, &seeds, &HashSet::new(), &HashMap::new(), 10, 1);
        let paths: Vec<&str> = picks.iter().map(|t| t.path.as_str()).collect();
        assert!(!paths.contains(&"a1"), "the list's own songs are never picked");
        assert!(paths.contains(&"a2") && paths.contains(&"a3"), "same artist: {paths:?}");
        assert!(paths.contains(&"b1"), "same genre counts: {paths:?}");
        assert!(!paths.contains(&"z1"), "unrelated songs stay out: {paths:?}");
        assert_eq!(paths[..2].iter().filter(|p| p.starts_with('a')).count(), 2, "artist matches rank first: {paths:?}");
    }

    #[test]
    fn skip_and_variety_limits() {
        let mut lib: Vec<LocalTrack> = (0..10).map(|i| t(&format!("s{i}"), "Solo", "One", "")).collect();
        lib.push(t("seed", "Solo", "Two", ""));
        let seeds = vec![lib[10].clone()];
        let picks = local_picks(&lib, &seeds, &HashSet::new(), &HashMap::new(), 10, 7);
        assert_eq!(picks.len(), 2, "at most two from one album");
        let skip: HashSet<String> = picks.iter().map(|t| t.path.clone()).collect();
        let again = local_picks(&lib, &seeds, &skip, &HashMap::new(), 10, 8);
        assert!(again.iter().all(|t| !skip.contains(&t.path)), "a refresh skips what was shown");
    }

    #[test]
    fn credits_split_into_artists() {
        assert_eq!(names("A feat. B & C, D"), vec!["a", "b", "c", "d"]);
    }
}
