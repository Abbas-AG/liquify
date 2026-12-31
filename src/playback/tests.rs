use super::saved::*;
use super::*;

#[test]
fn a_list_row_is_found_under_the_id_spotify_plays_it_as() {
    let t = |u: &str, playable: bool, linked: &[&str]| Track { uri: format!("spotify:track:{u}"), playable, linked: linked.iter().map(|l| format!("spotify:track:{l}")).collect(), ..Default::default() };
    let list = vec![t("a", true, &[]), t("banned", false, &[]), t("c", true, &["c2"])];
    assert_eq!(row_of(&list, "spotify:track:c2"), Some(2), "a relinked song is its row");
    assert_eq!(row_of(&list, "spotify:track:a"), Some(0));
    assert_eq!(row_of(&list, ""), None);
    assert!(is_banned(&list[1]) && !is_banned(&list[0]));
    let local = Track { path: "/m/x.flac".into(), playable: true, ..Default::default() };
    assert!(!is_banned(&local), "a local file isn't Spotify's to keep");
}

#[test]
fn a_song_is_known_by_either_of_its_names() {
    assert!(same_title("Bumble Bee", "Bumble Bee - Remix"));
    assert!(same_title("Don't Stop (feat. X)", "dont stop"));
    assert!(same_title("Señorita", "SEÑORITA"));
    // Two versions are two songs, and nothing is everything.
    assert!(!same_title("Dancin - Krono Remix", "Dancin - Live"));
    assert!(!same_title("Dancin", "Dancing Queen"));
    assert!(!same_title("", "") && !same_title("", "x") && !same_title("???", "!!!"));
}

#[test]
fn entity_mapping() {
    let item = json!({"uri": "spotify:track:t", "decorations": {
        "identity": {"name": "Song"},
        "visual_identity": {"cover": [{"url": "https://i.scdn.co/x"}]},
        "parent": {"entity": {"uri": "spotify:album:a", "decorations": {"identity": {"name": "Alb"}}}},
        "creators": [{"entity": {"uri": "spotify:artist:r", "decorations": {"identity": {"name": "R"}}}},
                     {"entity": {"decorations": {"identity": {"name": "S"}}}}],
        "playback": {"duration_ms": 1234}}});
    let (t, a, al, art, uri, alu, aru, d) = entity_fields(&item).unwrap();
    assert_eq!((t.as_str(), a.as_str(), al.as_str()), ("Song", "R, S", "Alb"));
    assert_eq!(art, Art::Url("https://i.scdn.co/x".into()));
    assert_eq!((uri.as_str(), alu.as_str(), aru.as_str(), d), ("spotify:track:t", "spotify:album:a", "spotify:artist:r", 1234));
    assert!(entity_fields(&json!(null)).is_none());
}

#[test]
fn interpolated_position() {
    let mut np = NowPlaying { duration_ms: 10_000, position_ms: 1000, playing: true, ..Default::default() };
    np.position_at = Instant::now() - std::time::Duration::from_millis(500);
    let p = np.position_now();
    assert!((1500..1600).contains(&p), "{p}");
    np.playing = false;
    assert_eq!(np.position_now(), 1000);
    np.playing = true;
    np.position_at = Instant::now() - std::time::Duration::from_secs(60);
    assert_eq!(np.position_now(), 10_000, "clamped to duration");
    assert_eq!(repeat_of(Some("track")), Repeat::One);
}

