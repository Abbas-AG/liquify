//! Shuffle, repeat, and changes to the queue by hand.

use super::*;

impl Player {
    pub async fn set_shuffle(&self, on: bool) -> Result<()> {
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": on})).await,
            _ => {
                let next = {
                    let mut g = self.inner.lock();
                    g.queue.set_shuffle(on);
                    g.np.shuffle = on;
                    g.np.smart = g.queue.smart;
                    self.level.set_albums(g.queue.albums());
                    g.queue.peek_next().cloned()
                };
                self.set_next_own(next.as_ref());
                self.notice(Notice::QueueChanged);
                self.publish();
                Ok(())
            }
        }
    }

    /// Smart Shuffle on or off (off leaves plain shuffle on). Spotify: its
    /// own Smart Shuffle, for the lists it allows it on (its player says
    /// when one doesn't; shuffle stays on then). Local music: songs from
    /// the library that suit the list, one after every three of its own.
    pub async fn set_smart_shuffle(&self, on: bool) -> Result<()> {
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.engine_cmd(json!({"command": "set_shuffle", "enabled": true, "smart": on})).await,
            _ => {
                let picks = if on { self.local_picks().await } else { vec![] };
                if on && picks.is_empty() {
                    self.apply_local_smart(false, vec![]);
                    return Err(anyhow!("Smart Shuffle found no songs that suit this list"));
                }
                self.apply_local_smart(on, picks);
                Ok(())
            }
        }
    }

    /// Songs to mix into the list playing on Liquify's own engine (Smart Shuffle): from the
    /// library for local files, YouTube Music's radio for songs that play from there.
    pub(super) async fn local_picks(&self) -> Vec<Track> {
        let (list, now) = {
            let g = self.inner.lock();
            (g.queue.list().to_vec(), g.queue.current().cloned())
        };
        if let Some(t) = now.filter(|t| !t.is_local()) {
            let Ok(Some(id)) = self.youtube.match_song(&t).await else { return vec![] };
            let n = (list.len() / queue::SMART_EVERY).clamp(4, 40);
            let have: std::collections::HashSet<String> = list.iter().filter_map(youtube::id_of).collect();
            let radio = self.youtube.radio(&id).await.unwrap_or_default();
            return radio.into_iter().filter(|t| youtube::id_of(t).is_none_or(|id| !have.contains(&id))).take(n).collect();
        }
        let lib = self.library.clone();
        tokio::task::spawn_blocking(move || {
            let (all, plays) = {
                let l = lib.lock();
                (l.tracks(None).unwrap_or_default(), l.play_counts().unwrap_or_default())
            };
            let paths: std::collections::HashSet<&str> = list.iter().map(|t| t.path.as_str()).collect();
            let seeds: Vec<_> = all.iter().filter(|t| paths.contains(t.path.as_str())).cloned().collect();
            let n = (list.len() / queue::SMART_EVERY).clamp(4, 40);
            crate::core::recommend::local_picks(&all, &seeds, &Default::default(), &plays, n, rand::random()).iter().map(|t| t.to_track()).collect()
        })
        .await
        .unwrap_or_default()
    }

    pub(super) fn apply_local_smart(&self, on: bool, picks: Vec<Track>) {
        let next = {
            let mut g = self.inner.lock();
            if g.np.source == Source::Spotify && !g.own_queue() {
                return;
            }
            g.queue.set_smart(on, picks);
            g.np.smart = g.queue.smart;
            g.np.shuffle = g.queue.shuffle;
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
        self.publish();
    }

    /// Up next (local music), each with whether Smart Shuffle added it.
    pub fn local_upcoming_marked(&self, max: usize) -> Vec<(Track, bool)> {
        let g = self.inner.lock();
        g.queue.upcoming(max).into_iter().map(|t| (t.clone(), g.queue.is_pick(t))).collect()
    }

    pub async fn cycle_repeat(&self) -> Result<()> {
        let next = self.now().repeat.cycle();
        self.set_repeat(next).await
    }

    /// Sets repeat to `next` (the UI asks for the mode after the one it
    /// shows, not after whatever the engine last reported).
    pub async fn set_repeat(&self, next: Repeat) -> Result<()> {
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.spotify_repeat(next).await,
            _ => {
                let n = {
                    let mut g = self.inner.lock();
                    g.queue.repeat = next;
                    g.np.repeat = next;
                    g.queue.peek_next().cloned()
                };
                self.set_next_own(n.as_ref());
                self.publish();
                Ok(())
            }
        }
    }

    pub(super) async fn spotify_repeat(&self, next: Repeat) -> Result<()> {
        if self.engine.is_webplayer() {
            let mode = match next {
                Repeat::Off => "off",
                Repeat::All => "all",
                Repeat::One => "one",
            };
            return self.engine_cmd(json!({"command": "set_repeat", "mode": mode})).await;
        }
        self.engine_cmd(json!({"command": "set_repeat_context", "enabled": next != Repeat::Off})).await?;
        self.engine_cmd(json!({"command": "set_repeat_track", "enabled": next == Repeat::One})).await
    }

    pub async fn add_to_queue(&self, t: Track) -> Result<()> {
        if self.own(&t) || self.can_play_next(&t) {
            if self.now().queue_source() != Source::Local {
                return Err(anyhow!("Play something first, then add songs to the queue"));
            }
            let next = {
                let mut g = self.inner.lock();
                g.queue.add_next(t);
                g.queue.peek_next().cloned()
            };
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
            return Ok(());
        }
        // (Spotify's player has a queue of its own, which doesn't play now.)
        if self.now().queue_source() == Source::Local {
            return Err(anyhow!("Spotify plays this song, so it can't join the queue playing now. Settings → Playback → Play everything from YouTube Music lets it"));
        }
        self.engine_cmd(json!({"command": "add_to_queue", "uri": t.uri})).await?;
        self.notice(Notice::QueueChanged);
        Ok(())
    }

    /// Someone paused it: nothing was started or played since.
    pub fn held(&self) -> bool {
        let g = self.inner.lock();
        g.paused_at.is_some_and(|p| g.last_load.max(g.started_at).is_none_or(|s| s < p))
    }

    /// For a Jam's guest: `next` comes after the song playing, whatever did before.
    pub fn follow_with(&self, next: Vec<Track>) {
        let first = {
            let mut g = self.inner.lock();
            g.queue.follow_with(next);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(first.as_ref());
        self.notice(Notice::QueueChanged);
    }

    /// Whether "Play next" can be offered: Liquify's own queue plays, and can play `t`.
    pub fn can_play_next(&self, t: &Track) -> bool {
        self.now().queue_source() == Source::Local && (self.own(t) || youtube::is_downloaded(&t.uri))
    }

    /// `t` right after the song playing (`from`: its place in the queue, when it's there already).
    pub fn play_next(&self, t: Track, from: Option<usize>) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.play_next(t, from);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    /// A whole list into the queue: right after the song playing (`first`), or behind what
    /// was added before. How many of its songs went in: those Liquify's own queue can play.
    pub fn queue_list(&self, list: Vec<Track>, first: bool) -> usize {
        let songs: Vec<Track> = list.into_iter().filter(|t| self.can_play_next(t)).collect();
        let n = songs.len();
        let next = {
            let mut g = self.inner.lock();
            g.queue.add_list(songs, first);
            g.queue.peek_next().cloned()
        };
        if n > 0 {
            self.set_next_own(next.as_ref());
            self.notice(Notice::QueueChanged);
        }
        n
    }

    /// Upcoming local tracks (Spotify's queue comes from the Web API).

    pub fn local_jump(&self, idx: usize) {
        let t = self.inner.lock().queue.jump(idx).cloned();
        if let Some(t) = t {
            self.load_own(&t);
        }
    }

    pub fn local_remove(&self, idx: usize) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.remove_upcoming(idx);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    pub fn local_move(&self, from: usize, to: usize) {
        let next = {
            let mut g = self.inner.lock();
            g.queue.move_upcoming(from, to);
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
    }

    pub fn local_clear(&self) {
        let mut g = self.inner.lock();
        g.queue.clear_upcoming();
        drop(g);
        self.local.set_next(None);
        self.notice(Notice::QueueChanged);
    }
}
