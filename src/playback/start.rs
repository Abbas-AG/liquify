//! Starting something: a list, a row of it, a Spotify page, a single song. And moving along
//! the list that plays.

use super::*;

impl Player {
    /// Play `tracks` starting at `index`. Local tracks use Liquify's queue;
    /// Spotify tracks play in `context_uri` (album/playlist) when given.
    pub async fn play_list(&self, tracks: Vec<Track>, index: usize, context_uri: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        let downloads = self.from_downloads(&tracks, context_uri.as_deref());
        let own = |t: &Track| downloads || self.own(t);
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.back_to = None;
            g.started_at = Some(Instant::now());
            g.list = (!own(&t)).then(|| ListPlay { tracks: tracks.clone(), context: context_uri.clone() });
            g.own_context = context_uri.clone().filter(|_| own(&t)).map(|c| (c, tracks.len()));
        }
        if own(&t) {
            // What Liquify's own engine can't play stays out of its queue (an episode, or a
            // file of Spotify's own app, in a Spotify list).
            let index = tracks[..index].iter().filter(|x| own(x)).count();
            let tracks: Vec<Track> = tracks.into_iter().filter(|x| own(x)).collect();
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
            let from_spotify = self.source() == Source::Spotify;
            if from_spotify {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
            }
            {
                let mut g = self.inner.lock();
                if from_spotify {
                    g.superseded = Some(Superseded { at: Instant::now(), repaused: false });
                }
                let shuffle = g.queue.shuffle;
                let repeat = g.queue.repeat;
                g.mix_turn += 1;
                g.queue.set(tracks, index);
                g.queue.shuffle = false;
                g.queue.set_shuffle(shuffle);
                g.queue.repeat = repeat;
                g.np.source = Source::Local;
                g.np.restored = false;
                g.np.playing = true;
                g.np.buffering = true;
            }
            self.local.volume(self.inner.lock().np.volume);
            self.load_own(&t);
            self.notice(Notice::QueueChanged);
            self.publish();
            // What shuffle mixes in stays chosen: new songs for the new list.
            let (shuffle, mix, turn) = {
                let g = self.inner.lock();
                (g.queue.shuffle, g.mix, g.mix_turn)
            };
            if shuffle && mix != Mix::List && self.mixes_now(true, false).contains(&mix) {
                let me = self.clone();
                tokio::spawn(async move {
                    if let Err(e) = me.mix_in(mix, turn).await {
                        me.notice(Notice::Info(e.to_string()));
                    }
                });
            }
            return Ok(());
        }
        self.play_on_spotify(tracks, index, context_uri).await
    }

    /// A list's Play (`shuffle`: None) or Shuffle: in that order, whatever shuffle was left at
    /// before.
    pub async fn play_list_as(&self, tracks: Vec<Track>, index: usize, context: Option<String>, shuffle: Option<Mix>) -> Result<()> {
        {
            // (Only noted here: the new list takes them. Changing the list still playing
            // would fetch a next song that never plays.)
            let mut g = self.inner.lock();
            g.queue.shuffle = shuffle.is_some();
            g.queue.smart = false;
            g.mix = shuffle.unwrap_or(g.mix);
            g.np.shuffle = shuffle.is_some();
            g.np.smart = shuffle.is_some_and(|m| m != Mix::List);
        }
        self.play_list(tracks, index, context).await
    }

    /// [`Player::play_list`]'s Spotify half: `tracks` from `index` in Spotify's player.
    pub(super) async fn play_on_spotify(&self, tracks: Vec<Track>, index: usize, context_uri: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        if !t.playable {
            return Err(anyhow!("“{}” isn't available in your country", t.title));
        }
        let known = self.now().active();
        self.begin_spotify();
        let web = self.engine.is_webplayer();
        // What Spotify will play from here on (either engine): it skips local files and
        // songs that aren't available here. The queue shows it (no Web API call).
        self.inner.lock().web_list = tracks.iter().filter(|t| !t.is_local() && t.playable).cloned().collect();
        // Show the clicked song at once (Spotify takes a moment to start it).
        // A player that boots first: Spotify's page needs seconds before it starts anything.
        let wait = if self.engine.web_cold() { PENDING_WAKE } else { PENDING_START };
        self.show_now(&t, wait);
        let mut cmd = match context_uri.filter(|c| !c.is_empty()) {
            // In a playlist the row's position identifies it exactly (the
            // same song can appear twice); the URI stays for players that
            // can only open a song.
            Some(ctx) => match t.position.filter(|_| ctx.starts_with("spotify:playlist:")) {
                Some(pos) => json!({"command": "load", "context_uri": ctx, "offset_uri": t.uri, "offset_index": pos}),
                None => json!({"command": "load", "context_uri": ctx, "offset_uri": t.uri}),
            },
            None => {
                // (By its place: further down than the 200 sent, the first song played instead.)
                let plays = |t: &&Track| !t.is_local() && t.playable;
                let place = tracks[..index].iter().filter(plays).count();
                let from = place.saturating_sub(20);
                let uris: Vec<&str> = tracks.iter().filter(plays).skip(from).take(200).map(|t| t.uri.as_str()).collect();
                json!({"command": "load", "uris": uris, "offset_index": place - from})
            }
        };
        if web {
            // Spotify's player starts the list at the clicked row and names
            // each track as it plays from this list. A song Spotify relinks
            // (not available here; another version is) shows and plays under
            // the other version's ID: those count as the same song.
            cmd["row_index"] = json!(index);
            if !t.linked.is_empty() {
                cmd["offset_linked"] = json!(t.linked);
            }
            // Where the clicked song is in that list (rows before it that
            // Spotify skips don't count).
            cmd["context_pos"] = json!(tracks[..index].iter().filter(|t| !t.is_local() && t.playable).count());
            cmd["context_tracks"] = Value::Array(
                tracks
                    .iter()
                    .filter(|t| !t.is_local() && t.playable)
                    .take(5000)
                    .map(|t| if t.linked.is_empty() { json!({"uri": t.uri, "title": t.title}) } else { json!({"uri": t.uri, "title": t.title, "linked": t.linked}) })
                    .collect(),
            );
        }
        // Shuffle as it's shown (Spotify keeps it per list, and would use what that one last had).
        if web && known {
            cmd["shuffle"] = json!(self.shuffle_shown());
        }
        // One song in another's place: Liquify plays what follows, not Spotify.
        if self.inner.lock().stand_in.is_some() {
            cmd["alone"] = json!(true);
        }
        self.look_ahead(&tracks, index);
        self.start_cmd(cmd).await
    }

    /// Row `index` of `tracks` (a list's, in `context`): played as any row, or, when it's a
    /// song Spotify keeps from this country, from another release that plays here, the
    /// listener's own copy or YouTube Music (see elsewhere.rs), and the list goes on after
    /// it. Shown at once either way.
    pub async fn play_index(&self, tracks: Vec<Track>, index: usize, context: Option<String>) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        self.go_to(tracks, index, context).await
    }

    /// [`Player::play_index`], not by the person: songs skipped before it still count.
    pub(super) async fn go_to(&self, tracks: Vec<Track>, index: usize, context: Option<String>) -> Result<()> {
        let t = tracks.get(index).cloned().ok_or_else(|| anyhow!("Nothing to play"))?;
        if !is_banned(&t) || self.own(&t) || self.from_downloads(&tracks, context.as_deref()) {
            return self.play_list(tracks, index, context).await;
        }
        let Some(el) = self.elsewhere.get() else { return Err(anyhow!("“{}” isn't available in your country", t.title)) };
        // What plays stops, and this song shows at once while its place is looked for.
        self.next_turn();
        let before = self.now();
        match before.source {
            Source::Spotify if before.playing => {
                let _ = self.engine_cmd(json!({"command": "pause"})).await;
            }
            Source::Local => self.local.stop(),
            Source::YouTube => self.ytm.act("pause", None),
            _ => {}
        }
        let youtube = config::load_settings().youtube_fallback;
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.started_at = Some(Instant::now());
            g.list = Some(ListPlay { tracks: tracks.clone(), context: context.clone() });
        }
        self.show_now(&t, PENDING_WAKE);
        // YouTube Music's catalogue is searched at the same time (natively, ~1 s): if
        // Spotify has no release of it, its match plays at once.
        let ahead = youtube.then(|| {
            let (yt, song) = (self.youtube.clone(), t.clone());
            tokio::spawn(async move { yt.stand_in(&song).await.unwrap_or_else(|e| { log::info!("YouTube Music search: {e:#}"); None }) })
        });
        let _ = el;
        let mut resolving = {
            let (me, song) = (self.clone(), t.clone());
            tokio::spawn(async move {
                match me.elsewhere.get() {
                    Some(el) => el.resolve(&song, true).await,
                    None => elsewhere::Resolved::Elsewhere,
                }
            })
        };
        let unresolved = || elsewhere::Resolved::Elsewhere;
        // Spotify's answer, and YouTube Music's match (looked for at the same time). Once
        // YouTube Music has one, Spotify gets a moment more, then YouTube Music plays:
        // Spotify's look goes on and is remembered, so a release it finds plays next time.
        let (place, found) = match ahead {
            None => (resolving.await.unwrap_or_else(|_| unresolved()), None),
            Some(mut a) => tokio::select! {
                r = &mut resolving => {
                    let place = r.unwrap_or_else(|_| unresolved());
                    if matches!(place, elsewhere::Resolved::Elsewhere) {
                        (place, a.await.ok().flatten())
                    } else {
                        a.abort();
                        (place, None)
                    }
                }
                y = &mut a => {
                    let found = y.ok().flatten();
                    if found.is_none() {
                        (resolving.await.unwrap_or_else(|_| unresolved()), None)
                    } else {
                        match tokio::time::timeout(std::time::Duration::from_millis(1500), &mut resolving).await {
                            Ok(r) => (r.unwrap_or_else(|_| unresolved()), found),
                            Err(_) => {
                                log::info!("Spotify is still looking for another release; YouTube Music plays meanwhile");
                                (elsewhere::Resolved::Elsewhere, found)
                            }
                        }
                    }
                }
            },
        };
        // Something else was started meanwhile: that one plays.
        if self.inner.lock().np.target != t.uri {
            return Ok(());
        }
        match place {
            elsewhere::Resolved::Spotify(alt) => {
                self.say_once("release", format!("“{}” plays from another release: the same recording, available in your country", t.title));
                self.play_stand_in(tracks, index, context, alt).await
            }
            elsewhere::Resolved::Local(alt) => {
                self.say_once("own", format!("Playing your own copy of “{}”", t.title));
                self.play_stand_in(tracks, index, context, alt).await
            }
            elsewhere::Resolved::Elsewhere if youtube => match match found {
                // Its audio on Liquify's own engine; the list goes on after it.
                Some(alt) => self.play_stand_in(tracks, index, context, alt).await.map(|_| true),
                // Not in its catalogue's songs: its web player's search (videos too).
                None => self.play_from_youtube(tracks, index, context, false).await,
            } {
                Ok(true) => {
                    self.say_once("youtube", format!("“{}” plays from YouTube Music: Spotify doesn't have it in your country", t.title));
                    Ok(())
                }
                other => {
                    self.restore(before);
                    if let Err(e) = other {
                        log::warn!("YouTube Music: {e:#}");
                    }
                    self.notice(Notice::Link(format!("“{}” isn't on Spotify in your country, and YouTube Music has no match.", t.title), "Search YouTube Music".into(), elsewhere::youtube_music_link(&t)));
                    Ok(())
                }
            },
            elsewhere::Resolved::Elsewhere => {
                self.restore(before);
                self.notice(Notice::Link(format!("“{}” isn't on Spotify in your country, on any release.", t.title), "YouTube Music".into(), elsewhere::youtube_music_link(&t)));
                Ok(())
            }
        }
    }

    /// What showed before a song that found no place to play: shown again, paused.
    pub(super) fn restore(&self, mut before: NowPlaying) {
        before.playing = false;
        before.buffering = false;
        before.position_at = Instant::now();
        {
            let mut g = self.inner.lock();
            g.pending_start = None;
            g.stand_in = None;
            g.np = NowPlaying { volume: g.np.volume, ..before };
        }
        self.publish();
    }

    /// Where songs Spotify keeps from this country play next to `index` in `tracks`, found
    /// ahead (Spotify's catalogue and the local library, no search), so they start at once.
    pub(super) fn look_ahead(&self, tracks: &[Track], index: usize) {
        let Some(el) = self.elsewhere.get() else { return };
        let around: Vec<Track> = (index.saturating_sub(1)..(index + 6).min(tracks.len())).filter(|&i| i != index && is_banned(&tracks[i])).map(|i| tracks[i].clone()).collect();
        if around.is_empty() {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let Some(el) = me.elsewhere.get() else { return };
            for t in around {
                el.resolve(&t, false).await;
            }
        });
        let _ = el;
    }

    /// The list row `step` away from the one playing (+1 next, -1 previous), when Liquify
    /// knows the list and plays it in order: (list, row, context).
    pub(super) fn list_step(&self, step: isize) -> Option<(Vec<Track>, usize, Option<String>)> {
        let g = self.inner.lock();
        let to = Self::list_row(&g, step)?;
        let l = g.list.as_ref()?;
        Some((l.tracks.clone(), to, l.context.clone()))
    }

    /// [`Player::list_step`]'s row.
    pub(super) fn list_row(g: &Inner, step: isize) -> Option<usize> {
        let l = g.list.as_ref()?;
        if g.np.shuffle && g.stand_in.is_none() && g.np.source == Source::Spotify {
            return None; // Spotify's shuffled order isn't known here
        }
        let here = match &g.stand_in {
            Some(si) => si.next.checked_sub(1)?,
            None => row_of(&l.tracks, &g.np.target)?,
        };
        here.checked_add_signed(step).filter(|&to| to < l.tracks.len())
    }

    /// What Spotify itself plays next, where that isn't the list's next row: its shuffled order, a
    /// song queued there, its own picks after the list.
    pub(super) fn spotify_order(g: &Inner) -> Option<&Upcoming> {
        let up = Some(&g.spotify_next).filter(|u| g.np.source == Source::Spotify && g.stand_in.is_none() && u.now == g.np.target && !u.next.is_empty())?;
        let row = Self::list_row(g, 1).and_then(|i| g.list.as_ref()?.tracks.get(i));
        // (A song Spotify keeps from here isn't in its queue: Liquify plays it in between.)
        row.is_none_or(|t| !is_banned(t) && !t.is_local() && !t.plays_as(&up.next[0].0.uri)).then_some(up)
    }

    /// Next/Previous in a list Liquify knows: a song Spotify keeps from here is played in
    /// its place (Spotify's own buttons skip it); another song is shown at once and
    /// Spotify moves on (or, after a song from elsewhere, starts it).
    pub(super) async fn step_to(&self, tracks: Vec<Track>, to: usize, context: Option<String>, step: isize) -> Result<()> {
        let elsewhere_now = self.inner.lock().stand_in.is_some() || self.source() == Source::YouTube;
        if is_banned(&tracks[to]) || elsewhere_now || self.own(&tracks[to]) {
            return self.play_index(tracks, to, context).await;
        }
        self.show_now(&tracks[to], PENDING_SKIP);
        self.engine_cmd(json!({"command": if step > 0 { "skip_next" } else { "skip_prev" }})).await
    }

    /// Shuffle as shown, in the web player's words.
    fn shuffle_shown(&self) -> &'static str {
        let np = self.now();
        if np.smart { "smart" } else if np.shuffle { "on" } else { "off" }
    }

    pub(super) fn begin_spotify(&self) {
        self.next_turn();
        let was_local = {
            let mut g = self.inner.lock();
            let w = g.np.source == Source::Local;
            if g.np.source == Source::YouTube {
                self.ytm.stop();
            }
            g.np.source = Source::Spotify;
            g.np.restored = false;
            g.np.buffering = true;
            g.superseded = None;
            w
        };
        if was_local {
            self.local.stop();
        }
        self.publish();
    }

    /// Play a whole Spotify album/playlist/artist: in order from the start (`shuffle`: None),
    /// or shuffled (it's set either way, so Play never shuffles because shuffle was left on).
    pub async fn play_context(&self, uri: &str, shuffle: Option<Mix>) -> Result<()> {
        if self.youtube_all() {
            let tracks = self.songs_of(uri).await?;
            let start = if shuffle.is_some() { rand::random_range(0..tracks.len()) } else { 0 };
            return self.play_list_as(tracks, start, Some(uri.to_string()), shuffle).await;
        }
        {
            let mut g = self.inner.lock();
            g.stand_in = None;
            g.list = None;
            g.started_at = Some(Instant::now());
            g.np.shuffle = shuffle.is_some();
            g.np.smart = shuffle.is_some_and(|m| m != Mix::List);
        }
        self.begin_spotify();
        if self.engine.is_webplayer() {
            return self.start_cmd(json!({"command": "load", "context_uri": uri, "shuffle": self.shuffle_shown()})).await;
        }
        // Shuffle first: Spotify then starts the list at a random song.
        let _ = self.engine_cmd(json!({"command": "set_shuffle", "enabled": shuffle.is_some()})).await;
        self.start_cmd(json!({"command": "load", "context_uri": uri})).await
    }

    /// Play a single Spotify URI (track/episode, or a context).
    pub async fn play_uri(&self, uri: &str) -> Result<()> {
        if self.youtube_all() && is_spotify_song(uri) {
            return self.play_list(self.songs_of(uri).await?, 0, None).await;
        }
        if uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:") {
            {
                let mut g = self.inner.lock();
                g.stand_in = None;
                g.list = None;
                g.started_at = Some(Instant::now());
            }
            self.begin_spotify();
            return self.start_cmd(json!({"command": "load", "uris": [uri], "offset_index": 0})).await;
        }
        self.play_context(uri, None).await
    }
}
