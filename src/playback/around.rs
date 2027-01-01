//! What lies either side of the song playing (covers, Up next, swipes), and getting songs
//! ready before they're asked for.

use super::*;

impl Player {
    /// The songs either side of the one playing, as a swipe reaches them: (previous, next).
    /// Liquify's own queue has its order; else it's the list the song was started from, while
    /// Spotify doesn't shuffle it (its shuffled order isn't known here).
    pub fn neighbors(&self) -> (Option<Track>, Option<Track>) {
        let g = self.inner.lock();
        (Self::there(&g, -1).cloned(), Self::there(&g, 1).cloned())
    }

    pub(super) fn there(g: &Inner, steps: isize) -> Option<&Track> {
        if g.own_order() {
            return g.queue.there(steps);
        }
        if steps > 0
            && let Some(up) = Self::spotify_order(g)
        {
            return up.next.get(steps as usize - 1).map(|(t, _)| t);
        }
        let row = Self::list_row(g, steps).and_then(|i| g.list.as_ref()?.tracks.get(i));
        row.or_else(|| g.spotify_next.prev.as_ref().filter(|_| steps == -1 && g.np.source == Source::Spotify && g.stand_in.is_none() && g.spotify_next.now == g.np.target))
    }

    /// The song after `target` (`dir` -1: before it), one of the next few that way: a second
    /// swipe finds it before the first one's song is reported.
    pub fn beyond(&self, target: &str, dir: isize) -> Option<Track> {
        let g = self.inner.lock();
        let at = (1..9).find(|n| Self::there(&g, n * dir).is_some_and(|t| t.target() == target))?;
        Self::there(&g, (at + 1) * dir).cloned()
    }

    /// The covers of the next `n` songs, as far as they're known here (see `neighbors`).
    pub fn covers_ahead(&self, n: usize) -> Vec<Art> {
        let g = self.inner.lock();
        if g.own_order() {
            return g.queue.upcoming(n).into_iter().map(|t| t.art.clone()).collect();
        }
        Self::spotify_upcoming(&g, n).into_iter().map(|t| t.art.clone()).collect()
    }

    /// The next `n` songs Spotify's player plays.
    fn spotify_upcoming(g: &Inner, n: usize) -> Vec<&Track> {
        match Self::spotify_order(g) {
            Some(up) => up.next.iter().take(n).map(|(t, _)| t).collect(),
            None => Self::list_rows_ahead(g).take(n).map(|(_, t)| t).collect(),
        }
    }

    /// Shows `t` as playing at once (Spotify takes a moment to start it); the player's
    /// reports are held back until it says `t` plays, or `wait` passes.
    pub(super) fn show_now(&self, t: &Track, wait: std::time::Duration) {
        {
            let mut g = self.inner.lock();
            let np = &mut g.np;
            np.title = t.title.clone();
            np.artist = t.artist_names();
            np.main_artist = main_artist(t);
            np.album = t.album.clone();
            // The list's thumbnail, as the sharp rendition Now Playing needs.
            match &t.art {
                Art::Url(u) => np.art = Art::Url(crate::core::model::sharper_url(u, 640)),
                a => np.art = a.clone(),
            }
            np.target = t.uri.clone();
            np.can_seek = !radio::is_radio(&t.uri);
            np.album_uri = t.album_uri.clone();
            np.artist_uri = artist_uri(t);
            np.duration_ms = t.duration_ms;
            np.position_ms = 0;
            np.position_at = Instant::now();
            np.playing = true;
            np.buffering = true;
            np.ad = false;
            g.pending_start = Some((t.title.clone(), Instant::now() + wait));
            g.unheard = true;
        }
        self.publish();
    }

