//! Local-file playback engine (offline): Symphonia decoding through rodio.
//!
//! Runs on one dedicated thread because the OS audio stream is not `Send`.
//! The thread blocks on its command channel while paused or stopped (zero
//! wake-ups) and ticks every 200 ms only while audio is playing.
//!
//! * No transcoding: files are decoded straight to PCM. With
//!   `match_sample_rate` the output stream is (re)opened at the file's own
//!   rate so PipeWire doesn't resample.
//! * Gapless: the controller tells the engine which file comes next; ~6 s
//!   before the end it is decoded and appended to the same rodio queue, so
//!   the next track starts on the very next sample. If the next file needs a
//!   different output rate (and rate matching is on) the engine falls back to
//!   a normal stop-and-reopen transition instead.

use parking_lot::Mutex;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::io::BufReader;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalState {
    pub path: Option<PathBuf>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub output_rate: u32,
    pub volume: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LocalEvent {
    /// A file started (after Load or a gapless/normal advance). `gapless` is
    /// true when it followed the previous file without a gap.
    Started { path: PathBuf, duration_ms: u64, gapless: bool },
    Playing(bool),
    /// Periodic drift correction while playing (every ~2 s) and after seeks.
    Position(u64),
    /// The last queued file finished and nothing follows.
    Ended,
    Error(String),
}

enum Cmd {
    Load { path: PathBuf, start_ms: u64, autoplay: bool },
    SetNext(Option<PathBuf>),
    Play,
    Pause,
    Stop,
    Seek(u64),
    Volume(u8),
    Device(String),
    MatchRate(bool),
}

pub type Listener = Arc<dyn Fn(LocalEvent) + Send + Sync>;

#[derive(Clone)]
pub struct LocalAudio {
    tx: Sender<Cmd>,
    #[cfg_attr(not(test), allow(dead_code))]
    state: Arc<Mutex<LocalState>>,
}

fn set_pipewire_target(node: &str) {
    // pipewire-alsa (the ALSA "default" device on PipeWire systems) routes
    // new streams to PIPEWIRE_NODE when set.
    // SAFETY: only this audio thread reads/writes this variable, and
    // libpipewire reads it when a stream opens on this same thread.
    unsafe {
        if node.trim().is_empty() {
            std::env::remove_var("PIPEWIRE_NODE");
        } else {
            std::env::set_var("PIPEWIRE_NODE", node.trim());
        }
    }
}

fn open_sink(rate: Option<u32>) -> Result<MixerDeviceSink, String> {
    let builder = DeviceSinkBuilder::from_default_device().map_err(|e| e.to_string())?;
    let mut sink = match rate.and_then(NonZero::new) {
        Some(r) => builder.with_sample_rate(r).open_sink_or_fallback(),
        None => builder.open_sink_or_fallback(),
    }
    .map_err(|e| e.to_string())?;
    sink.log_on_drop(false);
    Ok(sink)
}

/// A file, or a YouTube Music song still downloading.
trait Media: std::io::Read + std::io::Seek + Send + Sync {}
impl<T: std::io::Read + std::io::Seek + Send + Sync> Media for T {}

struct Opened {
    dec: Decoder<BufReader<Box<dyn Media>>>,
    rate: u32,
    channels: u16,
    duration_ms: u64,
}

fn open_file(path: &Path) -> Result<Opened, String> {
    // A YouTube Music song still downloading plays from what's in, as it comes in (from
    // its start only: it can seek once it's all there).
    let (media, len, seekable): (Box<dyn Media>, u64, bool) = match crate::core::youtube::growing(path) {
        Some((g, len)) => (Box::new(g), len, false),
        None => {
            let file = std::fs::File::open(path).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            (Box::new(file), len, true)
        }
    };
    let mut b = Decoder::builder().with_data(BufReader::new(media)).with_byte_len(len).with_seekable(seekable).with_gapless(true);
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        b = b.with_hint(ext);
    }
    let dec = b.build().map_err(|e| format!("Can't decode {}: {e}", path.file_name().unwrap_or_default().to_string_lossy()))?;
    Ok(Opened {
        rate: dec.sample_rate().get(),
        channels: dec.channels().get(),
        duration_ms: dec.total_duration().map(|d| d.as_millis() as u64).unwrap_or(0),
        dec,
    })
}

/// Perceptual volume curve: cubic approximates loudness better than linear.
pub fn gain(v: u8) -> f32 {
    let x = v.min(100) as f32 / 100.0;
    x * x * x
}

