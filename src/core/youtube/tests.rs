use super::pages::timed_lrc;
use super::*;

fn run(t: &str, nav: Option<(&str, &str)>) -> Value {
    match nav {
        Some((id, pt)) => json!({"text": t, "navigationEndpoint": {"browseEndpoint": {"browseId": id, "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": pt}}}}}),
        None => json!({"text": t}),
    }
}

#[test]
fn a_song_playing_waits_longer_for_the_network() {
    let s = Duration::from_secs;
    assert_eq!(part_wait(0, s(999), false), Some(Duration::ZERO));
    assert_eq!((part_wait(9, s(5), false), part_wait(9, s(7), false)), (Some(s(2)), None));
    assert_eq!((part_wait(90, s(170), true), part_wait(90, s(181), true)), (Some(s(2)), None));
}

#[test]
fn going_on_from_the_middle_needs_the_song_up_to_there() {
    let p = |len| Partial { len, starts: vec![0], state: std::sync::Mutex::new((vec![0], None)), part: PathBuf::new(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() };
    let song = p(4_000_000);
    assert_eq!(song.needed(0, 0), START_BYTES);
    assert_eq!(song.needed(100_000, 200_000), 2_000_000 + 2 * START_BYTES);
    assert_eq!((song.needed(199_000, 200_000), song.needed(5_000, 0)), (4_000_000, 4_000_000));
    assert_eq!(p(u64::MAX).needed(10_000, 200_000), 200_000 + 2 * START_BYTES);
    assert_eq!(p(1000).needed(0, 0), 1000);
}

#[test]
fn a_songs_index_says_where_its_fragments_are() {
    let atom = |name: &[u8], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat();
    let n = |x: u32| x.to_be_bytes();
    let mut body = [n(0), n(1), n(44_100), n(0), n(0), n(2)].concat();
    for (size, dur) in [(1000, 441_000), (900, 220_500)] {
        body.extend([n(size), n(dur), n(0)].concat());
    }
    let file = [atom(b"ftyp", b"dash"), atom(b"sidx", &body)].concat();
    let end = file.len() as u64;
    assert_eq!(index_of(&file), Some((12, vec![(0, end), (10_000, end + 1000)], 15_000)));
    assert_eq!(index_of(&file[..40]), None);
    assert_eq!((split_name("abc@1500"), split_name("sc.12")), (("abc", 1500), ("sc.12", 0)));
}

#[test]
fn a_match_keeps_its_service() {
    assert_eq!(uri_of("dQw4w9WgXcQ"), "ytmusic:track:dQw4w9WgXcQ");
    assert_eq!(uri_of("sc.12"), "soundcloud:track:sc.12");
    assert_eq!(video_id(&uri_of("sc.12")), Some("sc.12"));
}

#[test]
fn a_search_row_is_a_song_with_its_artist_album_and_length() {
    let r = json!({
        "flexColumns": [
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Blinding Lights", "navigationEndpoint": {"watchEndpoint": {"videoId": "J7p4bzqLvCw"}}}]}}},
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Song", None), run(" • ", None), run("The Weeknd", Some(("UClYV6hHlupm_S_ObS1W-DYw", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("After Hours", Some(("MPREb_x", "MUSIC_PAGE_TYPE_ALBUM"))), run(" • ", None), run("3:21", None)]}}}
        ],
        "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://a/s=w60-h60"}, {"url": "https://a/s=w120-h120"}]}}}
    });
    let t = row(&r).and_then(Item::track).unwrap();
    assert_eq!(t.uri, "ytmusic:track:J7p4bzqLvCw");
    assert_eq!(t.artists, vec![("The Weeknd".to_string(), "ytmusic:artist:UClYV6hHlupm_S_ObS1W-DYw".to_string())]);
    assert_eq!((t.album.as_str(), t.album_uri.as_str()), ("After Hours", "ytmusic:album:MPREb_x"));
    assert_eq!(t.duration_ms, 201_000);
    assert_eq!(t.art, Art::Url("https://a/s=w120-h120".into()));
    assert!(t.playable && !t.is_local());
}

