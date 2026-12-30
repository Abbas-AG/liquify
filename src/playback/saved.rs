//! The queue and the place in its song, kept on disk: shown again, paused, at the next start.

use super::*;

pub(super) static WRITING_QUEUE: Mutex<()> = Mutex::new(());

/// Where the song goes on at the next start (one that's over: from its start).
pub(super) fn resume_at(np: &NowPlaying) -> u64 {
    Some(np.position_now()).filter(|p| np.duration_ms == 0 || p + 1000 < np.duration_ms).unwrap_or(0)
}

/// Liquify's own queue as it was (shown again, paused, at the next start).
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SavedQueue {
    pub(super) list: Vec<Track>,
    pub(super) current: String,
    /// Where `current` is in `list` (a queued song can be in it twice).
    #[serde(default)]
    pub(super) at: usize,
    pub(super) position_ms: u64,
    pub(super) shuffle: bool,
    /// The shuffled order and where in it (see [`Queue::shuffled`]).
    #[serde(default)]
    pub(super) order: Option<(Vec<usize>, usize)>,
    pub(super) repeat: u8,
    /// How many of `list` are the list's own: the rest are the radio's after it.
    #[serde(default)]
    pub(super) own: Option<usize>,
}

pub(super) fn saved_queue_path() -> PathBuf {
    config::data_dir().join("queue.json")
}

/// Where in the queue's song, apart from it: noted every half minute while music plays, the
/// queue itself (up to 250 KB) only when it changes. Counts when it's the newer of the two.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SavedPosition {
    pub(super) current: String,
    pub(super) position_ms: u64,
}

pub(super) fn saved_position_path() -> PathBuf {
    saved_queue_path().with_file_name("queue-position.json")
}

pub(super) fn write_whole(path: PathBuf, v: &impl serde::Serialize) {
    if let Ok(b) = serde_json::to_vec(v) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// The queue as last saved, at the last place noted in its song.
pub(super) fn read_queue(queue: &Path, position: &Path) -> Option<SavedQueue> {
    let mut q: SavedQueue = serde_json::from_slice(&std::fs::read(queue).ok()?).ok()?;
    let saved = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if saved(position) >= saved(queue)
        && let Some(at) = std::fs::read(position).ok().and_then(|b| serde_json::from_slice::<SavedPosition>(&b).ok())
        && at.current == q.current
    {
        q.position_ms = at.position_ms;
    }
    Some(q)
}

impl Player {
    /// Saves Liquify's own queue (a YouTube Music or local list) for the next start: at every
    /// song start, pause and change of the queue. (A thread: it waits for whoever holds the
    /// state, and needs no runtime.)
    pub(super) fn save_queue(&self) {
        let me = self.clone();
        std::thread::spawn(move || me.save_queue_now());
    }

    /// Where the queue's song is, when it's Liquify's own.
    pub(super) fn save_position(&self) {
        let me = self.clone();
        std::thread::spawn(move || {
            let _one = WRITING_QUEUE.lock();
            let at = {
                let g = me.inner.lock();
                if !g.own_order() {
                    return;
                }
                let Some(cur) = g.queue.current() else { return };
                SavedPosition { current: cur.target().to_string(), position_ms: resume_at(&g.np) }
            };
            write_whole(saved_position_path(), &at);
        });
    }

    pub(super) fn save_queue_now(&self) {
        // One at a time, each as the queue is at its turn: the last one written is the newest.
        let _one = WRITING_QUEUE.lock();
        if let Some(q) = self.queue_snapshot() {
            write_whole(saved_queue_path(), &q);
        }
    }

    pub(super) fn queue_snapshot(&self) -> Option<SavedQueue> {
        let g = self.inner.lock();
        if !g.own_order() {
            return None;
        }
        let cur = g.queue.current()?;
        Some({
            // (Queued songs aren't in the list itself: they go where they'd play.)
            let (at, queued) = g.queue.queued();
            // shortcut: 500 songs of the list are kept, up to 100 of them before this one; all, once
            // someone misses the rest (the file is written again at every song).
            let (all, own) = (g.queue.list_and_radio(), g.queue.list().len());
            let from = at.saturating_sub(100).min(all.len().saturating_sub(500));
            let mut list: Vec<Track> = all.into_iter().skip(from).take(500).collect();
            let mut own = own.saturating_sub(from).min(list.len());
            let mut at = (at - from).min(list.len());
            if at <= own {
                own += queued.len();
            }
            list.splice(at..at, queued);
            if list.get(at).is_none_or(|t| t.target() != cur.target()) {
                at = at.saturating_sub(1); // the list's own song, before the queued ones
            }
            // (A suggested song.)
            if !list.iter().any(|t| t.target() == cur.target()) {
                list.insert(own, cur.clone());
                own += 1;
            }
            SavedQueue {
                current: cur.target().to_string(),
                at,
                list,
                position_ms: resume_at(&g.np),
                shuffle: g.queue.shuffle,
                order: g.queue.shuffled().filter(|(o, _)| o.len() <= 500),
                repeat: match g.queue.repeat {
                    Repeat::Off => 0,
                    Repeat::All => 1,
                    Repeat::One => 2,
                },
                own: Some(own),
            }
        })
    }

    /// At start: Liquify's own queue as it was, paused, when its song is the one played
    /// last (`last`, from the history), or nothing else could show one (Spotify's player shows
    /// its own); Play goes on where it stopped.
    pub fn restore_queue(&self, last: &str) {
        let Some(q) = read_queue(&saved_queue_path(), &saved_position_path()) else { return };
        if q.current != last && !self.youtube_all() {
            return;
        }
        let is_it = |t: &Track| t.target() == q.current;
        let Some(index) = Some(q.at).filter(|&i| q.list.get(i).is_some_and(is_it)).or_else(|| q.list.iter().position(is_it)) else { return };
        // (Spotify's songs, from when everything played from YouTube Music, and it doesn't
        // anymore: Spotify's player shows what it played last itself.)
        if !q.list.iter().all(|t| self.own(t) || youtube::is_downloaded(&t.uri)) {
            return;
        }
        {
            let mut g = self.inner.lock();
            if g.np.source != Source::None {
                return;
            }
            g.queue.shuffle = false;
            g.queue.set(q.list.clone(), index);
            g.queue.set_radio(q.own.map_or(0, |own| q.list.len().saturating_sub(own)));
            g.queue.set_shuffle(q.shuffle);
            if let Some((order, pos)) = q.order {
                g.queue.set_shuffled(order, pos);
            }
            g.queue.repeat = match q.repeat {
                1 => Repeat::All,
                2 => Repeat::One,
                _ => Repeat::Off,
            };
            let t = q.list[index].clone();
            show_own(&mut g, &t, 0);
            g.np.playing = false;
            g.np.position_ms = q.position_ms;
            g.np.restored = true;
        }
        // (Play is the likely next click.)
        let song = self.inner.lock().queue.current().cloned();
        if let (Some(t), Ok(_)) = (song, tokio::runtime::Handle::try_current()) {
            self.warm(&t);
        }
        log::info!("showing the song Liquify played last");
        self.publish();
        self.notice(Notice::QueueChanged);
    }
}
