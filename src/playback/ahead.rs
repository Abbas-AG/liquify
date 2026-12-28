//! A song decoded ahead of its sound, on a thread of its own.
//!
//! The device takes its sound in a callback that must never wait. The decoder used to run in
//! it, and a song still downloading made it wait for the network (measured: 5.3 s): the device
//! then plays its last bit over and over, or gives up. Here the callback takes what's decoded
//! by now; when there's nothing, it's silence that doesn't count as the song's time, until
//! enough is in again.

use super::dsp::MAX_CH;
use parking_lot::{Condvar, Mutex};
use rodio::{ChannelCount, Sample, SampleRate, Source};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A piece of the song is this part of a second,
const PIECE: u32 = 4;
/// so many are kept ready (decoded in bursts: from half of them up to all),
const READY: usize = 16;
/// and so many must be in before a song that ran dry goes on, so it doesn't stutter.
const AGAIN: usize = 4;

struct Piece {
    data: Vec<Sample>,
    channels: ChannelCount,
    rate: SampleRate,
}

#[derive(Default)]
struct State {
    pieces: VecDeque<Piece>,
    /// The song's end is in `pieces`.
    done: bool,
    /// Nobody listens anymore.
    gone: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    room: Condvar,
}

pub struct Ahead {
    shared: Arc<Shared>,
    now: Piece,
    at: usize,
    /// Ran dry (or hasn't begun).
    dry: bool,
    begun: bool,
    /// The last frame handed out: silence starts from there, not with a click.
    last: [Sample; MAX_CH],
    /// One format from start to end (see `current_span_len`).
    steady: bool,
    total: Option<Duration>,
    silent: Arc<AtomicU64>,
}

impl Ahead {
    /// `dec` from where it is. `steady`: its format doesn't change on the way.
    pub fn new(dec: impl Source + Send + 'static, steady: bool) -> Self {
        let (channels, rate, total) = (dec.channels(), dec.sample_rate(), dec.total_duration());
        let shared = Arc::new(Shared::default());
        let theirs = shared.clone();
        let started = std::thread::Builder::new().name("liquify-decode".into()).spawn(move || decode(dec, &theirs));
        if let Err(e) = started {
            log::warn!("no thread to decode on: {e}");
            shared.state.lock().done = true;
        }
        Self {
            shared,
            now: Piece { data: vec![], channels, rate },
            at: 0,
            dry: true,
            begun: false,
            last: [0.0; MAX_CH],
            steady,
            total,
            silent: Arc::default(),
        }
    }

    /// Frames of silence handed out while the song wasn't in.
    pub fn silent(&self) -> Arc<AtomicU64> {
        self.silent.clone()
    }

    /// The next piece, or a little silence; false at the song's end.
    fn go_on(&mut self) -> bool {
        let n = self.now.channels.get() as usize;
        if n <= MAX_CH && self.now.data.len() >= n {
            let end = self.now.data.len() - n;
            self.last[..n].copy_from_slice(&self.now.data[end..]);
        }
        let next = {
            let mut g = self.shared.state.lock();
            let enough = !self.dry || g.done || g.pieces.len() >= if self.begun { AGAIN } else { 1 };
            let p = if enough { g.pieces.pop_front() } else { None };
            if p.is_none() && g.done && g.pieces.is_empty() {
                return false;
            }
            if g.pieces.len() < READY / 2 {
                self.shared.room.notify_one();
            }
            p
        };
        self.at = 0;
        match next {
            Some(p) => {
                self.now = p;
                if std::mem::take(&mut self.dry) && std::mem::replace(&mut self.begun, true) {
                    // (Back from silence without a click.)
                    let n = self.now.channels.get() as usize;
                    let len = self.short();
                    self.now.data.iter_mut().take(len * n).enumerate().for_each(|(i, x)| *x *= (i / n) as f32 / len as f32);
                }
            }
            None => {
                self.dry = true;
                let len = self.short();
                let last = self.last;
                self.now.data.clear();
                self.now.data.extend((0..len * n).map(|i| if n <= MAX_CH { last[i % n] * (1.0 - (i / n) as f32 / len as f32) } else { 0.0 }));
                // (The next silence starts from silence.)
                self.last = [0.0; MAX_CH];
                self.silent.fetch_add(len as u64, Ordering::Relaxed);
            }
        }
        true
    }