/// Songs following each other, in a sealed sound box: each is sought to its end, and the
/// next one must come in without a silence. LIQUIFY_TEST_FADE: the crossfade (s, 0: none).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn songs_follow_each_other() {
    use std::sync::atomic::Ordering::Relaxed;
    assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(true, Relaxed);
    if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
        youtube::pretend_matched(&std::fs::read(m).unwrap());
    }
    let fade = env("LIQUIFY_TEST_FADE", 0);
    p.set_crossfade((fade > 0).then(|| std::time::Duration::from_secs(fade)));
    let songs: Vec<Track> = q.list.iter().skip(env("LIQUIFY_TEST_SEED", 0) as usize).filter(|t| t.duration_ms < 400_000).take(5).cloned().collect();
    p.play_list(songs.clone(), 0, None).await.unwrap();
    let mut faults = 0;
    for w in songs.windows(2) {
        let until = |uri: String, over: u64, secs: u64| {
            let p = p.clone();
            async move {
                let at = Instant::now();
                while at.elapsed().as_secs() < secs {
                    if p.now().target == uri && p.now().playing && p.local.position() > over {
                        return true;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                false
            }
        };
        assert!(until(w[0].uri.clone(), 2_500, 25).await, "“{}” didn't play", w[0].title);
        p.seek(p.now().duration_ms.saturating_sub(fade * 1000 + 6_000)).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        output::QUIET.store(0, Relaxed);
        output::LONGEST.store(0, Relaxed);
        let on = until(w[1].uri.clone(), 1_500, 20).await;
        let (quiet, block) = (output::QUIET.load(Relaxed), output::LONGEST.load(Relaxed));
        println!("{} silence {quiet:>5} ms  callback {block:>4} ms  {} → {}", if on { "ok " } else { "NOT" }, w[0].title, w[1].title);
        faults += (!on || block > 100) as u32;
    }
    assert_eq!(faults, 0);
}

/// A restless listener, in a sealed sound box: anything pressed at any moment, and after each
/// burst what's shown is what plays. LIQUIFY_TEST_LIST, LIQUIFY_TEST_SEED, LIQUIFY_TEST_SECS.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn anything_pressed_at_any_moment() {
    use rand::{Rng, SeedableRng};
    use std::time::Duration;
    assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("liquify=info")).format_timestamp_millis().try_init();
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
    let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
        youtube::pretend_matched(&std::fs::read(m).unwrap());
    }
    let mut rng = rand::rngs::StdRng::seed_from_u64(env("LIQUIFY_TEST_SEED", 1));
    // A few songs over and over (they're soon all here: the races are what's looked for).
    let at = rng.random_range(0..q.list.len().saturating_sub(12).max(1));
    let songs: Vec<Track> = q.list.iter().skip(at).take(12).cloned().collect();
    let (began, mut bursts, mut bad) = (Instant::now(), 0, vec![]);
    p.play_list(songs.clone(), 0, None).await.unwrap();
    while began.elapsed().as_secs() < env("LIQUIFY_TEST_SECS", 50) {
        let mut done = vec![];
        for _ in 0..rng.random_range(1..7) {
            let dur = p.now().duration_ms.max(20_000);
            let what = rng.random_range(0..22);
            let r = match what {
                0..3 => { done.push("next".into()); p.next().await }
                3 | 4 => { done.push("prev".into()); p.prev().await }
                5 | 6 => { let to = rng.random_range(0..dur - 8_000); done.push(format!("seek {to}")); p.seek(to).await }
                7 | 8 => { done.push("toggle".into()); p.toggle().await }
                9 => { let i = rng.random_range(0..songs.len()); done.push(format!("song {i}")); p.play_index(songs.clone(), i, None).await }
                10 => { let on = rng.random(); done.push(format!("shuffle {on}")); p.set_shuffle(on).await }
                11 => { let s = rng.random_range(0..3u64) * 6; done.push(format!("crossfade {s}")); p.set_crossfade((s > 0).then(|| Duration::from_secs(s))); Ok(()) }
                12 => { done.push("near the end".into()); p.seek(dur - 9_000).await }
                13 => { let i = rng.random_range(0..songs.len()); done.push(format!("play next {i}")); p.play_next(songs[i].clone(), None); Ok(()) }
                14 => { done.push("repeat".into()); p.cycle_repeat().await }
                15 => { let i = rng.random_range(0..4); done.push(format!("jump {i}")); p.local_jump(i); Ok(()) }
                16 => { let i = rng.random_range(0..4); done.push(format!("remove {i}")); p.local_remove(i); Ok(()) }
                17 => { let (a, b) = (rng.random_range(0..4), rng.random_range(0..4)); done.push(format!("move {a} {b}")); p.local_move(a, b); Ok(()) }
                18 => { let on = rng.random(); done.push(format!("even loudness {on}")); p.set_even_loudness(on); Ok(()) }
                19 => { let d = if rng.random() { 10_000 } else { -10_000 }; done.push(format!("skip {d}")); p.seek_by(d).await }
                20 => { let i = rng.random_range(0..songs.len()); done.push(format!("queue {i}")); p.add_to_queue(songs[i].clone()).await }
                _ => { let d = if rng.random() { 1 } else { -1 }; done.push(format!("swipe {d}")); p.swipe(d).await }
            };
            if let Err(e) = r {
                done.push(format!("({e:#})"));
            }
            tokio::time::sleep(Duration::from_millis([0, 5, 40, 150, 400, 1200][rng.random_range(0..6)])).await;
        }
        bursts += 1;
        // Left alone it comes to rest: what's shown plays (or is paused), and gets on.
        let (at, mut state) = (Instant::now(), String::new());
        let fine = loop {
            let (n, e, pos) = (p.now(), p.local.state(), p.local.position());
            tokio::time::sleep(Duration::from_millis(400)).await;
            let (n2, pos2) = (p.now(), p.local.position());
            let same = p.inner.lock().queue.current().is_some_and(|t| t.target() == n.target && e.path.as_ref().is_some_and(|f| plays_from(t, f)));
            let moves = pos2 > pos + 150 && pos2 < pos + 1500;
            // (A seek while paused is where Play goes on: the engine hears of it then.)
            let told = n2.restored || n2.position_now().abs_diff(pos2) < 600;
            if n.target == n2.target && same && e.playing == n.playing && !n2.buffering && moves == n.playing && told {
                break true;
            }
            state = format!("shows {} playing {} buffering {} at {}; engine {:?} playing {} at {pos} then {pos2}; same {same} told {told}", n2.title, n2.playing, n2.buffering, n2.position_now(), e.path.and_then(|p| p.file_name().map(|f| f.to_owned())), e.playing);
            if at.elapsed().as_secs() > env("LIQUIFY_TEST_REST", 12) {
                break false;
            }
        };
        if !fine {
            println!("BAD after {done:?}: {state}");
            bad.push(done);
        }
        // (Paused: on again, so the next burst has something to disturb.)
        if !p.now().playing {
            let _ = p.play().await;
        }
    }
    println!("{bursts} bursts, {} bad", bad.len());
    while let Ok(n) = notices.try_recv() {
        if let Notice::Error(m) | Notice::Info(m) = n {
            println!("said: {m}");
        }
    }
    assert!(bad.is_empty());
}

