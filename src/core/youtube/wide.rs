use super::*;

#[tokio::test]
#[ignore]
async fn lyrics_timed_and_arabic() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    for id in ["RYUsdVmMxxc", "J7p4bzqLvCw"] {
        let t = std::time::Instant::now();
        let l = yt.lyrics(id).await.unwrap().expect("lyrics");
        let lines = super::super::lyrics::parse_lrc(l.synced.as_deref().unwrap_or(""));
        println!("{id}: {:?}, {} timed lines, source {:?}, first {:?}", t.elapsed(), lines.len(), l.source, lines.iter().find(|x| !x.text.is_empty()).map(|x| (x.ms, &x.text)));
        assert!(lines.len() > 10);
    }
}

#[tokio::test]
#[ignore]
async fn songs_from_elsewhere_are_matched() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    let song = |t: &str, a: &[&str], s: u64| Track { title: t.into(), artists: a.iter().map(|a| (a.to_string(), String::new())).collect(), duration_ms: s * 1000, ..Default::default() };
    let cases = [
        song("See You Again (feat. Kali Uchis)", &["Tyler, The Creator", "Kali Uchis"], 180),
        song("Bohemian Rhapsody - Remastered 2011", &["Queen"], 355),
        song("Starboy", &["The Weeknd", "Daft Punk"], 230),
        song("Ya Tabtab W Dalaa", &["Nancy Ajram"], 263),
        song("Cupid - Twin Ver.", &["FIFTY FIFTY"], 174),
        song("Shape of You", &["Ed Sheeran"], 233),
        song("Enta Omri", &["Umm Kulthum"], 3471),
    ];
    let mut hits = 0;
    for c in &cases {
        let t = std::time::Instant::now();
        let f = yt.find_song(c).await.unwrap();
        println!("{:45} → {:?} ({:?})", c.title, f.as_ref().map(|f| (f.title.as_str(), f.artist_names(), f.duration_ms / 1000)), t.elapsed());
        hits += f.is_some() as usize;
    }
    println!("{hits} of {} matched", cases.len());
}

#[test]
fn a_video_upload_is_the_song_only_when_names_and_length_agree() {
    let t = |title: &str, artist: &str, s: u64| Track { title: title.into(), artists: vec![(artist.into(), String::new())], duration_ms: s * 1000, ..Default::default() };
    let want = t("Halo - Remastered 2011", "Beyoncé", 261);
    assert!(same_song(&want, &t("Beyoncé - Halo (Official Video)", "BeyoncéVEVO", 268), 12_000));
    assert!(same_song(&want, &t("Halo", "Beyoncé", 260), 12_000));
    // Someone else's, another song, an hour-long loop.
    assert!(!same_song(&want, &t("Halo (piano cover)", "Some Pianist", 261), 12_000));
    let other = |title: &str| other_take(&want, &t(title, "", 261));
    assert!(other("Halo (Clean) - Beyoncé") && other("Beyoncé - Halo (Karaoke)") && !other("Beyoncé - Halo (Lyrics)"));
    assert!(!same_song(&want, &t("Beyoncé - Listen", "Beyoncé", 261), 12_000));
    assert!(!same_song(&want, &t("Beyoncé - Halo (1 hour)", "Beyoncé", 3600), 12_000));
    // A title of signs only never matches everything.
    assert!(!same_song(&t("???", "Beyoncé", 261), &t("Beyoncé - Halo", "Beyoncé", 261), 12_000));
    // A duet up only as someone's upload, named after both (found asking with the second
    // artist: see find_anywhere).
    let duet = Track { artists: vec![("Tyler, The Creator".into(), String::new()), ("Kali Uchis".into(), String::new())], ..t("See You Again (feat. Kali Uchis)", "", 181) };
    assert!(same_song(&duet, &t("Tyler The Creator & Kali Uchis - See You Again [Arabic Sub + Lyrics] مترجمة للعربية", "Hewlle Music", 181), 12_000));
    assert!(!same_song(&duet, &t("see you again - instrumental", "no/vox, karaokey", 180), 12_000));
    assert_eq!(crate::playback::elsewhere::song_query(&duet), "See You Again Tyler, The Creator");
    // The last pass: the same title and length from anyone, never a cover or a remix.
    let phonk = t("Miguel Miguel Phonk", "DJ Somebody", 142);
    assert!(same_upload(&phonk, &t("Miguel Miguel Phonk", "phonk uploads", 143)));
    assert!(!same_upload(&phonk, &t("Miguel Miguel Phonk (Slowed)", "phonk uploads", 143)));
    assert!(!same_upload(&phonk, &t("Miguel Miguel Phonk", "phonk uploads", 150)));
    assert!(!same_upload(&t("Halo", "Beyoncé", 261), &t("Halo (Karaoke Version)", "Sing King", 261)));
}

