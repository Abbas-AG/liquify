//! A song's file while it downloads: which one has the network first (FIRST, NEXT, PLACE,
//! WHOLE), the parts it comes in, and the reader the audio engine plays it by.

use super::*;

// One file written and read at several places at once.
#[cfg(unix)]
pub(super) fn write_at(f: &std::fs::File, b: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, b, at)
}

#[cfg(unix)]
pub(super) fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, b, at)
}

#[cfg(windows)]
pub(super) fn write_at(f: &std::fs::File, mut b: &[u8], mut at: u64) -> std::io::Result<()> {
    while !b.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, b, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        (b, at) = (&b[n..], at + n as u64);
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn read_at(f: &std::fs::File, b: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, b, at)
}

/// What must be in before a song starts while it downloads (~4 s of audio: the header and
/// the first fragments; one that runs dry waits without a stutter, see playback/ahead.rs).
pub(super) const START_BYTES: u64 = 64 * 1024;

/// A song being looked for: found with nothing left to download, or not found, it no longer
/// holds the others up.
pub(super) struct Wanted(pub(super) Track);

impl Drop for Wanted {
    fn drop(&mut self) {
        let id = id_of(&self.0);
        FIRST.lock().take_if(|f| (*f == self.0.uri || id.as_deref() == Some(split_name(f).0)) && !downloading(&audio_path(f)));
    }
}

/// `name` is the first now if its song was, or none was: a request overtaken by another song
/// doesn't take the network back from it (that one never started then).
pub(super) fn stay_first(name: &str) {
    let mut g = FIRST.lock();
    if g.as_deref().is_none_or(|f| split_name(f).0 == split_name(name).0) {
        *g = Some(name.to_string());
    }
}

/// Another song is wanted now (its ID, when that's known): the ones skipped meanwhile end, but
/// the next in line and what's to be kept. (Left waiting, they all went on at once later.)
pub(super) fn leave_others(id: Option<&str>) {
    let next = NEXT.lock().clone();
    for (p, d) in PARTIALS.lock().iter() {
        let Some(song) = song_in(p) else { continue };
        d.dropped.store(Some(song) != id && Some(song) != next.as_deref() && !WHOLE.lock().contains(song), Relaxed);
    }
}

/// The song wanted, known by `was` until now, comes as `id`.
pub(super) fn first_as(was: &[&str], id: &str) {
    let mut g = FIRST.lock();
    if g.as_deref().is_some_and(|f| was.contains(&split_name(f).0)) {
        *g = Some(id.to_string());
    }
}

/// The song someone waits for or listens to: until it's in, the other downloads (the song
/// left, the one after it) leave it the network. (Skipping on a slow one, each song left
/// kept coming in, and the wanted one took 14 s to start.)
pub(super) static FIRST: Mutex<Option<String>> = Mutex::new(None);

/// Where in it (ms): an older jump in the same song gives way to the last one.
pub(super) static PLACE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The song after it.
pub(super) static NEXT: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn others_first(id: &str) -> bool {
    FIRST.lock().as_deref().is_some_and(|f| f != id)
}