/// Real songs over the real network, in a sealed sound box: how soon each is heard, and
/// that none goes back, stands still or is given up. LIQUIFY_TEST_LIST=<queue.json>,
/// LIQUIFY_TEST_KBPS (a slow network), LIQUIFY_TEST_COUNT, LIQUIFY_TEST_HOLD (s a song).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn songs_start_and_go_on() {
    assert!(std::fs::read_dir("/dev/snd").map_or(true, |mut d| d.next().is_none()), "only in the sealed sound box");
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("liquify=info")).format_timestamp_millis().try_init();
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let q: SavedQueue = serde_json::from_slice(&std::fs::read(std::env::var("LIQUIFY_TEST_LIST").unwrap()).unwrap()).unwrap();
    let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Ok(m) = std::env::var("LIQUIFY_TEST_MATCHES") {
        youtube::pretend_matched(&std::fs::read(m).unwrap());
    }
    let (count, hold) = (env("LIQUIFY_TEST_COUNT", 8) as usize, std::time::Duration::from_secs(env("LIQUIFY_TEST_HOLD", 4)));
    let mut waits = vec![];
    let mut faults = vec![];
    for k in 0..count {
        let i = (env("LIQUIFY_TEST_SEED", 0) as usize + k * 37) % q.list.len();
        let t = q.list[i].clone();
        output::LONGEST.store(0, std::sync::atomic::Ordering::Relaxed);
        let mut at = Instant::now();
        p.play_index(q.list.clone(), i, None).await.unwrap();
        // LIQUIFY_TEST_SEEK (ms), LIQUIFY_TEST_AFTER (ms): a seek there, that soon after.
        let seek = env("LIQUIFY_TEST_SEEK", 0);
        if seek > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(env("LIQUIFY_TEST_AFTER", 0))).await;
            at = Instant::now();
            p.seek(seek).await.unwrap();
        }
        let (mut heard, mut last, mut back, mut still, mut moved, mut traced) = (None, 0, 0, std::time::Duration::ZERO, Instant::now(), 0);
        while heard.is_none_or(|h: Instant| h.elapsed() < hold) && at.elapsed() < hold + std::time::Duration::from_secs(25) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let pos = p.local.position();
            if p.now().target != t.uri || (pos == 0 || pos < seek) && heard.is_none() {
                continue;
            }
            if heard.is_none() {
                (heard, moved) = (Some(Instant::now()), Instant::now());
            }
            if pos + 50 < last {
                back += 1;
            }
            if pos.abs_diff(last) > 20 {
                (last, moved) = (pos, Instant::now());
            }
            still = still.max(moved.elapsed());
            if std::env::var("LIQUIFY_TEST_TRACE").is_ok() && at.elapsed().as_secs() / 4 != traced {
                traced = at.elapsed().as_secs() / 4;
                println!("trace ms  {:>3} s: at {pos} ms, buffering {}", at.elapsed().as_secs(), p.now().buffering);
            }
        }
        let wait = heard.map(|h| h.duration_since(at).as_millis());
        let block = output::LONGEST.load(std::sync::atomic::Ordering::Relaxed);
        println!("{:>6} ms  back {back}  still {:>5} ms  callback {block:>5} ms  {}", wait.map_or("never".into(), |w| w.to_string()), still.as_millis(), t.title);
        if wait.is_none() {
            let n = p.now();
            println!("       {:?} playing {} buffering {} at {} ms, engine {:?}", n.source, n.playing, n.buffering, n.position_ms, p.local.state());
        }
        waits.push(wait.unwrap_or(99_999));
        if wait.is_none() || back > 0 || block > 100 {
            faults.push(t.title.clone());
        }
    }
    waits.sort();
    println!("{count} songs: median {} ms, slowest {} ms; {} with faults", waits[count / 2], waits[count - 1], faults.len());
    while let Ok(n) = notices.try_recv() {
        if let Notice::Error(m) | Notice::Info(m) = n {
            println!("said: {m}");
        }
    }
    assert!(faults.is_empty(), "{faults:?}");
}

/// Live bug (5.1 testing): a Spotify row was still starting when the
/// listener switched to a local song; Spotify's late start then stopped
/// the local song and took over.
/// A song ends and the next is a YouTube Music song not downloaded yet: it's shown
/// at once (the player's lock taken twice would freeze playback for good).
#[tokio::test]
async fn a_song_ending_before_the_next_youtube_song_is_in_does_not_lock_up() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib);
    let yt = |id: &str| Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
    {
        let mut g = p.inner.lock();
        g.queue.set(vec![yt("liquifytst1"), yt("liquifytst2")], 0);
        g.np.source = Source::Local;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (p2, rt) = (p.clone(), tokio::runtime::Handle::current());
    std::thread::spawn(move || {
        let _rt = rt.enter();
        p2.on_local(LocalEvent::Ended);
        let _ = tx.send(());
    });
    assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok(), "the player locked up");
    assert_eq!(p.now().title, "liquifytst2");
}

