//! Shuffle, repeat, and changes to the queue by hand.

use super::*;

/// `n` songs of `list` that `fit`: the one playing, and others from all over it.
fn some_of(list: &[Track], now: Option<&Track>, n: usize, fit: impl Fn(&Track) -> bool) -> Vec<Track> {
    use rand::seq::SliceRandom;
    let mut others: Vec<&Track> = list.iter().filter(|t| fit(t) && now.is_none_or(|n| n.target() != t.target())).collect();
    others.shuffle(&mut rand::rng());
    now.filter(|t| fit(t)).into_iter().chain(others).take(n).cloned().collect()
}

/// One of each in turn: the first of every list, then the second …
fn taking_turns(lists: Vec<Vec<Track>>) -> Vec<Track> {
    let mut all: Vec<(usize, Track)> = lists.into_iter().flat_map(|l| l.into_iter().enumerate()).collect();
    all.sort_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, t)| t).collect()
}

/// The first `n` of `songs` that aren't in `list`, nor there under another ID (another
/// release, or the other service's), each once.
pub(super) fn new_songs(songs: Vec<Track>, list: &[Track], n: usize) -> Vec<Track> {
    let name = |t: &Track| (crate::core::native::core_title(&t.title), t.artists.first().map(|(a, _)| a.to_lowercase()).unwrap_or_default());
    let mut have: std::collections::HashSet<_> = list.iter().map(name).collect();
    songs.into_iter().filter(|t| t.playable && have.insert(name(t))).take(n).collect()
}