    /// A swipe on the playing song: on to the next (`dir` > 0) or the previous one. The
    /// song the swipe showed plays (shown at once), and back always goes to the previous
    /// song: a swipe never just restarts the current one, as the Previous button does.
    pub async fn swipe(&self, dir: i32) -> Result<()> {
        if dir > 0 {
            return self.next().await;
        }
        self.inner.lock().broken.0 = 0;
        self.take_back();
        let before = {
            let mut g = self.inner.lock();
            match g.np.source {
                Source::None => return Ok(()),
                _ if g.own_order() => Some(g.queue.prev().cloned()),
                _ => None,
            }
        };
        if let Some(prev) = before {
            if let Some(t) = prev {
                self.load_own(&t);
            }
            return Ok(());
        }
        // A song Spotify's player doesn't have, on either side of this step: Liquify starts the
        // one before.
        let elsewhere = {
            let g = self.inner.lock();
            g.np.source != Source::Spotify || g.stand_in.is_some() || g.back_to.is_some()
        };
        let prev = self.neighbors().0;
        if elsewhere || prev.as_ref().is_some_and(is_banned) {
            return self.back(false).await;
        }
        // Spotify's Previous restarts a song past its first seconds (a second press
        // goes back), like the button everywhere: read where it is before anything moves.
        let past_start = self.now().position_now() > 2500;
        if let Some(t) = prev {
            self.show_now(&t, PENDING_SKIP);
        }
        if past_start && !self.engine.is_webplayer() {
            self.engine_cmd(json!({"command": "skip_prev"})).await?;
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        self.engine_cmd(json!({"command": "skip_prev"})).await
    }

    /// The songs after the one playing with Spotify: the rest of the list it was started from
    /// (also after one in place of one of its songs), or what its web player says comes next.
    /// (An ad can come in between.)
    pub fn list_upcoming(&self, n: usize) -> Vec<Track> {
        let g = self.inner.lock();
        Self::spotify_upcoming(&g, n).into_iter().cloned().collect()
    }

    pub(super) fn list_rows_ahead(g: &Inner) -> impl Iterator<Item = (usize, &Track)> {
        let next = Self::list_row(g, 1).unwrap_or(usize::MAX);
        g.list.iter().flat_map(|l| l.tracks.iter().enumerate()).skip(next).filter(|(_, t)| !t.is_local())
    }

    /// Plays the `i`-th of [`Player::list_upcoming`]; the list goes on after it.
    pub async fn list_jump(&self, i: usize) -> Result<()> {
        let theirs = Self::spotify_order(&self.inner.lock()).and_then(|u| u.next.get(i).cloned());
        if let Some((t, uid)) = theirs {
            self.show_now(&t, PENDING_SKIP);
            return self.engine_cmd(json!({"command": "queue_jump", "uri": t.uri, "uid": uid})).await;
        }
        let to = {
            let g = self.inner.lock();
            Self::list_rows_ahead(&g).nth(i).map(|(row, _)| row).zip(g.list.clone())
        };
        let Some((row, l)) = to else { return Ok(()) };
        self.play_index(l.tracks, row, l.context).await
    }

    /// Someone is at Liquify (window focused, pointer over it): Spotify's
    /// player starts ahead of the first song, and one stopped while idle
    /// gets ready to play on (see [`Engine::prewarm`]). Not while local
    /// music plays.
    pub async fn prewarm(&self) {
        self.prewarm_if(false).await
    }

    /// The songs behind a Spotify link (see [`elsewhere::Elsewhere::tracks_of`]).
    pub(super) async fn songs_of(&self, uri: &str) -> Result<Vec<Track>> {
        let el = self.elsewhere.get().ok_or_else(|| anyhow!("Sign in to Spotify first"))?;
        let tracks = el.tracks_of(uri).await?;
        if tracks.is_empty() { Err(anyhow!("Nothing to play here")) } else { Ok(tracks) }
    }

    /// More of the Spotify list `context` came in while it plays from Liquify's own queue
    /// (a long one loads page by page): its songs from `offset` on. Whether they joined.
    pub fn list_grew(&self, context: &str, offset: usize, tracks: &[Track]) -> bool {
        let next = {
            let mut g = self.inner.lock();
            match &mut g.own_context {
                Some((c, rows)) if c == context && *rows == offset => *rows += tracks.len(),
                _ => return false,
            }
            let had = g.queue.peek_next().map(|t| t.target().to_string());
            g.queue.extend(tracks.iter().filter(|t| self.own(t)).cloned().collect());
            g.queue.peek_next().cloned().filter(|t| had.as_deref() != Some(t.target()))
        };
        if next.is_some() {
            self.set_next_own(next.as_ref());
        }
        self.notice(Notice::QueueChanged);
        true
    }

    /// A list just opened (`rows`): its first songs, the ones on screen, are looked for on
    /// YouTube Music now, once each ever, so that a tap on one starts ~0.5 s sooner (a
    /// phone has no pointer resting on a row first).
    pub fn look_up(&self, rows: &[Track]) {
        let todo: Vec<Track> = rows.iter().take(8).filter(|t| (is_spotify_song(&t.uri) || soundcloud::is_preview(&t.id)) && self.own(t) && !youtube::looked_up(&t.uri)).cloned().collect();
        if todo.is_empty() {
            return;
        }
        let yt = self.youtube.clone();
        tokio::spawn(async move {
            for t in todo {
                if yt.match_song(&t).await.is_err() {
                    return;
                }
            }
        });
    }

    /// `t` is likely played next (hovered, or first in what's shown): what it needs from
    /// YouTube Music is looked up now, so it starts sooner.
    pub fn warm(&self, t: &Track) {
        if t.is_local() || radio::is_radio(&t.uri) || !self.own(t) {
            return;
        }
        let (yt, t) = (self.youtube.clone(), t.clone());
        tokio::spawn(async move {
            if let Ok(Some(id)) = yt.match_song(&t).await {
                yt.warm(&id);
            }
        });
    }

    pub async fn prewarm_if(&self, sure: bool) {
        if self.youtube_all() || self.youtube_first.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let local_playing = {
            let g = self.inner.lock();
            matches!(g.np.source, Source::Local | Source::YouTube) && g.np.playing
        };
        if !local_playing && self.engine.web_cold() {
            self.engine.prewarm_if(sure).await;
        }
    }

    /// Spotify Free: have the (already running) web player open a list in
    /// the background, so a song picked from it starts sooner. Never starts
    /// the web player, never interrupts a start or a search.
    pub async fn web_prefetch(&self, uri: String) {
        if !self.engine.is_webplayer() || self.youtube_all() {
            return;
        }
        if let Err(e) = self.engine.send(json!({"command": "prefetch", "uri": uri})).await {
            log::debug!("prefetch: {e:#}");
        }
    }
}
