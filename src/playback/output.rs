//! The sound output songs play on: rodio's mixer on a stream opened here (as rodio's own
//! `MixerDeviceSink` does it), because the device says when what it's handed will be heard,
//! and rodio drops that. A Jam lines people up by what they hear ([`heard`]), and that is
//! 20 ms after a song's position on one device and 250 on another.

use super::dsp::SourceCtl;
use super::louder;
use parking_lot::Mutex;
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{self, BufferSize, FromSample, OutputCallbackInfo, SampleFormat, SizedSample, SupportedStreamConfig};
use rodio::mixer::{Mixer, MixerSource, mixer};
use std::num::NonZero;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub struct Output {
    mixer: Mixer,
    pub rate: u32,
    pub channels: u16,
    _stream: cpal::Stream,
}

impl Output {
    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    /// The default device, at `rate` if given; when it won't have that, at whatever it offers.
    pub fn open<E: FnMut(cpal::Error) + Send + Clone + 'static>(rate: Option<u32>, error: E) -> Result<Self, String> {
        let device = cpal::default_host().default_output_device().ok_or("No output device")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        // (About 50 ms of sound at a time, by the device's own rate.)
        let frames = config.sample_rate() / 20;
        let (down, up) = (1 << frames.max(1).ilog2(), frames.max(1).next_power_of_two());
        let buffer = BufferSize::Fixed(if frames - down < up - frames { down } else { up });
        let first = Self::on(&device, config.channels(), rate.unwrap_or(config.sample_rate()), config.sample_format(), buffer, error.clone());
        first.or_else(|e| {
            let others = rodio::stream::supported_output_configs(&device).map_err(|e| e.to_string())?;
            others
                .into_iter()
                .find_map(|c: SupportedStreamConfig| Self::on(&device, c.channels(), c.sample_rate(), c.sample_format(), BufferSize::Default, error.clone()).ok())
                .ok_or(e)
        })
    }

    fn on<E: FnMut(cpal::Error) + Send + 'static>(device: &cpal::Device, channels: u16, rate: u32, format: SampleFormat, buffer_size: BufferSize, error: E) -> Result<Self, String> {
        let (Some(c), Some(r)) = (NonZero::new(channels), NonZero::new(rate)) else { return Err("no channels, or no rate".into()) };
        let (mix, source) = mixer(c, r);
        let config = cpal::StreamConfig { channels, sample_rate: rate, buffer_size };
        macro_rules! stream {
            ($($f:ident $t:ty),+) => {
                match format {
                    $(SampleFormat::$f => device.build_output_stream::<$t, _, _>(config, feed(source, channels, rate), error, None),)+
                    f => return Err(format!("the device wants {f}")),
                }
            };
        }
        let stream = stream!(F32 f32, F64 f64, I8 i8, I16 i16, I24 cpal::I24, I32 i32, I64 i64, U8 u8, U16 u16, U24 cpal::U24, U32 u32, U64 u64).map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self { mixer: mix, rate, channels, _stream: stream })
    }
}

/// Tests: the longest the device waited for its sound (ms); past a buffer's length it's heard.
#[cfg(test)]
pub static LONGEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Tests: the longest stretch of complete silence (ms).
#[cfg(test)]
pub static QUIET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Quieter while something short speaks over the music (a message's sound, a direction): the
/// phone asks for it. A computer's sound server does this by itself.
static DUCKED: AtomicBool = AtomicBool::new(false);

#[cfg(any(target_os = "android", test))]
pub fn duck(on: bool) {
    DUCKED.store(on, Ordering::Relaxed);
}

/// How loud the music is meant to be under what speaks over it.
pub fn loud() -> f32 {
    if DUCKED.load(Ordering::Relaxed) { 0.2 } else { 1.0 }
}

fn feed<T: SizedSample + FromSample<f32>>(mut source: MixerSource, channels: u16, rate: u32) -> impl FnMut(&mut [T], &OutputCallbackInfo) + Send + 'static {
    // (From one loudness to the other in 0.15 s; at 1 the samples pass untouched.)
    let (mut now, step) = (1.0f32, 1.0 / (0.15 * rate as f32));
    let mut limiter = louder::Limiter::new(rate, channels as usize);
    let mut frame = vec![0.0f64; channels as usize];
    #[cfg(test)]
    let mut zeros = 0u64;
    move |data, info| {
        let asked = Instant::now();
        let (to, shape) = (loud(), louder::now());
        for out in data.chunks_mut(channels as usize) {
            now += (to - now).clamp(-step, step);
            frame.fill_with(|| source.next().map_or(0.0, |s| (s * now) as f64));
            limiter.run(&mut frame, shape);
            out.iter_mut().zip(&frame).for_each(|(d, x)| *d = T::from_sample(*x as f32));
        }
        #[cfg(test)]
        for d in data.iter() {
            zeros = if *d == T::EQUILIBRIUM { zeros + 1 } else { 0 };
            QUIET.fetch_max(zeros * 1000 / (channels as u64 * rate as u64), Ordering::Relaxed);
        }
        #[cfg(test)]
        LONGEST.fetch_max(asked.elapsed().as_millis() as u64, Ordering::Relaxed);
        let t = info.timestamp();
        let ahead = t.playback.saturating_duration_since(t.callback).min(Duration::from_secs(2)) + Duration::from_millis(louder::AHEAD_MS);
        let long = Duration::from_secs_f64(data.len() as f64 / (channels as f64 * rate as f64));
        // (Never waits: a reader holding it costs this one note.)
        if let Some(mut f) = FOLLOWED.try_lock() {
            f.note(asked + ahead + long, ahead + long);
        }
    }
}

