//! When a song can't play where it should: on Spotify instead, in the hidden web players, as
//! another release of it, or skipped. And Spotify's songs in place of a list's row.

use super::*;

pub(super) struct StandIn {
    pub(super) uri: String,
    pub(super) title: String,
    /// Spotify has been seen playing it (only then does another song mean it's over).
    pub(super) seen: bool,
    pub(super) tracks: Vec<Track>,
    pub(super) next: usize,
    pub(super) context: Option<String>,
    /// A song of Liquify's own queue, lent to a player that has it: the queue stays as it is,
    /// and takes the song back before anything else plays ([`Player::take_back`]).
    pub(super) own: bool,
}

impl Player {
    /// Spotify's own player can play `t` in YouTube Music's place.
    pub(super) fn spotify_can(&self, t: &Track) -> bool {
        let st = self.engine.status();
        is_spotify_song(&t.uri) && (st.has_credentials || st.connected) && self.engine.can_play()
    }

    /// `t`, the queue's current song, plays in Spotify's player, and the queue goes on after
    /// it. False when it can't (`t` shows as Liquify's own again).
    pub(super) async fn on_spotify_instead(&self, t: &Track, turn: u64, why: &str) -> bool {
        if !self.spotify_can(t) {
            return false;
        }
        // (One Spotify keeps from this country: another release of it that plays here.)
        let alt = match self.elsewhere.get() {
            _ if t.playable => t.clone(),
            Some(el) => match el.resolve(t, true).await {
                elsewhere::Resolved::Spotify(a) => a,
                _ => return false,
            },
            None => return false,
        };
        if !self.wanted(turn, t) {
            return true; // something else meanwhile
        }
        self.say_once("spotify", format!("“{}” {why}: Spotify's player plays this one", t.title));
        let uri = alt.uri.clone();
        let next = {
            let mut g = self.inner.lock();
            g.list = None;
            g.stand_in = Some(StandIn { uri: uri.clone(), title: alt.title.clone(), seen: false, tracks: vec![], next: 0, context: None, own: true });
            g.queue.peek_next().cloned()
        };
        let r = self.play_on_spotify(vec![alt], 0, None).await;
        let current = self.now().target == uri && self.turn.load(std::sync::atomic::Ordering::Relaxed) <= turn + 1;
        if let Err(e) = r {
            log::warn!("Spotify's player: {e:#}");
            if current {
                let mut g = self.inner.lock();
                g.stand_in = None;
                g.np.source = Source::Local;
            }
            return !current;
        }
        if current {
            // (What follows is fetched meanwhile, as after the queue's other songs.)
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
        }
        true
    }

    /// A song of the queue that another player has (see [`StandIn::own`]) is the queue's again:
    /// that player stops, and Liquify's own engine plays whatever comes next.
    pub(super) fn take_back(&self) {
        let (was, volume) = {
            let mut g = self.inner.lock();
            if !g.stand_in.as_ref().is_some_and(|s| s.own) {
                return;
            }
            g.stand_in = None;
            g.pending_start = None;
            g.start_watch = None;
            let was = std::mem::replace(&mut g.np.source, Source::Local);
            if was == Source::Spotify {
                // (A late report of that song isn't a start.)
                g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
            }
            g.np.ad = false;
            (was, g.np.volume)
        };
        if was == Source::YouTube {
            self.ytm.stop();
        } else if was == Source::Spotify {
            let engine = self.engine.clone();
            tokio::spawn(async move {
                if let Err(e) = engine.send(json!({"command": "pause"})).await {
                    log::warn!("pausing Spotify's player: {e:#}");
                }
            });
        }
        self.local.volume(volume);
    }