/// How many of the songs in LIQUIFY_TEST_TRACKS ([{uri, title, artists, ms}]) are found.
#[tokio::test]
#[ignore]
async fn spotify_songs_are_found() {
    crate::install_crypto_provider();
    let Some(file) = std::env::var_os("LIQUIFY_TEST_TRACKS") else { return };
    let list: Vec<Value> = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let yt = YouTube::new();
    let (mut strict, mut any, mut took) = (0, 0, vec![]);
    for v in &list {
        let t = Track {
            uri: v["uri"].as_str().unwrap().into(),
            title: v["title"].as_str().unwrap().into(),
            artists: v["artists"].as_array().unwrap().iter().map(|a| (a.as_str().unwrap().to_string(), String::new())).collect(),
            duration_ms: v["ms"].as_u64().unwrap(),
            ..Default::default()
        };
        let at = std::time::Instant::now();
        let song = yt.find_song(&t).await.unwrap_or(None);
        took.push(at.elapsed().as_millis());
        if song.is_some() {
            strict += 1;
            any += 1;
            continue;
        }
        match yt.find_anywhere(&t, false).await.unwrap_or(None) {
            Some(c) => {
                any += 1;
                println!("video: {} · {} {}s → {} · {} {}s", t.title, t.artist_names(), t.duration_ms / 1000, c.title, c.artist_names(), c.duration_ms / 1000);
            }
            None => {
                println!("NONE:  {} · {} {}s", t.title, t.artist_names(), t.duration_ms / 1000);
                for c in yt.search(&crate::playback::elsewhere::song_query(&t)).await.map(|r| r.tracks).unwrap_or_default().iter().take(8) {
                    println!("       {} · {} {}s", c.title, c.artist_names(), c.duration_ms / 1000);
                }
            }
        }
    }
    took.sort();
    println!("{strict} as songs, {any} in all, of {}; search p50 {} ms, p90 {} ms", list.len(), took[took.len() / 2], took[took.len() * 9 / 10]);
}

#[tokio::test]
#[ignore]
async fn many_kinds_of_pages() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    for q in ["فيروز", "kadim al sahir", "lofi hip hop", "joe rogan", "taylor swift 1989", "عمرو دياب"] {
        let r = yt.search(q).await.unwrap();
        let bad: Vec<&Track> = r.tracks.iter().filter(|t| t.artists.is_empty() || t.duration_ms == 0).collect();
        println!("search {q:?}: {} songs ({} without artist or length), {} artists, {} albums, {} playlists; first: {:?}", r.tracks.len(), bad.len(), r.artists.len(), r.albums.len(), r.playlists.len(), r.tracks.first().map(|t| (&t.title, t.artist_names(), t.duration_ms)));
        for t in bad.iter().take(2) {
            println!("   incomplete: {:?} {:?} {}", t.title, t.artists, t.duration_ms);
        }
        if let Some(a) = r.albums.first() {
            let (h, rows) = yt.album(&a.uri).await.unwrap();
            println!("   album {:?} ({}): {} rows, {}", h.title, h.kind, rows.len(), h.meta);
            assert!(!rows.is_empty());
        }
        if let Some(a) = r.artists.first() {
            let (h, top, cards) = yt.artist(&a.uri).await.unwrap();
            println!("   artist {:?}: {} songs, {} albums, art {}", h.title, top.len(), cards.len(), !h.art.is_none());
        }
        if let Some(p) = r.playlists.first() {
            let (h, rows) = yt.playlist(&p.uri).await.unwrap();
            println!("   playlist {:?}: {} rows", h.title, rows.len());
        }
    }
}
