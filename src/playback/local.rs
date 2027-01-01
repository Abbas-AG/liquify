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
//! * Crossfade (when set): the next file starts on a second player that many
//!   seconds before the end, fading in while the song ending fades out, each
//!   inside its own stream, sample by sample (dsp::FxSource).

use super::ahead::Ahead;
use super::level::Leveller;
use parking_lot::Mutex;
use super::opusfile;
use super::output::{self, Output};
use rodio::{Decoder, Player, Source};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The song waits for its next part to download (true), or goes on.
    Waiting(bool),
    /// A YouTube Music song stopped at this position, well before its end: its download was
    /// cut off (the network went away).
    Cut(u64),
    /// There's no sound output, for some seconds now: the song starts once there is one.
    NoOutput,
    Error(String),
}

enum Cmd {
    Load { path: PathBuf, start_ms: u64, autoplay: bool },
    SetNext(Option<PathBuf>),
    Play,
    Pause,
    Stop,
    Hold,
    Seek(u64),
    Volume(u8),
    Device(String),
    MatchRate(bool),
    /// Songs blend into each other over this long (None: one after the other).
    Crossfade(Option<Duration>),
    /// The output reports that it's gone (see [`open_sink`]).
    Lost,
}

pub type Listener = Arc<dyn Fn(LocalEvent) + Send + Sync>;

#[derive(Clone)]
pub struct LocalAudio {
    tx: Sender<Cmd>,
    state: Arc<Mutex<LocalState>>,
}

/// Held while PIPEWIRE_NODE is set and while an output opens (which reads it): the queue's
/// thread and First Notes' ([`super::Player::clip`]) both do.
static OPENING: Mutex<()> = Mutex::new(());

fn set_pipewire_target(node: &str) {
    // pipewire-alsa (the ALSA "default" device on PipeWire systems) routes
    // new streams to PIPEWIRE_NODE when set.
    // SAFETY: only the audio threads read/write this variable (libpipewire reads it when a
    // stream opens on them), one at a time: OPENING.
    let _one = OPENING.lock();
    unsafe {
        if node.trim().is_empty() {
            std::env::remove_var("PIPEWIRE_NODE");
        } else {
            std::env::set_var("PIPEWIRE_NODE", node.trim());
        }
    }
}

/// `lost` hears (once) when the output reports that it's gone.
fn open_sink(rate: Option<u32>, lost: &Sender<Cmd>) -> Result<Output, String> {
    let _one = OPENING.lock();
    let (lost, told) = (lost.clone(), Arc::new(AtomicBool::new(false)));
    let sink = Output::open(rate, move |e: rodio::cpal::Error| {
        use rodio::cpal::ErrorKind;
        // (A late buffer, or a move to another device, plays on by itself.)
        if matches!(e.kind(), ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied) {
            return log::debug!("sound output: {e}");
        }
        // Said once: a dead ALSA stream reports it as fast as it can (measured: 180,000
        // times a second, 142 MB of log in 7 s) until it's closed.
        if !told.swap(true, Ordering::Relaxed) {
            log::warn!("sound output: {e}");
            let _ = lost.send(Cmd::Lost);
        }
    })?;
    // With no real device there yet (PipeWire just started), ALSA's default takes anything
    // and the fallback opens it at its widest (seen: 60 channels at 384 kHz, silent).
    let (channels, rate) = (sink.channels, sink.rate);
    if channels > 8 || !(8_000..=384_000).contains(&rate) || (channels > 2 && rate > 192_000) {
        return Err(format!("no real device yet (offered {channels} channels at {rate} Hz)"));
    }
    Ok(sink)
}

/// A file, or a YouTube Music song still downloading.
trait Media: std::io::Read + std::io::Seek + Send + Sync {}
impl<T: std::io::Read + std::io::Seek + Send + Sync> Media for T {}

/// The decoder of a damaged file can panic (a division by zero, a missing header: found by
/// `broken_files`): the song ends there, and the sound thread lives on.
struct Guard<S> {
    dec: S,
    broken: bool,
}

fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

impl<S: Source> Iterator for Guard<S> {
    type Item = rodio::Sample;
    #[inline]
    fn next(&mut self) -> Option<rodio::Sample> {
        if self.broken {
            return None;
        }
        guarded(|| self.dec.next()).unwrap_or_else(|| {
            self.broken = true;
            None
        })
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.dec.size_hint()
    }
}

impl<S: Source> Source for Guard<S> {
    fn current_span_len(&self) -> Option<usize> {
        if self.broken { Some(0) } else { self.dec.current_span_len() }
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.dec.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.dec.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.dec.total_duration()
    }
    fn try_seek(&mut self, to: Duration) -> Result<(), rodio::source::SeekError> {
        guarded(|| self.dec.try_seek(to)).unwrap_or_else(|| {
            self.broken = true;
            Ok(())
        })
    }
}

/// `o`'s song from `ms` in, decoded ahead of its sound, and where it starts (its file's start
/// when it can't be sought).
fn stream(path: &Path, mut o: Opened, ms: u64) -> (super::dsp::FxSource<Ahead>, u64) {
    let first = crate::core::youtube::begins_at(path);
    let ms = if ms > first && o.dec.try_seek(Duration::from_millis(ms - first)).is_ok() { ms } else { first };
    let song = Ahead::new(o.dec, crate::core::youtube::is_audio_file(path) || crate::core::radio::is_path(path));
    let silent = song.silent();
    (super::dsp::FxSource::new(song).from(ms, silent), ms)
}