    /// `t`, whose audio YouTube Music doesn't hand out: Spotify's player plays it, else YouTube
    /// Music's own web player, else it's skipped.
    pub(super) async fn play_own_elsewhere(&self, t: Track, turn: u64) {
        if self.on_spotify_instead(&t, turn, "doesn't come from YouTube Music right now").await {
            return;
        }
        // (Of one behind SoundCloud Go its player has only a preview.)
        let on_soundcloud = soundcloud::is_soundcloud(&t.uri);
        if on_soundcloud && !youtube::video_id(&t.uri).is_some_and(soundcloud::is_protected) {
            return self.skip_unplayable(&t, "is only a preview on SoundCloud");
        }
        if webplayer::AVAILABLE && (on_soundcloud || !youtube::is_away()) {
            let id = if on_soundcloud { youtube::video_id(&t.uri).map(str::to_string) } else { youtube::id_of(&t).filter(|id| soundcloud::number(id).is_none()) };
            if let Some(id) = id {
                self.ytm.know(&t.uri, &id);
            }
            if matches!(self.play_from_youtube(vec![t.clone()], 0, None, true).await, Ok(true)) {
                return;
            }
            let mut g = self.inner.lock();
            if g.np.target != t.uri || g.np.source != Source::YouTube {
                return; // something else meanwhile
            }
            g.np.source = Source::Local;
        }
        self.skip_unplayable(&t, if on_soundcloud { "couldn't be played from SoundCloud" } else { "couldn't be played from YouTube Music" });
    }

