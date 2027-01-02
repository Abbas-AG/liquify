//! Sound effects: bass boost, a 7-band equaliser, stereo width and reverb.
//!
//! They run in PipeWire, not in Liquify: a filter chain (PipeWire's own
//! biquad, mixer and convolver filters) hosted by a `pipewire -c <conf>`
//! child process, exposed as a virtual output named [`SINK`]. Liquify points
//! its audio at it — local files, Spotify's web player (Free) and librespot
//! (Premium) — so every source gets the same effects, and the filter's
//! output goes on to the chosen output device.
//!
//! Slider moves change the running filter's controls (`pw-cli set-param`),
//! without a restart or a gap. Only switching reverb on/off or its room, or
//! the output device, rebuilds the chain (a short gap).

use anyhow::{Result, anyhow};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The virtual output Liquify's audio is sent to while effects are on.
pub const SINK: &str = "liquify_effects";

/// Equaliser band centres (Hz). The first is a low shelf, the last a high
/// shelf, the rest peaking filters.
pub const BANDS: [f32; 7] = [60.0, 150.0, 400.0, 1000.0, 2500.0, 6000.0, 14000.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectsSettings {
    pub enabled: bool,
    /// Preset id (see [`PRESETS`]), or "custom" once a band was moved.
    pub preset: String,
    /// Bass boost, dB (0–12): a low shelf at 90 Hz on top of the equaliser.
    pub bass: f32,
    /// Equaliser gains, dB (−12…12), at [`BANDS`].
    pub eq: [f32; 7],
    /// Stereo width: 0 mono, 1 as recorded, 2 twice as wide.
    pub width: f32,
    /// Reverb room: 0 off, 1 room, 2 hall, 3 arena.
    pub reverb: u8,
    /// Reverb level (0–1).
    pub reverb_mix: f32,
    /// Slowed + reverb: songs Liquify plays itself go slower and lower (speed and pitch
    /// together, as a record played slow), in a reverb of their own.
    pub slow: SlowReverb,
}

/// Slowed + reverb's sound. The defaults are the sweet spot for Iraqi songs the user tuned:
/// 0.865× (about 2.5 semitones down), 30 % wet, a 3 s tail after 38 ms, the reverb kept off
/// the bass (250 Hz) and the hiss (5.2 kHz) so the voice stays in front.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlowReverb {
    pub on: bool,
    /// Playback speed, 0.70–1.00.
    pub speed: f32,
    /// How much reverb, 0–1.
    pub wet: f32,
    /// Seconds for the tail to fall 60 dB, 0.5–6.
    pub decay: f32,
    /// Milliseconds before the reverb starts, 0–100.
    pub predelay: f32,
    /// Below this the reverb is cut (Hz, 20–600).
    pub low_cut: f32,
    /// Above this the reverb is cut (Hz, 1500–12000).
    pub high_cut: f32,
}

impl Default for SlowReverb {
    fn default() -> Self {
        Self { on: false, speed: 0.865, wet: 0.30, decay: 3.0, predelay: 38.0, low_cut: 250.0, high_cut: 5200.0 }
    }
}

impl SlowReverb {
    /// The tuned sound back, on or off as it was.
    pub fn reset(&mut self) {
        *self = Self { on: self.on, ..Self::default() };
    }

    fn sanitized(self) -> Self {
        let d = Self::default();
        let fit = |v: f32, lo: f32, hi: f32, dflt: f32| if v.is_finite() { v.clamp(lo, hi) } else { dflt };
        Self {
            on: self.on,
            speed: fit(self.speed, 0.70, 1.0, d.speed),
            wet: fit(self.wet, 0.0, 1.0, d.wet),
            decay: fit(self.decay, 0.5, 6.0, d.decay),
            predelay: fit(self.predelay, 0.0, 100.0, d.predelay),
            low_cut: fit(self.low_cut, 20.0, 600.0, d.low_cut),
            high_cut: fit(self.high_cut, 1500.0, 12000.0, d.high_cut),
        }
    }
}

