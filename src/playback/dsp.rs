//! Sound worked on inside Liquify: the equaliser, bass boost, stereo width and reverb where
//! PipeWire's filter chain isn't there (Android, Windows; see [`IN_APP_EFFECTS`]), slowed +
//! reverb and the crossfade's fades (every platform: they change the song itself), and the
//! bass level the visualizer follows.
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
use std::sync::{Arc, LazyLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

/// The effects run here rather than in PipeWire.
pub const IN_APP_EFFECTS: bool = !cfg!(target_os = "linux");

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

    pub fn high_pass(fs: f32, f0: f32, q: f32) -> Self {
        let (c, _, alpha) = Self::parts(fs, f0, q);
        Self::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    pub fn low_pass(fs: f32, f0: f32, q: f32) -> Self {
        let (c, _, alpha) = Self::parts(fs, f0, q);
        Self::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// BS.1770's K-weighting (loudness as ears hear it), its two filters at any sample rate.
    pub fn k_weighting(fs: f32) -> [Self; 2] {
        let k = |f0: f64| (std::f64::consts::PI * f0 / fs as f64).tan();
        let (k1, q, high) = (k(1681.974450955533), 0.7071752369554196, 10f64.powf(3.999843853973347 / 20.0));
        let band = high.powf(0.4996667741545416);
        let (k2, q2) = (k(38.13547087602444), 0.5003270373238773);
        let a0 = 1.0 + k2 / q2 + k2 * k2;
        [
            Self::norm(high + band * k1 / q + k1 * k1, 2.0 * (k1 * k1 - high), high - band * k1 / q + k1 * k1, 1.0 + k1 / q + k1 * k1, 2.0 * (k1 * k1 - 1.0), 1.0 - k1 / q + k1 * k1),
            Self::norm(a0, -2.0 * a0, a0, a0, 2.0 * (k2 * k2 - 1.0), 1.0 - k2 / q2 + k2 * k2),
        ]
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
pub struct State {
    z1: f32,
    z2: f32,
}

impl State {
    #[inline]
    pub fn run(&mut self, k: &Coefs, x: f32) -> f32 {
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


// ------------------------------------------------------------------ reverb

/// A delay line.
struct Line {
    buf: Vec<f32>,
    at: usize,
}

impl Line {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], at: 0 }
    }

    /// What went in `len` samples ago, and `x` goes in.
    #[inline]
    fn swap(&mut self, x: f32) -> f32 {
        let out = std::mem::replace(&mut self.buf[self.at], x);
        self.at = if self.at + 1 == self.buf.len() { 0 } else { self.at + 1 };
        out
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// One channel of a Schroeder–Moorer reverb (Freeverb's structure): eight damped feedback
/// combs side by side, then four allpasses in a row to diffuse them.
struct Tank {
    combs: Vec<(Line, f32, f32)>, // (line, feedback, damping filter memory)
    passes: Vec<Line>,
}

/// Freeverb's comb and allpass lengths at 44.1 kHz (mutually prime-ish, so their echoes
/// don't line up), and how much longer the right channel's are (a wider sound).
const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const PASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

/// A stereo reverb: the dry sound, plus the wet one after a pre-delay, with its lows and highs
/// cut so the voice stays clear, decaying 60 dB in `decay` seconds.
struct Reverb {
    wet: f32,
    dry: f32,
    damp: f32,
    pre: [Line; 2],
    cut: [Coefs; 2],
    cut_state: [[State; 2]; 2],
    tanks: [Tank; 2],
}

impl Reverb {
    /// (wet, decay s, pre-delay ms, low cut Hz, high cut Hz)
    fn new(fs: f32, (wet, decay, predelay, low, high): (f32, f32, f32, f32, f32)) -> Self {
        let scale = fs / 44_100.0;
        let tank = |extra: usize| Tank {
            combs: COMBS
                .iter()
                .map(|&n| {
                    let len = ((n + extra) as f32 * scale).round() as usize;
                    // RT60: each pass round the comb loses its share of 60 dB.
                    let fb = 10f32.powf(-3.0 * len as f32 / fs / decay.max(0.1)).min(0.98);
                    (Line::new(len), fb, 0.0)
                })
                .collect(),
            passes: PASSES.iter().map(|&n| Line::new(((n + extra) as f32 * scale).round() as usize)).collect(),
        };
        let pre = || Line::new((predelay * 0.001 * fs).round() as usize);
        Self {
            wet,
            // The dry sound gives way a little as the wet comes up (they'd add up louder).
            dry: 1.0 - 0.35 * wet,
            // Darker tails for a lower high cut: the combs' own low pass.
            damp: (0.15 + 0.45 * (1.0 - ((high - 1500.0) / 10_500.0).clamp(0.0, 1.0))).clamp(0.0, 0.9),
            pre: [pre(), pre()],
            cut: [Coefs::high_pass(fs, low, 0.707), Coefs::low_pass(fs, high, 0.707)],
            cut_state: Default::default(),
            tanks: [tank(0), tank(SPREAD)],
        }
    }

    /// The reverb for these effects, if any: slowed + reverb's own, else (where the system's
    /// isn't there) the room picked under Reverb.
    fn for_settings(s: &EffectsSettings, fs: f32) -> Option<Self> {
        if !s.enabled {
            return None;
        }
        let p = if s.slow.on {
            (s.slow.wet, s.slow.decay, s.slow.predelay, s.slow.low_cut, s.slow.high_cut)
        } else if IN_APP_EFFECTS && s.reverb > 0 {
            match s.reverb {
                1 => (s.reverb_mix, 0.8, 10.0, 150.0, 8000.0),
                2 => (s.reverb_mix, 2.0, 24.0, 180.0, 6500.0),
                _ => (s.reverb_mix, 3.6, 40.0, 200.0, 5500.0),
            }
        } else {
            return None;
        };
        (p.0 > 0.001).then(|| Self::new(fs, p))
    }

    #[inline]
    fn run(&mut self, l: f32, r: f32) -> (f32, f32) {
        let mut out = [0.0; 2];
        for (ch, x) in [l, r].into_iter().enumerate() {
            // Pre-delay, then the cuts, then into the tank (quietly: eight combs add up).
            let mut y = self.pre[ch].swap(x);
            for (k, st) in self.cut.iter().zip(self.cut_state[ch].iter_mut()) {
                y = st.run(k, y);
            }
            let input = y * 0.12;
            let tank = &mut self.tanks[ch];
            let mut sum = 0.0;
            for (line, fb, mem) in &mut tank.combs {
                let o = line.buf[line.at];
                *mem = o * (1.0 - self.damp) + *mem * self.damp;
                line.swap(input + *mem * *fb);
                sum += o;
            }
            for line in &mut tank.passes {
                let b = line.buf[line.at];
                line.swap(sum + b * 0.5);
                sum = b - sum;
            }
            out[ch] = sum;
        }
        (l * self.dry + out[0] * self.wet, r * self.dry + out[1] * self.wet)
    }

    fn clear(&mut self) {
        self.pre.iter_mut().for_each(Line::clear);
        self.cut_state = Default::default();
        for t in &mut self.tanks {
            t.combs.iter_mut().for_each(|(l, _, m)| {
                l.clear();
                *m = 0.0;
            });
            t.passes.iter_mut().for_each(Line::clear);
        }
    }
}

// ------------------------------------------------------------------ settings

static FX: LazyLock<Mutex<EffectsSettings>> = LazyLock::new(Default::default);
static FX_GEN: AtomicU64 = AtomicU64::new(1);

/// The effects local playback runs with (when [`IN_APP_EFFECTS`]); streams pick a change
/// up within a few milliseconds, without a gap.
pub fn set_effects(s: &EffectsSettings) {
    let s = s.clone().sanitized();
    SPEED.store(s.speed().to_bits(), Ordering::Relaxed);
    *FX.lock() = s;
    FX_GEN.fetch_add(1, Ordering::Release);
}

static SPEED: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0

/// The speed songs Liquify decodes itself play at (slowed + reverb), cheaply.
pub fn speed() -> f32 {
    f32::from_bits(SPEED.load(Ordering::Relaxed))
}

static PACE: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0

/// A Jam's guest beside the host: songs Liquify decodes itself go this much faster or slower
/// (within 1 % to catch up: heard as nothing; more when the host's are slowed). 1 is off.
pub fn set_pace(p: f32) {
    PACE.store(p.clamp(0.4, 2.5).to_bits(), Ordering::Relaxed);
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

/// The sound itself, one channel, for pictures drawn from it: the last [`SCOPE`] samples,
/// written only while they're wanted ([`set_viz_wanted`]).
// shortcut: two songs in a crossfade take turns in it, tap the mixer if that ever shows.
pub const SCOPE: usize = 1 << 15;
static TAP: [AtomicU32; SCOPE] = [const { AtomicU32::new(0) }; SCOPE];
static TAP_END: AtomicU64 = AtomicU64::new(0);
static TAP_RATE: AtomicU32 = AtomicU32::new(48_000);

/// How many samples went in so far, and how many a second.
pub fn scope_end() -> (u64, u32) {
    (TAP_END.load(Ordering::Acquire), TAP_RATE.load(Ordering::Relaxed))
}

/// The sound up to sample `end`. False when none has come in for a while.
pub fn scope(end: u64, out: &mut [f32]) -> bool {
    let last = TAP_END.load(Ordering::Acquire);
    let end = end.min(last);
    let Some(from) = end.checked_sub(out.len() as u64) else { return false };
    if last - from > SCOPE as u64 || clock_ms().saturating_sub(TAP_AT.load(Ordering::Relaxed)) > 1000 {
        return false;
    }
    out.iter_mut().zip(from..).for_each(|(o, i)| *o = f32::from_bits(TAP[i as usize % SCOPE].load(Ordering::Relaxed)));
    true
}
static TAP_AT: AtomicU64 = AtomicU64::new(0);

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
    rate: u32,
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
            rate: fs as u32,
        }
    }

    #[inline]
    fn push(&mut self, mono: f32) {
        let y = self.s2.run(&self.lp, self.s1.run(&self.lp, mono)).abs();
        self.env += (y - self.env) * if y > self.env { self.att } else { self.rel };
        if viz_wanted() {
            let i = TAP_END.load(Ordering::Relaxed);
            TAP[i as usize % SCOPE].store(mono.to_bits(), Ordering::Relaxed);
            TAP_END.store(i + 1, Ordering::Release);
        }
        self.n += 1;
        if self.n >= 256 {
            self.n = 0;
            TAP_RATE.store(self.rate, Ordering::Relaxed);
            TAP_AT.store(clock_ms(), Ordering::Relaxed);
            publish(self.env);
        }
    }
}

// ------------------------------------------------------------------ the source

/// What the audio engine sees of a playing source, and asks of it, from its own thread.
#[derive(Debug, Default)]
pub struct SourceCtl {
    /// Where the song is, in ms of the song itself (at any speed).
    pos_ms: AtomicU64,
    /// A fade-out asked for, in ms (0: none): the source then ends.
    fade_out_ms: AtomicU32,
    /// The song's gain in dB (f32 bits; 0 = as it is), see level.rs.
    level: AtomicU32,
    /// Frames handed out, the silence of a song that waits for its download included: they
    /// go up as long as the output takes sound.
    taken: AtomicU64,
}

impl SourceCtl {
    pub fn pos_ms(&self) -> u64 {
        self.pos_ms.load(Ordering::Relaxed)
    }

    pub fn taken(&self) -> u64 {
        self.taken.load(Ordering::Relaxed)
    }

    pub fn set_level_db(&self, db: f32) {
        self.level.store(db.to_bits(), Ordering::Relaxed);
    }

    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Fade out over `ms` from now, then end.
    pub fn fade_out(&self, ms: u32) {
        self.fade_out_ms.store(ms.max(1), Ordering::Relaxed);
    }
}

/// A fade's gain `t` of the way through (0…1): an equal-power curve (the two songs of a
/// crossfade keep the loudness up between them) on an eased clock, so it starts and lands
/// softly instead of with a corner.
fn fade_gain(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t) * std::f32::consts::FRAC_PI_2).sin()
}

/// Four-point Catmull-Rom between `b` and `c` (`t` 0…1): slowing a song down by
/// interpolating keeps its highs (a straight line between samples dulls them).
#[inline]
fn catmull(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
}

/// A decoded stream with the effects (where they run in Liquify), slowed + reverb, the
/// crossfade's fades and the bass meter. It works a frame (one sample per channel) at a
/// time. Seeks go through to the decoder and clear the filters' memory.
pub struct FxSource<S: Source> {
    inner: S,
    channels: usize,
    rate: u32,
    generation: u64,
    chain: Option<Chain>,
    reverb: Option<Reverb>,
    meter: Meter,
    ctl: Arc<SourceCtl>,
    /// Frames of the song read from the decoder, and how many of them were silence while it
    /// wasn't in yet (see ahead.rs).
    read: u64,
    silent: Arc<AtomicU64>,
    /// Slowed + reverb's speed.
    slow: f64,
    /// Not at full speed: the speed, the last four frames read and how far between the middle two.
    speed: f64,
    hist: [[f32; MAX_CH]; 4],
    frac: f64,
    primed: bool,
    /// Fades: (frames done, frames long).
    fade_in: Option<(u32, u32)>,
    fade_out: Option<(u32, u32)>,
    /// The song's gain (see level.rs), and where it's going.
    level: f32,
    level_to: f32,
    /// The frame being handed out, and how far.
    frame: [f32; MAX_CH],
    len: usize,
    pos: usize,
    frames: u32,
    /// Tests: settings set by hand, not taken from the shared ones (other tests change those).
    #[cfg(test)]
    fixed: bool,
}

/// Frames with more channels than this pass through untouched (only metered).
pub(super) const MAX_CH: usize = 8;

impl<S: Source> FxSource<S> {
    pub fn new(inner: S) -> Self {
        let channels = inner.channels().get() as usize;
        let rate = inner.sample_rate().get();
        let mut me = Self {
            inner,
            channels,
            rate,
            generation: 0,
            chain: None,
            reverb: None,
            meter: Meter::new(rate as f32),
            ctl: Arc::default(),
            read: 0,
            silent: Arc::default(),
            slow: 1.0,
            speed: 1.0,
            hist: [[0.0; MAX_CH]; 4],
            frac: 0.0,
            primed: false,
            fade_in: None,
            fade_out: None,
            level: 1.0,
            level_to: 1.0,
            frame: [0.0; MAX_CH],
            len: 0,
            pos: 0,
            frames: 0,
            #[cfg(test)]
            fixed: false,
        };
        me.refresh();
        me
    }

    /// The song goes on from `ms`; `silent`: frames that aren't the song's (see ahead.rs).
    pub fn from(mut self, ms: u64, silent: Arc<AtomicU64>) -> Self {
        self.read = ms * self.rate as u64 / 1000;
        self.silent = silent;
        self.ctl.pos_ms.store(ms, Ordering::Relaxed);
        self
    }

    /// Comes in from silence over `ms` (a crossfade's second song).
    pub fn fading_in(mut self, ms: u32) -> Self {
        self.fade_in = Some((0, self.ms_frames(ms)));
        self
    }

    /// What the engine reads and asks of this source.
    pub fn ctl(&self) -> Arc<SourceCtl> {
        self.ctl.clone()
    }

    fn ms_frames(&self, ms: u32) -> u32 {
        ((ms as u64 * self.rate as u64) / 1000).max(1) as u32
    }

    /// New settings, or a new format from the decoder: the filters are made again.
    fn refresh(&mut self) {
        let (c, r) = (self.inner.channels().get() as usize, self.inner.sample_rate().get());
        if c != self.channels || r != self.rate {
            self.channels = c;
            self.rate = r;
            self.meter = Meter::new(r as f32);
            self.generation = 0;
            self.primed = false;
        }
        let g = FX_GEN.load(Ordering::Acquire);
        #[cfg(test)]
        let g = if self.fixed { self.generation } else { g };
        if g != self.generation {
            self.generation = g;
            let fx = effects();
            let small = self.channels <= MAX_CH;
            self.chain = if IN_APP_EFFECTS && small { Chain::new(&fx, self.rate as f32, self.channels) } else { None };
            self.reverb = if self.channels <= 2 { Reverb::for_settings(&fx, self.rate as f32) } else { None };
            self.slow = if small { fx.speed() as f64 } else { 1.0 };
        }
        #[cfg(test)]
        let paced = !self.fixed;
        #[cfg(not(test))]
        let paced = true;
        if paced {
            self.speed = if self.channels <= MAX_CH { self.slow * f32::from_bits(PACE.load(Ordering::Relaxed)) as f64 } else { 1.0 };
        }
        let out = self.ctl.fade_out_ms.swap(0, Ordering::Relaxed);
        if out > 0 {
            self.fade_out = Some((0, self.ms_frames(out)));
        }
        self.level_to = 10f32.powf(self.ctl.level_db() / 20.0);
        if self.frames == 0 {
            self.level = self.level_to;
        }
        let song = self.read.saturating_sub(self.silent.load(Ordering::Relaxed));
        self.ctl.pos_ms.store(song * 1000 / self.rate.max(1) as u64, Ordering::Relaxed);
        self.ctl.taken.store(self.read, Ordering::Relaxed);
    }

    /// The next frame of the song into `out`; false at its end.
    #[inline]
    fn read_frame(&mut self, n: usize, out: &mut [f32; MAX_CH]) -> bool {
        for x in out.iter_mut().take(n) {
            match self.inner.next() {
                Some(v) => *x = v,
                None => return false,
            }
        }
        self.read += 1;
        true
    }

    /// The next frame at the song's speed into `self.frame`; false at its end.
    #[inline]
    fn next_frame(&mut self, n: usize) -> bool {
        // Back to full speed: straight on from the decoder (the two frames read ahead are
        // dropped: 40 µs).
        let full = (self.speed - 1.0).abs() < 1e-5;
        if full {
            self.primed = false;
        }
        if !self.primed && full {
            let mut f = [0.0; MAX_CH];
            let ok = self.read_frame(n, &mut f);
            self.frame = f;
            return ok;
        }
        if !self.primed {
            // The window starts on the first frame repeated, so the song starts where it is.
            let mut f = [0.0; MAX_CH];
            if !self.read_frame(n, &mut f) {
                return false;
            }
            self.hist = [f; 4];
            for i in 2..4 {
                let mut g = f;
                let _ = self.read_frame(n, &mut g);
                self.hist[i] = g;
            }
            (self.frac, self.primed) = (0.0, true);
        }
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            self.hist.rotate_left(1);
            let mut f = [0.0; MAX_CH];
            if !self.read_frame(n, &mut f) {
                return false;
            }
            self.hist[3] = f;
        }
        let t = self.frac as f32;
        let [a, b, c, d] = &self.hist;
        for ch in 0..n {
            self.frame[ch] = catmull(a[ch], b[ch], c[ch], d[ch], t);
        }
        self.frac += self.speed;
        true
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
        if !self.next_frame(n) {
            return None;
        }
        if self.level != self.level_to {
            // (Over about a second: heard as the song settling, not as a step.)
            let d = self.level_to - self.level;
            self.level = if d.abs() < 1e-4 { self.level_to } else { self.level + d * (3.0 / self.rate as f32) };
        }
        if self.level != 1.0 {
            self.frame[..n].iter_mut().for_each(|x| *x *= self.level);
        }
        if let Some(k) = self.chain.as_mut() {
            for c in 0..n {
                self.frame[c] = k.run(c, self.frame[c]);
            }
            if n == 2 && k.width.1 != 0.0 {
                let ((a, b), l, r) = (k.width, self.frame[0], self.frame[1]);
                self.frame[0] = a * l + b * r;
                self.frame[1] = a * r + b * l;
            }
        }
        if let Some(rv) = self.reverb.as_mut() {
            let (l, r) = rv.run(self.frame[0], self.frame[if n == 2 { 1 } else { 0 }]);
            if n == 2 {
                (self.frame[0], self.frame[1]) = (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0));
            } else {
                self.frame[0] = (0.5 * (l + r)).clamp(-1.0, 1.0);
            }
        }
        let mut g = 1.0;
        if let Some((done, len)) = self.fade_in.as_mut() {
            g *= fade_gain(*done as f32 / *len as f32);
            *done += 1;
            if *done >= *len {
                self.fade_in = None;
            }
        }
        if let Some((done, len)) = self.fade_out.as_mut() {
            if *done >= *len {
                return None;
            }
            g *= fade_gain(1.0 - *done as f32 / *len as f32);
            *done += 1;
        }
        if g < 1.0 {
            self.frame[..n].iter_mut().for_each(|x| *x *= g);
        }
        #[cfg(test)]
        let metered = !self.fixed; // (the meter's level is shared: one test reads it)
        #[cfg(not(test))]
        let metered = true;
        if metered {
            self.meter.push(self.frame[..n].iter().sum::<f32>() / n as f32);
        }
        self.len = n;
        self.pos = 1;
        Some(self.frame[0])
    }
}