struct Opened {
    dec: Guard<Box<dyn Source + Send>>,
    rate: u32,
    channels: u16,
    duration_ms: u64,
}

fn open_file(path: &Path) -> Result<Opened, String> {
    // A YouTube Music song still downloading plays from what's in, as it comes in (it can
    // only jump ahead, and right after it's opened: see `stream`).
    let mut kind = None;
    let (media, len, seekable): (Box<dyn Media>, u64, bool) = match crate::core::youtube::growing(path) {
        Some((g, len)) => (Box::new(g), len, false),
        None if crate::core::radio::is_path(path) => {
            let (station, k) = crate::core::radio::open(path).ok_or("The station isn't on the air anymore")?;
            kind = Some(k);
            (Box::new(station), 0, false)
        }
        None => {
            // (Its download was made or removed meanwhile: the same song's other place.)
            let id = path.file_stem().and_then(|s| s.to_str()).filter(|_| !path.exists() && crate::core::youtube::is_audio_file(path));
            let file = std::fs::File::open(id.map_or_else(|| path.to_path_buf(), crate::core::youtube::audio_path)).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            (Box::new(file), len, true)
        }
    };
    let name = || path.file_name().unwrap_or_default().to_string_lossy();
    let mut media = BufReader::new(media);
    let dec: Box<dyn Source + Send> = if seekable && opusfile::is_opus(&mut media) {
        let o = guarded(|| opusfile::OpusFile::open(media)).ok_or_else(|| format!("Can't decode {}: the file is damaged", name()))?;
        Box::new(o.map_err(|e| format!("Can't decode {}: {e}", name()))?)
    } else {
        Box::new(symphonia(path, media, len, seekable, kind)?)
    };
    Ok(Opened {
        rate: dec.sample_rate().get(),
        channels: dec.channels().get(),
        duration_ms: dec.total_duration().map(|d| d.as_millis() as u64).unwrap_or(0),
        dec: Guard { dec, broken: false },
    })
}

/// Everything but Opus.
fn symphonia(path: &Path, media: BufReader<Box<dyn Media>>, len: u64, seekable: bool, kind: Option<&str>) -> Result<Decoder<BufReader<Box<dyn Media>>>, String> {
    let mut b = Decoder::builder().with_data(media).with_gapless(true);
    // (A station has no end.)
    if kind.is_none() {
        b = b.with_byte_len(len);
    }
    // (After the length, which sets it to true.)
    b = b.with_seekable(seekable);
    if let Some(ext) = kind.or_else(|| path.extension().and_then(|e| e.to_str())) {
        b = b.with_hint(ext);
    }
    let name = || path.file_name().unwrap_or_default().to_string_lossy();
    guarded(|| b.build()).ok_or_else(|| format!("Can't decode {}: the file is damaged", name()))?.map_err(|e| format!("Can't decode {}: {e}", name()))
}

/// The whole song, decoded from its file (to measure it: see level.rs).
pub(crate) fn decoder(path: &Path) -> Result<impl Source, String> {
    open_file(path).map(|o| o.dec)
}

/// Perceptual volume curve: cubic approximates loudness better than linear.
pub fn gain(v: u8) -> f32 {
    let x = v.min(100) as f32 / 100.0;
    x * x * x
}

