//! Louder than 100 %: past it the volume's own curve goes on (150 is 3.4 times the signal,
//! +10.6 dB, as on PipeWire's and KDE's sliders), and a limiter keeps the peaks from clipping.
//!
//! The limiter looks [`AHEAD_MS`] ahead and turns the sound down before a peak is there, on a
//! curve without corners, both sides alike (the stereo image stays). It lets go of a lone peak
//! quickly and of music that is loud throughout slowly: a gain that moves with each beat is
//! heard as pumping, one that moves with each wave as distortion. At 100 % and below the
//! samples pass untouched, only later.
//!
//! It runs where the sound leaves: in the output's stream (output.rs), around librespot's
//! sink ([`Louder`]) and in the web players' pages (player/louder.js, the same step for step).

use super::effects::EffectsSettings;
use librespot_playback::audio_backend::{Sink, SinkResult};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::{NUM_CHANNELS, SAMPLE_RATE};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

/// The most the volume goes to.
const MOST: u8 = 150;
/// The sound comes out this much later.
pub const AHEAD_MS: u64 = 5;

static ALLOWED: AtomicBool = AtomicBool::new(false);
static VOLUME: AtomicU8 = AtomicU8::new(0);
/// What PipeWire's effects may add after the limiter (dB, f32 bits; 0 = nothing).
static CHAIN: AtomicU32 = AtomicU32::new(0);

/// The setting.
pub fn allow(on: bool) {
    ALLOWED.store(on, Ordering::Relaxed);
}

/// As far as the volume goes now.
pub fn most() -> u8 {
    if ALLOWED.load(Ordering::Relaxed) { MOST } else { 100 }
}

pub fn set_volume(v: u8) {
    VOLUME.store(v, Ordering::Relaxed);
}

/// The desktop's effects come after the limiter: it leaves them the room their preamp doesn't.
pub fn chain(s: &EffectsSettings) {
    let db = if s.enabled { -s.preamp_db() * (0.4 / 0.6) } else { 0.0 };
    CHAIN.store(db.to_bits(), Ordering::Relaxed);
}

/// The volume to show when a player reports `said`: theirs end at 100, above it is Liquify's own.
pub fn reported(shown: u8, said: u8) -> u8 {
    if said >= 100 && shown > 100 { shown } else { said.min(100) }
}

/// The gain on top of full volume, and the highest sample that leaves: 1 dB below full scale
/// (between two samples a wave may be higher than both), less for the first dB, or 101 %
/// would be quieter than 100.
pub fn now() -> (f64, f64) {
    shape(VOLUME.load(Ordering::Relaxed), f32::from_bits(CHAIN.load(Ordering::Relaxed)) as f64)
}

fn shape(volume: u8, chain_db: f64) -> (f64, f64) {
    let gain = (volume.clamp(100, MOST) as f64 / 100.0).powi(3);
    (gain, 10f64.powf(-(20.0 * gain.log10()).min(1.0 + chain_db) / 20.0))
}

pub struct Limiter {
    channels: usize,
    /// The last frames, until it's their turn.
    line: Vec<f64>,
    /// How far down the last frames' gains were; their average is what's used.
    gains: Vec<f64>,
    sum: f64,
    at: usize,
    /// The lowest gain any frame in the line needs: (frame, gain), lowest first.
    low: VecDeque<(u64, f64)>,
    frames: u64,
    /// The volume's gain, on its way to what was asked for.
    gain: f64,
    held: f64,
    /// Where the music as a whole keeps it.
    usual: f64,
    /// How much of the way one frame goes: the volume, back from a peak, the usual.
    step: [f64; 3],
}