/// The song followed: its place at the end of what was last mixed, and when that's heard.
struct Followed {
    song: Option<Arc<SourceCtl>>,
    mixed: Option<(u64, Instant)>,
    /// How long after it's mixed sound is heard, evened out (ms).
    delay: f64,
}

static FOLLOWED: Mutex<Followed> = Mutex::new(Followed { song: None, mixed: None, delay: 0.0 });

impl Followed {
    fn note(&mut self, heard: Instant, delay: Duration) {
        let Some(s) = &self.song else { return };
        let d = delay.as_secs_f64() * 1000.0;
        self.delay = if self.mixed.is_none() { d } else { self.delay + (d - self.delay) * 0.05 };
        self.mixed = Some((s.pos_ms(), heard));
    }
    fn heard(&self, now: Instant, speed: f64) -> Option<i64> {
        let (pos, at) = self.mixed?;
        let ahead = at.saturating_duration_since(now).as_secs_f64() - now.saturating_duration_since(at).as_secs_f64();
        Some(pos as i64 - (ahead * 1000.0 * speed) as i64)
    }
}

/// The song playing is this one now (None: none is).
pub fn follow(song: Option<Arc<SourceCtl>>) {
    let mut f = FOLLOWED.lock();
    (f.song, f.mixed) = (song, None);
}

#[cfg(test)]
pub fn followed_ms() -> u64 {
    FOLLOWED.lock().song.as_ref().map_or(0, |s| s.pos_ms())
}

/// Where the song playing is to the ear (ms; below 0 when it hasn't come out yet), and how
/// far behind its position that is. For a song that isn't paused.
pub fn heard() -> Option<(i64, i64)> {
    let f = FOLLOWED.lock();
    let delay = f.delay;
    f.heard(Instant::now(), super::dsp::speed() as f64).map(|h| (h, delay as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_heard_is_behind_whats_mixed() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        let f = Followed { song: None, mixed: Some((10_000, now + ms(200))), delay: 200.0 };
        assert_eq!(f.heard(now, 1.0), Some(9_800));
        assert_eq!(f.heard(now + ms(200), 1.0), Some(10_000));
        assert_eq!(f.heard(now + ms(250), 1.0), Some(10_050));
        assert_eq!(f.heard(now, 0.8), Some(9_840)); // slowed, less of the song fits in there
    }

    #[test]
    fn it_gets_quieter_under_a_voice_and_loud_again() {
        let (c, r) = (NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap());
        let (mix, source) = mixer(c, r);
        mix.add(rodio::buffer::SamplesBuffer::new(c, r, vec![0.5f32; 2 * 48_000]));
        let mut feed = feed(source, 2, 48_000);
        let at = cpal::StreamInstant::ZERO;
        let info = OutputCallbackInfo::new(cpal::OutputStreamTimestamp { callback: at, playback: at });
        // (0.2 s each: the change takes 0.15.)
        let mut next = || {
            let mut b = vec![0f32; 2 * 9_600];
            feed(&mut b, &info);
            (b[0], b[b.len() - 1])
        };
        // (The first 5 ms are the limiter's look ahead.)
        assert_eq!(next(), (0.0, 0.5));
        duck(true);
        let (first, last) = next();
        assert!(first > 0.499 && (last - 0.1).abs() < 1e-4, "{first} {last}");
        duck(false);
        let (first, last) = next();
        assert!(first < 0.101 && (last - 0.5).abs() < 1e-4, "{first} {last}");
    }
}
