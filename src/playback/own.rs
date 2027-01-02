//! Songs Liquify's own engine plays (files, YouTube Music, SoundCloud): loading them, the next
//! one, the radio after the last one, and what the engine reports back.

use super::*;

/// How long a song waits for the network to come back.
const OFFLINE_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// A song that takes longer than this to come: the listener hears why it's quiet.
const SLOW: std::time::Duration = std::time::Duration::from_secs(8);

/// A YouTube Music download that wouldn't decode: dropped from the cache so it's fetched
/// again (true), once per song and run.
pub(super) fn inner_retry(t: &Track) -> bool {
    static TRIED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let Some(id) = youtube::id_of(t) else { return false };
    let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
    if tried.contains(&id) {
        return false;
    }
    let _ = std::fs::remove_file(youtube::audio_path(&id));
    tried.push(id);
    true
}

/// The file `t` plays from on Liquify's own engine.
pub(super) fn media_path(t: &Track) -> PathBuf {
    if t.is_local() { PathBuf::from(&t.path) } else if radio::is_radio(&t.uri) { radio::path_of(&t.uri) } else { youtube::id_of(t).map(|id| youtube::audio_path(&id)).unwrap_or_default() }
}

/// `path` is `t`'s file: a YouTube Music song's by its video, wherever it is (a download made
/// or removed meanwhile moves it, and the song playing was taken for another one).
pub(super) fn plays_from(t: &Track, path: &Path) -> bool {
    media_path(t) == path || (!t.is_local() && youtube::is_audio_file(path) && youtube::id_of(t).is_some_and(|id| youtube::song_in(path) == Some(&id)))
}

impl Player {
    /// Whether `t` plays on Liquify's own engine and queue: local files, YouTube Music's
    /// songs (their audio is downloaded first, see core/youtube/), and Spotify's when
    /// everything plays from YouTube Music.
    pub(crate) fn own(&self, t: &Track) -> bool {
        t.is_local() || radio::is_radio(&t.uri) || youtube::is_streamed(&t.uri) || (self.youtube_all() && is_spotify_song(&t.uri))
    }

    /// A song Spotify keeps from this country that plays all the same: from YouTube Music,
    /// as everything does.
    pub fn plays_elsewhere(&self, t: &Track) -> bool {
        is_banned(t) && self.own(t)
    }

    /// Downloads played as such (the Downloads page, no album or playlist around them) play
    /// from their files, with or without a connection, whoever plays Spotify's songs otherwise.
    pub(super) fn from_downloads(&self, tracks: &[Track], context: Option<&str>) -> bool {
        context.is_none_or(str::is_empty) && youtube::all_downloaded(tracks)
    }

    /// Starts `t`, the queue's current song, on Liquify's own engine. A song from YouTube
    /// Music not in the cache shows at once and starts once its audio is downloaded; when
    /// YouTube Music won't hand out its audio, its own web player plays it (see ytmusic.rs).
    pub(super) fn load_own(&self, t: &Track) {
        self.load_own_from(t, 0)
    }

