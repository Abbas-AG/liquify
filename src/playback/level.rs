//! Even loudness for the songs Liquify plays itself (local files, downloads, YouTube Music):
//! one gain per song, set before its first sample where the loudness is known.
//!
//! It's known from the file's ReplayGain tags, else measured once (ITU-R BS.1770: the whole
//! file is decoded on a thread of its own, about half a second a song) and kept in the
//! library. A YouTube Music song still downloading goes by what YouTube says of it. An album
//! played in order gets one gain for all of its songs, so quiet ones stay quiet and nothing
//! jumps where one song runs into the next.

use super::dsp::{self, SourceCtl};
use crate::core::library::Library;
use crate::core::youtube;
use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use parking_lot::Mutex;
use rodio::Source;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

/// Where every song goes: the level Spotify, YouTube and Tidal play at.
const TARGET_LUFS: f32 = -14.0;
/// ReplayGain's own reference.
const REPLAYGAIN_LUFS: f32 = -18.0;
/// Until a song has been measured: what most music needs.
const GUESS_DB: f32 = -5.0;

/// How loud a song (or an album) is. `peak` 1.0 = full scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    pub lufs: f32,
    pub peak: f32,
    pub secs: f32,
}

impl Loudness {
    /// The gain to the target, in dB; never so much that the loudest sample clips.
    fn gain_db(self) -> f32 {
        let room = -20.0 * self.peak.max(0.001).log10();
        (TARGET_LUFS - self.lufs).clamp(-24.0, 12.0).min(room.max(-24.0))
    }

    /// Songs together, as one long one.
    fn together(all: &[Loudness]) -> Option<Loudness> {
        let secs: f32 = all.iter().map(|l| l.secs).sum();
        if secs <= 0.0 {
            return None;
        }
        let power: f32 = all.iter().map(|l| l.secs * 10f32.powf(l.lufs / 10.0)).sum();
        Some(Loudness { lufs: 10.0 * (power / secs).log10(), peak: all.iter().fold(0.0, |p, l| p.max(l.peak)), secs })
    }
}

#[derive(Debug, Clone, Copy)]
struct Known {
    song: Loudness,
    /// The file's own album gain, when it's tagged with one.
    album: Option<Loudness>,
}

struct Live {
    path: PathBuf,
    ctl: Weak<SourceCtl>,
    /// Played as part of its album.
    album: Vec<PathBuf>,
    /// Its gain is decided (it doesn't change under the song from here on).
    settled: bool,
}

#[derive(Default)]
struct Inner {
    on: bool,
    /// The albums playing in order, now and next.
    albums: Vec<Vec<PathBuf>>,
    known: HashMap<PathBuf, Known>,
    live: Vec<Live>,
    /// To be measured, the most urgent last.
    todo: Vec<PathBuf>,
    working: bool,
}

#[derive(Clone)]
pub struct Leveller {
    inner: Arc<Mutex<Inner>>,
    library: Arc<Mutex<Library>>,
}

impl Leveller {
    pub fn new(library: Arc<Mutex<Library>>, on: bool) -> Self {
        Self { inner: Arc::new(Mutex::new(Inner { on, ..Default::default() })), library }
    }

    pub fn set_on(&self, on: bool) {
        let mut g = self.inner.lock();
        g.on = on;
        if !on {
            g.todo.clear();
        }
        let live = std::mem::take(&mut g.live);
        drop(g);
        for l in live {
            if let Some(ctl) = l.ctl.upgrade() {
                self.attach_as(l.path, &ctl, l.album);
            }
        }
    }

    /// The albums playing in order (the one of the song playing, the next one's).
    pub fn set_albums(&self, albums: Vec<Vec<PathBuf>>) {
        self.inner.lock().albums = albums;
    }

    /// `ctl`'s source plays `path`: its gain now, or once it's known.
    pub fn attach(&self, path: &Path, ctl: &Arc<SourceCtl>) {
        let album = self.album_of(path);
        self.attach_as(path.into(), ctl, album);
    }

    fn album_of(&self, path: &Path) -> Vec<PathBuf> {
        self.inner.lock().albums.iter().find(|a| a.iter().any(|p| p == path)).cloned().unwrap_or_default()
    }

    fn attach_as(&self, path: PathBuf, ctl: &Arc<SourceCtl>, album: Vec<PathBuf>) {
        let mut settled = true;
        if self.inner.lock().on {
            let known = self.find(&path, &album);
            settled = known.is_some();
            ctl.set_level_db(known.map_or(GUESS_DB, Loudness::gain_db));
        } else {
            ctl.set_level_db(0.0);
        }
        let mut g = self.inner.lock();
        g.live.retain(|l| l.ctl.strong_count() > 0);
        g.live.push(Live { path, ctl: Arc::downgrade(ctl), album, settled });
    }