fn yt(id: &str) -> Track {
    Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, duration_ms: 200_000, ..Default::default() }
}

/// What the engine still says about the song before one that's on its way is past: its
/// end moved the queue on a second time.
#[tokio::test]
async fn the_end_of_the_song_before_does_not_skip_the_one_on_its_way() {
    let (p, _np, _notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.play_list(vec![yt("liquifytst1"), yt("liquifytst2"), yt("liquifytst3")], 1, None).await.unwrap();
    p.on_local(LocalEvent::Position(5000));
    p.on_local(LocalEvent::Ended);
    let np = p.now();
    assert_eq!((np.title.as_str(), np.playing, np.position_ms), ("liquifytst2", true, 0));
    // It starts: from then on its own end counts.
    p.on_local(LocalEvent::Started { path: youtube::audio_path("liquifytst2"), duration_ms: 1000, gapless: false });
    p.on_local(LocalEvent::Ended);
    assert_eq!(p.now().title, "liquifytst3");
}

/// A download cut off in the middle goes on from there, and isn't another play.
#[tokio::test]
async fn a_song_cut_off_goes_on_where_it_stopped() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib.clone());
    p.play_list(vec![yt("liquifytst1"), yt("liquifytst2")], 0, None).await.unwrap();
    let path = youtube::audio_path("liquifytst1");
    p.on_local(LocalEvent::Started { path: path.clone(), duration_ms: 200_000, gapless: false });
    p.on_local(LocalEvent::Playing(true));
    p.on_local(LocalEvent::Cut(61_000));
    let np = p.now();
    assert_eq!((np.title.as_str(), np.position_ms, np.playing, np.buffering), ("liquifytst1", 61_000, true, true));
    p.on_local(LocalEvent::Started { path, duration_ms: 200_000, gapless: false });
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(lib.lock().history_between(0, i64::MAX).unwrap().len(), 1);
}

#[test]
fn the_place_in_a_song_counts_when_its_newer_than_the_queue_and_of_its_song() {
    let dir = tempfile::tempdir().unwrap();
    let (queue, position) = (dir.path().join("q.json"), dir.path().join("p.json"));
    // (As 0.5.4 wrote it.)
    std::fs::write(&queue, r#"{"list":[],"current":"a","position_ms":1000,"shuffle":false,"repeat":0}"#).unwrap();
    let at = || read_queue(&queue, &position).unwrap().position_ms;
    assert_eq!(at(), 1000);
    let note = |song: &str, age: u64| {
        write_whole(position.clone(), &SavedPosition { current: song.into(), position_ms: 31_000 });
        let when = std::fs::metadata(&queue).unwrap().modified().unwrap() + std::time::Duration::from_secs(60) - std::time::Duration::from_secs(age);
        std::fs::File::options().write(true).open(&position).unwrap().set_modified(when).unwrap();
    };
    note("a", 0);
    assert_eq!(at(), 31_000);
    note("a", 90);
    assert_eq!(at(), 1000, "the queue was saved after it");
    note("b", 0);
    assert_eq!(at(), 1000, "another song's");
    std::fs::write(&position, "{").unwrap();
    assert_eq!(at(), 1000);
}

/// A song that can't play at all is skipped; when none can, it stops, and Play tries again.
#[tokio::test]
async fn songs_that_cannot_play_are_skipped_and_a_run_of_them_stops() {
    let (p, _np, _notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let list: Vec<Track> = (1..=9).map(|i| yt(&format!("liquifytst{i}"))).collect();
    p.play_list(list.clone(), 0, None).await.unwrap();
    for i in 0..4 {
        p.skip_unplayable(&list[i], "couldn't be played");
        assert_eq!(p.now().title, list[i + 1].title);
    }
    p.skip_unplayable(&list[4], "couldn't be played");
    let np = p.now();
    assert!(!np.playing && !np.buffering && np.restored && np.title == list[4].title);
    p.play().await.unwrap();
    assert!(p.now().playing && p.now().buffering);
}

/// Live bug (0.2.0, phone): a song YouTube Music's web player had to play ignored
/// swipes, so its cover flew off and nothing came.
#[tokio::test]
async fn a_swipe_moves_on_from_a_song_youtube_musics_web_player_plays() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib);
    let yt = |id: &str| Track { uri: format!("ytmusic:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
    let list = vec![yt("liquifytst1"), yt("liquifytst2"), yt("liquifytst3")];
    let at_the_second = |source| {
        let mut g = p.inner.lock();
        g.np.source = source;
        g.np.title = "liquifytst2".into();
        g.np.target = "ytmusic:track:liquifytst2".into();
        // (Well into the song: a swipe back still goes to the one before.)
        g.np.position_ms = 60_000;
        g.list = Some(ListPlay { tracks: list.clone(), context: None });
        g.stand_in = Some(StandIn { uri: g.np.target.clone(), title: g.np.title.clone(), seen: true, tracks: list.clone(), next: 2, context: None, own: false });
        g.back_to = None;
    };
    for (source, dir, to) in [(Source::YouTube, 1, "liquifytst3"), (Source::YouTube, -1, "liquifytst1"), (Source::Local, -1, "liquifytst1")] {
        at_the_second(source);
        let (prev, next) = p.neighbors();
        assert_eq!((prev.unwrap().title.as_str(), next.unwrap().title.as_str()), ("liquifytst1", "liquifytst3"), "the covers either side");
        p.swipe(dir).await.unwrap();
        assert_eq!(p.now().title, to);
    }
}

/// Everything from YouTube Music: a Spotify list is Liquify's own queue, shown as
/// Spotify's songs, without what can't play there, and grows as the list loads.
#[tokio::test]
async fn a_spotify_list_plays_from_liquifys_own_queue_when_everything_is_youtube_music() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib);
    let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), artists: vec![("A".into(), "artistid".into())], album_uri: "spotify:album:x".into(), ..Default::default() };
    let episode = Track { uri: "spotify:episode:e".into(), title: "e".into(), playable: true, ..Default::default() };
    p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(!p.own(&song("t1")), "Spotify's own player otherwise");
    p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(!p.own(&episode));
    p.inner.lock().queue.shuffle = false;
    // (Songs Spotify keeps from this country too: `playable` is false here.)
    p.play_list(vec![episode.clone(), song("liquifytst1"), song("liquifytst2")], 2, Some("spotify:playlist:p".into())).await.unwrap();
    let np = p.now();
    assert_eq!((np.source, np.target.as_str(), np.artist_uri.as_str()), (Source::Local, "spotify:track:liquifytst2", "spotify:artist:artistid"));
    assert_eq!(p.inner.lock().queue.list().len(), 2, "the episode stays out");
    p.list_grew("spotify:playlist:other", 3, &[song("x")]);
    p.list_grew("spotify:playlist:p", 2, &[song("x")]);
    assert_eq!(p.inner.lock().queue.list().len(), 2, "another list, or rows already in");
    p.list_grew("spotify:playlist:p", 3, &[song("liquifytst3"), episode]);
    p.list_grew("spotify:playlist:p", 5, &[song("liquifytst4")]);
    let up: Vec<String> = p.local_upcoming_marked(9).into_iter().map(|t| t.0.title).collect();
    assert_eq!(up, ["liquifytst3", "liquifytst4"]);
}