    /// [`Player::load_own`] from `from` ms in: the same song going on.
    ///
    /// Whatever goes wrong, the music goes on when it can: without a network the next song
    /// on this device plays, or this one waits for the network; a video that's gone is
    /// looked for again; a song that won't play at all is skipped.
    pub(super) fn load_own_from(&self, t: &Track, from: u64) {
        self.take_back();
        let turn = self.next_turn();
        let ending = {
            let mut g = self.inner.lock();
            g.loading = true;
            g.resuming = from > 0;
            self.level.set_albums(g.queue.albums());
            g.queue.ending().cloned()
        };
        // (Asked now, not once the song plays: a quick Next finds its song.)
        if let Some(last) = ending {
            self.radio_after(last, false);
        }
        if t.is_local() {
            return self.local.load(PathBuf::from(&t.path), from, true);
        }
        if radio::is_radio(&t.uri) {
            self.inner.lock().cuts = (0, 0);
            return self.tune(t, turn);
        }
        let path = media_path(t);
        if path.exists() {
            youtube::touch(&path);
            return self.local.load(path, from, true);
        }
        // (The song before stops now: it used to play on, and one that ended meanwhile
        // moved the queue on a second time.)
        self.local.hold();
        self.show_now(t, PENDING_WAKE);
        if from > 0 {
            self.inner.lock().np.position_ms = from;
            self.publish();
        }
        // Skipping quickly: only the song stopped at is downloaded.
        let quick = self.inner.lock().last_load.replace(Instant::now()).is_some_and(|a| a.elapsed() < std::time::Duration::from_millis(400));
        let (me, t) = (self.clone(), t.clone());
        tokio::spawn(async move {
            if quick {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                if !me.wanted(turn, &t) {
                    return;
                }
            }
            let at = Instant::now();
            let (mut tries, mut again) = (0u32, 0);
            loop {
                let r = {
                    let mut song = std::pin::pin!(me.youtube.song_audio(&t, Some(from)));
                    let soon = tokio::time::timeout(SLOW, &mut song).await;
                    // (A network that's there and doesn't answer: a minute until it's given up.)
                    if soon.is_err() && tries == 0 && me.wanted(turn, &t) && !me.passed_by() && me.now().playing {
                        me.notice(Notice::Info(format!("The connection is slow: “{}” plays as soon as it's here", t.title)));
                    }
                    if let Ok(r) = soon { r } else { song.await }
                };
                // Still the song wanted.
                if !me.wanted(turn, &t) || me.passed_by() {
                    return;
                }
                let e = match r {
                    Ok(Some(p)) => {
                        log::info!("“{}” ready to start in {} ms", t.title, at.elapsed().as_millis());
                        // (And still wanted playing: a pause meanwhile holds.)
                        let playing = me.inner.lock().np.playing;
                        return me.local.load(p, from, playing);
                    }
                    Ok(None) => return me.not_on_youtube(t, turn).await,
                    Err(e) => e,
                };
                if youtube::overtaken(&e) && again < 5 {
                    // (Left a moment ago, wanted again by now.)
                    again += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
                if youtube::offline(&e) {
                    tries += 1;
                    log::info!("YouTube Music audio for “{}”: {e:#} (try {tries})", t.title);
                    // On to the next song on this device, when there is one.
                    if tries >= 2 && from == 0 {
                        let next = {
                            let mut g = me.inner.lock();
                            let i = g.queue.upcoming(500).into_iter().position(|x| media_path(x).exists());
                            i.and_then(|i| g.queue.jump(i).cloned())
                        };
                        if let Some(n) = next {
                            me.notice(Notice::Info(format!("You're offline: “{}” isn't on this device yet, so “{}” plays", t.title, n.title)));
                            me.load_own(&n);
                            return me.notice(Notice::QueueChanged);
                        }
                    }
                    if tries == 2 {
                        me.notice(Notice::Info(format!("You're offline: “{}” plays as soon as the connection is back", t.title)));
                    }
                    if at.elapsed() > OFFLINE_WAIT {
                        return me.stop_here(format!("You're offline, and “{}” isn't on this device yet", t.title));
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(if tries < 10 { 2 } else { 10 })).await;
                    if !me.wanted(turn, &t) {
                        return;
                    }
                    continue;
                }
                log::warn!("YouTube Music audio for “{}”: {e:#}", t.title);
                if youtube::full(&e) {
                    me.say_once("full", format!("{e:#}, so songs may not play. Free up some space."));
                }
                return me.play_own_elsewhere(t, turn).await;
            }
        });
    }

    /// Connects to the station `t` and plays it; what it says is on shows as its artist.
    fn tune(&self, t: &Track, turn: u64) {
        self.local.hold();
        // (The song before gets its time before the station takes its place.)
        Self::count_heard(&mut self.inner.lock());
        self.save_heard();
        self.show_now(t, PENDING_WAKE);
        let (me, t) = (self.clone(), t.clone());
        tokio::spawn(async move {
            let quick = me.inner.lock().last_load.replace(Instant::now()).is_some_and(|a| a.elapsed() < std::time::Duration::from_millis(400));
            if quick {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            if !me.wanted(turn, &t) {
                return;
            }
            let mut names = radio::titles();
            let path = match radio::tune(&t.uri).await {
                _ if !me.wanted(turn, &t) => return,
                Ok(p) => p,
                // (It was on the air a moment ago: the network may take longer to come back.)
                Err(e) => {
                    log::info!("“{}”: {e:#}", t.title);
                    let again = me.inner.lock().cuts.0 > 0;
                    return if again { me.station_over(t) } else { me.stop_here(format!("“{}”: {e}", t.title)) };
                }
            };
            if me.passed_by() || !me.inner.lock().np.playing {
                return; // (Paused meanwhile: Play tunes in anew.)
            }
            me.local.load(path.clone(), 0, true);
            while names.changed().await.is_ok() {
                let (of, name) = names.borrow_and_update().clone();
                if !me.wanted(turn, &t) {
                    return;
                }
                if of == path {
                    me.inner.lock().np.artist = if name.is_empty() { t.artist_names() } else { name };
                    me.publish();
                }
            }
        });
    }

    /// The station stopped sending (or the network went): it's tuned in again, a few times.
    fn station_over(&self, t: Track) {
        let n = {
            let mut g = self.inner.lock();
            // (It played for a while: this is a new hitch.)
            let fresh = g.cuts.1 != 0 && g.np.position_now() > 60_000;
            g.cuts = (if fresh { 1 } else { g.cuts.0 + 1 }, 1);
            g.np.buffering = true;
            g.cuts.0
        };
        self.publish();
        if n > 6 {
            self.inner.lock().cuts = (0, 0);
            return self.stop_here(format!("“{}” doesn't send anything right now", t.title));
        }
        log::info!("“{}” went quiet: tuning in again ({n})", t.title);
        let (me, turn) = (self.clone(), self.turn.load(std::sync::atomic::Ordering::Relaxed));
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1 << n.min(4))).await;
            if me.wanted(turn, &t) && me.inner.lock().np.playing {
                let turn = me.next_turn();
                me.inner.lock().loading = true;
                me.tune(&t, turn);
            }
        });
    }

    /// Something was asked to play: what was on its way before doesn't start anymore.
    pub(super) fn next_turn(&self) -> u64 {
        self.turn.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    }

    /// Whether `t`, asked for in `turn`, is still what should play from Liquify's queue.
    pub(super) fn wanted(&self, turn: u64, t: &Track) -> bool {
        let g = self.inner.lock();
        self.turn.load(std::sync::atomic::Ordering::Relaxed) == turn && g.np.source == Source::Local && g.queue.current().is_some_and(|c| c.uri == t.uri)
    }

    /// Tells the engine what follows (for gapless): a YouTube Music song once its audio is
    /// in the cache (it's downloaded now, while this one plays).
    pub(super) fn set_next_own(&self, next: Option<&Track>) {
        // (A station is tuned in to when it's its turn.)
        let Some(t) = next.filter(|t| !radio::is_radio(&t.uri)) else { return self.local.set_next(None) };
        let path = media_path(t);
        if t.is_local() || path.exists() {
            return self.local.set_next(Some(path));
        }
        self.local.set_next(None);
        let (me, t) = (self.clone(), t.clone());
        // Its address at once (one small request): a quick Next has no more to wait for.
        self.warm(&t);
        static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        tokio::spawn(async move {
            // (Skipping through songs doesn't download each one's next. Later: the network was
            // away, or something else wanted it; without the song in time there's a gap.)
            for wait in [1, 3, 5, 10, 15, 30, 30, 60, 60] {
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                let still = || me.inner.lock().queue.peek_next().is_some_and(|n| n.uri == t.uri);
                if !still() || (wait > 1 && ASKED.load(std::sync::atomic::Ordering::Relaxed) != n) {
                    return;
                }
                match me.youtube.song_audio(&t, Some(youtube::AS_NEXT)).await.and_then(|p| p.ok_or_else(|| anyhow!("YouTube Music doesn't have it"))) {
                    Ok(p) => {
                        if !still() {
                            return;
                        }
                        let after = me.inner.lock().queue.upcoming(2).get(1).map(|t| (*t).clone());
                        me.local.set_next(Some(p));
                        // (And the one after: its address now, so two quick Nexts don't wait.)
                        if let Some(a) = after {
                            me.warm(&a);
                        }
                        return;
                    }
                    Err(e) => {
                        log::info!("“{}” not downloaded ahead ({e:#})", t.title);
                        if !youtube::offline(&e) && !youtube::overtaken(&e) {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// The list nears its end, the song `last`: YouTube Music's radio from it joins the queue
    /// (after Spotify's Smart Shuffle: more of Spotify's suggestions),
    /// so the music goes on without a gap and a quick Next has a song to go to. `over`: the
    /// list stands at its end already (`at_end`), and the radio starts as soon as it's there.
    pub(super) fn radio_after(&self, last: Track, over: bool) {
        if last.is_local() || radio::is_radio(&last.uri) || !config::load_settings().keep_playing {
            return;
        }
        if over {
            // (The ring, not a play symbol: it's coming.)
            self.inner.lock().np.buffering = true;
            self.publish();
        }
        let me = self.clone();
        tokio::spawn(async move {
            // (On its way already: asked again only when the list waits for it.)
            if me.inner.lock().radio_of.replace(last.uri.clone()).is_some_and(|u| u == last.uri) && !over {
                return;
            }
            me.go_on_after(&last).await;
            let mut g = me.inner.lock();
            if g.radio_of.as_ref() == Some(&last.uri) {
                g.radio_of = None;
            }
            drop(g);
            me.no_radio();
        });
    }

    /// The list stands at its end and no radio comes, or not soon: that's what shows.
    pub(super) fn no_radio(&self) {
        {
            let mut g = self.inner.lock();
            if !self.at_its_end(&g) {
                return;
            }
            g.np.buffering = false;
        }
        self.publish();
    }

    /// Nothing was started since the list came to its end.
    fn at_its_end(&self, g: &Inner) -> bool {
        g.at_end == Some(self.turn.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Next was pressed on the list's last song before it was in: it doesn't start anymore, here
    /// or in another player. Play asks for it again.
    fn passed_by(&self) -> bool {
        let mut g = self.inner.lock();
        let over = self.at_its_end(&g);
        if over {
            g.loading = false;
            g.np.restored = true;
        }
        over
    }

    pub(super) async fn go_on_after(&self, last: &Track) {
        let ends = |g: &Inner| g.np.source == Source::Local && g.stand_in.is_none() && g.queue.ending().is_some_and(|t| t.uri == last.uri);
        // (Asked again for a while when the network is away.)
        for wait in [0, 3, 10, 30, 60, 120] {
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
            if !ends(&self.inner.lock()) {
                return;
            }
            // (After Spotify's Smart Shuffle: more of Spotify's suggestions.)
            let spotify = {
                let g = self.inner.lock();
                g.queue.smart && g.mix == Mix::Spotify
            };
            // From the last song, or the one playing while that one's isn't known: finding it
            // can take three searches (~4 s).
            let known = youtube::id_of(last).or_else(|| self.inner.lock().queue.current().and_then(youtube::id_of));
            let seed = match known {
                _ if spotify => Ok(None),
                Some(id) => Ok(Some(id)),
                None => self.youtube.match_song(last).await,
            };
            // (YouTube Music doesn't have that one: from the list's last song that it has.)
            let seed = seed.map(|id| id.or_else(|| self.inner.lock().queue.list().iter().rev().find_map(youtube::id_of)));
            let radio = match seed {
                _ if spotify => Ok(self.suggested(Mix::Spotify).await),
                Ok(Some(id)) => self.youtube.radio(&id).await,
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let radio = match radio {
                Ok(r) => r,
                Err(e) => {
                    log::info!("YouTube Music radio: {e:#}");
                    self.no_radio();
                    continue;
                }
            };
            let (had, over, next) = {
                let mut g = self.inner.lock();
                if !ends(&g) {
                    return;
                }
                let fresh = order::new_songs(radio, g.queue.all(), 25);
                if fresh.is_empty() {
                    return;
                }
                let had = g.queue.peek_next().is_some();
                g.queue.go_on_with(fresh);
                // (On it goes, when it waited for this.)
                let over = self.at_its_end(&g);
                g.at_end = None;
                (had, over, if over { g.queue.next(false).cloned() } else { g.queue.peek_next().cloned() })
            };
            log::info!("the list is at its end; {} goes on", if spotify { "more of Spotify's suggestions" } else { "YouTube Music's radio" });
            match next {
                Some(t) if over => self.load_own(&t),
                n if !had => self.set_next_own(n.as_ref()),
                _ => {}
            }
            return self.notice(Notice::QueueChanged);
        }
    }

    pub(super) fn on_local(&self, e: LocalEvent) {
        let mut started = false;
        {
            let mut g = self.inner.lock();
            let inner = &mut *g;
            // Local audio reports in order on its own thread, so a track
            // loaded just before a switch to Spotify still reports Started
            // after the switch: anything from local audio while Spotify is
            // the source is stale (nothing loads local music without making
            // it the source first).
            let current = match inner.np.source {
                Source::Local => true,
                Source::None => matches!(e, LocalEvent::Started { .. }),
                Source::Spotify | Source::YouTube => false,
            };
            if !current {
                return;
            }
            // Another song is on its way: what the engine says about the one before it
            // (its end would move the queue on) is past.
            if inner.loading {
                match &e {
                    LocalEvent::Started { path, gapless: false, .. } if inner.queue.current().is_none_or(|t| plays_from(t, path)) => inner.loading = false,
                    LocalEvent::Error(_) => inner.loading = false,
                    LocalEvent::NoOutput => {}
                    _ => return,
                }
            }
            match e {
                LocalEvent::Started { path, duration_ms, gapless } => {
                    if gapless {
                        inner.queue.next(true);
                        inner.resuming = false;
                        // The queue changed as that one started: its own next song plays.
                        if let Some(t) = inner.queue.current().cloned().filter(|t| !plays_from(t, &path)) {
                            drop(g);
                            log::info!("the queue changed at the last moment; “{}” plays", t.title);
                            return self.load_own(&t);
                        }
                        youtube::touch(&path);
                    }
                    let t = inner.queue.current().cloned().filter(|t| plays_from(t, &path)).unwrap_or_else(|| Track {
                        title: path.file_stem().unwrap_or_default().to_string_lossy().into(),
                        path: path.to_string_lossy().into(),
                        ..Default::default()
                    });
                    show_own(inner, &t, duration_ms);
                    inner.np.restored = false;
                    if !inner.resuming && !radio::is_radio(&t.uri) {
                        inner.cuts = (0, 0);
                    }
                    let next = inner.queue.peek_next().cloned();
                    self.level.set_albums(inner.queue.albums());
                    self.set_next_own(next.as_ref());
                    Self::show_stand_in(inner);
                    started = true;
                    if let Some(last) = inner.queue.ending().cloned() {
                        self.radio_after(last, false);
                    }
                }
                LocalEvent::Playing(p) => {
                    // (Stopped at the list's end, waiting for the radio.)
                    let waits = !p && inner.np.buffering && self.at_its_end(inner);
                    let np = &mut inner.np;
                    np.position_ms = np.position_now();
                    np.position_at = Instant::now();
                    np.playing = p;
                    np.buffering = waits;
                }
                LocalEvent::Position(ms) => {
                    inner.np.position_ms = ms;
                    inner.np.position_at = Instant::now();
                    // (Songs play again: the ones skipped before it don't count anymore.)
                    if ms > 3_000 && inner.np.playing {
                        inner.broken.0 = 0;
                    }
                    // The next song is one only Spotify's player has, and that takes ~8 s to
                    // start: it gets ready now.
                    let close = inner.np.playing && ms + 30_000 > inner.np.duration_ms;
                    if close && inner.queue.peek_next().is_some_and(|n| youtube::looked_up(&n.uri) && youtube::id_of(n).is_none() && self.spotify_can(n)) && self.engine.web_cold() {
                        let engine = self.engine.clone();
                        tokio::spawn(async move { engine.prewarm_if(true).await });
                    }
                }
                LocalEvent::Waiting(w) => {
                    inner.np.buffering = w && inner.np.playing;
                    if inner.np.buffering {
                        // (Said when it lasts: the network is away.)
                        let (me, song, at) = (self.clone(), inner.np.target.clone(), inner.np.position_ms);
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                            let n = me.now();
                            if n.buffering && n.playing && n.target == song && n.position_ms == at {
                                me.notice(Notice::Info(format!("The connection is away: “{}” goes on as soon as it's back", n.title)));
                            }
                        });
                    }
                }
                LocalEvent::Ended => {
                    if let Some(t) = inner.queue.current().cloned().filter(|t| radio::is_radio(&t.uri)) {
                        let on = inner.np.playing;
                        drop(g);
                        return if on { self.station_over(t) };
                    }
                    drop(g);
                    return self.own_over();
                }
                LocalEvent::Cut(ms) => {
                    let Some(t) = inner.queue.current().cloned() else { return };
                    // Cut off again and again at the same place, it isn't the network: the file
                    // is fetched anew once, then the song is left (it played its first second
                    // over and over).
                    let (n, at) = inner.cuts;
                    inner.cuts = (if ms > at + 10_000 { 1 } else { n + 1 }, ms);
                    let n = inner.cuts.0;
                    drop(g);
                    if n > 3 || (n > 1 && media_path(&t).exists() && (youtube::is_downloaded(&t.uri) || !inner_retry(&t))) {
                        return self.skip_unplayable(&t, "stops before its end");
                    }
                    return self.load_own_from(&t, ms.max(1));
                }
                LocalEvent::NoOutput => {
                    let title = inner.np.title.clone();
                    drop(g);
                    return self.notice(Notice::Info(format!("There's no working sound output. “{title}” starts once there is one")));
                }
                LocalEvent::Error(msg) => {
                    // (Another output was chosen: its sound can't be opened twice, only anew.)
                    if let Some(t) = inner.queue.current().cloned().filter(|t| radio::is_radio(&t.uri)) {
                        let on = inner.np.playing;
                        drop(g);
                        log::info!("“{}”: {msg}", t.title);
                        return if on { self.station_over(t) };
                    }
                    // A file that can't be read (not the audio device): a YouTube Music
                    // download is fetched again once, other files are skipped.
                    let file = msg.starts_with("Can't open") || msg.starts_with("Can't decode");
                    if let Some(t) = inner.queue.current().cloned().filter(|t| file && !t.is_local() && inner_retry(t)) {
                        drop(g);
                        log::warn!("{msg}: downloading it again");
                        self.load_own(&t);
                        return;
                    }
                    let recent = inner.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(20));
                    inner.broken = (if recent { inner.broken.0 + 1 } else { 1 }, Some(Instant::now()));
                    let next = (file && inner.broken.0 <= 3).then(|| inner.queue.next(false).cloned()).flatten();
                    // No sound output (a minute of trying): Play goes on from here.
                    if next.is_none() {
                        inner.np.position_ms = inner.np.position_now();
                        inner.np.playing = false;
                        inner.np.buffering = false;
                        inner.np.restored = true;
                    }
                    drop(g);
                    self.notice(Notice::Error(msg));
                    if let Some(t) = next {
                        self.load_own(&t);
                    }
                    return;
                }
            }
        }
        if started {
            let np = self.now();
            let resumed = std::mem::take(&mut self.inner.lock().resuming);
            let source = if soundcloud::is_soundcloud(&np.target) { "soundcloud" } else if youtube::is_youtube(&np.target) { "youtube" } else if np.target.starts_with("spotify:") { "spotify" } else { "local" };
            // (A station isn't a song: no play of it is counted.)
            if !resumed && !radio::is_radio(&np.target) {
                self.record_history(source, &np);
            }
            self.publish();
            self.notice(Notice::TrackStarted(Box::new(np)));
            self.notice(Notice::QueueChanged);
            return;
        }
        self.publish();
    }
}