    /// `path` comes next: measured now, so it starts at its level.
    pub fn prepare(&self, path: &Path) {
        if self.inner.lock().on {
            let album = self.album_of(path);
            self.find(path, &album);
        }
    }

    /// How loud `path` (part of `album`, or on its own) is; None: it's being measured.
    fn find(&self, path: &Path, album: &[PathBuf]) -> Option<Loudness> {
        // (A station can't be read twice; they're nearly all this loud.)
        if crate::core::radio::is_path(path) {
            return Some(Loudness { lufs: -11.0, peak: 1.0, secs: 0.0 });
        }
        let own = self.known(path, true);
        if album.is_empty() {
            return match own {
                Some(k) => Some(k.song),
                None => {
                    let said = youtube::said_loudness(path).map(|lufs| Loudness { lufs, peak: 1.0, secs: 0.0 });
                    self.measure_soon(vec![path.into()]);
                    said
                }
            };
        }
        if let Some(a) = own.and_then(|k| k.album) {
            return Some(a);
        }
        let all: Vec<(PathBuf, Option<Loudness>)> = album.iter().map(|p| (p.clone(), self.known(p, p == path).map(|k| k.song))).collect();
        let missing: Vec<PathBuf> = all.iter().filter(|(_, k)| k.is_none()).map(|(p, _)| p.clone()).collect();
        if missing.is_empty() {
            return Loudness::together(&all.iter().filter_map(|(_, k)| *k).collect::<Vec<_>>());
        }
        self.measure_soon(missing);
        None
    }

    /// `open`: also look into the file for its tags (the other songs of an album leave that to
    /// the measuring thread: a song's start waits for this).
    fn known(&self, path: &Path, open: bool) -> Option<Known> {
        if let Some(k) = self.inner.lock().known.get(path) {
            return Some(*k);
        }
        let (key, stamp) = key(path);
        // (The song's start waits for this: not for a library that's busy with something long.)
        let kept = self.library.try_lock_for(std::time::Duration::from_millis(50)).and_then(|l| l.loudness_get(&key, stamp).ok().flatten()).map(|(lufs, peak, secs)| Known { song: Loudness { lufs, peak, secs }, album: None });
        // (Only songs of the user's own carry ReplayGain; it goes before what was measured.)
        let k = (open && !youtube::is_audio_file(path)).then(|| tagged(path)).flatten().or(kept)?;
        self.inner.lock().known.insert(path.into(), k);
        Some(k)
    }

    fn measure_soon(&self, paths: Vec<PathBuf>) {
        let mut g = self.inner.lock();
        g.todo.retain(|p| !paths.contains(p));
        // (Nobody waits for what was asked for this long ago.)
        let old = g.todo.len().saturating_sub(200);
        g.todo.drain(..old);
        g.todo.extend(paths.into_iter().rev());
        if g.working {
            return;
        }
        g.working = true;
        let me = self.clone();
        let started = std::thread::Builder::new().name("liquify-loudness".into()).spawn(move || me.work());
        if started.is_err() {
            g.working = false;
        }
    }

    fn work(&self) {
        // Behind everything else (Linux: a niceness is the thread's own).
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: a plain system call about this very thread.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 15);
        }
        loop {
            let path = {
                let mut g = self.inner.lock();
                let Some(p) = g.todo.pop() else {
                    g.working = false;
                    return;
                };
                p
            };
            if youtube::downloading(&path) {
                continue;
            }
            if self.known(&path, true).is_some() {
                self.settle();
                continue;
            }
            let at = std::time::Instant::now();
            // (A file no decoder takes counts as one at the target: asked once.)
            let l = measure(&path).unwrap_or_else(|| {
                log::info!("no loudness for {}", path.display());
                Loudness { lufs: TARGET_LUFS, peak: 1.0, secs: 0.0 }
            });
            log::debug!("{:.1} LUFS, peak {:.2}, in {} ms: {}", l.lufs, l.peak, at.elapsed().as_millis(), path.display());
            if l.secs > 0.0 {
                let (key, stamp) = key(&path);
                if let Err(e) = self.library.lock().loudness_put(&key, stamp, (l.lufs, l.peak, l.secs)) {
                    log::warn!("loudness not kept: {e:#}");
                }
            }
            self.inner.lock().known.insert(path, Known { song: l, album: None });
            self.settle();
        }
    }

    /// Songs already playing get their gain as soon as everything it needs is known.
    fn settle(&self) {
        let waiting: Vec<(PathBuf, Vec<PathBuf>, Weak<SourceCtl>)> = {
            let g = self.inner.lock();
            if !g.on {
                return;
            }
            g.live.iter().filter(|l| !l.settled).map(|l| (l.path.clone(), l.album.clone(), l.ctl.clone())).collect()
        };
        for (path, album, ctl) in waiting {
            let all_known = if album.is_empty() { self.known(&path, false).is_some() } else { album.iter().all(|p| self.known(p, false).is_some()) };
            if !all_known {
                continue;
            }
            if let (Some(l), Some(c)) = (self.find(&path, &album), ctl.upgrade()) {
                c.set_level_db(l.gain_db());
            }
            for l in self.inner.lock().live.iter_mut().filter(|l| l.ctl.ptr_eq(&ctl)) {
                l.settled = true;
            }
        }
    }
}