impl Limiter {
    pub fn new(rate: u32, channels: usize) -> Self {
        let (rate, channels) = (rate.max(1000), channels.max(1));
        let long = (rate as u64 * AHEAD_MS / 1000) as usize;
        let of = |secs: f64| 1.0 - (-1.0 / (secs * rate as f64)).exp();
        Self {
            channels,
            line: vec![0.0; long * channels],
            gains: vec![1.0; long],
            sum: long as f64,
            at: 0,
            low: VecDeque::with_capacity(long + 2),
            frames: 0,
            gain: now().0,
            held: 1.0,
            usual: 1.0,
            step: [of(0.02), of(0.05), of(0.3)],
        }
    }

    /// Takes one frame and leaves the one from [`AHEAD_MS`] ago in its place.
    #[inline]
    pub fn run(&mut self, frame: &mut [f64], (to, ceiling): (f64, f64)) {
        let long = self.gains.len();
        self.gain += (to - self.gain) * self.step[0];
        if (to - self.gain).abs() < 1e-5 {
            self.gain = to;
        }
        let mut peak = 0.0f64;
        for (x, kept) in frame.iter_mut().zip(&mut self.line[self.at * self.channels..]) {
            let new = *x * self.gain;
            peak = peak.max(new.abs());
            *x = std::mem::replace(kept, new);
        }
        // (At 100 % nothing is held back, also not what was recorded too loud.)
        let needs = if self.gain > 1.0 && peak > ceiling { ceiling / peak } else { 1.0 };
        while self.low.back().is_some_and(|l| l.1 >= needs) {
            self.low.pop_back();
        }
        self.low.push_back((self.frames, needs));
        // (Until the frame itself is out: one more than the line is long.)
        if self.low[0].0 + (long as u64) < self.frames {
            self.low.pop_front();
        }
        self.frames += 1;
        let low = self.low[0].1;
        self.usual += (low - self.usual) * self.step[2];
        if 1.0 - self.usual < 1e-5 {
            self.usual = 1.0;
        }
        let back = low.min(self.usual);
        if low <= self.held {
            self.held = low;
        } else if back > self.held {
            self.held = if back - self.held < 1e-5 { back } else { self.held + (back - self.held) * self.step[1] };
        }
        self.sum += self.held - std::mem::replace(&mut self.gains[self.at], self.held);
        self.at += 1;
        if self.at == long {
            // (Counted anew, or its rounding would add up over hours.)
            (self.at, self.sum) = (0, self.gains.iter().sum());
        }
        let gain = self.sum / long as f64;
        frame.iter_mut().for_each(|x| *x *= gain);
    }
}

/// librespot's output behind the limiter.
pub struct Louder {
    out: Box<dyn Sink>,
    limiter: Limiter,
}

impl Louder {
    pub fn new(out: Box<dyn Sink>) -> Self {
        Self { out, limiter: Limiter::new(SAMPLE_RATE, NUM_CHANNELS as usize) }
    }
}

impl Sink for Louder {
    fn start(&mut self) -> SinkResult<()> {
        // (Without the last moment of what played before.)
        self.limiter = Limiter::new(SAMPLE_RATE, NUM_CHANNELS as usize);
        self.out.start()
    }

    fn stop(&mut self) -> SinkResult<()> {
        self.out.stop()
    }