    /// The queue's current song `t` can't play (`why`): the next one does, unless several in
    /// a row couldn't (then something else is wrong).
    pub(super) fn skip_unplayable(&self, t: &Track, why: &str) {
        let (next, stand_in) = {
            let mut g = self.inner.lock();
            let recent = g.broken.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60));
            g.broken = (if recent { g.broken.0 + 1 } else { 1 }, Some(Instant::now()));
            if g.broken.0 <= 4 { (g.queue.next(false).cloned(), g.stand_in.is_some()) } else { (None, false) }
        };
        match next {
            Some(n) => {
                self.notice(Notice::Info(format!("“{}” {why}: skipped", t.title)));
                self.load_own(&n);
                self.notice(Notice::QueueChanged);
            }
            // In place of a Spotify song: its list goes on.
            None if stand_in => {
                self.notice(Notice::Info(format!("“{}” {why}: skipped", t.title)));
                self.stand_in_over();
            }
            None => self.stop_here(format!("“{}” {why}", t.title)),
        }
    }

    /// Nothing more to try: shown paused, and Play tries the song again.
    pub(super) fn stop_here(&self, why: String) {
        {
            let mut g = self.inner.lock();
            g.loading = false;
            g.np.playing = false;
            g.np.buffering = false;
            g.np.restored = true;
        }
        self.publish();
        self.notice(Notice::Error(why));
    }

    /// `t`, the queue's current song, which YouTube Music doesn't have: Spotify's player
    /// plays it, and the queue goes on from YouTube Music after it. Without Spotify's player
    /// it's skipped.
    pub(super) async fn not_on_youtube(&self, t: Track, turn: u64) {
        if soundcloud::is_soundcloud(&t.uri) {
            return self.play_own_elsewhere(t, turn).await;
        }
        log::info!("YouTube Music doesn't have “{}”", t.title);
        // (A song that was starting counts as playing: one tapped just now goes to Spotify too.)
        let wanted = {
            let g = self.inner.lock();
            g.np.playing || g.np.buffering || g.loading
        };
        if !wanted {
            return self.stop_here(format!("“{}” isn't on YouTube Music", t.title));
        }
        if !self.on_spotify_instead(&t, turn, "isn't on YouTube Music").await {
            self.skip_unplayable(&t, "isn't on YouTube Music");
        }
    }

    /// Spotify's player couldn't load `uri`: it plays from YouTube Music in its place (Spotify
    /// paused), and Spotify's list goes on after it; else it's skipped, saying why.
    pub(super) async fn unavailable_on_spotify(&self, uri: &str) {
        let (tracks, context) = {
            let g = self.inner.lock();
            let list = if g.web_list.iter().any(|t| t.uri == uri) { g.web_list.clone() } else { g.list.as_ref().map(|l| l.tracks.clone()).unwrap_or_default() };
            (list, g.list.as_ref().and_then(|l| l.context.clone()))
        };
        let Some(index) = tracks.iter().position(|t| t.uri == uri) else {
            return self.notice(Notice::Info("That song isn't available on Spotify here; skipping it.".into()));
        };
        let t = tracks[index].clone();
        match self.youtube.stand_in(&t).await {
            Ok(Some(alt)) => {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
                self.notice(Notice::Info(format!("“{}” plays from {}: Spotify couldn't play it here", t.title, service(&alt.uri))));
                if let Err(e) = self.play_stand_in(tracks, index, context, alt).await {
                    log::warn!("YouTube Music in Spotify's place: {e:#}");
                }
            }
            r => {
                if let Err(e) = r {
                    log::info!("YouTube Music search: {e:#}");
                }
                if self.inner.lock().own_queue() {
                    self.take_back();
                    return self.skip_unplayable(&t, "isn't playable on Spotify here, nor on YouTube Music");
                }
                self.notice(Notice::Info(format!("“{}” isn't playable on Spotify here, nor on YouTube Music: skipped", t.title)));
            }
        }
    }

    /// A YouTube Music song playing in place of a Spotify one is shown as the Spotify song:
    /// its row lights up, its heart is Spotify's, its album and artist open on Spotify.
    pub(super) fn show_stand_in(inner: &mut Inner) {
        let Some(si) = &inner.stand_in else { return };
        if inner.np.source != Source::Local || inner.np.target != si.uri {
            return;
        }
        let Some(row) = si.next.checked_sub(1).and_then(|i| si.tracks.get(i)) else { return };
        inner.np.target = row.uri.clone();
        inner.np.album_uri = row.album_uri.clone();
        inner.np.artist_uri = artist_uri(row);
    }

    /// Row `index` of `tracks`, which Spotify keeps from this country, played as `alt`
    /// (another release of the same recording that plays here, or the listener's own copy).
    /// Spotify's player can't hold it in the list (it skips the row), so it plays on its
    /// own, and the list goes on from the next row when it's over.
    pub async fn play_stand_in(&self, tracks: Vec<Track>, index: usize, context: Option<String>, alt: Track) -> Result<()> {
        let (uri, title) = (alt.uri.clone(), alt.title.clone());
        if youtube::is_streamed(&alt.uri) {
            // Liquify's own engine plays it (shown as the list's song: its cover, its
            // heart); when it's over the Spotify list goes on (see `on_local`).
            let shown = Track { uri: alt.uri.clone(), id: alt.id.clone(), ..tracks[index].clone() };
            self.play_list(vec![shown], 0, None).await?;
            let mut g = self.inner.lock();
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri, title, seen: true, tracks, next: index + 1, context, own: false });
            // (Its audio may have started already.)
            Self::show_stand_in(&mut g);
            drop(g);
            self.publish();
            return Ok(());
        }
        if alt.is_local() {
            // Local music has Liquify's own queue: the list's local rows and this copy.
            let mut list = vec![alt];
            list.extend(tracks.iter().skip(index + 1).filter(|t| t.is_local()).cloned());
            return self.play_list(list, 0, None).await;
        }
        {
            let mut g = self.inner.lock();
            g.back_to = None;
            g.own_context = None;
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri, title, seen: false, tracks, next: index + 1, context, own: false });
        }
        let r = self.play_on_spotify(vec![alt], 0, None).await;
        if r.is_err() {
            self.inner.lock().stand_in = None;
        }
        r
    }

    /// Row `index` of `tracks` (`t`), which Spotify keeps from this country and has on no
    /// other release here, from YouTube Music (see ytmusic.rs): shown at once as Spotify's
    /// song (its cover, its heart), and the list goes on from the next row when it's over.
    /// False when YouTube Music doesn't have it either.
    /// `own`: it's the current song of Liquify's own queue, which goes on after it.
    pub(super) async fn play_from_youtube(&self, tracks: Vec<Track>, index: usize, context: Option<String>, own: bool) -> Result<bool> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        let was = self.source();
        if was == Source::Spotify && self.now().playing {
            let _ = self.engine_cmd(json!({"command": "pause"})).await;
        }
        if was == Source::Local {
            self.local.stop();
        }
        self.show_now(&t, PENDING_WAKE);
        let volume = {
            let mut g = self.inner.lock();
            if was == Source::Spotify {
                // A late report of the song Spotify played before isn't this one.
                g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
            }
            g.pending_start = None;
            g.np.source = Source::YouTube;
            g.np.restored = false;
            g.np.quality = service(&t.uri).into();
            g.np.ad = false;
            g.np.can_next = true;
            g.np.can_prev = true;
            g.np.can_seek = true;
            g.web_list.clear();
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
            g.stand_in = Some(StandIn { uri: t.uri.clone(), title: t.title.clone(), seen: true, tracks, next: index + 1, context, own });
            g.unheard = false;
            g.np.volume
        };
        self.publish();
        let w = ytmusic::Wanted::of(&t);
        let found = self.ytm.play(&w, volume).await;
        let still = self.source() == Source::YouTube && self.inner.lock().stand_in.as_ref().is_some_and(|si| si.uri == t.uri);
        match found {
            Ok(Some(_)) if still => {
                self.record_history(if soundcloud::is_soundcloud(&t.uri) { "soundcloud" } else { "spotify" }, &self.now());
                self.notice(Notice::TrackStarted(Box::new(self.now())));
                Ok(true)
            }
            // Something else started meanwhile: that one plays.
            Ok(Some(_)) => {
                self.ytm.stop();
                Ok(true)
            }
            other => {
                if still {
                    let mut g = self.inner.lock();
                    g.np.playing = false;
                    g.np.buffering = false;
                    g.stand_in = None;
                }
                self.publish();
                other.map(|_| false)
            }
        }
    }

    /// YouTube Music's report on the song it plays (ytm.js `report`).
    pub(super) fn on_youtube(&self, v: &Value) {
        if v["type"] != "ytm_state" {
            return;
        }
        let ended = {
            let mut g = self.inner.lock();
            if g.np.source != Source::YouTube {
                return;
            }
            let np = &mut g.np;
            let ad = v["ad"] == true;
            np.ad = ad;
            np.playing = v["playing"] == true;
            np.buffering = false;
            // An ad's own time isn't the song's.
            if !ad {
                if let Some(d) = v["d"].as_f64().filter(|d| *d > 1.0) {
                    np.duration_ms = (d * 1000.0) as u64;
                }
                np.position_ms = (v["t"].as_f64().unwrap_or(0.0).max(0.0) * 1000.0) as u64;
                np.position_at = Instant::now();
            }
            np.can_seek = !ad;
            if v["stalled"] == true {
                log::warn!("YouTube cut the song off in its player; the list goes on");
            }
            v["ended"] == true
        };
        self.publish();
        if ended {
            self.youtube_over();
        }
    }

    /// The own queue's song is over: its next one plays. After its last one a YouTube Music
    /// list goes on with its radio, as YouTube Music does, and a song played in place of a
    /// Spotify one goes back to its Spotify list.
    pub(super) fn own_over(&self) {
        let (last, next, stand_in) = {
            let mut g = self.inner.lock();
            let g = &mut *g;
            let last = g.queue.current().cloned();
            let next = g.queue.next(true).cloned();
            if next.is_none() {
                g.np.playing = false;
                g.np.position_ms = g.np.duration_ms;
                g.at_end = Some(self.turn.load(std::sync::atomic::Ordering::Relaxed));
            }
            (last, next, g.stand_in.is_some())
        };
        // (Not under the lock: a song still to download is shown first, and showing it takes
        // the lock.)
        match next {
            Some(t) => self.load_own(&t),
            None if stand_in => self.stand_in_over(),
            None => {
                if let Some(last) = last.filter(|t| !t.is_local()) {
                    self.radio_after(last, true);
                }
            }
        }
        self.publish();
    }

    /// YouTube Music's song is over (or Next): the list goes on.
    pub(super) fn youtube_over(&self) {
        self.ytm.stop();
        {
            let mut g = self.inner.lock();
            g.np.playing = false;
            g.np.buffering = false;
        }
        self.publish();
        self.stand_in_over();
    }

    /// The stand-in (see [`Player::play_stand_in`]) is over, or something else came on
    /// after it: the list goes on at its next song Spotify plays here.
    pub(super) fn stand_in_over(&self) {
        if self.inner.lock().stand_in.as_ref().is_some_and(|s| s.own) {
            log::info!("the song another player had is over; the queue goes on");
            self.take_back();
            return self.own_over();
        }
        let Some(si) = self.inner.lock().stand_in.take() else { return };
        // The next row (one Spotify keeps from here too plays in its own place).
        let Some(next) = (si.next..si.tracks.len()).find(|&i| !si.tracks[i].is_local() || si.tracks[i].playable) else { return };
        log::info!("the song played in place of an unavailable one is over; the list goes on");
        let me = self.clone();
        let back = (si.tracks.clone(), si.next - 1, si.context.clone());
        tokio::spawn(async move {
            if let Err(e) = me.go_to(si.tracks, next, si.context).await {
                log::warn!("going on with the list after another version: {e:#}");
            }
            me.inner.lock().back_to = Some(back);
        });
    }

    /// Where songs Spotify keeps from this country play (see elsewhere.rs).
    pub fn set_elsewhere(&self, e: elsewhere::Elsewhere) {
        let _ = self.elsewhere.set(e);
    }
}