/// The Downloads page plays the files, also when Spotify's songs play on Spotify.
#[tokio::test]
async fn downloads_play_from_their_files_whoever_plays_spotify() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib);
    p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
    let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), ..Default::default() };
    let (a, b) = (song("liquifydl1"), song("liquifydl2"));
    youtube::pretend_downloaded(&a);
    assert!(!p.from_downloads(&[a.clone(), b.clone()], None), "one of them isn't here");
    youtube::pretend_downloaded(&b);
    assert!(!p.from_downloads(&[a.clone()], Some("spotify:album:x")), "an album plays as set");
    // (`playable` is false here: a song Spotify keeps from this country.)
    p.play_index(vec![a, b], 1, None).await.unwrap();
    let np = p.now();
    assert_eq!((np.source, np.target.as_str()), (Source::Local, "spotify:track:liquifydl2"));
    assert_eq!(p.inner.lock().queue.list().len(), 2);
}

/// Deep in a long list (Liked Songs), nothing came after the song playing at the next start.
#[tokio::test]
async fn a_long_list_is_saved_around_the_song_playing() {
    let lib = Arc::new(Mutex::new(Library::open_in_memory().unwrap()));
    let (p, _np, _notices) = Player::new(lib);
    let list: Vec<Track> = (0..1200).map(|i| Track { title: format!("t{i}"), path: format!("/nowhere/{i}.flac"), ..Default::default() }).collect();
    p.inner.lock().queue.shuffle = false;
    for (at, first, after) in [(0, 0, 499), (700, 601, 400), (1199, 700, 0)] {
        {
            let mut g = p.inner.lock();
            g.np.source = Source::Local;
            g.queue.set(list.clone(), at);
        }
        let q = p.queue_snapshot().unwrap();
        assert_eq!((q.list[q.at].title.as_str(), q.list[0].title.as_str()), (format!("t{at}").as_str(), format!("t{first}").as_str()));
        assert_eq!((q.list.len(), q.list.len() - q.at - 1), (500, after));
    }
}

#[tokio::test]
async fn a_song_spotify_names_another_way_is_the_one_asked_for() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let ask = || {
        let mut g = p.inner.lock();
        g.np = NowPlaying { source: Source::Spotify, target: "spotify:track:new".into(), title: "夜に駆ける".into(), playing: true, ..g.np.clone() };
        g.reported_title = "Old Song".into();
        g.asked = vec!["夜に駆ける".into()];
        g.pending_start = Some(("夜に駆ける".into(), Instant::now() + std::time::Duration::from_secs(8)));
        g.start_watch = Some((1, "夜に駆ける".into(), None));
    };
    let report = |title: &str| json!({"type": "playback_state", "status": "playing", "item": {"uri": "", "decorations": {"identity": {"name": title}}}, "position_ms": 900, "duration_ms": 200000});
    ask();
    // Still the song before: held back, and not taken for the new one.
    p.on_engine_json(&report("Old Song"));
    assert_eq!(p.now().title, "夜に駆ける");
    assert!(!p.adopt_renamed());
    p.on_engine_json(&report("Racing into the Night"));
    assert_eq!(p.now().title, "夜に駆ける");
    assert!(p.adopt_renamed());
    assert_eq!((p.now().title.as_str(), p.now().target.as_str(), p.now().playing), ("Racing into the Night", "spotify:track:new", true));
    assert!(p.inner.lock().start_watch.as_ref().is_some_and(|w| w.2.is_some()));
}

