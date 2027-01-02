//! Play, pause, next, previous, seek and volume.

use super::*;

impl Player {
    pub async fn toggle(&self) -> Result<()> {
        let np = self.now();
        if np.playing { self.pause().await } else { self.play().await }
    }

    pub async fn play(&self) -> Result<()> {
        self.inner.lock().paused_at = None;
        match self.source() {
            Source::Local if self.inner.lock().np.restored || self.gone() || (radio::is_radio(&self.now().target) && !self.now().playing) => {
                // The song shown since the start: it goes on where it stopped.
                let (t, pos) = {
                    let mut g = self.inner.lock();
                    g.np.restored = false;
                    g.np.playing = true;
                    g.np.buffering = true;
                    (g.queue.current().cloned(), g.np.position_ms)
                };
                let Some(t) = t else { return Err(anyhow!("Pick something to play")) };
                self.publish();
                self.load_own_from(&t, pos);
                Ok(())
            }
            Source::Local => {
                // A YouTube Music song still on its way starts playing once it's in.
                let waiting = {
                    let mut g = self.inner.lock();
                    let w = g.np.buffering;
                    if w {
                        g.np.playing = true;
                    }
                    w
                };
                if waiting {
                    self.publish();
                }
                self.local.play();
                Ok(())
            }
            // Everything plays from YouTube Music now, and Spotify's player stopped with a
            // song in it (one it plays for want of a match stays its own).
            Source::Spotify if self.youtube_all() && is_spotify_song(&self.now().target) && self.inner.lock().stand_in.is_none() => self.move_to_youtube().await,
            // Spotify's page is still setting up its player (right after
            // it starts, e.g. after sign-in): the play waits for it there,
            // shown as starting rather than as nothing happening.
            Source::Spotify if self.engine.web_play_waits() && !self.now().title.is_empty() => {
                {
                    let mut g = self.inner.lock();
                    g.np.playing = true;
                    g.np.buffering = true;
                    g.pending_start = Some((g.np.title.clone(), Instant::now() + PENDING_WAKE));
                }
                self.publish();
                self.start_cmd(json!({"command": "play"})).await
            }
            Source::Spotify if self.engine.resume_wakes() => {
                // Spotify's player was stopped while idle: it starts again
                // and plays on from there (a few seconds), shown as starting.
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = true;
                    g.np.buffering = true;
                    g.pending_start = Some((g.np.title.clone(), Instant::now() + PENDING_WAKE));
                }
                self.publish();
                self.start_cmd(json!({"command": "play"})).await
            }
            Source::Spotify if self.now().playing => self.engine_cmd(json!({"command": "play"})).await,
            // (Watched: its page can sit there deaf to Play, seen after a phone froze Liquify.)
            Source::Spotify => self.start_cmd(json!({"command": "play"})).await,
            Source::YouTube if self.ytm.is_running() => {
                self.ytm.act("play", None);
                Ok(())
            }
            // Its player went while paused: the song is found again and goes on from there.
            Source::YouTube => {
                let (si, pos) = {
                    let g = self.inner.lock();
                    (g.stand_in.as_ref().map(|si| (si.tracks.clone(), si.next.saturating_sub(1), si.context.clone(), si.own)), g.np.position_now())
                };
                let Some((tracks, index, context, own)) = si else { return Err(anyhow!("Pick something to play")) };
                if !self.play_from_youtube(tracks, index, context, own).await? {
                    return Err(anyhow!("YouTube Music didn't find the song again"));
                }
                if pos > 5000 {
                    self.ytm.act("seek", Some(pos as f64 / 1000.0));
                }
                Ok(())
            }
            Source::None => Err(anyhow!("Pick something to play")),
        }
    }

    /// The song paused was still downloading, and that was given up meanwhile.
    pub(super) fn gone(&self) -> bool {
        let playing = self.now().playing;
        self.local.state().path.is_some_and(|p| !playing && youtube::is_audio_file(&p) && !p.exists() && !youtube::downloading(&p))
    }

    pub async fn pause(&self) -> Result<()> {
        {
            let mut g = self.inner.lock();
            g.paused_at = Some(Instant::now());
            g.start_watch = None;
        }
        match self.source() {
            Source::Local => {
                // (Shown at once: a song still on its way has no player to say so yet.)
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = false;
                }
                self.publish();
                self.local.pause();
                // (Play goes on with what's on the air then.)
                radio::leave();
                self.save_queue();
                Ok(())
            }
            Source::Spotify => {
                // A start still being confirmed (or a player starting
                // again) is shown paused at once: its reports would be
                // skipped until it played.
                let shown = {
                    let mut g = self.inner.lock();
                    let had = g.pending_start.take().is_some();
                    if had {
                        g.np.playing = false;
                        g.np.buffering = false;
                    }
                    had
                };
                if shown {
                    self.publish();
                }
                self.engine_cmd(json!({"command": "pause"})).await
            }
            Source::YouTube => {
                {
                    let mut g = self.inner.lock();
                    g.np.position_ms = g.np.position_now();
                    g.np.position_at = Instant::now();
                    g.np.playing = false;
                    g.np.buffering = false;
                }
                self.publish();
                self.ytm.act("pause", None);
                self.ytm.close_if_unused(std::time::Duration::from_secs(120));
                Ok(())
            }
            Source::None => Ok(()),
        }
    }

    pub async fn next(&self) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        self.take_back();
        match self.source() {
            Source::Local => {
                let (last, next) = {
                    let mut g = self.inner.lock();
                    let last = g.queue.current().cloned().filter(|t| !t.is_local());
                    let next = g.queue.next(false).cloned();
                    if next.is_none() && g.stand_in.is_none() {
                        self.local.pause();
                        if last.is_some() {
                            g.np.playing = false;
                            g.at_end = Some(self.turn.load(std::sync::atomic::Ordering::Relaxed));
                        }
                    }
                    (last, next)
                };
                match next {
                    Some(t) => self.load_own(&t),
                    // In place of a Spotify song: its list goes on.
                    None if self.inner.lock().stand_in.is_some() => self.stand_in_over(),
                    // The end of a YouTube Music list: its radio goes on.
                    None => {
                        if let Some(last) = last {
                            self.radio_after(last, true);
                        }
                    }
                }
                Ok(())
            }
            Source::Spotify | Source::YouTube => {
                let theirs = Self::spotify_order(&self.inner.lock()).map(|u| u.next[0].0.clone());
                if let Some(t) = theirs {
                    self.show_now(&t, PENDING_SKIP);
                    return self.engine_cmd(json!({"command": "skip_next"})).await;
                }
                if let Some((tracks, to, context)) = self.list_step(1) {
                    if self.source() == Source::YouTube {
                        self.ytm.stop();
                    }
                    let leaving = self.inner.lock().stand_in.as_ref().map(|si| (tracks.clone(), si.next - 1, context.clone()));
                    let r = self.step_to(tracks, to, context, 1).await;
                    if leaving.is_some() {
                        self.inner.lock().back_to = leaving;
                    }
                    return r;
                }
                match self.source() {
                    // The list goes on (its next song Spotify plays here).
                    Source::YouTube => {
                        self.youtube_over();
                        Ok(())
                    }
                    _ => {
                        self.engine_cmd(json!({"command": "skip_next"})).await
                    }
                }
            }
            Source::None => Ok(()),
        }
    }

    pub async fn prev(&self) -> Result<()> {
        self.inner.lock().broken.0 = 0;
        if self.now().position_now() <= 3000 {
            self.take_back();
        }
        match self.source() {
            Source::Local => {
                // Like every player: restart the track unless we're at its start.
                if self.now().position_now() > 3000 {
                    return self.seek(0).await;
                }
                if self.inner.lock().stand_in.is_some() {
                    return self.back(false).await;
                }
                let prev = self.inner.lock().queue.prev().cloned();
                if let Some(t) = prev {
                    self.load_own(&t);
                }
                Ok(())
            }
            // Past its first seconds, Previous starts the song over (as everywhere).
            Source::Spotify | Source::YouTube => self.back(self.now().position_now() > 3000).await,
            Source::None => Ok(()),
        }
    }

    /// Previous through a web player: the song over (`past_start`), or the one before it.
    pub(super) async fn back(&self, past_start: bool) -> Result<()> {
        let back = if past_start { None } else { self.inner.lock().back_to.take() };
        if let Some((tracks, to, context)) = back {
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
            return self.play_index(tracks, to, context).await;
        }
        if !past_start && let Some((tracks, to, context)) = self.list_step(-1) {
            if self.source() == Source::YouTube {
                self.ytm.stop();
            }
            return self.step_to(tracks, to, context, -1).await;
        }
        match self.source() {
            Source::YouTube => {
                self.ytm.act("seek", Some(0.0));
                Ok(())
            }
            // (The web player's step always goes back.)
            _ if past_start && self.engine.is_webplayer() => self.seek(0).await,
            _ => self.engine_cmd(json!({"command": "skip_prev"})).await,
        }
    }

    pub async fn seek(&self, ms: u64) -> Result<()> {
        if radio::is_radio(&self.now().target) {
            return Ok(()); // (a media key: what's on the air has no places)
        }
        let ms = {
            let mut g = self.inner.lock();
            // (A media key or another program can ask for a place past the end.)
            let ms = if g.np.duration_ms > 0 { ms.min(g.np.duration_ms) } else { ms };
            g.np.position_ms = ms;
            g.np.position_at = Instant::now();
            ms
        };
        self.publish();
        self.save_position(); // (killed right after it, Liquify went back to before the jump)
        match self.source() {
            Source::Local => {
                // A streamed song that isn't all in yet starts again there, as soon as it's in
                // up to that place (one asked for this moment too: its seek was lost).
                let (song, on, fresh) = {
                    let g = self.inner.lock();
                    (g.queue.current().cloned(), g.np.playing, g.loading && !g.resuming)
                };
                if let Some(t) = song.as_ref().filter(|t| on && !t.is_local() && !media_path(t).exists()) {
                    self.load_own_from(t, ms.max(1));
                    if fresh {
                        // (Its first start still: it counts as played.)
                        self.inner.lock().resuming = false;
                    }
                    return Ok(());
                }
                // (Paused: Play goes on from there.)
                if song.is_some_and(|t| !t.is_local() && !media_path(&t).exists()) {
                    let mut g = self.inner.lock();
                    g.np.restored = true;
                    g.np.buffering = false;
                    return Ok(());
                }
                self.local.seek(ms);
                Ok(())
            }
            Source::Spotify => self.engine_cmd(json!({"command": "seek", "position_ms": ms})).await,
            Source::YouTube => {
                self.ytm.act("seek", Some(ms as f64 / 1000.0));
                Ok(())
            }
            Source::None => Ok(()),
        }
    }

    pub async fn seek_by(&self, delta_ms: i64) -> Result<()> {
        let np = self.now();
        let target = (np.position_now() as i64 + delta_ms).clamp(0, np.duration_ms as i64) as u64;
        self.seek(target).await
    }

    /// The web players do what's past 100 % in their pages.
    pub(super) fn tell_louder(&self) {
        if let Some(w) = self.engine.web() {
            w.louder();
        }
        self.ytm.louder();
    }

    pub async fn set_volume(&self, v: u8) -> Result<()> {
        self.set_volume_persist(v, true).await
    }

    /// Sets the volume; `persist` saves it as the local engine's default.
    /// A drag sends many of these: the UI coalesces them and saves once.
    pub async fn set_volume_persist(&self, v: u8, persist: bool) -> Result<()> {
        let v = v.min(louder::most());
        self.inner.lock().np.volume = v;
        louder::set_volume(v);
        self.publish();
        self.tell_louder();
        // Android: the phone's media volume, for every source (Spotify's page included).
        #[cfg(target_os = "android")]
        {
            let _ = persist;
            crate::android::set_media_volume(v);
            return Ok(());
        }
        self.local.volume(v);
        self.engine.set_volume_hint(v);
        if persist {
            if config::load_settings().local_volume != v {
                let _ = config::change_settings(|s| s.local_volume = v);
            }
        }
        if self.source() == Source::Spotify {
            self.engine_cmd(json!({"command": "set_volume", "volume": v})).await?;
        }
        self.ytm.volume(v);
        Ok(())
    }

    /// The phone's media volume changed (its keys, a headset, the system panel): the
    /// slider shows it. Nothing is sent back.
    #[cfg(target_os = "android")]
    pub fn volume_from_system(&self, v: u8) {
        let shown = self.inner.lock().np.volume;
        let v = louder::reported(shown, v);
        if shown != v {
            self.inner.lock().np.volume = v;
            louder::set_volume(v);
            self.publish();
            self.tell_louder();
        }
    }
}