#[test]
fn a_row_that_opens_a_page_is_a_card_without_its_label() {
    let r = json!({
        "flexColumns": [
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "House Of Balloons"}]}}},
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Album", None), run(" • ", None), run("The Weeknd", Some(("UC1", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("2011", None)]}}}
        ],
        "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_abc", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ALBUM"}}}}
    });
    let c = row(&r).and_then(Item::card).unwrap();
    assert_eq!(c.kind, CardKind::Album);
    assert_eq!(c.id, "ytmusic:album:MPREb_abc");
    assert_eq!(c.subtitle, "The Weeknd • 2011");
}

#[test]
fn a_library_page_is_its_cards() {
    let tile = |t: &str, id: &str, pt: &str| json!({"musicTwoRowItemRenderer": {"title": {"runs": [{"text": t}]}, "subtitle": {"runs": [{"text": "Auto playlist"}]},
        "navigationEndpoint": run("", Some((id, pt)))["navigationEndpoint"]}});
    let v = json!({"gridRenderer": {"items": [
        {"musicTwoRowItemRenderer": {"title": {"runs": [{"text": "New playlist"}]}, "navigationEndpoint": {"createPlaylistEndpoint": {}}}},
        tile("Liked Music", "VLLM", "MUSIC_PAGE_TYPE_PLAYLIST"),
        tile("Mine", "VLPLx", "MUSIC_PAGE_TYPE_PLAYLIST"),
        tile("Fairuz", "MPLAUCabc", "MUSIC_PAGE_TYPE_LIBRARY_ARTIST")]}});
    let cards: Vec<Card> = items(&v).into_iter().filter_map(Item::card).collect();
    assert_eq!(cards.iter().map(|c| c.uri.as_str()).collect::<Vec<_>>(), [LIKED_MUSIC, "ytmusic:playlist:VLPLx", "ytmusic:artist:UCabc"]);
    let said = |v: &str| json!({"responseContext": {"serviceTrackingParams": [{"service": "GFEEDBACK", "params": [{"key": "logged_in", "value": v}]}]}});
    assert!(logged_in(&said("1")) && !logged_in(&said("0")) && logged_in(&json!({})));
}

#[test]
fn radio_rows_and_plain_artists() {
    let r = json!({"videoId": "v1", "title": {"runs": [{"text": "Save Your Tears"}]}, "lengthText": {"runs": [{"text": "3:36"}]},
        "longBylineText": {"runs": [run("The Weeknd", Some(("UC1", "MUSIC_PAGE_TYPE_ARTIST"))), run(" • ", None), run("After Hours", Some(("MPREb_2", "MUSIC_PAGE_TYPE_ALBUM"))), run(" • ", None), run("2020", None)]}});
    let t = panel_track(&r).unwrap();
    assert_eq!((t.duration_ms, t.album.as_str(), t.artists.len()), (216_000, "After Hours", 1));
    // An upload's channel without a link still names the artist (not its views).
    let c = credits(&[run("Video", None), run(" • ", None), run("12M views", None), run(" • ", None)]);
    assert_eq!(plain_artist(&c.plain), None);
    let c = credits(&[run("Some Channel", None), run(" • ", None), run("12M views", None)]);
    assert_eq!(plain_artist(&c.plain).as_deref(), Some("Some Channel"));
}

#[test]
fn durations_ids_and_the_visitor() {
    assert_eq!(duration_of("1:02:03"), Some(3_723_000));
    assert_eq!(duration_of("2011"), None);
    assert_eq!(video_id("ytmusic:track:abc"), Some("abc"));
    assert_eq!(video_id("spotify:track:abc"), None);
    assert_eq!(browse_id("ytmusic:playlist:VLRD:x"), "VLRD:x");
    let sw = r#")]}'
[["yt.sw.adr",null,[[["ar","IQ",null,"1.2.3.4",null,"CgstdWhpVmZ6MDBrYyiNxObYBjIKCgJJURIEGgA%3D"]]]]]"#;
    assert_eq!(parse_sw_data(sw), Some(("CgstdWhpVmZ6MDBrYyiNxObYBjIKCgJJURIEGgA%3D".into(), "IQ".into())));
}