impl LocalAudio {
    pub fn new(listener: Listener, volume: u8, device: String, match_rate: bool) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let state = Arc::new(Mutex::new(LocalState { volume, ..Default::default() }));
        let st = state.clone();
        std::thread::Builder::new()
            .name("liquify-audio".into())
            .spawn(move || Engine::new(listener, st, volume, device, match_rate).run(rx))
            .expect("spawn audio thread");
        Self { tx, state }
    }

    #[cfg(test)]
    pub fn state(&self) -> LocalState {
        self.state.lock().clone()
    }
    pub fn load(&self, path: PathBuf, start_ms: u64, autoplay: bool) {
        let _ = self.tx.send(Cmd::Load { path, start_ms, autoplay });
    }
    /// The file that should follow the current one (for gapless), or None.
    pub fn set_next(&self, path: Option<PathBuf>) {
        let _ = self.tx.send(Cmd::SetNext(path));
    }
    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }
    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }
    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }
    pub fn seek(&self, ms: u64) {
        let _ = self.tx.send(Cmd::Seek(ms));
    }
    pub fn volume(&self, v: u8) {
        let _ = self.tx.send(Cmd::Volume(v.min(100)));
    }
    pub fn device(&self, node: String) {
        let _ = self.tx.send(Cmd::Device(node));
    }
    pub fn match_rate(&self, on: bool) {
        let _ = self.tx.send(Cmd::MatchRate(on));
    }
}

struct Engine {
    listener: Listener,
    state: Arc<Mutex<LocalState>>,
    volume: u8,
    device: String,
    match_rate: bool,
    sink: Option<(MixerDeviceSink, u32)>, // (sink, requested rate or 0)
    player: Option<Player>,
    playing: bool,
    current: Option<PathBuf>,
    /// Next file requested by the controller.
    next: Option<PathBuf>,
    /// Next file already appended to the rodio queue: (path, duration).
    appended: Option<(PathBuf, u64)>,
    last_pos_emit: Instant,
}

impl Engine {
    fn new(listener: Listener, state: Arc<Mutex<LocalState>>, volume: u8, device: String, match_rate: bool) -> Self {
        set_pipewire_target(&device);
        Self {
            listener,
            state,
            volume,
            device,
            match_rate,
            sink: None,
            player: None,
            playing: false,
            current: None,
            next: None,
            appended: None,
            last_pos_emit: Instant::now(),
        }
    }

    fn emit(&self, e: LocalEvent) {
        (self.listener)(e)
    }

    fn ensure_sink(&mut self, rate: u32) -> Result<u32, String> {
        let want = if self.match_rate { rate } else { 0 };
        if self.sink.as_ref().is_none_or(|(_, r)| *r != want) {
            self.sink = None; // close before reopening on the same device
            let s = open_sink((want != 0).then_some(want)).or_else(|e| {
                log::warn!("could not open output at {want} Hz ({e}); using device default");
                open_sink(None)
            })?;
            self.sink = Some((s, want));
        }
        Ok(self.sink.as_ref().unwrap().0.config().sample_rate().get())
    }

    fn start(&mut self, path: PathBuf, start_ms: u64, autoplay: bool) {
        self.start_as(path, start_ms, autoplay, true)
    }

    /// `announce`: a new song (Started); false when the same one is opened again (another
    /// output device, a seek that needed the whole file).
    fn start_as(&mut self, path: PathBuf, start_ms: u64, autoplay: bool, announce: bool) {
        if let Some(p) = self.player.take() {
            p.stop();
        }
        self.appended = None;
        let res = (|| -> Result<(), String> {
            let o = open_file(&path)?;
            let out_rate = self.ensure_sink(o.rate)?;
            let p = Player::connect_new(self.sink.as_ref().unwrap().0.mixer());
            p.pause();
            p.set_volume(gain(self.volume));
            p.append(super::dsp::FxSource::new(o.dec));
            if start_ms > 0 {
                let _ = p.try_seek(Duration::from_millis(start_ms));
            }
            if autoplay {
                p.play();
            }
            self.player = Some(p);
            self.playing = autoplay;
            self.current = Some(path.clone());
            *self.state.lock() = LocalState {
                path: Some(path.clone()),
                playing: autoplay,
                position_ms: start_ms,
                duration_ms: o.duration_ms,
                sample_rate: o.rate,
                channels: o.channels,
                output_rate: out_rate,
                volume: self.volume,
            };
            if announce {
                self.emit(LocalEvent::Started { path: path.clone(), duration_ms: o.duration_ms, gapless: false });
            }
            self.emit(LocalEvent::Position(start_ms));
            self.emit(LocalEvent::Playing(autoplay));
            Ok(())
        })();
        if let Err(e) = res {
            self.playing = false;
            self.current = None;
            self.state.lock().playing = false;
            self.emit(LocalEvent::Error(e));
            self.emit(LocalEvent::Playing(false));
        }
    }