/// What a song's loudness is kept under, and the date of the file it was measured from (a
/// YouTube Music song is the same one wherever its file is).
fn key(path: &Path) -> (String, i64) {
    if youtube::is_audio_file(path) {
        return (format!("yt:{}", path.file_stem().unwrap_or_default().to_string_lossy()), 0);
    }
    (path.to_string_lossy().into_owned(), crate::core::library::mtime(path))
}

/// The file's ReplayGain tags.
fn tagged(path: &Path) -> Option<Known> {
    let f = lofty::read_from_path(path).ok()?;
    let get = |k: ItemKey| f.tags().iter().find_map(|t| t.get_string(k)).and_then(number);
    // (Without a peak it could clip: the gain only turns down then.)
    let of = |gain: Option<f32>, peak: Option<f32>| gain.map(|g| Loudness { lufs: REPLAYGAIN_LUFS - g, peak: peak.unwrap_or(1.0), secs: 1.0 });
    let song = of(get(ItemKey::ReplayGainTrackGain), get(ItemKey::ReplayGainTrackPeak));
    let album = of(get(ItemKey::ReplayGainAlbumGain), get(ItemKey::ReplayGainAlbumPeak));
    Some(Known { song: song.or(album)?, album })
}

/// "-6.30 dB" → -6.3
fn number(s: &str) -> Option<f32> {
    let s = s.trim();
    let n = s.get(..s.len().saturating_sub(2)).filter(|_| s.to_ascii_lowercase().ends_with("db")).unwrap_or(s);
    n.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// The loudness of a whole file.
fn measure(path: &Path) -> Option<Loudness> {
    let dec = super::local::decoder(path).ok()?;
    let (rate, channels) = (dec.sample_rate().get(), dec.channels().get() as usize);
    let mut m = Meter::new(rate, channels);
    dec.for_each(|x| m.push(x));
    m.done()
}

/// ITU-R BS.1770-4 integrated loudness: K-weighted power in blocks of 400 ms (every 100 ms),
/// without the silent blocks and those 10 LU under the rest.
struct Meter {
    filter: [dsp::Coefs; 2],
    state: Vec<[dsp::State; 2]>,
    rate: usize,
    ch: usize,
    frames: usize,
    peak: f32,
    /// The power so far in this tenth of a second; those of the tenths before.
    sum: f64,
    tenths: Vec<f64>,
}

impl Meter {
    fn new(rate: u32, channels: usize) -> Self {
        Self { filter: dsp::Coefs::k_weighting(rate as f32), state: vec![Default::default(); channels.max(1)], rate: rate.max(10) as usize, ch: 0, frames: 0, peak: 0.0, sum: 0.0, tenths: vec![] }
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.peak = self.peak.max(x.abs());
        let [a, b] = &mut self.state[self.ch];
        let y = b.run(&self.filter[1], a.run(&self.filter[0], x)) as f64;
        // 5.1: the bass channel doesn't count, the rear ones a little more.
        let weight = match (self.state.len(), self.ch) {
            (6, 3) => 0.0,
            (6, 4 | 5) => 1.41,
            _ => 1.0,
        };
        self.sum += y * y * weight;
        self.ch += 1;
        if self.ch == self.state.len() {
            self.ch = 0;
            self.frames += 1;
            if self.frames % (self.rate / 10) == 0 {
                self.tenths.push(std::mem::take(&mut self.sum) / (self.rate / 10) as f64);
            }
        }
    }

    fn done(self) -> Option<Loudness> {
        let lufs = |p: f64| -0.691 + 10.0 * p.max(1e-20).log10();
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let blocks: Vec<f64> = self.tenths.windows(4).map(mean).filter(|p| lufs(*p) > -70.0).collect();
        let gate = lufs(mean(&blocks)) - 10.0;
        let loud: Vec<f64> = blocks.into_iter().filter(|p| lufs(*p) > gate).collect();
        (!loud.is_empty()).then(|| Loudness { lufs: lufs(mean(&loud)) as f32, peak: self.peak, secs: self.frames as f32 / self.rate as f32 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::local::tests::write_level;
    use std::time::{Duration, Instant};

    fn leveller(on: bool) -> Leveller {
        Leveller::new(Arc::new(Mutex::new(Library::open_in_memory().unwrap())), on)
    }
    fn wait(what: impl Fn() -> bool) {
        let t = Instant::now();
        while !what() {
            assert!(t.elapsed() < Duration::from_secs(20), "nothing came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_reference_tone_measures_as_the_standard_says() {
        // EBU Tech 3341, cases 1-3: a stereo 1 kHz sine at -23 dBFS is -23 LUFS, and quiet
        // parts 13 dB under it don't count.
        for rate in [44_100, 48_000, 96_000] {
            let mut m = Meter::new(rate, 2);
            for (secs, db) in [(10, -36.0f32), (60, -23.0), (10, -36.0)] {
                for i in 0..secs * rate {
                    let x = 10f32.powf(db / 20.0) * (std::f32::consts::TAU * ((i as u64 * 1000) % rate as u64) as f32 / rate as f32).sin();
                    m.push(x);
                    m.push(x);
                }
            }
            let l = m.done().unwrap();
            assert!((l.lufs + 23.0).abs() < 0.1, "{rate} Hz: {}", l.lufs);
            assert!((l.peak - 0.0708).abs() < 0.001);
        }
        assert_eq!(Meter::new(48_000, 2).done(), None);
        let mut silent = Meter::new(48_000, 1);
        (0..96_000).for_each(|_| silent.push(0.0));
        assert_eq!(silent.done(), None);
    }

    #[test]
    fn gains_reach_the_target_without_clipping() {
        let g = |lufs, peak| Loudness { lufs, peak, secs: 1.0 }.gain_db();
        assert_eq!(g(-8.0, 1.0), -6.0);
        assert_eq!(g(-20.0, 0.1), 6.0);
        assert_eq!(g(-20.0, 1.0), 0.0, "it would clip");
        assert!((g(-20.0, 0.70795) - 3.0).abs() < 0.01, "as far as it goes");
        assert_eq!((number("-6.30 dB"), number("+2.5dB"), number("0.98"), number("x dB"), number("")), (Some(-6.3), Some(2.5), Some(0.98), None, None));
    }

    #[test]
    fn songs_get_their_level_and_an_album_keeps_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let file = |n: &str, level: f32| {
            let p = dir.path().join(n);
            write_level(&p, level);
            p
        };
        let (loud, quiet) = (file("loud.wav", 0.5), file("quiet.wav", 0.125));
        let l = leveller(true);
        let start = |p: &Path| {
            let c = Arc::new(SourceCtl::default());
            l.attach(p, &c);
            c
        };
        let (a, b) = (start(&loud), start(&quiet));
        assert_eq!(a.level_db(), GUESS_DB);
        wait(|| l.inner.lock().live.iter().all(|x| x.settled));
        assert!((b.level_db() - a.level_db() - 12.04).abs() < 0.1, "{} {}", a.level_db(), b.level_db());
        // The next time from what's kept, before the first sample.
        l.inner.lock().known.clear();
        assert_eq!(start(&loud).level_db(), a.level_db());
        // As an album: one gain for both, between the two.
        l.set_albums(vec![vec![loud.clone(), quiet.clone()]]);
        let (c, d) = (start(&loud), start(&quiet));
        assert_eq!(c.level_db(), d.level_db());
        assert!(c.level_db() > a.level_db() && d.level_db() < b.level_db());
        // Off and on again, while they play.
        l.set_on(false);
        assert_eq!((a.level_db(), c.level_db()), (0.0, 0.0));
        l.set_on(true);
        assert_eq!(c.level_db(), d.level_db());
        assert!(a.level_db() < c.level_db() && c.level_db() < 0.0);
        // A file changed since is measured again.
        std::fs::File::options().append(true).open(&loud).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        l.inner.lock().known.clear();
        l.set_albums(vec![]);
        assert_eq!(start(&loud).level_db(), GUESS_DB);
    }

    /// `LIQUIFY_TEST_AUDIO=<file> cargo test --release -- --ignored loudness_of_a_file --nocapture`
    #[test]
    #[ignore]
    fn loudness_of_a_file() {
        let p = PathBuf::from(std::env::var("LIQUIFY_TEST_AUDIO").expect("LIQUIFY_TEST_AUDIO"));
        let t = Instant::now();
        println!("{:?} in {} ms; tags {:?}", measure(&p), t.elapsed().as_millis(), tagged(&p));
    }
}