#[tokio::test]
async fn a_session_another_song_just_got_is_kept() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    *yt.0.visitor.lock().await = Some(("new".into(), String::new()));
    yt.new_session("refused").await;
    assert_eq!(yt.visitor().await.0, "new");
}

#[test]
fn only_the_recording_itself_is_taken_from_soundcloud() {
    let song = |title: &str, by: &str, ms: u64| Track { title: title.into(), artists: vec![(by.into(), String::new())], duration_ms: ms, ..Default::default() };
    let t = song("Midnight City", "M83", 243_960);
    assert!(same_recording(&t, &song("Midnight City", "M83", 243_240)));
    assert!(same_recording(&t, &song("M83 - Midnight City", "steverobertson", 244_153)));
    assert!(!same_recording(&t, &song("M83 - Midnight City (Henri PFR & MAKII Remix)", "Henri PFR", 243_815)));
    assert!(!same_recording(&t, &song("Midnight City", "Someone", 243_960)));
    assert!(!same_recording(&t, &song("M83 - Midnight City Slowed", "x", 243_960)));
    assert!(!same_recording(&song("Midnight City (Slowed)", "M83", 243_960), &song("Midnight City", "M83", 243_960)));
    assert!(!same_recording(&song("Sky", "Playboi Carti", 193_280), &song("Skyline", "Playboi Carti", 193_280)));
}

#[test]
fn a_songs_parts_cover_it_from_a_small_first_one() {
    for len in [1u64, 1000, 256 * 1024, 256 * 1024 + 1, 700_000, 3_100_000, 90_000_000] {
        let starts = part_starts(len);
        assert!(starts[0] == 0 && starts.len() as u64 <= 9.max(len / (1024 * 1024) + 2) && starts.is_sorted_by(|a, b| a < b) && *starts.last().unwrap() < len, "{len}: {starts:?}");
        assert!(starts.get(1).is_none_or(|s| *s == 256 * 1024));
    }
}

#[test]
fn a_refused_search_is_told_from_a_network_away() {
    let e = anyhow!("YouTube Music {BUSY}");
    assert!(!offline(&e) && !refused(&e));
}