    fn write(&mut self, mut packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        if let AudioPacket::Samples(s) = &mut packet {
            let shape = now();
            s.chunks_exact_mut(NUM_CHANNELS as usize).for_each(|f| self.limiter.run(f, shape));
        }
        self.out.write(packet, converter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const RATE: u32 = 48_000;

    fn through(volume: u8, sound: impl Fn(f64) -> [f64; 2], secs: f64) -> Vec<[f64; 2]> {
        let shape = shape(volume, 0.0);
        let mut l = Limiter::new(RATE, 2);
        l.gain = shape.0;
        (0..(secs * RATE as f64) as usize)
            .map(|i| {
                let mut f = sound(i as f64 / RATE as f64);
                l.run(&mut f, shape);
                f
            })
            .collect()
    }

    /// How much of `x` is a sine of `hz` (0…1 of its power).
    fn purity(x: &[f64], hz: f64) -> f64 {
        let (mut s, mut c, mut all) = (0.0, 0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let p = TAU * hz * i as f64 / RATE as f64;
            (s, c, all) = (s + v * p.sin(), c + v * p.cos(), all + v * v);
        }
        2.0 * (s * s + c * c) / x.len() as f64 / all
    }

    #[test]
    fn up_to_100_nothing_changes() {
        let noise = |t: f64| [(t * 7919.0).sin() * 1.3, (t * 104_729.0).cos()];
        let late = (RATE as u64 * AHEAD_MS / 1000) as usize;
        let out = through(100, noise, 0.5);
        assert!(out[..late].iter().all(|f| *f == [0.0; 2]));
        assert!(out[late..].iter().enumerate().all(|(i, f)| *f == noise(i as f64 / RATE as f64)));
        assert_eq!(shape(40, 0.0), (1.0, 1.0));
    }

    #[test]
    fn quiet_music_only_gets_louder() {
        let out = through(150, |t| [0.2 * (TAU * 440.0 * t).sin(); 2], 0.5);
        let top = out.iter().fold(0.0f64, |m, f| m.max(f[0]));
        assert!((top - 0.2 * 3.375).abs() < 1e-3, "{top}");
    }

    #[test]
    fn nothing_goes_over_the_ceiling() {
        // Silence, then a hit on one side; a beat; full-scale noise.
        let hits = |t: f64| if t < 0.1 { [0.0; 2] } else { [if (t * 4.0).fract() < 0.05 { 1.0 } else { 0.05 } * (TAU * 1000.0 * t).cos(), 0.1] };
        let noise = |t: f64| [(t * 7919.0).sin(), (t * 104_729.0).cos()];
        for v in [101, 110, 130, 150] {
            let ceiling = shape(v, 0.0).1 + 1e-9;
            for out in [through(v, hits, 1.0), through(v, noise, 1.0)] {
                assert!(out.iter().flatten().all(|x| x.abs() <= ceiling), "{v}");
            }
        }
    }

    #[test]
    fn loud_notes_stay_clean_where_clipping_would_not() {
        for hz in [50.0, 100.0, 440.0, 3000.0] {
            let note = |t: f64| [0.9 * (TAU * hz * t).sin(); 2];
            let out: Vec<f64> = through(150, note, 4.0)[RATE as usize * 3..].iter().map(|f| f[0]).collect();
            let clipped: Vec<f64> = (0..RATE).map(|i| (note(i as f64 / RATE as f64)[0] * 3.375).clamp(-1.0, 1.0)).collect();
            let bad = |x: &[f64]| (1.0 - purity(x, hz)).max(0.0).sqrt() * 100.0;
            assert!(bad(&out) < 1.0 && bad(&clipped) > 15.0, "{hz} Hz: {:.3} % against {:.1} %", bad(&out), bad(&clipped));
        }
    }

    #[test]
    fn one_hit_is_soon_forgotten_and_both_sides_move_together() {
        let out = through(150, |t| [if (0.2..0.21).contains(&t) { 1.0 } else { 0.2 }, 0.1], 1.0);
        assert!(out.iter().skip(300).all(|f| (f[0] > 0.9 * f[1] * 2.0) && f[1] <= 0.3376));
        assert!(out[(0.6 * RATE as f64) as usize][1] > 0.1 * 3.375 * 0.97);
    }

    #[test]
    fn more_is_never_less() {
        assert!((100..=MOST).all(|v| { let (gain, ceiling) = shape(v, 0.0); gain * ceiling >= 1.0 - 1e-12 }));
        assert!((shape(150, 0.0).1 - 0.891).abs() < 0.001 && shape(150, 4.8).1 < 0.52);
        assert_eq!((reported(130, 100), reported(130, 60), reported(70, 100), reported(70, 255)), (130, 60, 100, 100));
    }
}