impl Player {
    pub async fn set_shuffle(&self, on: bool) -> Result<()> {
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.spotify_shuffle(on, false).await,
            _ => {
                let next = {
                    let mut g = self.inner.lock();
                    g.mix_turn += 1;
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

    /// What shuffle mixes in from here on, with shuffle on. Spotify's player has its own Smart
    /// Shuffle, for the lists it allows it on (it says when one doesn't; shuffle stays on
    /// then). On Liquify's own queue: one suggested song after every three of the list's.
    /// With Spotify's, only Spotify's songs play: of a mixed list, and after it.
    pub async fn set_mix(&self, mix: Mix) -> Result<()> {
        self.inner.lock().mix = mix;
        match self.now().queue_source() {
            Source::YouTube => Ok(()),
            Source::Spotify => self.spotify_shuffle(true, mix != Mix::List).await,
            _ => {
                self.set_shuffle(true).await?;
                let turn = self.inner.lock().mix_turn;
                self.mix_in(mix, turn).await
            }
        }
    }

    /// Suggested songs into the shuffled queue, unless another list or another choice came
    /// meanwhile (`turn` is no longer the latest).
    pub(super) async fn mix_in(&self, mix: Mix, turn: u64) -> Result<()> {
        let picks = self.suggested(mix).await;
        if self.inner.lock().mix_turn != turn {
            return Ok(());
        }
        let none = picks.is_empty();
        self.apply_local_smart(!none, picks);
        if none && mix != Mix::List { Err(anyhow!("No suggestions for this list right now: only its own songs are shuffled")) } else { Ok(()) }
    }

    /// Songs suggested for the list playing on Liquify's own queue, for `mix`: none it already
    /// has, and none twice.
    pub(super) async fn suggested(&self, mix: Mix) -> Vec<Track> {
        let (list, all, now, context) = {
            let g = self.inner.lock();
            (g.queue.list().to_vec(), g.queue.all().to_vec(), g.queue.current().cloned(), g.own_context.as_ref().map(|(c, _)| c.clone()).unwrap_or_default())
        };
        let n = (list.len() / queue::SMART_EVERY).clamp(4, 40);
        let (spotify, youtube) = match mix {
            Mix::List => return vec![],
            Mix::Library => return self.library_picks(list, n).await,
            Mix::Spotify => (n, 0),
            Mix::YouTube => (0, n),
            Mix::Both => (n.div_ceil(2), n.div_ceil(2)),
        };
        // (More than wanted: some are in the list already.)
        let from_spotify = async {
            let seeds: Vec<String> = some_of(&list, now.as_ref(), 50, |t| t.uri.starts_with("spotify:track:")).iter().map(|t| t.uri.clone()).collect();
            let have: Vec<String> = all.iter().filter(|t| t.uri.starts_with("spotify:track:")).map(|t| t.uri.clone()).collect();
            match self.elsewhere.get().filter(|_| spotify > 0 && !seeds.is_empty()) {
                Some(el) => el.recommended(&context, &seeds, &have, spotify + 10).await.unwrap_or_else(|e| {
                    log::info!("Spotify's suggestions: {e:#}");
                    vec![]
                }),
                None => vec![],
            }
        };
        let from_youtube = async {
            let mut out = vec![];
            if youtube == 0 {
                return vec![];
            }
            // The radios of three of its songs, one after another.
            for t in some_of(&list, now.as_ref(), 3, |t| !t.is_local()) {
                match self.youtube.match_song(&t).await {
                    Ok(Some(id)) => out.push(self.youtube.radio(&id).await.unwrap_or_default()),
                    Ok(None) => {}
                    Err(e) => log::info!("YouTube Music's suggestions: {e:#}"),
                }
            }
            taking_turns(out)
        };
        let (a, b) = tokio::join!(from_spotify, from_youtube);
        let (a, b) = (new_songs(a, &list, spotify), new_songs(b, &list, youtube));
        new_songs(taking_turns(vec![a, b]), &list, n)
    }

    /// Songs of the listener's own that suit `list`.
    async fn library_picks(&self, list: Vec<Track>, n: usize) -> Vec<Track> {
        let lib = self.library.clone();
        tokio::task::spawn_blocking(move || {
            let (all, plays) = {
                let l = lib.lock();
                (l.tracks(None).unwrap_or_default(), l.play_counts().unwrap_or_default())
            };
            let paths: std::collections::HashSet<&str> = list.iter().map(|t| t.path.as_str()).collect();
            let seeds: Vec<_> = all.iter().filter(|t| paths.contains(t.path.as_str())).cloned().collect();
            crate::core::recommend::local_picks(&all, &seeds, &Default::default(), &plays, n, rand::random()).iter().map(|t| t.to_track()).collect()
        })
        .await
        .unwrap_or_default()
    }

    /// What shuffle can play for `tracks`, the list alone first: only what works for them, with
    /// the accounts signed in (`spotify`, and `premium`).
    pub fn mixes(&self, tracks: &[Track], spotify: bool, premium: bool) -> Vec<Mix> {
        let smart = |on: bool| if on { vec![Mix::List, Mix::Spotify] } else { vec![Mix::List] };
        if tracks.is_empty() {
            smart(false)
        } else if tracks.iter().all(|t| t.is_local()) {
            vec![Mix::List, Mix::Library]
        } else if self.youtube_all() && spotify && tracks.iter().any(|t| t.uri.starts_with("spotify:track:")) {
            vec![Mix::List, Mix::Spotify, Mix::YouTube, Mix::Both]
        } else if tracks.iter().all(|t| self.own(t)) {
            vec![Mix::List, Mix::YouTube]
        } else {
            smart(premium)
        }
    }

    /// [`Player::mixes`] of what plays now.
    pub fn mixes_now(&self, spotify: bool, premium: bool) -> Vec<Mix> {
        let np = self.now();
        match np.queue_source() {
            Source::Local => self.mixes(self.inner.lock().queue.list(), spotify, premium),
            // (Its player says when a list can't have it.)
            Source::Spotify if np.smart_ok != Some(false) => vec![Mix::List, Mix::Spotify],
            _ => vec![Mix::List],
        }
    }

    /// Music goes on after a list with YouTube Music's radio, or ends with it.
    pub fn set_keep_playing(&self, on: bool) {
        let (next, last) = {
            let mut g = self.inner.lock();
            if !on {
                g.queue.drop_radio();
            }
            (g.queue.peek_next().cloned(), g.queue.ending().cloned().filter(|_| on && g.np.source == Source::Local))
        };
        if let Some(last) = last {
            self.radio_after(last, false);
        } else if self.now().queue_source() == Source::Local {
            self.set_next_own(next.as_ref());
        }
        self.notice(Notice::QueueChanged);
    }

    pub(super) fn apply_local_smart(&self, on: bool, picks: Vec<Track>) {
        let next = {
            let mut g = self.inner.lock();
            if g.np.source == Source::Spotify && !g.own_queue() {
                return;
            }
            g.queue.only_spotify = g.mix == Mix::Spotify;
            g.queue.set_smart(on, picks);
            g.np.smart = g.queue.smart;
            g.np.shuffle = g.queue.shuffle;
            g.queue.peek_next().cloned()
        };
        self.set_next_own(next.as_ref());
        self.notice(Notice::QueueChanged);
        self.publish();
    }

    /// Up next (Liquify's own queue), each with whether it's the list's own, suggested or the
    /// radio's.
    pub fn local_upcoming_marked(&self, max: usize) -> Vec<(Track, Origin)> {
        let g = self.inner.lock();
        g.queue.upcoming_from(max).into_iter().map(|(t, o)| (t.clone(), o)).collect()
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
                    if next == Repeat::All {
                        g.queue.drop_radio();
                    }
                    g.queue.peek_next().cloned()
                };
                self.set_next_own(n.as_ref());
                self.publish();
                Ok(())
            }
        }
    }

    /// (Noted at once: a song picked right after takes it along.)
    async fn spotify_shuffle(&self, on: bool, smart: bool) -> Result<()> {
        {
            let mut g = self.inner.lock();
            (g.np.shuffle, g.np.smart) = (on, smart);
        }
        self.engine_cmd(json!({"command": "set_shuffle", "enabled": on, "smart": smart})).await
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