    /// Append the next file to the running queue when close to the end.
    fn maybe_append_next(&mut self) {
        let (Some(p), Some(next)) = (&self.player, &self.next) else { return };
        if self.appended.is_some() || p.len() != 1 {
            return;
        }
        let (pos, dur) = {
            let s = self.state.lock();
            (s.position_ms, s.duration_ms)
        };
        if dur == 0 || pos + 6000 < dur {
            return;
        }
        match open_file(next) {
            Ok(o) => {
                let out_rate = self.state.lock().output_rate;
                if self.match_rate && o.rate != out_rate {
                    // Different rate: let this track end and reopen normally.
                    log::debug!("gapless skipped: {} Hz -> {} Hz", out_rate, o.rate);
                    self.appended = Some((PathBuf::new(), 0)); // sentinel: don't retry
                    return;
                }
                p.append(super::dsp::FxSource::new(o.dec));
                self.appended = Some((next.clone(), o.duration_ms));
            }
            Err(e) => {
                log::warn!("{e}");
                self.appended = Some((PathBuf::new(), 0));
            }
        }
    }

    fn tick(&mut self) {
        let Some(p) = &self.player else { return };
        let pos = p.get_pos().as_millis() as u64;
        let count = p.len();
        self.state.lock().position_ms = pos;
        // Gapless hand-over: len() drops back to 1 once the first source is
        // dropped, i.e. the appended file is now the one playing.
        if let Some((path, dur)) = self.appended.clone()
            && !path.as_os_str().is_empty()
            && count == 1
        {
            self.current = Some(path.clone());
            self.appended = None;
            self.next = None;
            {
                let mut s = self.state.lock();
                s.path = Some(path.clone());
                s.duration_ms = dur;
                s.position_ms = pos;
            }
            self.emit(LocalEvent::Started { path, duration_ms: dur, gapless: true });
            self.emit(LocalEvent::Position(pos));
            self.last_pos_emit = Instant::now();
            return;
        }
        if self.playing && p.empty() {
            self.playing = false;
            self.player = None;
            self.appended = None;
            self.state.lock().playing = false;
            self.emit(LocalEvent::Playing(false));
            self.emit(LocalEvent::Ended);
            return;
        }
        if self.playing && self.last_pos_emit.elapsed() >= Duration::from_secs(2) {
            self.last_pos_emit = Instant::now();
            self.emit(LocalEvent::Position(pos));
        }
        self.maybe_append_next();
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            // Block indefinitely when nothing is playing: no idle wake-ups.
            let cmd = if self.playing {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            };
            match cmd {
                Some(Cmd::Load { path, start_ms, autoplay }) => self.start(path, start_ms, autoplay),
                Some(Cmd::SetNext(n)) => {
                    if self.next != n {
                        self.next = n;
                        // A different next file than the appended one: the
                        // appended source can't be removed from rodio's queue,
                        // so only reset the "don't retry" sentinel.
                        if self.appended.as_ref().is_some_and(|(p, _)| p.as_os_str().is_empty()) {
                            self.appended = None;
                        }
                    }
                }
                Some(Cmd::Play) => {
                    if let Some(p) = &self.player {
                        p.play();
                        self.playing = true;
                        self.state.lock().playing = true;
                        self.emit(LocalEvent::Playing(true));
                    } else if let Some(path) = self.current.clone() {
                        let pos = self.state.lock().position_ms;
                        self.start(path, pos, true);
                    }
                }
                Some(Cmd::Pause) => {
                    if let Some(p) = &self.player {
                        p.pause();
                    }
                    self.playing = false;
                    self.state.lock().playing = false;
                    self.emit(LocalEvent::Playing(false));
                }
                Some(Cmd::Stop) => {
                    if let Some(p) = self.player.take() {
                        p.stop();
                    }
                    self.playing = false;
                    self.current = None;
                    self.next = None;
                    self.appended = None;
                    // Release the device so other apps get it cleanly.
                    self.sink = None;
                    let v = self.volume;
                    *self.state.lock() = LocalState { volume: v, ..Default::default() };
                    self.emit(LocalEvent::Playing(false));
                }
                Some(Cmd::Seek(ms)) => {
                    if let Some(p) = &self.player {
                        // A song that started while downloading: opened again from its
                        // whole file, there (if it's in by now).
                        if p.try_seek(Duration::from_millis(ms)).is_err()
                            && let Some(path) = self.current.clone()
                            && crate::core::youtube::is_audio_file(&path)
                            && crate::core::youtube::growing(&path).is_none()
                            && path.exists()
                        {
                            let playing = self.playing;
                            self.start_as(path, ms, playing, false);
                        }
                        self.state.lock().position_ms = ms;
                        self.emit(LocalEvent::Position(ms));
                    }
                }
                Some(Cmd::Volume(v)) => {
                    self.volume = v;
                    if let Some(p) = &self.player {
                        p.set_volume(gain(v));
                    }
                    self.state.lock().volume = v;
                }
                Some(Cmd::MatchRate(on)) => self.match_rate = on,
                Some(Cmd::Device(node)) => {
                    self.device = node;
                    set_pipewire_target(&self.device);
                    // Reopen on the new device, resuming where we were.
                    let pos = self.player.as_ref().map(|p| p.get_pos().as_millis() as u64).unwrap_or(0);
                    let was_playing = self.playing;
                    if let Some(p) = self.player.take() {
                        p.stop();
                    }
                    self.sink = None;
                    if let Some(path) = self.current.clone() {
                        self.start_as(path, pos, was_playing, false);
                    }
                }
                None => {}
            }
            self.tick();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_curve() {
        assert_eq!(gain(0), 0.0);
        assert_eq!(gain(100), 1.0);
        assert!((gain(50) - 0.125).abs() < 1e-6);
        assert_eq!(gain(200), 1.0);
    }

    /// `LIQUIFY_TEST_M4A=<file> cargo test -- --ignored streamed_m4a`: what a file read as
    /// a stream (not seekable) reports.
    #[test]
    #[ignore]
    fn streamed_m4a_reports_its_length() {
        let p = std::env::var("LIQUIFY_TEST_M4A").expect("LIQUIFY_TEST_M4A");
        let f = std::fs::File::open(&p).unwrap();
        let len = f.metadata().unwrap().len();
        let media: Box<dyn Media> = Box::new(f);
        let dec = Decoder::builder().with_data(BufReader::new(media)).with_byte_len(len).with_seekable(false).with_hint("m4a").build().unwrap();
        println!("streamed: {:?} at {} Hz", dec.total_duration(), dec.sample_rate());
    }

    #[test]
    fn open_file_reports_format() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.wav");
        write_wav(&p, 48000, 1.0);
        let o = open_file(&p).unwrap();
        assert_eq!(o.rate, 48000);
        assert_eq!(o.channels, 2);
        assert!((o.duration_ms as i64 - 1000).abs() <= 5, "{}", o.duration_ms);
        assert!(open_file(&dir.path().join("missing.flac")).is_err());
    }