#[test]
fn a_song_downloading_reads_in_order_as_its_parts_come_in() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("x.part");
    let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&part, vec![0u8; data.len()]).unwrap();
    let size = 3_000;
    let p = Arc::new(Partial { len: data.len() as u64, starts: vec![0, size, 2 * size, 3 * size], part: part.clone(), state: std::sync::Mutex::new((vec![0; 4], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
    let reader = 0;
    let mut g = Growing { reader, file: std::fs::File::open(&part).unwrap(), pos: 0, partial: p.clone() };
    // The last parts come in first, the first one last: reads wait for it.
    let (w, d) = (p.clone(), data.clone());
    let filler = std::thread::spawn(move || {
        let f = std::fs::OpenOptions::new().write(true).open(&w.part).unwrap();
        for i in [3u64, 1, 2, 0] {
            std::thread::sleep(Duration::from_millis(30));
            let (a, b) = ((i * size) as usize, (((i + 1) * size) as usize).min(d.len()));
            write_at(&f, &d[a..b], a as u64).unwrap();
            w.add(i, (b - a) as u64);
        }
        w.finish(Ok(()));
    });
    let mut got = vec![];
    g.read_to_end(&mut got).unwrap();
    filler.join().unwrap();
    assert_eq!(got, data);
    // Seeking back reads what's there.
    g.seek(SeekFrom::Start(9_990)).unwrap();
    let mut tail = vec![];
    g.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, data[9_990..]);
    // A download that fails ends the reads with its error.
    let p2 = Arc::new(Partial { len: 10, starts: vec![0], part: part.clone(), state: std::sync::Mutex::new((vec![0], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
    p2.finish(Err("cut".into()));
    assert!(p2.wait_past(0, reader).is_err());
    // Another song plays: a read still waiting ends at once.
    let p3 = Arc::new(Partial { len: 10, starts: vec![0], part: part.clone(), state: std::sync::Mutex::new((vec![0], None)), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
    PARTIALS.lock().insert(part.clone(), p3.clone());
    let waiting = std::thread::spawn(move || p3.wait_past(0, reader).is_err());
    std::thread::sleep(Duration::from_millis(50));
    let t = std::time::Instant::now();
    let_go();
    assert!(waiting.join().unwrap() && t.elapsed() < Duration::from_secs(1));
    PARTIALS.lock().remove(&part);
}

#[test]
fn timed_lyrics_become_lrc() {
    let lines = json!([
        {"lyricLine": "♪", "cueRange": {"startTimeMilliseconds": "0"}},
        {"lyricLine": "بتذكر آخر مرة", "cueRange": {"startTimeMilliseconds": "12470"}},
        {"lyricLine": "Yeah", "cueRange": {"startTimeMilliseconds": "61005"}}
    ]);
    let lrc = timed_lrc(&lines).unwrap();
    assert_eq!(lrc, "[00:00.00]\n[00:12.47]بتذكر آخر مرة\n[01:01.00]Yeah\n");
    let parsed = super::super::lyrics::parse_lrc(&lrc);
    assert_eq!(parsed.iter().map(|l| l.ms).collect::<Vec<_>>(), vec![0, 12_470, 61_000]);
    assert!(timed_lrc(&json!([])).is_none());
}

#[test]
fn the_aac_stream_is_picked() {
    let f = json!([
        {"itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "url": "u251", "contentLength": "10"},
        {"itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "url": "u140", "contentLength": "20"},
        {"itag": 18, "mimeType": "video/mp4", "url": "u18", "contentLength": "30"}
    ]);
    assert_eq!(pick_audio(&f), Some(("u140".into(), 20)));
}

#[test]
fn a_song_goes_into_the_accounts_own_playlists() {
    let edit = json!({"playlistEditEndpoint": {"playlistId": "PLa", "actions": [{"action": "ACTION_ADD_VIDEO"}]}});
    let list = |id: &str, title: &str, to: &Value| json!({"playlistAddToOptionRenderer": {"playlistId": id, "title": {"runs": [{"text": title}]}, "shortBylineText": {"simpleText": "12 songs"}, "addToPlaylistServiceEndpoint": to}});
    let v = json!({"contents": [{"addToPlaylistRenderer": {"playlists": [list("LM", "Liked Music", &json!({"likeEndpoint": {}})), list("PLa", "Road", &edit), list("PLb", "Rain", &edit)]}}]});
    assert_eq!(addable(&v).iter().map(|c| (c.uri.as_str(), c.title.as_str(), c.subtitle.as_str())).collect::<Vec<_>>(), [("ytmusic:playlist:PLa", "Road", "12 songs"), ("ytmusic:playlist:PLb", "Rain", "12 songs")]);
    assert!(added(&json!({"status": "STATUS_SUCCEEDED"})).unwrap());
    assert!(!added(&json!({"status": "STATUS_FAILED", "actions": [{"openPopupAction": {"popup": {"confirmDialogRenderer": {}}}}]})).unwrap(), "in there already");
    assert!(added(&json!({"status": "STATUS_FAILED"})).is_err() && added(&json!({})).is_err());
    assert!(same_list("ytmusic:playlist:VLPLa", "ytmusic:playlist:PLa") && !same_list("ytmusic:playlist:PLa", "ytmusic:playlist:PLb") && !same_list("", ""));
}
