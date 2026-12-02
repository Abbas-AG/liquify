//! Sound worked on inside Liquify: the equaliser, bass boost and stereo width where
//! PipeWire's filter chain isn't there (Android; see [`IN_APP_EFFECTS`]), and the bass
//! level the visualizer follows (every platform).
//!
//! The effects are the desktop chain's (effects.rs), filter for filter: a preamp, a
//! low shelf at 90 Hz (bass boost), the 7-band equaliser at [`BANDS`] (a low shelf,
//! five peaking filters, a high shelf) and mid/side width. Biquads after the RBJ audio
//! EQ cookbook, as PipeWire's `bq_*` filters are.
//!
//! Local files get them through [`FxSource`] around the decoder; Spotify's web player
//! gets the same chain inside its page (Web Audio, see bridge.js `R.fx`), and reports
//! its bass level here with [`publish`].

use super::effects::{BANDS, EffectsSettings};
use parking_lot::Mutex;
use rodio::Source;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// The effects run here rather than in PipeWire.
pub const IN_APP_EFFECTS: bool = cfg!(target_os = "android");

// ------------------------------------------------------------------ filters

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefs {
    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self { b0: (b0 / a0) as f32, b1: (b1 / a0) as f32, b2: (b2 / a0) as f32, a1: (a1 / a0) as f32, a2: (a2 / a0) as f32 }
    }

    fn parts(fs: f32, f0: f32, q: f32) -> (f64, f64, f64) {
        let w0 = 2.0 * std::f64::consts::PI * (f0.min(fs * 0.45) as f64) / fs as f64;
        (w0.cos(), w0.sin(), w0.sin() / (2.0 * q.max(0.05) as f64))
    }

    pub fn low_shelf(fs: f32, f0: f32, db: f32, q: f32) -> Self {
        let a = 10f64.powf(db as f64 / 40.0);
        let (c, _, alpha) = Self::parts(fs, f0, q);
        let k = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) - (a - 1.0) * c + k),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - k),
            (a + 1.0) + (a - 1.0) * c + k,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - k,
        )
    }

    pub fn high_shelf(fs: f32, f0: f32, db: f32, q: f32) -> Self {
        let a = 10f64.powf(db as f64 / 40.0);
        let (c, _, alpha) = Self::parts(fs, f0, q);
        let k = 2.0 * a.sqrt() * alpha;
        Self::norm(
            a * ((a + 1.0) + (a - 1.0) * c + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - k),
            (a + 1.0) - (a - 1.0) * c + k,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - k,
        )
    }

    pub fn peaking(fs: f32, f0: f32, db: f32, q: f32) -> Self {
        let a = 10f64.powf(db as f64 / 40.0);
        let (c, _, alpha) = Self::parts(fs, f0, q);
        Self::norm(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
    }

    pub fn low_pass(fs: f32, f0: f32, q: f32) -> Self {
        let (c, _, alpha) = Self::parts(fs, f0, q);
        Self::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// Gain at `f` Hz (for tests).
    #[cfg(test)]
    fn gain_at(&self, fs: f32, f: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * f / fs;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

/// One biquad's memory (transposed direct form II).
#[derive(Clone, Copy, Default)]
struct State {
    z1: f32,
    z2: f32,
}

impl State {
    #[inline]
    fn run(&mut self, k: &Coefs, x: f32) -> f32 {
        let y = k.b0 * x + self.z1;
        self.z1 = k.b1 * x - k.a1 * y + self.z2;
        self.z2 = k.b2 * x - k.a2 * y;
        y
    }
}

/// The effects for one stream: settings turned into filters at its sample rate.
struct Chain {
    stages: Vec<Coefs>,
    /// [channel][stage]
    state: Vec<Vec<State>>,
    pre: f32,
    /// Mid/side width as L' = a·L + b·R (stereo only).
    width: (f32, f32),
}

impl Chain {
    /// None: nothing to do (off, or flat with nothing else).
    fn new(s: &EffectsSettings, fs: f32, channels: usize) -> Option<Self> {
        if !s.enabled {
            return None;
        }
        let mut stages = Vec::new();
        if s.bass.abs() > 0.05 {
            stages.push(Coefs::low_shelf(fs, 90.0, s.bass, 0.7));
        }
        for (i, (&f, &g)) in BANDS.iter().zip(s.eq.iter()).enumerate() {
            if g.abs() <= 0.05 {
                continue;
            }
            stages.push(match i {
                0 => Coefs::low_shelf(fs, f, g, 1.0),
                i if i == BANDS.len() - 1 => Coefs::high_shelf(fs, f, g, 1.0),
                _ => Coefs::peaking(fs, f, g, 1.0),
            });
        }
        let width = ((1.0 + s.width) / 2.0, (1.0 - s.width) / 2.0);
        let wide = channels == 2 && (s.width - 1.0).abs() > 0.01;
        if stages.is_empty() && !wide {
            return None;
        }
        Some(Self {
            state: vec![vec![State::default(); stages.len()]; channels.max(1)],
            stages,
            pre: 10f32.powf(s.preamp_db() / 20.0),
            width: if wide { width } else { (1.0, 0.0) },
        })
    }

    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let last = self.state.len() - 1;
        let st = &mut self.state[ch.min(last)];
        let mut y = x * self.pre;
        for (k, s) in self.stages.iter().zip(st.iter_mut()) {
            y = s.run(k, y);
        }
        y
    }

    fn reset(&mut self) {
        for ch in &mut self.state {
            ch.fill(State::default());
        }
    }
}

// ------------------------------------------------------------------ settings

static FX: LazyLock<Mutex<EffectsSettings>> = LazyLock::new(Default::default);
static FX_GEN: AtomicU64 = AtomicU64::new(1);

/// The effects local playback runs with (when [`IN_APP_EFFECTS`]); streams pick a change
/// up within a few milliseconds, without a gap.
pub fn set_effects(s: &EffectsSettings) {
    *FX.lock() = s.clone().sanitized();
    FX_GEN.fetch_add(1, Ordering::Release);
}

pub fn effects() -> EffectsSettings {
    FX.lock().clone()
}

// ------------------------------------------------------------------ bass level

/// The visualizer is on and can be seen: Spotify's page measures its bass only then.
static VIZ: AtomicBool = AtomicBool::new(false);

pub fn set_viz_wanted(on: bool) {
    VIZ.store(on, Ordering::Relaxed);
}

pub fn viz_wanted() -> bool {
    VIZ.load(Ordering::Relaxed)
}

/// The latest raw bass level (f32 bits) and when it came (ms on [`clock_ms`]).
static RAW: AtomicU32 = AtomicU32::new(0);
static RAW_AT: AtomicU64 = AtomicU64::new(0);

fn clock_ms() -> u64 {
    static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    START.elapsed().as_millis() as u64 + 1
}

/// A bass level measured now (any scale: the visualizer adapts to it).
pub fn publish(raw: f32) {
    if raw.is_finite() {
        RAW.store(raw.max(0.0).to_bits(), Ordering::Relaxed);
        RAW_AT.store(clock_ms(), Ordering::Relaxed);
    }
}

/// The last bass level, if one came in the last 250 ms (else the music stopped or
/// nothing measures it).
pub fn raw_level() -> Option<f32> {
    let at = RAW_AT.load(Ordering::Relaxed);
    (at != 0 && clock_ms().saturating_sub(at) < 250).then(|| f32::from_bits(RAW.load(Ordering::Relaxed)))
}

/// Turns the raw level into the visualizer's 0…1 pulse: it follows the music's own
/// loudest bass of the last few seconds (quiet songs pulse as much as loud ones), shows
/// the beat rather than the hum under it, and rises fast and falls back slower, the way
/// a light pulsing with a kick drum looks.
#[derive(Debug, Default, Clone)]
pub struct Pulse {
    peak: f32,
    floor: f32,
    out: f32,
}

impl Pulse {
    /// One step (`dt` seconds since the last); `raw` None = silence.
    pub fn step(&mut self, raw: Option<f32>, dt: f32) -> f32 {
        let dt = dt.clamp(0.001, 0.1);
        let target = match raw {
            Some(r) if r > 1e-5 => {
                // The loudest recently (falls ~4 s), and the level under the beats.
                self.peak = r.max(self.peak * (-dt / 4.0).exp());
                let k = if r < self.floor { 1.0 - (-dt / 0.15).exp() } else { 1.0 - (-dt / 1.6).exp() };
                self.floor += (r - self.floor) * k;
                let span = (self.peak - self.floor).max(self.peak * 0.25).max(1e-5);
                ((r - self.floor) / span).clamp(0.0, 1.0).powf(1.4)
            }
            _ => {
                self.peak *= (-dt / 4.0).exp();
                0.0
            }
        };
        let tau = if target > self.out { 0.03 } else { 0.16 };
        self.out += (target - self.out) * (1.0 - (-dt / tau).exp());
        if self.out < 0.002 {
            self.out = 0.0;
        }
        self.out
    }
}

/// Measures a stream's bass: its sum through a two-pole low pass at 140 Hz (twice),
/// rectified and followed with a quick attack and a short release.
struct Meter {
    lp: Coefs,
    s1: State,
    s2: State,
    env: f32,
    att: f32,
    rel: f32,
    n: u32,
}

impl Meter {
    fn new(fs: f32) -> Self {
        Self {
            lp: Coefs::low_pass(fs, 140.0, 0.707),
            s1: State::default(),
            s2: State::default(),
            env: 0.0,
            att: 1.0 - (-1.0 / (0.004 * fs)).exp(),
            rel: 1.0 - (-1.0 / (0.12 * fs)).exp(),
            n: 0,
        }
    }

    #[inline]
    fn push(&mut self, mono: f32) {
        let y = self.s2.run(&self.lp, self.s1.run(&self.lp, mono)).abs();
        self.env += (y - self.env) * if y > self.env { self.att } else { self.rel };
        self.n += 1;
        if self.n >= 256 {
            self.n = 0;
            publish(self.env);
        }
    }
}

// ------------------------------------------------------------------ the source

/// A decoded stream with the effects (where they run in Liquify) and the bass meter.
/// It works a frame (one sample per channel) at a time. Seeks go through to the decoder
/// and clear the filters' memory.
pub struct FxSource<S: Source> {
    inner: S,
    channels: usize,
    rate: u32,
    generation: u64,
    chain: Option<Chain>,
    meter: Meter,
    /// The frame being handed out, and how far.
    frame: [f32; MAX_CH],
    len: usize,
    pos: usize,
    frames: u32,
}

/// Frames with more channels than this pass through untouched (only metered).
const MAX_CH: usize = 8;

impl<S: Source> FxSource<S> {
    pub fn new(inner: S) -> Self {
        let channels = inner.channels().get() as usize;
        let rate = inner.sample_rate().get();
        let mut me = Self { inner, channels, rate, generation: 0, chain: None, meter: Meter::new(rate as f32), frame: [0.0; MAX_CH], len: 0, pos: 0, frames: 0 };
        me.refresh();
        me
    }

    /// New settings, or a new format from the decoder: the filters are made again.
    fn refresh(&mut self) {
        let (c, r) = (self.inner.channels().get() as usize, self.inner.sample_rate().get());
        if c != self.channels || r != self.rate {
            self.channels = c;
            self.rate = r;
            self.meter = Meter::new(r as f32);
            self.generation = 0;
        }
        let g = FX_GEN.load(Ordering::Acquire);
        if g != self.generation {
            self.generation = g;
            self.chain = if IN_APP_EFFECTS && self.channels <= MAX_CH { Chain::new(&effects(), self.rate as f32, self.channels) } else { None };
        }
    }
}

impl<S: Source> Iterator for FxSource<S> {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos < self.len {
            self.pos += 1;
            return Some(self.frame[self.pos - 1]);
        }
        if self.frames % 64 == 0 {
            self.refresh();
        }
        self.frames = self.frames.wrapping_add(1);
        let n = self.channels.max(1);
        if n > MAX_CH {
            // Untouched, sample by sample.
            let x = self.inner.next()?;
            self.meter.push(x);
            return Some(x);
        }
        for c in 0..n {
            let x = self.inner.next()?;
            self.frame[c] = match self.chain.as_mut() {
                Some(k) => k.run(c, x),
                None => x,
            };
        }
        if n == 2
            && let Some(k) = self.chain.as_ref()
            && k.width.1 != 0.0
        {
            let ((a, b), l, r) = (k.width, self.frame[0], self.frame[1]);
            self.frame[0] = a * l + b * r;
            self.frame[1] = a * r + b * l;
        }
        self.meter.push(self.frame[..n].iter().sum::<f32>() / n as f32);
        self.len = n;
        self.pos = 1;
        Some(self.frame[0])
    }
}

impl<S: Source> Source for FxSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len().map(|n| n + (self.len - self.pos))
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)?;
        self.len = 0;
        self.pos = 0;
        if let Some(c) = self.chain.as_mut() {
            c.reset();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_boost_and_cut_where_they_should() {
        let fs = 48000.0;
        let db = |g: f32| 20.0 * g.log10();
        let ls = Coefs::low_shelf(fs, 90.0, 9.0, 0.7);
        assert!((db(ls.gain_at(fs, 20.0)) - 9.0).abs() < 0.6);
        assert!(db(ls.gain_at(fs, 5000.0)).abs() < 0.2);
        let pk = Coefs::peaking(fs, 1000.0, -6.0, 1.0);
        assert!((db(pk.gain_at(fs, 1000.0)) + 6.0).abs() < 0.05);
        assert!(db(pk.gain_at(fs, 60.0)).abs() < 0.3);
        let hs = Coefs::high_shelf(fs, 14000.0, 6.0, 1.0);
        assert!((db(hs.gain_at(fs, 20000.0)) - 6.0).abs() < 1.5);
        assert!(db(hs.gain_at(fs, 200.0)).abs() < 0.1);
        let lp = Coefs::low_pass(fs, 140.0, 0.707);
        assert!(db(lp.gain_at(fs, 1000.0)) < -25.0);
    }

    #[test]
    fn a_flat_or_off_chain_is_no_chain() {
        let mut s = EffectsSettings { enabled: true, ..Default::default() };
        assert!(Chain::new(&s, 48000.0, 2).is_none());
        s.bass = 6.0;
        assert!(Chain::new(&s, 48000.0, 2).is_some());
        s.enabled = false;
        assert!(Chain::new(&s, 48000.0, 2).is_none());
    }

    #[test]
    fn the_pulse_follows_beats_whatever_the_loudness() {
        let mut quiet = Pulse::default();
        let mut loud = Pulse::default();
        let (mut q_hi, mut l_hi) = (0.0f32, 0.0f32);
        // A kick every 0.5 s for 6 s, at two loudnesses 20 dB apart.
        for i in 0..360 {
            let t = i as f32 / 60.0;
            let kick = (t % 0.5) < 0.08;
            let r = if kick { 1.0 } else { 0.15 };
            let (a, b) = (quiet.step(Some(r * 0.01), 1.0 / 60.0), loud.step(Some(r * 0.1), 1.0 / 60.0));
            if t > 3.0 {
                q_hi = q_hi.max(a);
                l_hi = l_hi.max(b);
            }
        }
        assert!(q_hi > 0.6 && l_hi > 0.6, "{q_hi} {l_hi}");
        assert!((q_hi - l_hi).abs() < 0.1);
        // Silence: back to rest.
        for _ in 0..60 {
            quiet.step(None, 1.0 / 60.0);
        }
        assert_eq!(quiet.step(None, 1.0 / 60.0), 0.0);
    }

    struct Tone {
        n: usize,
        f: f32,
    }
    impl Iterator for Tone {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.n >= 48000 * 2 {
                return None;
            }
            let t = (self.n / 2) as f32 / 48000.0;
            self.n += 1;
            Some((2.0 * std::f32::consts::PI * self.f * t).sin() * 0.5)
        }
    }
    impl Source for Tone {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> rodio::ChannelCount {
            rodio::ChannelCount::new(2).unwrap()
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            rodio::SampleRate::new(48000).unwrap()
        }
        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs(1))
        }
    }

    #[test]
    fn the_meter_hears_bass_and_not_treble() {
        let mut lo = FxSource::new(Tone { n: 0, f: 60.0 });
        let n_lo = lo.by_ref().count();
        let bass = f32::from_bits(RAW.load(Ordering::Relaxed));
        let mut hi = FxSource::new(Tone { n: 0, f: 4000.0 });
        let n_hi = hi.by_ref().count();
        let treble = f32::from_bits(RAW.load(Ordering::Relaxed));
        assert_eq!((n_lo, n_hi), (96000, 96000));
        assert!(bass > 0.2 && treble < 0.01, "{bass} {treble}");
    }
}