    /// 5 ms, in frames.
    fn short(&self) -> usize {
        (self.now.rate.get() as usize / 200).max(1)
    }
}

/// The song into pieces, as there's room for them.
fn decode(mut dec: impl Source, to: &Shared) {
    let mut first = None;
    loop {
        let (channels, rate) = (dec.channels(), dec.sample_rate());
        let n = channels.get() as usize;
        let len = (rate.get() / PIECE).max(1) as usize * n;
        let mut data: Vec<Sample> = Vec::with_capacity(len);
        data.extend(first.take());
        let mut over = false;
        while data.len() < len {
            let Some(x) = dec.next() else {
                over = true;
                break;
            };
            // Another format from here on: a piece of its own.
            if data.len() % n == 0 && (dec.channels() != channels || dec.sample_rate() != rate) {
                first = Some(x);
                break;
            }
            data.push(x);
        }
        data.truncate(data.len() / n * n);
        let mut g = to.state.lock();
        if !data.is_empty() {
            g.pieces.push_back(Piece { data, channels, rate });
        }
        g.done |= over;
        if g.pieces.len() >= READY {
            to.room.wait_while(&mut g, |g| !g.gone && g.pieces.len() >= READY / 2);
        }
        if g.done || g.gone {
            return;
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.shared.state.lock().gone = true;
        self.shared.room.notify_one();
    }
}

impl Iterator for Ahead {
    type Item = Sample;

    #[inline]
    fn next(&mut self) -> Option<Sample> {
        while self.at >= self.now.data.len() {
            if !self.go_on() {
                return None;
            }
        }
        self.at += 1;
        Some(self.now.data[self.at - 1])
    }
}

impl Source for Ahead {
    /// (None where the format stays: rodio starts its resampler anew at every span.)
    fn current_span_len(&self) -> Option<usize> {
        if self.steady { None } else { Some((self.now.data.len() - self.at).max(1)) }
    }
    fn channels(&self) -> ChannelCount {
        self.now.channels
    }
    fn sample_rate(&self) -> SampleRate {
        self.now.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// `len` frames of stereo, counted up; before frame `at` it waits like a network does.
    struct Slow {
        n: u32,
        len: u32,
        at: u32,
        wait: Duration,
    }
    impl Iterator for Slow {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.n == self.at * 2 {
                std::thread::sleep(self.wait);
            }
            self.n += 1;
            (self.n <= self.len * 2).then(|| self.n.div_ceil(2) as f32)
        }
    }
    impl Source for Slow {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> ChannelCount {
            ChannelCount::new(2).unwrap()
        }
        fn sample_rate(&self) -> SampleRate {
            SampleRate::new(8000).unwrap()
        }
        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    #[test]
    fn a_song_that_waits_for_its_network_never_holds_up_the_sound() {
        let mut a = Ahead::new(Slow { n: 0, len: 40_000, at: 8000, wait: Duration::from_millis(400) }, true);
        let silent = a.silent();
        let (mut got, mut worst) = (vec![], Duration::ZERO);
        loop {
            // As the device asks: 10 ms at a time.
            let t = Instant::now();
            let part: Vec<f32> = a.by_ref().take(160).collect();
            worst = worst.max(t.elapsed());
            if part.is_empty() {
                break;
            }
            got.extend(part);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(worst < Duration::from_millis(100), "the callback waited {worst:?}");
        let quiet = silent.load(Ordering::Relaxed) as usize;
        assert!(quiet > 400, "it ran dry: {quiet}");
        assert_eq!(got.len(), (40_000 + quiet) * 2, "every frame of the song, and the silence counted");
        // Every whole frame comes once, in order (the fades back in are scaled down).
        let whole: Vec<f32> = got.chunks(2).filter(|f| f[0] == f[1] && f[0].fract() == 0.0 && f[0] > 0.0).map(|f| f[0]).collect();
        assert!(whole.len() > 39_000);
        assert_eq!((whole[0], *whole.last().unwrap()), (1.0, 40_000.0));
    }

    #[test]
    fn a_song_left_lets_its_thread_go() {
        let a = Ahead::new(Slow { n: 0, len: u32::MAX / 4, at: u32::MAX, wait: Duration::ZERO }, true);
        let shared = Arc::downgrade(&a.shared);
        std::thread::sleep(Duration::from_millis(50));
        drop(a);
        std::thread::sleep(Duration::from_millis(100));
        assert!(shared.upgrade().is_none());
    }
}