    /// 16-bit stereo sine WAV.
    pub fn write_wav(path: &Path, rate: u32, secs: f32) {
        let n = (rate as f32 * secs) as u32;
        let mut data = Vec::with_capacity(n as usize * 4);
        for i in 0..n {
            let s = ((i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16;
            data.extend_from_slice(&s.to_le_bytes());
            data.extend_from_slice(&s.to_le_bytes());
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"RIFF");
        f.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&rate.to_le_bytes());
        f.extend_from_slice(&(rate * 4).to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        std::fs::write(path, f).unwrap();
    }
}

/// Real-audio test through a silent PipeWire sink:
/// `LIQUIFY_TEST_SINK=<null sink name> cargo test -- --ignored gapless`
#[cfg(test)]
mod live {
    use super::*;
    use std::sync::mpsc;

    #[test]
    #[ignore]
    fn gapless_handover_then_end() {
        let sink = std::env::var("LIQUIFY_TEST_SINK").expect("set LIQUIFY_TEST_SINK");
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.wav");
        let b = dir.path().join("b.wav");
        tests::write_wav(&a, 48000, 1.5);
        tests::write_wav(&b, 48000, 1.0);
        let (tx, rx) = mpsc::channel();
        let audio = LocalAudio::new(Arc::new(move |e| drop(tx.send((Instant::now(), e)))), 30, sink, true);
        let t0 = Instant::now();
        audio.load(a.clone(), 0, true);
        audio.set_next(Some(b.clone()));
        let mut started = vec![];
        let mut ended = None;
        while let Ok((at, e)) = rx.recv_timeout(Duration::from_secs(6)) {
            match e {
                LocalEvent::Started { path, gapless, .. } => started.push((at - t0, path, gapless)),
                LocalEvent::Ended => {
                    ended = Some(at - t0);
                    break;
                }
                LocalEvent::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        assert_eq!(started.len(), 2, "{started:?}");
        assert_eq!(started[0].1, a);
        assert_eq!(started[1].1, b);
        assert!(started[1].2, "second file must follow gaplessly");
        let handover = started[1].0;
        assert!(handover >= Duration::from_millis(1300) && handover <= Duration::from_millis(2000), "handover at {handover:?}");
        let end = ended.expect("ended");
        assert!(end >= Duration::from_millis(2300) && end <= Duration::from_millis(3300), "ended at {end:?}");
        let st = audio.state();
        assert_eq!(st.output_rate, 48000, "output opened at the file's rate");
        audio.stop();
    }
}