impl<S: Source> Source for FxSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        // Slowed down, a span of the decoder's isn't one of ours.
        if self.primed {
            return None;
        }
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
        self.primed = false;
        self.read = pos.as_millis() as u64 * self.rate as u64 / 1000;
        self.ctl.pos_ms.store(pos.as_millis() as u64, Ordering::Relaxed);
        if let Some(c) = self.chain.as_mut() {
            c.reset();
        }
        if let Some(r) = self.reverb.as_mut() {
            r.clear();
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

    /// A source with these effects, whatever the shared ones are meanwhile.
    fn with(fx: &EffectsSettings, f: f32) -> FxSource<Tone> {
        let mut src = FxSource::new(Tone { n: 0, f });
        src.fixed = true;
        src.reverb = Reverb::for_settings(fx, 48000.0);
        src.speed = fx.speed() as f64;
        src
    }

    #[test]
    fn a_crossfade_keeps_the_loudness_and_lands_softly() {
        assert_eq!(fade_gain(0.0), 0.0);
        assert!((fade_gain(1.0) - 1.0).abs() < 1e-6);
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let (a, b) = (fade_gain(t), fade_gain(1.0 - t));
            assert!((a * a + b * b - 1.0).abs() < 1e-4, "equal power at {t}");
            assert!(i == 0 || fade_gain(t) >= fade_gain(t - 0.05), "rising");
        }
        // Soft ends: the first and last steps change the gain less than a middle one.
        assert!(fade_gain(0.02) < 0.01 && 1.0 - fade_gain(0.98) < 0.001);
    }

    #[test]
    fn slowed_plays_longer_and_lower_and_tells_the_songs_own_time() {
        let fx = EffectsSettings { enabled: true, slow: super::super::effects::SlowReverb { on: true, speed: 0.8, wet: 0.0, ..Default::default() }, ..Default::default() };
        let mut src = with(&fx, 440.0);
        let ctl = src.ctl();
        let out: Vec<f32> = src.by_ref().collect();
        // 1 s of song at 0.8x: 1.25 s of sound (give or take the window's few frames).
        assert!((out.len() as i64 / 2 - 60_000).abs() < 8, "{}", out.len() / 2);
        // 440 Hz comes out at 352 Hz: count rising zero crossings of the left channel.
        let ups = out.chunks(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((ups as f32 / 1.25 - 352.0).abs() < 3.0, "{ups}");
        // The position is the song's: its end is 1 s in, not 1.25.
        src.refresh();
        assert!((ctl.pos_ms() as i64 - 1000).abs() <= 2, "{}", ctl.pos_ms());
    }

    #[test]
    fn a_fade_out_asked_for_ends_the_song_softly() {
        let mut src = with(&EffectsSettings::default(), 440.0);
        let ctl = src.ctl();
        let head: Vec<f32> = src.by_ref().take(9600).collect();
        assert!(head.iter().any(|x| x.abs() > 0.4), "full before");
        ctl.fade_out(50);
        let rest: Vec<f32> = src.by_ref().collect();
        // Picked up within a refresh (64 frames), then 50 ms (2400 frames) and the end.
        assert!(rest.len() / 2 <= 2400 + 64 && rest.len() / 2 >= 2400, "{}", rest.len() / 2);
        assert!(rest[rest.len() - 20..].iter().all(|x| x.abs() < 0.01), "silent at the end");
    }

    #[test]
    fn the_reverb_rings_on_and_dies_away() {
        let mut r = Reverb::new(48000.0, (1.0, 1.0, 10.0, 100.0, 9000.0));
        let mut energy = [0.0f32; 4];
        for i in 0..4 * 24_000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let (l, rr) = r.run(x, x);
            assert!(l.is_finite() && rr.is_finite());
            energy[i / 24_000] += l * l + rr * rr;
        }
        // A tail in the first half second, falling away second by second (RT60 1 s: 30 dB
        // per half second).
        assert!(energy[0] > 1e-4, "{energy:?}");
        assert!(energy[1] < energy[0] * 0.05 && energy[2] < energy[1], "{energy:?}");
        let mut off = EffectsSettings { enabled: true, ..Default::default() };
        assert!(Reverb::for_settings(&off, 48000.0).is_none() || IN_APP_EFFECTS);
        off.slow.on = true;
        assert!(Reverb::for_settings(&off, 48000.0).is_some());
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