/// Live bug (0.7.0, phone): after a song only Spotify had, Spotify's own picks played on
/// and the list was gone; it was shuffled anew when it did come back.
#[tokio::test]
async fn the_queue_goes_on_after_a_song_lent_to_spotify() {
    let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.engine.pretend_webplayer();
    let song = |id: &str| Track { uri: format!("spotify:track:{id}"), id: id.into(), title: id.into(), playable: true, ..Default::default() };
    let list: Vec<Track> = ["liquifytst1", "liquifytst2", "liquifytst3"].map(song).into();
    let lend = || {
        let mut g = p.inner.lock();
        g.queue.shuffle = false;
        g.queue.set(list.clone(), 1);
        g.queue.repeat = Repeat::All;
        show_own(&mut g, &list[1], 0);
        g.stand_in = Some(StandIn { uri: list[1].uri.clone(), title: list[1].title.clone(), seen: false, tracks: vec![], next: 0, context: None, own: true });
        g.web_list = vec![list[1].clone()];
        g.np.source = Source::Spotify;
        (g.superseded, g.pending_start) = (None, None);
    };
    let report = |status: &str, uri: &str, title: &str, at: u64| {
        p.on_engine_json(&json!({"type": "playback_state", "status": status, "options": {"shuffle": true, "repeat": "off"}, "position": {"position_ms": at},
            "item": {"uri": uri, "decorations": {"identity": {"name": title}, "playback": {"duration_ms": 200_000}}}}));
    };
    let names = |(a, b): (Option<Track>, Option<Track>)| [a, b].map(|t| t.map(|t| t.title).unwrap_or_default());
    // Under the name its player gives it, it's still the queue's song, in the queue's modes.
    lend();
    report("playing", "spotify:track:liquifytst2", "Another name", 1_000);
    let np = p.now();
    assert_eq!((np.title.as_str(), np.source, np.own_queue, np.shuffle, np.repeat), ("liquifytst2", Source::Spotify, true, false, Repeat::All));
    assert_eq!(names(p.neighbors()), ["liquifytst1", "liquifytst3"]);
    assert_eq!(p.queue_snapshot().map(|q| (q.current, q.at)), Some(("spotify:track:liquifytst2".into(), 1)));
    // Over (paused at its end, or on to a pick of Spotify's): the queue's next song.
    report("paused", "spotify:track:liquifytst2", "Another name", 199_900);
    assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
    lend();
    report("playing", "spotify:track:liquifytst2", "Another name", 1_000);
    report("playing", "", "Spotify's pick", 500);
    assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
    // Next, Previous, and a song further down.
    lend();
    p.next().await.unwrap();
    assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
    lend();
    p.swipe(-1).await.unwrap();
    assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst1", Source::Local));
    lend();
    p.local_jump(0);
    assert_eq!((p.now().title.as_str(), p.now().source), ("liquifytst3", Source::Local));
    assert!(p.inner.lock().stand_in.is_none());
    while notices.try_recv().is_ok() {}
}

/// A Spotify list's songs that Spotify keeps from this country play from elsewhere, so they
/// are in its queue and either side of a swipe; a song picked in the queue keeps the list.
#[tokio::test]
async fn a_spotify_lists_queue_has_every_song_that_will_play() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
    let song = |id: &str, playable| Track { uri: format!("spotify:track:{id}"), title: id.into(), playable, ..Default::default() };
    let list = vec![song("a", true), song("b", false), song("c", true), song("d", true)];
    {
        let mut g = p.inner.lock();
        (g.np.source, g.np.target) = (Source::Spotify, "spotify:track:a".into());
        g.list = Some(ListPlay { tracks: list, context: Some("spotify:playlist:p".into()) });
    }
    let names = |l: Vec<Track>| l.into_iter().map(|t| t.title).collect::<Vec<_>>().join(" ");
    assert_eq!(names(p.list_upcoming(9)), "b c d");
    assert_eq!(p.neighbors().1.unwrap().title, "b");
    let _ = p.list_jump(1).await;
    assert_eq!((p.now().title.as_str(), names(p.list_upcoming(9)).as_str()), ("c", "d"));
    p.inner.lock().np.shuffle = true;
    assert!(p.list_upcoming(9).is_empty() && p.neighbors().1.is_none(), "Spotify's own shuffled order isn't known");
}

