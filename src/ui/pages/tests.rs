use super::*;

/// Live (0.8): half a second after the start Home's songs changed places under the finger.
#[test]
fn a_fresh_home_leaves_what_stays_where_it_is() {
    let song = |id: &str| Track { uri: format!("youtube:{id}"), ..Default::default() };
    let shelf = |title: &str, ids: &str| (title.to_string(), "rows".to_string(), vec![], ids.split(' ').map(song).collect::<Vec<_>>());
    let old = [shelf("Because you played One", "a b c d"), shelf("Quick picks", "e f"), shelf("Gone", "g")];
    let new = vec![shelf("Quick picks", "f x e"), shelf("New", "n"), shelf("Because you played One", "c y a b")];
    let got = keep_places(&old, new.clone());
    let seen: Vec<String> = got.iter().map(|s| format!("{}: {}", s.0, s.3.iter().map(|t| t.uri.trim_start_matches("youtube:")).collect::<Vec<_>>().join(" "))).collect();
    assert_eq!(seen, ["Because you played One: a b c y", "New: n", "Quick picks: e f x"]);
    // Nothing on screen yet: as it came. Another song's radio takes the place of the last one's.
    assert_eq!(keep_places(&[], new.clone()).len(), 3);
    let got = keep_places(&old, vec![shelf("Quick picks", "e"), shelf("Because you played Two", "z")]);
    assert_eq!(got[0].0, "Because you played Two");
}

#[test]
fn a_local_album_has_one_card_however_its_songs_are_sorted() {
    let lib = crate::core::library::Library::open_in_memory().unwrap();
    // A blank album artist; and one album's name written two ways.
    for (i, (artist, album_artist, album)) in [("A", "", "Mix"), ("B", "", "Mix"), ("A", "", "Mix"), ("C", "C", "Road"), ("C", "C", "road"), ("C", "C", "Road")].into_iter().enumerate() {
        let t = LocalTrack { path: format!("/m/{i}.mp3"), artist: artist.into(), album_artist: album_artist.into(), album: album.into(), track_no: Some(i as u32), ..Default::default() };
        lib.upsert(&t, 0).unwrap();
    }
    let ids: Vec<String> = local_albums(&lib.tracks(None).unwrap()).into_iter().map(|c| c.id).collect();
    assert_eq!(ids, ["A\u{1f}Mix", "B\u{1f}Mix", "C\u{1f}Road", "C\u{1f}road"]);
}

#[test]
fn songs_spotify_hides_here_lead_the_search_once() {
    let t = |u: &str, playable: bool| Track { uri: format!("spotify:track:{u}"), playable, ..Default::default() };
    let hidden = vec![t("h", false)];
    let first = with_hidden(&hidden, vec![t("a", true), t("b", true)]);
    assert_eq!(first.iter().map(|x| x.uri.as_str()).collect::<Vec<_>>(), ["spotify:track:h", "spotify:track:a", "spotify:track:b"]);
    // Spotify's songs tab arrives with the rows shown so far: still once, still first.
    let mut more = vec![t("c", true)];
    more.extend(first);
    let again = with_hidden(&hidden, more);
    assert_eq!(again.iter().map(|x| x.uri.as_str()).collect::<Vec<_>>(), ["spotify:track:h", "spotify:track:c", "spotify:track:a", "spotify:track:b"]);
}