impl Default for EffectsSettings {
    fn default() -> Self {
        Self { enabled: false, preset: "flat".into(), bass: 0.0, eq: [0.0; 7], width: 1.0, reverb: 0, reverb_mix: 0.25, slow: SlowReverb::default() }
    }
}

/// (id, label, gains at [`BANDS`]).
pub const PRESETS: [(&str, &str, [f32; 7]); 14] = [
    ("flat", "Flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("bass", "Bass Boost", [6.0, 4.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
    ("deep-bass", "Deep Bass", [9.0, 6.0, 0.0, -1.0, 0.0, 0.0, 0.0]),
    ("treble", "Treble Boost", [0.0, 0.0, 0.0, 0.0, 2.0, 5.0, 7.0]),
    ("vocal", "Vocal", [-2.0, -1.0, 1.0, 3.0, 4.0, 2.0, 0.0]),
    ("rock", "Rock", [4.0, 3.0, -1.0, -1.0, 1.0, 3.0, 4.0]),
    ("pop", "Pop", [-1.0, 1.0, 3.0, 3.0, 1.0, -1.0, -1.0]),
    ("hiphop", "Hip-Hop", [6.0, 4.0, 0.0, -1.0, 1.0, 0.0, 2.0]),
    ("electronic", "Electronic", [5.0, 3.0, 0.0, -2.0, 1.0, 3.0, 5.0]),
    ("jazz", "Jazz", [3.0, 2.0, -1.0, 1.0, -1.0, 2.0, 3.0]),
    ("classical", "Classical", [3.0, 2.0, 0.0, 0.0, 0.0, 2.0, 3.0]),
    ("acoustic", "Acoustic", [3.0, 2.0, 1.0, 1.0, 2.0, 2.0, 2.0]),
    ("late-night", "Late Night", [-3.0, -1.0, 1.0, 2.0, 1.0, -1.0, -3.0]),
    ("loudness", "Loudness", [5.0, 2.0, 0.0, -1.0, 0.0, 2.0, 4.0]),
];

pub fn preset(id: &str) -> Option<[f32; 7]> {
    PRESETS.iter().find(|p| p.0 == id).map(|p| p.2)
}

impl EffectsSettings {
    pub fn sanitized(mut self) -> Self {
        self.bass = self.bass.clamp(0.0, 12.0);
        for g in &mut self.eq {
            *g = if g.is_finite() { g.clamp(-12.0, 12.0) } else { 0.0 };
        }
        self.width = if self.width.is_finite() { self.width.clamp(0.0, 2.0) } else { 1.0 };
        self.reverb = self.reverb.min(3);
        self.reverb_mix = if self.reverb_mix.is_finite() { self.reverb_mix.clamp(0.0, 1.0) } else { 0.25 };
        self.slow = self.slow.sanitized();
        self
    }

    /// The speed songs Liquify decodes itself play at.
    pub fn speed(&self) -> f32 {
        if self.enabled && self.slow.on { self.slow.speed } else { 1.0 }
    }

    /// Gain before the filters, so boosts get headroom instead of clipping:
    /// most of the largest boost anywhere in the chain is taken back.
    pub fn preamp_db(&self) -> f32 {
        let peak = self.eq.iter().copied().fold(0.0f32, f32::max).max(self.bass + self.eq[0].max(0.0) * 0.5);
        -(peak * 0.6)
    }

    /// The controls of the running chain for these settings.
    pub fn params(&self) -> Vec<(String, f32)> {
        let mut p = Vec::new();
        let pre = 10f32.powf(self.preamp_db() / 20.0);
        // Width as mid/side: L' = a·L + b·R, R' = a·R + b·L.
        let (a, b) = ((1.0 + self.width) / 2.0, (1.0 - self.width) / 2.0);
        for ch in ["L", "R"] {
            p.push((format!("pre_{ch}:Mult"), pre));
            p.push((format!("bass_{ch}:Gain"), self.bass));
            for (i, g) in self.eq.iter().enumerate() {
                p.push((format!("eq{i}_{ch}:Gain"), *g));
            }
            p.push((format!("w_{ch}:Gain 1"), a));
            p.push((format!("w_{ch}:Gain 2"), b));
            if self.reverb > 0 {
                // Equal-power-ish: the dry signal dips as the room grows.
                p.push((format!("out_{ch}:Gain 1"), 1.0 - 0.35 * self.reverb_mix));
                p.push((format!("out_{ch}:Gain 2"), self.reverb_mix * 1.6));
            }
        }
        p
    }

    /// What can't change while the chain runs.
    fn structure(&self, output: &str) -> (u8, String) {
        (self.reverb, output.to_string())
    }
}

/// The chain's configuration for `pipewire -c`.
pub fn config(s: &EffectsSettings, output: &str, ir: Option<&std::path::Path>) -> String {
    let mut nodes = String::new();
    let mut links = String::new();
    let q = |v: &str| format!("\"{}\"", v.replace(['"', '\\'], ""));
    for ch in ["L", "R"] {
        nodes += &format!("{{ type = builtin name = pre_{ch} label = linear control = {{ \"Mult\" = 1.0 \"Add\" = 0.0 }} }}\n");
        nodes += &format!("{{ type = builtin name = bass_{ch} label = bq_lowshelf control = {{ \"Freq\" = 90.0 \"Q\" = 0.7 \"Gain\" = 0.0 }} }}\n");
        for (i, f) in BANDS.iter().enumerate() {
            let label = if i == 0 { "bq_lowshelf" } else if i == BANDS.len() - 1 { "bq_highshelf" } else { "bq_peaking" };
            nodes += &format!("{{ type = builtin name = eq{i}_{ch} label = {label} control = {{ \"Freq\" = {f:.1} \"Q\" = 1.0 \"Gain\" = 0.0 }} }}\n");
        }
        nodes += &format!("{{ type = builtin name = w_{ch} label = mixer control = {{ \"Gain 1\" = 1.0 \"Gain 2\" = 0.0 }} }}\n");
        links += &format!("{{ output = \"pre_{ch}:Out\" input = \"bass_{ch}:In\" }}\n{{ output = \"bass_{ch}:Out\" input = \"eq0_{ch}:In\" }}\n");
        for i in 1..BANDS.len() {
            links += &format!("{{ output = \"eq{}_{ch}:Out\" input = \"eq{i}_{ch}:In\" }}\n", i - 1);
        }
    }
    let last = BANDS.len() - 1;
    // Width: each side's mixer takes its own channel and the other one.
    links += &format!("{{ output = \"eq{last}_L:Out\" input = \"w_L:In 1\" }}\n{{ output = \"eq{last}_R:Out\" input = \"w_L:In 2\" }}\n");
    links += &format!("{{ output = \"eq{last}_R:Out\" input = \"w_R:In 1\" }}\n{{ output = \"eq{last}_L:Out\" input = \"w_R:In 2\" }}\n");
    let outputs = match ir {
        Some(path) if s.reverb > 0 => {
            for (n, ch) in ["L", "R"].iter().enumerate() {
                nodes += &format!("{{ type = builtin name = rev_{ch} label = convolver config = {{ filename = {} channel = {n} }} }}\n", q(&path.to_string_lossy()));
                nodes += &format!("{{ type = builtin name = out_{ch} label = mixer control = {{ \"Gain 1\" = 1.0 \"Gain 2\" = 0.0 }} }}\n");
                links += &format!("{{ output = \"w_{ch}:Out\" input = \"rev_{ch}:In\" }}\n{{ output = \"w_{ch}:Out\" input = \"out_{ch}:In 1\" }}\n{{ output = \"rev_{ch}:Out\" input = \"out_{ch}:In 2\" }}\n");
            }
            "[ \"out_L:Out\" \"out_R:Out\" ]"
        }
        _ => "[ \"w_L:Out\" \"w_R:Out\" ]",
    };
    let target = if output.is_empty() { String::new() } else { format!("target.object = {}", q(output)) };
    format!(
        r#"context.properties = {{ log.level = 1 }}
context.spa-libs = {{ audio.convert.* = audioconvert/libspa-audioconvert  support.* = support/libspa-support }}
context.modules = [
  {{ name = libpipewire-module-rt args = {{}} flags = [ ifexists nofail ] }}
  {{ name = libpipewire-module-protocol-native }}
  {{ name = libpipewire-module-client-node }}
  {{ name = libpipewire-module-adapter }}
  {{ name = libpipewire-module-filter-chain
    args = {{
      node.description = "Liquify Effects"
      media.name = "Liquify Effects"
      filter.graph = {{
        nodes = [
{nodes}        ]
        links = [
{links}        ]
        inputs = [ "pre_L:In" "pre_R:In" ]
        outputs = {outputs}
      }}
      audio.channels = 2
      audio.position = [ FL FR ]
      capture.props = {{ node.name = "{SINK}" media.class = Audio/Sink node.virtual = true priority.session = 0 priority.driver = 0 device.icon-name = "audio-speakers" }}
      playback.props = {{ node.name = "{SINK}.output" node.passive = true stream.dont-remix = true {target} }}
    }}
  }}
]
"#
    )
}

/// A synthetic stereo impulse response for a room: decorrelated noise with
/// an exponential decay (RT60 per room), early reflections and a darker
/// tail, as 32-bit float WAV.
pub fn write_impulse(path: &std::path::Path, room: u8) -> Result<()> {
    let (rt60, predelay, damp) = match room {
        1 => (0.45f32, 0.008f32, 0.55f32),
        2 => (1.6, 0.022, 0.72),
        _ => (3.2, 0.04, 0.82),
    };
    let sr = 48000u32;
    let n = ((rt60 * 1.1 + predelay) * sr as f32) as usize;
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0
    };
    let mut data = Vec::with_capacity(n * 8);
    let mut lp = [0.0f32; 2];
    let pre = (predelay * sr as f32) as usize;
    for i in 0..n {
        let t = i as f32 / sr as f32;
        // −60 dB at rt60; a short fade-in after the pre-delay.
        let env = if i < pre { 0.0 } else { (-6.907 * (t - predelay) / rt60).exp() * ((i - pre) as f32 / (0.004 * sr as f32)).min(1.0) };
        // Highs die faster than lows: the low-pass closes over the tail.
        let k = damp + (1.0 - damp) * (1.0 - (t / rt60).min(1.0)) * 0.6;
        for c in 0..2 {
            let x = rand();
            lp[c] = lp[c] * (1.0 - k) + x * k;
            let early = if i == pre + c * 37 || i == pre + 211 + c * 53 || i == pre + 523 + c * 29 { 0.6 } else { 0.0 };
            let v = (lp[c] * env * 0.22) + early * env;
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&(sr * 8).to_le_bytes());
    wav.extend_from_slice(&8u16.to_le_bytes());
    wav.extend_from_slice(&32u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav)?;
    Ok(())
}

/// The node ID of a PipeWire node by name (pw-dump).
fn node_id(name: &str) -> Option<u32> {
    let out = crate::system::sandbox::command("pw-dump").output().ok()?;
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    v.as_array()?.iter().find_map(|o| {
        (o["type"] == "PipeWire:Interface:Node" && o["info"]["props"]["node.name"] == name).then(|| o["id"].as_u64()).flatten().map(|i| i as u32)
    })
}

/// `{ params = [ "a:Gain" 1.0 … ] }`
fn props_pod(params: &[(String, f32)]) -> String {
    let mut s = String::from("{ params = [ ");
    for (k, v) in params {
        s += &format!("\"{k}\" {v:.4} ");
    }
    s + "] }"
}

struct Running {
    child: Child,
    structure: (u8, String),
    node: Option<u32>,
}

#[derive(Clone)]
pub struct Effects {
    running: Arc<Mutex<Option<Running>>>,
    /// Latest controls for the param worker (coalesced: a slider drag sends
    /// many, the worker applies the newest).
    params_tx: mpsc::Sender<(u32, Vec<(String, f32)>)>,
}

impl Default for Effects {
    fn default() -> Self {
        Self::new()
    }
}

impl Effects {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<(u32, Vec<(String, f32)>)>();
        std::thread::Builder::new()
            .name("liquify-effects".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    // Only the newest of a burst matters.
                    while let Ok(newer) = rx.try_recv() {
                        job = newer;
                    }
                    let (node, params) = job;
                    let ok = crate::system::sandbox::command("pw-cli").args(["set-param", &node.to_string(), "Props", &props_pod(&params)]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
                    if !ok {
                        log::warn!("effects: couldn't update the filter's controls");
                    }
                }
            })
            .expect("couldn't start the effects thread");
        Self { running: Arc::new(Mutex::new(None)), params_tx: tx }
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None)))
    }

    /// Bring the chain in line with `s`, sending its output to `output`
    /// ("" = the system default). Returns once the virtual output exists
    /// (or effects are off), and whether the chain was (re)built — streams
    /// that played into the old one were moved to the default device by
    /// PipeWire and must be routed again. Blocking: call off the UI thread.
    pub fn apply(&self, s: &EffectsSettings, output: &str) -> Result<bool> {
        let s = s.clone().sanitized();
        super::louder::chain(&s);
        if !s.enabled {
            self.stop();
            return Ok(false);
        }
        let structure = s.structure(output);
        let restart = match self.running.lock().as_mut() {
            Some(r) => r.structure != structure || !matches!(r.child.try_wait(), Ok(None)),
            None => true,
        };
        if restart {
            self.stop();
            let dir = crate::core::config::cache_dir().join("effects");
            std::fs::create_dir_all(&dir)?;
            let ir = if s.reverb > 0 {
                let p = dir.join(format!("room-{}.wav", s.reverb));
                if !p.exists() {
                    write_impulse(&p, s.reverb)?;
                }
                Some(p)
            } else {
                None
            };
            let conf: PathBuf = dir.join("liquify-effects.conf");
            std::fs::write(&conf, config(&s, output, ir.as_deref()))?;
            let mut cmd = crate::system::sandbox::command("pipewire");
            // Local playback picks its device through PIPEWIRE_NODE in
            // Liquify's own environment; inherited, it would override the
            // chain's target with the chain itself (PipeWire then falls back
            // to the default device).
            cmd.arg("-c").arg(&conf).env_remove("PIPEWIRE_NODE").env_remove("PULSE_SINK").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let child = super::webplayer::spawn_child(cmd).map_err(|e| anyhow!("couldn't start PipeWire's filter for the effects: {e}"))?;
            *self.running.lock() = Some(Running { child, structure, node: None });
            // The virtual output appears within a few hundred ms.
            let t0 = Instant::now();
            let id = loop {
                if let Some(id) = node_id(SINK) {
                    break Some(id);
                }
                if t0.elapsed() > Duration::from_secs(4) || !self.is_running() {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(60));
            };
            let Some(id) = id else {
                self.stop();
                return Err(anyhow!("PipeWire's filter for the effects didn't start"));
            };
            if let Some(r) = self.running.lock().as_mut() {
                r.node = Some(id);
            }
            log::info!("effects on (reverb room {}), filter node {id}", s.reverb);
        }
        let node = self.running.lock().as_ref().and_then(|r| r.node);
        if let Some(node) = node {
            let _ = self.params_tx.send((node, s.params()));
        }
        Ok(restart)
    }

    pub fn stop(&self) {
        if let Some(mut r) = self.running.lock().take() {
            // SAFETY: plain kill(2) of our own child.
            #[cfg(unix)]
            unsafe { libc::kill(r.child.id() as i32, libc::SIGTERM) };
            let _ = r.child.wait();
            log::info!("effects off");
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_sanitizing() {
        assert_eq!(preset("flat"), Some([0.0; 7]));
        assert!(preset("nope").is_none());
        let s = EffectsSettings { bass: 40.0, eq: [f32::NAN, 30.0, -30.0, 0.0, 0.0, 0.0, 0.0], width: 9.0, reverb: 7, reverb_mix: -1.0, ..Default::default() }.sanitized();
        assert_eq!(s.bass, 12.0);
        assert_eq!(s.eq[0], 0.0);
        assert_eq!(s.eq[1], 12.0);
        assert_eq!(s.eq[2], -12.0);
        assert_eq!(s.width, 2.0);
        assert_eq!(s.reverb, 3);
        assert_eq!(s.reverb_mix, 0.0);
    }

    #[test]
    fn headroom_follows_the_largest_boost() {
        let flat = EffectsSettings::default();
        assert_eq!(flat.preamp_db(), 0.0);
        let bass = EffectsSettings { bass: 10.0, ..Default::default() };
        assert!(bass.preamp_db() < -5.0 && bass.preamp_db() > -7.0);
        let cut = EffectsSettings { eq: [-6.0; 7], ..Default::default() };
        assert_eq!(cut.preamp_db(), 0.0);
    }

    #[test]
    fn params_cover_both_channels() {
        let s = EffectsSettings { enabled: true, reverb: 2, width: 1.5, ..Default::default() };
        let p = s.params();
        assert!(p.iter().any(|(k, _)| k == "eq6_R:Gain"));
        let a = p.iter().find(|(k, _)| k == "w_L:Gain 1").unwrap().1;
        let b = p.iter().find(|(k, _)| k == "w_L:Gain 2").unwrap().1;
        assert!((a - 1.25).abs() < 1e-6 && (b + 0.25).abs() < 1e-6);
        assert!(p.iter().any(|(k, _)| k == "out_R:Gain 2"));
        let dry = EffectsSettings { reverb: 0, ..s };
        assert!(!dry.params().iter().any(|(k, _)| k.starts_with("out_")));
    }

    #[test]
    fn config_is_wired_and_quoted() {
        let s = EffectsSettings { enabled: true, reverb: 1, ..Default::default() };
        let c = config(&s, "alsa\"out", Some(std::path::Path::new("/tmp/ir.wav")));
        assert!(c.contains("node.name = \"liquify_effects\""));
        assert!(c.contains("target.object = \"alsaout\""));
        assert!(c.contains("outputs = [ \"out_L:Out\" \"out_R:Out\" ]"));
        assert!(c.contains("{ output = \"eq6_R:Out\" input = \"w_L:In 2\" }"));
        let none = config(&EffectsSettings { reverb: 0, ..s }, "", None);
        assert!(none.contains("outputs = [ \"w_L:Out\" \"w_R:Out\" ]"));
        assert!(!none.contains("target.object"));
    }

    #[test]
    fn impulse_is_a_float_wav() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ir.wav");
        write_impulse(&p, 1).unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(u16::from_le_bytes([b[20], b[21]]), 3);
        assert_eq!(u16::from_le_bytes([b[22], b[23]]), 2);
        assert!(b.len() > 48000);
    }

    #[test]
    fn props_pod_format() {
        assert_eq!(props_pod(&[("a:Gain".into(), 1.5)]), "{ params = [ \"a:Gain\" 1.5000 ] }");
    }
}
