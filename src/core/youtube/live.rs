use super::*;
use std::time::Instant;

/// A Spotify song downloaded through its match plays from its download once the cache is
/// gone. Also needs `XDG_DATA_HOME=<scratch>` (it writes the downloads list).
#[tokio::test]
#[ignore]
async fn download_outlives_the_cache() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    let song = Track { uri: "spotify:track:liquifydltest".into(), title: "Blinding Lights".into(), artists: vec![("The Weeknd".into(), String::new())], duration_ms: 200_040, ..Default::default() };
    yt.download_song(&song).await.unwrap();
    assert!(is_downloaded(&song.uri) && downloads().last().is_some_and(|t| t.uri == song.uri));
    let id = id_of(&song).unwrap();
    assert!(audio_path(&id).starts_with(kept_dir()), "{}", audio_path(&id).display());
    std::fs::remove_dir_all(dir()).unwrap(); // the cache and its matches, gone
    MATCHES.lock().clear();
    assert_eq!(yt.match_song(&song).await.unwrap().as_deref(), Some(id.as_str()));
    let path = yt.audio_file(&id).await.unwrap();
    println!("plays from {} ({} KB)", path.display(), path.metadata().unwrap().len() / 1024);
    assert!(path.starts_with(kept_dir()));
    remove_download(&song.uri);
    assert!(!is_downloaded(&song.uri) && !kept_dir().join(format!("{id}.m4a")).exists());
}

/// A SoundCloud song downloads, becomes an MP3 of its whole length, and stands in for a
/// Spotify song. Also needs `XDG_DATA_HOME=<scratch>`, `XDG_CACHE_HOME=<scratch>`.
#[tokio::test]
#[ignore = "network"]
async fn a_soundcloud_song_downloads() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    let song = soundcloud::search(&yt.0.http, "phonk").await.unwrap().tracks.into_iter().find(|t| t.playable && !soundcloud::is_protected(&t.id) && t.duration_ms > 60_000).unwrap();
    yt.download_song(&song).await.unwrap();
    assert!(is_downloaded(&song.uri));
    let kept = audio_path(&id_of(&song).unwrap());
    assert!(kept.starts_with(kept_dir()));
    let out = kept_dir().join("test.mp3");
    super::super::mp3::export(&kept, &out, &song, None).unwrap();
    let ms = lofty::file::AudioFile::properties(&lofty::read_from_path(&out).unwrap()).duration().as_millis() as u64;
    println!("“{}” {} ms, its MP3 {ms} ms", song.title, song.duration_ms);
    assert!(ms.abs_diff(song.duration_ms) < 1500);
    remove_download(&song.uri);
    assert!(!is_downloaded(&song.uri) && !kept.exists());
    let away = Track { uri: "spotify:track:liquifystandin".into(), title: "Midnight City".into(), artists: vec![("M83".into(), String::new())], duration_ms: 243_960, ..Default::default() };
    remember_match(&away.uri, "sc.19087066");
    assert_eq!(yt.stand_in(&away).await.unwrap().unwrap().uri, "soundcloud:track:sc.19087066");
}

#[tokio::test]
#[ignore]
async fn catalogue_and_audio() {
    crate::install_crypto_provider();
    let yt = YouTube::new();
    let t = Instant::now();
    let r = yt.search("the weeknd").await.unwrap();
    println!("search {:?}: {} songs, {} artists, {} albums, {} playlists", t.elapsed(), r.tracks.len(), r.artists.len(), r.albums.len(), r.playlists.len());
    assert!(r.tracks.len() >= 5 && !r.artists.is_empty() && !r.albums.is_empty());
    assert!(r.tracks.iter().all(|t| video_id(&t.uri).is_some() && !t.title.is_empty()));
    let t = Instant::now();
    let (h, rows) = yt.album(&r.albums[0].uri).await.unwrap();
    println!("album {:?}: {} “{}” {} rows, {}", t.elapsed(), h.kind, h.title, rows.len(), h.meta);
    assert!(rows.len() >= 3 && rows.iter().all(|t| t.duration_ms > 0 && !t.artists.is_empty()));
    let t = Instant::now();
    let (h, top, cards) = yt.artist(&r.artists[0].uri).await.unwrap();
    println!("artist {:?}: “{}” {} songs, {} albums, {}", t.elapsed(), h.title, top.len(), cards.len(), h.meta);
    assert!(top.len() >= 5 && !cards.is_empty());
    if let Some(p) = r.playlists.first() {
        let t = Instant::now();
        let (h, rows) = yt.playlist(&p.uri).await.unwrap();
        println!("playlist {:?}: “{}” {} rows", t.elapsed(), h.title, rows.len());
        assert!(!rows.is_empty());
    }
    let t = Instant::now();
    let radio = yt.radio(video_id(&r.tracks[0].uri).unwrap()).await.unwrap();
    println!("radio {:?}: {} songs", t.elapsed(), radio.len());
    assert!(radio.len() >= 10);
    let t = Instant::now();
    let home = yt.home(Some(r.tracks[0].clone())).await.unwrap();
    println!("home {:?}: {:?}", t.elapsed(), home.iter().map(|s| (s.0.as_str(), s.1.as_str(), s.2.len() + s.3.len())).collect::<Vec<_>>());
    assert!(home.len() >= 2);
    let want = Track { title: "Blinding Lights".into(), artists: vec![("The Weeknd".into(), String::new())], duration_ms: 200_040, ..Default::default() };
    let t = Instant::now();
    let found = yt.find_song(&want).await.unwrap();
    println!("find_song {:?}: {:?}", t.elapsed(), found.as_ref().map(|f| (&f.title, f.duration_ms)));
    assert!(found.is_some());
    let id = video_id(&r.tracks[0].uri).unwrap().to_string();
    let _ = std::fs::remove_file(audio_path(&id));
    let t = Instant::now();
    let path = yt.audio_file(&id).await.unwrap();
    println!("audio {:?}: {} KB", t.elapsed(), path.metadata().unwrap().len() / 1024);
    let f = std::fs::File::open(&path).unwrap();
    let len = f.metadata().unwrap().len();
    let dec = rodio::Decoder::builder().with_data(std::io::BufReader::new(f)).with_byte_len(len).with_seekable(true).with_hint("m4a").build().unwrap();
    use rodio::Source;
    let secs = dec.total_duration().map(|d| d.as_secs()).unwrap_or(0);
    println!("decodes: {} Hz, {} ch, {} s", dec.sample_rate(), dec.channels(), secs);
    let samples = dec.take(44_100).count();
    assert_eq!(samples, 44_100, "audio decodes");
    // A second ask is the cache's.
    let t = Instant::now();
    yt.audio_file(&id).await.unwrap();
    assert!(t.elapsed() < Duration::from_millis(50));
    // An address found ahead that googlevideo refuses (another network): asked again.
    let id2 = video_id(&r.tracks[1].uri).unwrap().to_string();
    let _ = std::fs::remove_file(audio_path(&id2));
    let (url, len) = yt.audio_url_now(&id2).await.unwrap();
    let spoiled = url.replace("expire=", "expire=1");
    yt.0.urls.lock().insert(id2.clone(), (Instant::now(), spoiled, len, vec![]));
    let t = Instant::now();
    let p = yt.audio_file(&id2).await.unwrap();
    println!("refused address, asked again: {:?}, {} KB", t.elapsed(), p.metadata().unwrap().len() / 1024);
}