/// Shuffled, or with a song queued on Spotify, what's shown next is what Spotify plays next.
#[tokio::test]
async fn spotifys_own_order_is_what_shows_next() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
    let song = |id: &str| Track { uri: format!("spotify:track:{id}"), title: id.into(), playable: true, ..Default::default() };
    {
        let mut g = p.inner.lock();
        (g.np.source, g.np.target, g.np.shuffle) = (Source::Spotify, "spotify:track:a".into(), true);
        g.list = Some(ListPlay { tracks: ["a", "b", "c", "d"].map(song).to_vec(), context: Some("spotify:playlist:p".into()) });
    }
    let row = |id: &str| json!({"uri": format!("spotify:track:{id}"), "uid": id, "title": format!("page {id}"), "ms": 1000, "artists": [], "album": null, "image": null});
    let order = |now: &str, next: &[&str]| json!({"type": "upnext", "now": format!("spotify:track:{now}"), "prev": null, "next": next.iter().map(|i| row(i)).collect::<Vec<_>>()});
    let names = |l: Vec<Track>| l.into_iter().map(|t| t.title).collect::<Vec<_>>().join(" ");
    p.on_engine_json(&order("a", &["d", "x", "b"]));
    assert_eq!(names(p.list_upcoming(9)), "d page x b", "the list's own rows where they are ones");
    let _ = p.next().await;
    assert_eq!(p.now().title, "d");
    assert!(p.list_upcoming(9).is_empty(), "what came after a isn't what comes after d");
    p.on_engine_json(&order("d", &["x", "b"]));
    let _ = p.list_jump(1).await;
    assert_eq!(p.now().title, "b");
}

/// A song picked in a Spotify list is a play once its player says it plays: it never got
/// into the history (it was shown already, so its first report changed nothing).
#[tokio::test]
async fn a_song_picked_on_spotify_counts_as_played() {
    let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let t = Track { uri: "spotify:track:a".into(), title: "A".into(), playable: true, ..Default::default() };
    p.inner.lock().np.source = Source::Spotify;
    p.show_now(&t, PENDING_START);
    let mut plays = |status: &str| {
        p.on_engine_json(&json!({"type": "playback_state", "status": status, "item": {"uri": "spotify:track:a", "decorations": {"identity": {"name": "A"}}}}));
        std::iter::from_fn(|| notices.try_recv().ok()).filter(|n| matches!(n, Notice::TrackStarted(_))).count()
    };
    assert_eq!((plays("paused"), plays("playing"), plays("paused"), plays("playing")), (0, 1, 0, 0));
}

#[test]
fn late_spotify_start_does_not_take_over_local_music() {
    let fresh = Some(Superseded { at: Instant::now(), repaused: false });
    assert_eq!(classify_spotify_start(Source::Local, fresh), SpotifyStart::PauseLate);
    let repaused = Some(Superseded { at: Instant::now(), repaused: true });
    assert_eq!(classify_spotify_start(Source::Local, repaused), SpotifyStart::IgnoreLate);
    // Long after the switch, or with no switch at all, a Spotify start is
    // a real one (Spotify Connect, media keys) and wins as before.
    let old = Some(Superseded { at: Instant::now() - SUPERSEDE_WINDOW - std::time::Duration::from_secs(1), repaused: false });
    assert_eq!(classify_spotify_start(Source::Local, old), SpotifyStart::TakeOver);
    assert_eq!(classify_spotify_start(Source::Local, None), SpotifyStart::TakeOver);
    assert_eq!(classify_spotify_start(Source::None, None), SpotifyStart::TakeOver);
    assert_eq!(classify_spotify_start(Source::Spotify, fresh), SpotifyStart::Follow);
}

/// Shuffle's choices are those that work for the list, plain shuffle first.
#[tokio::test]
async fn shuffle_offers_only_what_works_for_the_list() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let at = |uri: &str| Track { uri: uri.into(), ..Default::default() };
    let (spotify, youtube, file) = (at("spotify:track:a"), at("ytmusic:track:b"), Track { path: "/m/a.flac".into(), ..Default::default() });
    p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
    let all = [Mix::List, Mix::Spotify, Mix::YouTube, Mix::Both];
    assert_eq!(p.mixes(&[spotify.clone(), youtube.clone()], true, false), all);
    assert_eq!(p.mixes(&[spotify.clone()], false, false), [Mix::List, Mix::YouTube], "signed out of Spotify");
    assert_eq!(p.mixes(&[youtube.clone()], true, true), [Mix::List, Mix::YouTube], "nothing of Spotify's to go by");
    assert_eq!(p.mixes(&[file], true, true), [Mix::List, Mix::Library]);
    assert_eq!(p.mixes(&[], true, true), [Mix::List]);
    // Spotify's own player: its Smart Shuffle, with Premium.
    p.youtube_all.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(p.mixes(&[spotify.clone()], true, true), [Mix::List, Mix::Spotify]);
    assert_eq!(p.mixes(&[spotify], true, false), [Mix::List]);
    for m in all {
        assert_eq!(Mix::parse(m.id()), m);
    }
}