/// (Hung up on meanwhile: a connection only left unread kept filling up, on a slow network
/// for seconds.)
pub(super) async fn after_the_wanted(id: &str, d: &Partial) {
    while others_first(id) && !d.dropped.load(Relaxed) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Why a jump's download ended: the listener is somewhere else by now.
pub(super) const OVERTAKEN: &str = "something else was asked for meanwhile";

/// How far a download runs ahead of what's played (~8 min): most songs are smaller, and an
/// hour's mix isn't fetched whole for its first minutes.
pub(super) const AHEAD: u64 = 8 * 1024 * 1024;

/// For [`YouTube::song_audio`]: not wanted yet, it's the song after.
pub const AS_NEXT: u64 = u64::MAX;

/// One nobody plays on from there is given up after this long.
pub(super) const UNHEARD: Duration = Duration::from_secs(2 * 60 * 60);

/// Songs wanted whole (to keep them): these don't wait.
pub(super) static WHOLE: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> = std::sync::LazyLock::new(Default::default);

/// The wait before try `n` (from 0) of a part that has brought nothing for `dry`; None: given
/// up. A song that plays already keeps what it has and waits for the network for minutes (it
/// goes on 2 s after that is back); one that hasn't started says so soon (the player asks
/// again, or plays a song it has).
pub(super) fn part_wait(n: usize, dry: Duration, playing: bool) -> Option<Duration> {
    const WAITS: [u64; 4] = [0, 300, 1000, 2000];
    let most = Duration::from_secs(if playing { 180 } else { 6 });
    (n == 0 || dry < most).then(|| Duration::from_millis(WAITS[n.min(WAITS.len() - 1)]))
}

/// Downloads under way, by the file they become (the audio engine reads them as they come).
pub(super) static PARTIALS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Arc<Partial>>>> = std::sync::LazyLock::new(Default::default);

/// A download under way: its file fills in parts, in parallel.
pub(super) struct Partial {
    pub(super) len: u64,
    /// Where each part starts.
    pub(super) starts: Vec<u64>,
    pub(super) part: PathBuf,
    /// Bytes in, per part; and the end (Ok, or why it failed).
    pub(super) state: std::sync::Mutex<(Vec<u64>, Option<Result<(), String>>)>,
    pub(super) cv: std::sync::Condvar,
    /// How often the audio engine left a song while this came in (see [`let_go`]).
    pub(super) left: std::sync::atomic::AtomicU64,
    /// How far it was read.
    pub(super) heard: std::sync::atomic::AtomicU64,
    /// Nobody will play it: it ends with the part it's at.
    pub(super) dropped: std::sync::atomic::AtomicBool,
}

/// A song of `len` bytes in parts: its first quarter of a megabyte (~15 s), the rest in up to
/// 8 of at least half of one.
pub(super) fn part_starts(len: u64) -> Vec<u64> {
    const FIRST: u64 = 256 * 1024;
    let rest = len.saturating_sub(FIRST);
    // (A long one in parts of one megabyte: see `its_turn`.)
    let parts = rest.div_ceil(512 * 1024).min(8).max(rest.div_ceil(1024 * 1024));
    std::iter::once(0).chain((0..parts).map(|i| FIRST + i * rest.div_ceil(parts)).filter(|s| *s < len)).collect()
}

impl Partial {
    /// Waits while `at` is further ahead of what's played than [`AHEAD`].
    pub(super) async fn its_turn(&self, name: &str, at: u64) -> Result<()> {
        let heard = || self.heard.load(Relaxed);
        let dropped = || self.dropped.load(Relaxed);
        let (mut last, mut since) = (heard(), std::time::Instant::now());
        while at > heard() + AHEAD && !WHOLE.lock().contains(name) {
            // (Others may have the network meanwhile.)
            FIRST.lock().take_if(|f| f == name);
            tokio::time::sleep(Duration::from_millis(250)).await;
            if heard() != last {
                (last, since) = (heard(), std::time::Instant::now());
            } else if since.elapsed() > UNHEARD {
                bail!("left where it was");
            }
            if dropped() {
                break;
            }
        }
        if dropped() { Err(anyhow!(OVERTAKEN)) } else { Ok(()) }
    }

    pub(super) fn done(&self, i: u64) -> u64 {
        self.state.lock().map(|g| g.0[i as usize]).unwrap_or(0)
    }

    pub(super) fn add(&self, i: u64, n: u64) {
        if let Ok(mut g) = self.state.lock() {
            g.0[i as usize] += n;
        }
        self.cv.notify_all();
    }

    pub(super) fn finish(&self, r: Result<(), String>) {
        if let Ok(mut g) = self.state.lock() {
            g.1 = Some(r);
        }
        self.cv.notify_all();
    }

    /// How far the file is in, unbroken from its start.
    pub(super) fn prefix(&self, done: &[u64]) -> u64 {
        for (i, d) in done.iter().enumerate() {
            if self.starts[i] + d < self.end(i) {
                return self.starts[i] + d;
            }
        }
        self.len
    }

    pub(super) fn end(&self, i: usize) -> u64 {
        self.starts.get(i + 1).copied().unwrap_or(self.len)
    }

    /// How far it must be in for the song (`dur` ms long) to play from `ms`.
    pub(super) fn needed(&self, ms: u64, dur: u64) -> u64 {
        let at = match self.len {
            _ if ms == 0 => 0,
            // (SoundCloud's length isn't known: at 160 kbit/s, its most.)
            u64::MAX => ms * 20 + START_BYTES,
            len => (len as u128 * ms as u128 / dur.max(ms) as u128) as u64 + START_BYTES,
        };
        (at + START_BYTES).min(self.len)
    }

    pub(super) fn available(&self) -> u64 {
        self.state.lock().map(|g| self.prefix(&g.0)).unwrap_or(0)
    }

    /// Waits until there's something past `pos` (or the download ended, which it does by
    /// itself after three minutes without a network): how far it is in. `reader`:
    /// `left` when the reader was made.
    pub(super) fn wait_past(&self, pos: u64, reader: u64) -> std::io::Result<u64> {
        let mut g = self.state.lock().map_err(|_| std::io::Error::other("download state"))?;
        loop {
            let avail = self.prefix(&g.0);
            if avail > pos {
                return Ok(avail);
            }
            if self.left.load(std::sync::atomic::Ordering::Acquire) != reader {
                return Err(std::io::Error::other("another song plays"));
            }
            match &g.1 {
                Some(Ok(())) => return Ok(avail),
                Some(Err(e)) => return Err(std::io::Error::other(e.clone())),
                None => {}
            }
            let (next, timeout) = self.cv.wait_timeout(g, Duration::from_secs(240)).map_err(|_| std::io::Error::other("download state"))?;
            if timeout.timed_out() && self.prefix(&next.0) <= pos {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the download stalled"));
            }
            g = next;
        }
    }
}

/// The audio engine leaves the song it plays: reads of it still waiting for their part end
/// now (they happen on the thread all sound comes from, the next song's too).
pub fn let_go() {
    for p in PARTIALS.lock().values() {
        // (Under its lock: a reader is either before its check or already waiting.)
        let _g = p.state.lock();
        p.left.fetch_add(1, std::sync::atomic::Ordering::Release);
        p.cv.notify_all();
    }
}

/// A song's file while it's still downloading (reads wait for the part they need).
pub struct Growing {
    pub(super) reader: u64,
    pub(super) file: std::fs::File,
    pub(super) pos: u64,
    pub(super) partial: Arc<Partial>,
}

/// How loud YouTube says its songs are (video ID → LUFS).
pub(super) static SAID: std::sync::LazyLock<Mutex<HashMap<String, f32>>> = std::sync::LazyLock::new(Default::default);

pub fn said_loudness(path: &std::path::Path) -> Option<f32> {
    SAID.lock().get(song_in(path)?).copied().filter(|_| is_audio_file(path))
}

/// The song `path` (an [`audio_path`]) is still downloading.
pub fn downloading(path: &std::path::Path) -> bool {
    PARTIALS.lock().contains_key(path)
}

/// A reader over the song `path` (an [`audio_path`]) while it downloads, and its length:
/// None when it isn't downloading (it's all there, or not at all).
pub fn growing(path: &std::path::Path) -> Option<(Growing, u64)> {
    let partial = PARTIALS.lock().get(path).cloned()?;
    let file = std::fs::File::open(&partial.part).ok()?;
    let len = partial.len;
    Some((Growing { reader: partial.left.load(std::sync::atomic::Ordering::Acquire), file, pos: 0, partial }, len))
}

impl std::io::Read for Growing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.partial.len || buf.is_empty() {
            return Ok(0);
        }
        self.partial.heard.fetch_max(self.pos, Relaxed);
        let avail = self.partial.wait_past(self.pos, self.reader)?;
        if avail <= self.pos {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(avail - self.pos) as usize;
        let n = read_at(&self.file, &mut buf[..n], self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl std::io::Seek for Growing {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let len = self.partial.len as i64;
        let pos = match to {
            std::io::SeekFrom::Start(p) => p as i64,
            std::io::SeekFrom::End(d) => len + d,
            std::io::SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if pos < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "before the start"));
        }
        self.pos = pos as u64;
        Ok(self.pos)
    }
}