impl LocalAudio {
    pub fn new(listener: Listener, volume: u8, device: String, match_rate: bool, level: Leveller) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let state = Arc::new(Mutex::new(LocalState { volume, ..Default::default() }));
        let (st, lost) = (state.clone(), tx.clone());
        std::thread::Builder::new()
            .name("liquify-audio".into())
            .spawn(move || Engine::new(listener, st, volume, device, match_rate, lost, level).run(rx))
            .expect("spawn audio thread");
        Self { tx, state }
    }

    pub fn state(&self) -> LocalState {
        self.state.lock().clone()
    }
    /// Tests: where the song is, as it's mixed.
    #[cfg(test)]
    pub fn position(&self) -> u64 {
        output::followed_ms()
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
    /// Silence now, the output kept open: another song is on its way.
    pub fn hold(&self) {
        let _ = self.tx.send(Cmd::Hold);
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
    pub fn crossfade(&self, over: Option<Duration>) {
        let _ = self.tx.send(Cmd::Crossfade(over));
    }
}

struct Engine {
    listener: Listener,
    state: Arc<Mutex<LocalState>>,
    volume: u8,
    device: String,
    match_rate: bool,
    sink: Option<(Output, u32)>, // (sink, requested rate or 0)
    player: Option<Player>,
    /// The song playing's stream: where in the song it is.
    ctl: Option<Arc<super::dsp::SourceCtl>>,
    /// The song appended for gapless, its stream's.
    appended_ctl: Option<Arc<super::dsp::SourceCtl>>,
    /// Crossfade length, if on.
    crossfade: Option<Duration>,
    /// The song before, fading out under the one playing (it ends by itself).
    fading: Option<Player>,
    playing: bool,
    current: Option<PathBuf>,
    /// Next file requested by the controller.
    next: Option<PathBuf>,
    /// Next file already appended to the rodio queue: (path, duration).
    appended: Option<(PathBuf, u64)>,
    last_pos_emit: Instant,
    /// The position last seen moving, and when: one that stands still while playing means
    /// the sound output is gone (PipeWire restarted, a USB headset pulled out).
    moved: (u64, Instant),
    /// The same for the frames the output took: a song that waits for its download stands
    /// still, but its silence is taken.
    taken: (u64, Instant),
    /// The song stands still until its next part is in (told with `Waiting`).
    waiting: bool,
    /// Opening the output again after that, so many times by now.
    revived: u32,
    /// For the output to say it's gone (see [`open_sink`]).
    lost: Sender<Cmd>,
    /// Even loudness, when it's on.
    level: Leveller,
    /// The output went, or was closed, while the song was paused: Play goes on with it.
    put_down: bool,
    /// The song waits for a sound output, and hasn't been announced (`Started`) yet.
    unannounced: bool,
}

/// Playing without moving for this long: the output is opened again.
const STUCK: Duration = Duration::from_secs(3);
/// No output to open: tried again this much later,
const REOPEN: Duration = Duration::from_secs(1);
/// so many times before playback gives up.
const REVIVE_TRIES: u32 = 60;
/// Paused for this long, the output is closed: while it's open it goes on asking for sound
/// (tens of wake-ups a second, and the device can't sleep). Play opens it again.
const REST: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// A song that stopped here was cut off (not just a length that's a little off).
fn cut_short(pos: u64, dur: u64) -> bool {
    dur > 0 && pos + 5000 < dur
}

impl Engine {
    fn new(listener: Listener, state: Arc<Mutex<LocalState>>, volume: u8, device: String, match_rate: bool, lost: Sender<Cmd>, level: Leveller) -> Self {
        set_pipewire_target(&device);
        Self {
            listener,
            state,
            volume,
            device,
            match_rate,
            sink: None,
            player: None,
            ctl: None,
            appended_ctl: None,
            crossfade: None,
            fading: None,
            playing: false,
            current: None,
            next: None,
            appended: None,
            last_pos_emit: Instant::now(),
            moved: (0, Instant::now()),
            taken: (0, Instant::now()),
            waiting: false,
            revived: 0,
            lost,
            level,
            put_down: false,
            unannounced: false,
        }
    }

    /// Where the song is (ms of the song: slowed, it moves slower than the clock).
    fn pos(&self) -> u64 {
        match (&self.player, &self.ctl) {
            (Some(_), Some(c)) => c.pos_ms(),
            _ => 0,
        }
    }

    /// The output is closed; the song that's paused goes on from its place at Play.
    fn put_down(&mut self) {
        let at = self.player.is_some().then(|| self.pos());
        self.leave();
        self.sink = None;
        if let Some(pos) = at {
            self.state.lock().position_ms = pos;
            self.put_down = true;
        }
    }

    fn emit(&self, e: LocalEvent) {
        (self.listener)(e)
    }

    fn ensure_sink(&mut self, rate: u32) -> Result<u32, String> {
        let want = if self.match_rate { rate } else { 0 };
        if self.sink.as_ref().is_none_or(|(_, r)| *r != want) {
            self.sink = None; // close before reopening on the same device
            let s = open_sink((want != 0).then_some(want), &self.lost).or_else(|e| {
                log::warn!("could not open output at {want} Hz ({e}); using device default");
                open_sink(None, &self.lost)
            })?;
            self.sink = Some((s, want));
        }
        Ok(self.sink.as_ref().unwrap().0.rate)
    }

    /// The song playing ends here.
    fn leave(&mut self) {
        if let Some(p) = self.player.take() {
            p.stop();
        }
        if let Some(p) = self.fading.take() {
            p.stop();
        }
        (self.ctl, self.appended_ctl) = (None, None);
        output::follow(None);
        (self.waiting, self.put_down) = (false, false);
        crate::core::youtube::let_go();
    }

    fn start(&mut self, path: PathBuf, start_ms: u64, autoplay: bool) {
        self.unannounced = false;
        self.start_as(path, start_ms, autoplay, true)
    }

    /// `announce`: a new song (Started); false when the same one is opened again (another
    /// output device, a seek that needed the whole file).
    fn start_as(&mut self, path: PathBuf, start_ms: u64, autoplay: bool, announce: bool) {
        self.leave();
        self.appended = None;
        // (A song that waited for an output is still to be announced when it starts.)
        let announce = announce || std::mem::take(&mut self.unannounced);
        let mut no_output = false;
        let res = (|| -> Result<(), String> {
            let o = open_file(&path)?;
            let out_rate = self.ensure_sink(o.rate).inspect_err(|_| no_output = true)?;
            let p = Player::connect_new(self.sink.as_ref().unwrap().0.mixer());
            p.pause();
            p.set_volume(gain(self.volume));
            let (duration_ms, rate, channels) = (o.duration_ms, o.rate, o.channels);
            // (Sought before it joins the output: the player's own seek waits for the output
            // to carry it out, for good when that has died, and no song played after that
            // until Liquify was restarted.)
            let (source, start_ms) = stream(&path, o, start_ms);
            let ctl = source.ctl();
            self.level.attach(&path, &ctl);
            output::follow(Some(ctl.clone()));
            self.ctl = Some(ctl);
            p.append(source);
            if autoplay {
                p.play();
            }
            self.player = Some(p);
            self.playing = autoplay;
            self.moved = (start_ms, Instant::now());
            self.taken = (0, Instant::now());
            self.current = Some(path.clone());
            *self.state.lock() = LocalState {
                path: Some(path.clone()),
                playing: autoplay,
                position_ms: start_ms,
                duration_ms,
                sample_rate: rate,
                channels,
                output_rate: out_rate,
                volume: self.volume,
            };
            if announce {
                self.emit(LocalEvent::Started { path: path.clone(), duration_ms, gapless: false });
            }
            self.emit(LocalEvent::Position(start_ms));
            self.emit(LocalEvent::Playing(autoplay));
            Ok(())
        })();
        // No sound output right now (PipeWire restarting): the song starts once there is one.
        if let Err(e) = &res
            && no_output
            && autoplay
            && self.revived < REVIVE_TRIES
        {
            log::warn!("no sound output: {e}; “{}” starts when there is one", path.file_name().unwrap_or_default().to_string_lossy());
            if self.revived == 2 {
                self.emit(LocalEvent::NoOutput);
            }
            self.unannounced = announce;
            self.playing = true;
            self.moved = (start_ms, Instant::now());
            self.current = Some(path);
            let mut s = self.state.lock();
            (s.playing, s.position_ms) = (true, start_ms);
            return;
        }
        if let Err(e) = res {
            self.revived = 0;
            self.playing = false;
            self.current = None;
            self.state.lock().playing = false;
            self.emit(LocalEvent::Error(if no_output { "There's no working sound output. Connect speakers or headphones, then press play".into() } else { e }));
            self.emit(LocalEvent::Playing(false));
        }
    }

    /// Close to the end: the next file joins the running queue (gapless), or starts fading
    /// in on a player of its own while this one fades out (crossfade).
    fn maybe_append_next(&mut self) {
        let (Some(p), Some(next)) = (&self.player, &self.next) else { return };
        if self.appended.is_some() || p.len() != 1 || self.fading.is_some() {
            return;
        }
        let (pos, dur) = {
            let s = self.state.lock();
            (s.position_ms, s.duration_ms)
        };
        // A crossfade takes at most a third of a short song.
        let blend = self.crossfade.map(|d| (d.as_millis() as u64).min(dur / 3).max(500));
        if dur == 0 || pos + blend.unwrap_or(6000) < dur {
            return;
        }
        let next = next.clone();
        match open_file(&next) {
            Ok(o) => {
                let out_rate = self.state.lock().output_rate;
                if self.match_rate && o.rate != out_rate {
                    // Different rate: let this track end and reopen normally.
                    log::debug!("gapless skipped: {} Hz -> {} Hz", out_rate, o.rate);
                    self.appended = Some((PathBuf::new(), 0)); // sentinel: don't retry
                    return;
                }
                match blend {
                    Some(ms) => self.blend_into(next, o, ms as u32),
                    None => {
                        let duration_ms = o.duration_ms;
                        let (source, _) = stream(&next, o, 0);
                        let ctl = source.ctl();
                        self.level.attach(&next, &ctl);
                        self.appended_ctl = Some(ctl);
                        p.append(source);
                        self.appended = Some((next, duration_ms));
                    }
                }
            }
            Err(e) => {
                log::warn!("{e}");
                self.appended = Some((PathBuf::new(), 0));
            }
        }
    }

    /// The crossfade: `next` starts now on a player of its own, coming in over `ms` while the
    /// song playing goes out over the same time; from here on `next` is the song.
    fn blend_into(&mut self, next: PathBuf, o: Opened, ms: u32) {
        let Some((sink, _)) = &self.sink else { return };
        let incoming = Player::connect_new(sink.mixer());
        incoming.set_volume(gain(self.volume));
        let duration_ms = o.duration_ms;
        let source = stream(&next, o, 0).0.fading_in(ms);
        let ctl = source.ctl();
        self.level.attach(&next, &ctl);
        incoming.append(source);
        if self.playing {
            incoming.play();
        } else {
            incoming.pause();
        }
        if let Some(c) = &self.ctl {
            c.fade_out(ms);
        }
        self.fading = self.player.replace(incoming);
        output::follow(Some(ctl.clone()));
        self.ctl = Some(ctl);
        self.current = Some(next.clone());
        (self.next, self.appended) = (None, None);
        self.moved = (0, Instant::now());
        {
            let mut s = self.state.lock();
            s.path = Some(next.clone());
            s.duration_ms = duration_ms;
            s.position_ms = 0;
        }
        self.emit(LocalEvent::Started { path: next, duration_ms, gapless: true });
        self.emit(LocalEvent::Position(0));
        self.last_pos_emit = Instant::now();
    }

    /// The output stopped taking sound: opened again, and the song goes on where it was. Tried
    /// every few seconds for a minute (PipeWire restarting, a headset plugged back in).
    fn revive(&mut self) {
        let Some(path) = self.current.clone() else { return };
        let pos = self.state.lock().position_ms;
        self.revived += 1;
        log::info!("opening the sound output again ({} of {REVIVE_TRIES})", self.revived);
        self.leave();
        self.sink = None;
        let tries = self.revived;
        self.start_as(path, pos, true, false);
        if self.playing {
            self.revived = tries;
        }
    }

    fn tick(&mut self) {
        if self.fading.as_ref().is_some_and(|f| f.empty()) {
            self.fading = None;
        }
        let Some(p) = &self.player else {
            // (The output didn't open again yet: see `revive`.)
            if self.playing && self.moved.1.elapsed() >= REOPEN {
                self.revive();
            }
            return;
        };
        let pos = self.pos();
        let count = p.len();
        let before = std::mem::replace(&mut self.state.lock().position_ms, pos);
        if self.playing && !p.empty() {
            let taken = self.ctl.as_ref().map_or(0, |c| c.taken());
            if taken != self.taken.0 {
                self.taken = (taken, Instant::now());
            }
            // (One that waits trembles by the few ms its silence comes in.)
            if pos.abs_diff(self.moved.0) > 20 {
                self.moved = (pos, Instant::now());
                self.revived = 0;
                if std::mem::take(&mut self.waiting) {
                    self.emit(LocalEvent::Position(pos));
                    self.emit(LocalEvent::Waiting(false));
                }
            } else if !self.waiting && self.moved.1.elapsed() >= Duration::from_millis(400) && self.taken.1.elapsed() < Duration::from_millis(400) {
                self.waiting = true;
                self.emit(LocalEvent::Position(pos));
                self.emit(LocalEvent::Waiting(true));
            } else if self.moved.1.elapsed() >= STUCK && self.taken.1.elapsed() >= STUCK {
                return self.revive();
            }
        }
        // Gapless hand-over: len() drops back to 1 once the first source is
        // dropped, i.e. the appended file is now the one playing.
        if let Some((path, dur)) = self.appended.clone()
            && !path.as_os_str().is_empty()
            && count == 1
        {
            self.current = Some(path.clone());
            self.appended = None;
            self.next = None;
            self.ctl = self.appended_ctl.take();
            output::follow(self.ctl.clone());
            let pos = self.pos();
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
            let dur = {
                let mut s = self.state.lock();
                s.playing = false;
                s.duration_ms
            };
            let at = pos.max(before);
            if self.current.as_ref().is_some_and(|c| crate::core::youtube::is_audio_file(c)) && cut_short(at, dur) {
                log::warn!("the song stopped at {} s of {} s: its download was cut off", at / 1000, dur / 1000);
                self.emit(LocalEvent::Cut(at));
                return;
            }
            // (Play after the last song plays it again, from its start.)
            self.state.lock().position_ms = 0;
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
            } else if self.sink.is_some() {
                match rx.recv_timeout(REST) {
                    Ok(c) => Some(c),
                    // (A song still downloading can only play from its start: it keeps its place.)
                    Err(RecvTimeoutError::Timeout) => {
                        if self.current.as_ref().is_none_or(|c| !crate::core::youtube::downloading(c)) {
                            self.put_down();
                        }
                        continue;
                    }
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
                        if let Some(p) = &n {
                            self.level.prepare(p);
                        }
                        self.next = n;
                        // (An empty path is the "don't retry" mark: see maybe_append_next.)
                        if self.appended.as_ref().is_some_and(|(p, _)| p.as_os_str().is_empty()) {
                            self.appended = None;
                        } else if self.appended.is_some()
                            && let Some(path) = self.current.clone().filter(|p| !crate::core::youtube::downloading(p))
                        {
                            // The queue changed in the song's last seconds: opened again at
                            // its place, without the song that isn't next anymore (it used to
                            // play all the same, under its file's name).
                            let (pos, playing) = (self.pos(), self.playing);
                            self.start_as(path, pos, playing, false);
                        }
                    }
                }
                Some(Cmd::Play) => {
                    if let Some(f) = &self.fading {
                        f.play();
                    }
                    if let Some(p) = &self.player {
                        p.play();
                        self.playing = true;
                        (self.moved.1, self.taken.1) = (Instant::now(), Instant::now());
                        self.state.lock().playing = true;
                        self.emit(LocalEvent::Playing(true));
                    } else if let Some(path) = self.current.clone() {
                        let pos = self.state.lock().position_ms;
                        let announce = !self.put_down;
                        self.revived = 0;
                        self.start_as(path, pos, true, announce);
                    }
                }
                Some(Cmd::Pause) => {
                    for p in self.player.iter().chain(&self.fading) {
                        p.pause();
                    }
                    self.playing = false;
                    self.state.lock().playing = false;
                    self.emit(LocalEvent::Playing(false));
                }
                Some(Cmd::Stop) => {
                    self.leave();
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
                Some(Cmd::Hold) => {
                    self.leave();
                    self.playing = false;
                    (self.current, self.next, self.appended, self.unannounced) = (None, None, None, false);
                    self.state.lock().playing = false;
                }
                Some(Cmd::Seek(ms)) => {
                    // (Opened again there: see `start_as`. For one still downloading the
                    // controller loads it anew.)
                    if self.put_down {
                        self.state.lock().position_ms = ms;
                        self.emit(LocalEvent::Position(ms));
                    } else if let Some(path) = self.current.clone().filter(|p| self.player.is_some() && !crate::core::youtube::downloading(p)) {
                        let playing = self.playing;
                        self.start_as(path, ms, playing, false);
                    }
                }
                Some(Cmd::Volume(v)) => {
                    self.volume = v;
                    for p in self.player.iter().chain(&self.fading) {
                        p.set_volume(gain(v));
                    }
                    self.state.lock().volume = v;
                }
                Some(Cmd::MatchRate(on)) => self.match_rate = on,
                Some(Cmd::Crossfade(over)) => self.crossfade = over,
                // (One closed meanwhile, or opened again since, has nothing to say.)
                Some(Cmd::Lost) if self.sink.is_some() => {
                    if self.playing && self.player.is_some() {
                        self.revive();
                    } else {
                        self.put_down();
                    }
                }
                Some(Cmd::Lost) => {}
                Some(Cmd::Device(node)) => {
                    self.device = node;
                    set_pipewire_target(&self.device);
                    // Reopen on the new device, resuming where we were.
                    let pos = self.pos();
                    let was_playing = self.playing;
                    if !self.put_down {
                        self.leave();
                        self.sink = None;
                        if let Some(path) = self.current.clone() {
                            self.start_as(path, pos, was_playing, false);
                        }
                    }
                }
                None => {}
            }
            self.tick();
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn a_song_cut_off_is_told_from_one_that_ended() {
        assert!(cut_short(60_000, 200_000));
        assert!(!cut_short(197_000, 200_000) && !cut_short(200_500, 200_000), "ended, its length a little off");
        assert!(!cut_short(10_000, 0), "length unknown");
    }

    #[test]
    fn a_decoder_that_panics_ends_the_song() {
        struct Bad(u32);
        impl Iterator for Bad {
            type Item = f32;
            fn next(&mut self) -> Option<f32> {
                self.0 += 1;
                assert!(self.0 != 4, "damaged (the test's own panic)");
                Some(0.5)
            }
        }
        impl Source for Bad {
            fn current_span_len(&self) -> Option<usize> { None }
            fn channels(&self) -> rodio::ChannelCount { rodio::ChannelCount::new(2).unwrap() }
            fn sample_rate(&self) -> rodio::SampleRate { rodio::SampleRate::new(48_000).unwrap() }
            fn total_duration(&self) -> Option<Duration> { None }
        }
        let mut g = Guard { dec: Bad(0), broken: false };
        assert_eq!(g.by_ref().count(), 3);
        assert_eq!((g.next(), g.current_span_len()), (None, Some(0)));
    }

    /// A song still downloading goes on from its middle with the same sound as its whole file.
    #[tokio::test]
    #[ignore = "network"]
    async fn a_growing_song_jumps_ahead() {
        crate::install_crypto_provider();
        let yt = crate::core::youtube::YouTube::new();
        for id in ["fJ9rUzIMcZQ", "sc.19087066"] {
            let path = yt.audio_file(id).await.unwrap();
            for ms in [5_000, 63_210, 200_000] {
                let heard = |growing: bool| {
                    crate::core::youtube::pretend_growing(&path, growing);
                    let at = Instant::now();
                    let mut o = open_file(&path).unwrap();
                    let from = if o.dec.try_seek(Duration::from_millis(ms)).is_ok() { ms } else { 0 };
                    let sound: Vec<f32> = o.dec.take(96_000).collect();
                    crate::core::youtube::pretend_growing(&path, false);
                    (from, at.elapsed().as_millis(), sound)
                };
                let (whole, growing) = (heard(false), heard(true));
                let off = whole.2.iter().zip(&growing.2).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                println!("{id} from {ms}: whole {} in {} ms, growing {} in {} ms, apart {off}", whole.0, whole.1, growing.0, growing.1);
                assert_eq!((growing.0, growing.2.len()), (ms, 96_000));
                assert!(off < 0.001);
                // Fetched from there on, it's the same place too, to the sample.
                let part = yt.audio_past(id, ms.max(20_000)).await.unwrap();
                let sound = |path: &Path| {
                    let mut o = open_file(path).unwrap();
                    let first = crate::core::youtube::begins_at(path);
                    o.dec.try_seek(Duration::from_millis(ms.max(20_000) - first)).unwrap();
                    (first, o.duration_ms, o.dec.skip(8192).take(96_000).collect::<Vec<f32>>())
                };
                let (a, b) = (sound(&path), sound(&part));
                let apart = |by: usize| a.2.iter().skip(by).zip(&b.2).step_by(7).map(|(x, y)| (x - y).abs()).sum::<f32>();
                let apart_back = |by: usize| b.2.iter().skip(by).zip(&a.2).step_by(7).map(|(x, y)| (x - y).abs()).sum::<f32>();
                let best = (0..6000).step_by(2).map(|by| (apart(by), by as i64 / 2)).chain((0..6000).step_by(2).map(|by| (apart_back(by), -(by as i64) / 2))).min_by(|x, y| x.0.total_cmp(&y.0)).unwrap();
                println!("{id} fetched from {} ms: long {} and {} ms, {} frames off (apart {})", b.0, a.1, b.1, best.1, best.0);
                assert!(best.1.abs() <= 2200 && best.0 < 5.0 && a.1.abs_diff(b.1) < 200);
            }
        }
    }

    /// `LIQUIFY_TEST_SONGS=<folder of songs> cargo test --release -- --ignored --nocapture songs_decode`:
    /// each one decodes to its end, and from its middle (what a cut-off song needs).
    #[test]
    #[ignore]
    fn songs_decode_to_their_end() {
        let dir = std::env::var("LIQUIFY_TEST_SONGS").expect("LIQUIFY_TEST_SONGS");
        let files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x != "json" && x != "part")).collect();
        let (n, next, bad) = (files.len(), std::sync::atomic::AtomicUsize::new(0), Mutex::new(vec![]));
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| while let Some(p) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let long = |d: &mut Guard<Box<dyn Source + Send>>| {
                        let per = d.sample_rate().get() as u64 * d.channels().get() as u64;
                        d.by_ref().count() as u64 * 1000 / per
                    };
                    if let Err(e) = crate::core::library::read_track(p) {
                        bad.lock().push(format!("{name}: not listed: {e:#}"));
                    }
                    let said = match open_file(p) {
                        Err(e) => { bad.lock().push(format!("{name}: {e}")); continue }
                        Ok(mut o) => {
                            let got = long(&mut o.dec);
                            if o.duration_ms == 0 || got.abs_diff(o.duration_ms) > 1500 {
                                bad.lock().push(format!("{name}: {got} ms of {} ms, {} Hz", o.duration_ms, o.rate));
                            }
                            o.duration_ms
                        }
                    };
                    let mut o = open_file(p).unwrap();
                    let mid = said / 2;
                    match o.dec.try_seek(Duration::from_millis(mid)) {
                        Err(e) => bad.lock().push(format!("{name}: seek to {mid}: {e}")),
                        Ok(()) => { let left = long(&mut o.dec); if left.abs_diff(said - mid) > 1500 { bad.lock().push(format!("{name}: {left} ms after {mid} of {said}")); } }
                    }
                });
            }
        });
        let bad = bad.into_inner();
        println!("{n} songs, {} bad\n{}", bad.len(), bad.join("\n"));
        assert!(bad.is_empty());
    }

    /// `LIQUIFY_TEST_BROKEN=<folder of small songs> cargo test --release -- --ignored broken_files`:
    /// each one damaged in a few hundred ways never panics or hangs the tag reader or the decoder.
    #[test]
    #[ignore]
    fn broken_files_are_errors_not_panics() {
        use rand::{Rng, SeedableRng};
        let dir = std::env::var("LIQUIFY_TEST_BROKEN").expect("LIQUIFY_TEST_BROKEN");
        let rounds: u64 = std::env::var("LIQUIFY_TEST_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(300);
        std::panic::set_hook(Box::new(|_| {}));
        let tmp = tempfile::tempdir().unwrap();
        let mut bad = std::collections::BTreeMap::<String, u32>::new();
        for f in std::fs::read_dir(dir).unwrap().flatten() {
            let whole = std::fs::read(f.path()).unwrap();
            let name = f.file_name().to_string_lossy().into_owned();
            for seed in 0..rounds {
                let mut r = rand::rngs::StdRng::seed_from_u64(seed);
                let mut b = whole.clone();
                // (The first part more often: that's where the tags and tables are.)
                for _ in 0..r.random_range(1..12) {
                    let top = if r.random() { b.len().min(2000) } else { b.len() };
                    let at = r.random_range(0..top);
                    b[at] = if r.random_range(0..4) == 0 { 0xff } else { r.random() };
                }
                if r.random_range(0..4) == 0 {
                    b.truncate(r.random_range(0..b.len()));
                }
                let p = tmp.path().join(&name);
                std::fs::write(&p, b).unwrap();
                let t = Instant::now();
                let what = std::panic::catch_unwind(|| crate::core::library::read_track(&p).is_ok());
                if what.is_err() {
                    *bad.entry(format!("{name}: tags panic")).or_default() += 1;
                }
                let what = std::panic::catch_unwind(|| match open_file(&p) {
                    Ok(o) => o.dec.take(48_000 * 60).count(),
                    Err(_) => 0,
                });
                if let Err(e) = what {
                    let m = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                    *bad.entry(format!("{name}: decoder panic: {}", m.chars().take(70).collect::<String>())).or_default() += 1;
                }
                if t.elapsed() > Duration::from_secs(3) {
                    *bad.entry(format!("{name}: {} s at seed {seed}", t.elapsed().as_secs())).or_default() += 1;
                }
            }
        }
        drop(std::panic::take_hook());
        assert!(bad.is_empty(), "{bad:#?}");
    }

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

    #[test]
    fn a_song_still_coming_in_is_not_jumped_around_in() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.wav");
        write_wav(&p, 48000, 1.0);
        let back = |seekable: bool| {
            let media: Box<dyn Media> = Box::new(std::fs::File::open(&p).unwrap());
            let mut d = symphonia(&p, BufReader::new(media), std::fs::metadata(&p).unwrap().len(), seekable, None).unwrap();
            d.by_ref().take(48000).for_each(drop);
            d.try_seek(Duration::ZERO).is_ok()
        };
        assert!(back(true) && !back(false));
    }

    /// 16-bit stereo sine WAV (440 Hz).
    pub fn write_wav(path: &Path, rate: u32, secs: f32) {
        write_tone(path, rate, secs, 440.0)
    }

    /// Two seconds at 1 kHz, `level` of full scale loud.
    pub fn write_level(path: &Path, level: f32) {
        write_sine(path, 48000, 2.0, 1000.0, level * 32767.0)
    }

    pub fn write_tone(path: &Path, rate: u32, secs: f32, hz: f32) {
        write_sine(path, rate, secs, hz, 8000.0)
    }

    fn write_sine(path: &Path, rate: u32, secs: f32, hz: f32, amp: f32) {
        let n = (rate as f32 * secs) as u32;
        let mut data = Vec::with_capacity(n as usize * 4);
        for i in 0..n {
            let s = ((i as f32 / rate as f32 * hz * std::f32::consts::TAU).sin() * amp) as i16;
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
        let audio = LocalAudio::new(Arc::new(move |e| drop(tx.send((Instant::now(), e)))), 30, sink, true, Leveller::new(Arc::new(Mutex::new(crate::core::library::Library::open_in_memory().unwrap())), false));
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

    /// Paused for a while the output is closed; Play, a seek meanwhile and a song that's
    /// over all go on from the right place.
    #[test]
    #[ignore]
    fn a_long_pause_closes_the_output_and_play_goes_on() {
        let sink = std::env::var("LIQUIFY_TEST_SINK").expect("set LIQUIFY_TEST_SINK");
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.wav");
        tests::write_wav(&a, 48000, 6.0);
        let (tx, rx) = mpsc::channel();
        let audio = LocalAudio::new(Arc::new(move |e| drop(tx.send(e))), 30, sink, true, Leveller::new(Arc::new(Mutex::new(crate::core::library::Library::open_in_memory().unwrap())), false));
        let open = || String::from_utf8(std::process::Command::new("pactl").args(["list", "short", "sink-inputs"]).output().unwrap().stdout).unwrap().lines().count();
        let wait = |s: f32| std::thread::sleep(Duration::from_secs_f32(s));
        audio.load(a.clone(), 0, true);
        wait(1.5);
        assert_eq!(open(), 1);
        audio.pause();
        wait(1.0);
        assert_eq!(open(), 1, "a short pause keeps it");
        let at = audio.state().position_ms;
        assert!((800..2000).contains(&at), "{at}");
        wait(2.5);
        assert_eq!(open(), 0, "closed");
        assert!(audio.state().position_ms.abs_diff(at) < 50, "(a buffer more may have gone out as it paused)");
        audio.play();
        wait(1.0);
        let now = audio.state().position_ms;
        assert!(open() == 1 && (at + 500..at + 1300).contains(&now), "{at} -> {now}");
        audio.pause();
        wait(3.0);
        audio.seek(4500);
        wait(0.3);
        assert_eq!(audio.state().position_ms, 4500);
        audio.play();
        wait(0.7);
        let now = audio.state().position_ms;
        assert!((4800..5400).contains(&now), "{now}");
        while !matches!(rx.recv_timeout(Duration::from_secs(4)).expect("it ends"), LocalEvent::Ended) {}
        assert_eq!(audio.state().position_ms, 0);
        wait(2.5);
        assert_eq!(open(), 0, "closed after the last song too");
        audio.stop();
    }

    /// `LIQUIFY_TEST_SINK=<null sink> cargo test -- --ignored crossfade`: a 440 Hz song blends
    /// into an 880 Hz one over 1 s (record the sink to hear both in its last second).
    #[test]
    #[ignore]
    fn crossfade_overlaps_the_songs() {
        let sink = std::env::var("LIQUIFY_TEST_SINK").expect("set LIQUIFY_TEST_SINK");
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
        tests::write_tone(&a, 48000, 3.0, 440.0);
        tests::write_tone(&b, 48000, 3.0, 880.0);
        let (tx, rx) = mpsc::channel();
        let audio = LocalAudio::new(Arc::new(move |e| drop(tx.send((Instant::now(), e)))), 100, sink, true, Leveller::new(Arc::new(Mutex::new(crate::core::library::Library::open_in_memory().unwrap())), false));
        audio.crossfade(Some(Duration::from_secs(1)));
        let t0 = Instant::now();
        audio.load(a.clone(), 0, true);
        audio.set_next(Some(b.clone()));
        let (mut started, mut ended) = (vec![], None);
        while let Ok((at, e)) = rx.recv_timeout(Duration::from_secs(8)) {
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
        assert!(started[1].2 && started[1].1 == b);
        // The second song starts 1 s before the first ends (3 s): at about 2 s.
        let blend = started[1].0;
        assert!(blend >= Duration::from_millis(1800) && blend <= Duration::from_millis(2400), "blend at {blend:?}");
        // and it ends 3 s after that, not 3 s after the first one ended.
        let end = ended.expect("ended");
        assert!(end >= blend + Duration::from_millis(2700) && end <= blend + Duration::from_millis(3600), "ended at {end:?}");
        audio.stop();
    }
}