#[test]
fn suggested_songs_are_new_to_the_list() {
    let song = |uri: &str, title: &str| Track { uri: uri.into(), title: title.into(), artists: vec![("A".into(), String::new())], playable: true, ..Default::default() };
    let list = [song("spotify:track:1", "One"), song("spotify:track:2", "Two")];
    let found = vec![song("ytmusic:track:x", "One (Remastered 2011)"), song("ytmusic:track:y", "Three"), song("spotify:track:3", "Three"), song("ytmusic:track:z", "Four"), song("ytmusic:track:w", "Five")];
    let names: Vec<String> = order::new_songs(found, &list, 2).into_iter().map(|t| t.uri).collect();
    assert_eq!(names, ["ytmusic:track:y", "ytmusic:track:z"], "none it has under another ID, none twice, no more than asked");
}

/// The radio after a list isn't part of it: not after a restart either.
#[tokio::test]
async fn the_radio_stays_apart_from_the_list_when_saved() {
    let song = |id: &str| Track { uri: format!("ytmusic:track:{id}"), title: id.into(), ..Default::default() };
    for (shuffle, steps) in [(false, 0), (false, 3), (true, 1), (true, 4)] {
        let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
        let mut g = p.inner.lock();
        g.np.source = Source::Local;
        g.queue.shuffle = false;
        g.queue.set(["a", "b", "c"].map(song).into(), 0);
        g.queue.go_on_with(["r1", "r2"].map(song).into());
        g.queue.set_shuffle(shuffle);
        g.queue.add_next(song("mine"));
        (0..steps).for_each(|_| drop(g.queue.next(false).cloned()));
        let (now, up): (_, Vec<_>) = (g.queue.current().cloned(), g.queue.upcoming(9).into_iter().cloned().collect());
        drop(g);
        let q = p.queue_snapshot().unwrap();
        let mut again = queue::Queue::default();
        again.set(q.list.clone(), q.at);
        again.set_radio(q.list.len() - q.own.unwrap());
        again.set_shuffle(q.shuffle);
        if let Some((order, pos)) = q.order {
            again.set_shuffled(order, pos);
        }
        assert_eq!((again.current().cloned(), again.upcoming(9).into_iter().cloned().collect()), (now, up), "shuffle {shuffle}, {steps} on");
        assert_eq!(again.radio().iter().filter(|t| t.title.starts_with('r')).count(), 2);
        assert!(again.list().iter().all(|t| !t.title.starts_with('r')), "shuffle {shuffle}, {steps} on");
    }
}

/// Next at the end of a list, before its radio is there: the busy ring, no play symbol. And
/// when none comes (no network here), that ends.
#[tokio::test]
async fn the_ring_shows_while_the_radio_is_awaited() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let t = Track { uri: "ytmusic:track:liquifytst9".into(), title: "last".into(), ..Default::default() };
    {
        let mut g = p.inner.lock();
        g.queue.shuffle = false;
        g.queue.set(vec![t.clone()], 0);
        show_own(&mut g, &t, 200_000);
        g.np.playing = true;
    }
    p.next().await.unwrap();
    assert!(p.now().buffering);
    p.on_local(LocalEvent::Playing(false));
    assert!(p.now().buffering, "the song that stops doesn't end the wait");
    p.no_radio();
    assert!(!p.now().buffering && !p.now().playing);
}

/// What Spotify's player says besides "it plays" doesn't undo what's shown: a note, or its
/// song on another of the account's devices.
#[tokio::test]
async fn a_note_or_another_devices_song_leaves_what_plays_alone() {
    let (p, ..) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    let song = Track { uri: "spotify:track:a".into(), title: "A".into(), playable: true, ..Default::default() };
    p.inner.lock().np.source = Source::Spotify;
    p.show_now(&song, PENDING_START);
    p.on_engine_json(&json!({"type": "notice", "message": "Shuffled instead."}));
    assert!(p.now().playing && p.inner.lock().pending_start.is_some(), "a start on its way goes on");
    {
        let mut g = p.inner.lock();
        (g.np.source, g.pending_start) = (Source::Local, None);
    }
    let theirs = |remote: bool| json!({"type": "playback_state", "status": "playing", "remote": remote, "item": {"uri": "spotify:track:b", "decorations": {"identity": {"name": "B"}}}});
    p.on_engine_json(&theirs(true));
    assert_eq!((p.now().source, p.now().title.as_str()), (Source::Local, "A"));
    p.on_engine_json(&theirs(false));
    assert_eq!(p.now().source, Source::Spotify, "started here, it's what plays");
}

/// Next on a list's last song while it's still looked for: when YouTube Music turns out not to
/// have it, no other player is tried for it, and Play asks for it again.
#[tokio::test]
async fn a_last_song_skipped_before_it_came_does_not_start_anymore() {
    let (p, _np, mut notices) = Player::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())));
    p.youtube_all.store(true, std::sync::atomic::Ordering::Relaxed);
    let t = Track { uri: "spotify:track:liquifytst8".into(), title: "last".into(), playable: true, ..Default::default() };
    youtube::pretend_not_there(&t.uri);
    p.play_list(vec![t], 0, None).await.unwrap();
    p.next().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    while let Ok(n) = notices.try_recv() {
        assert!(!matches!(n, Notice::Error(_) | Notice::Info(_)), "nothing's said of a song that was skipped");
    }
    assert!(!p.now().playing && !p.now().buffering);
    p.play().await.unwrap();
    assert!(p.now().playing, "and Play still plays it");
}
