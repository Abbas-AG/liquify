//! Rolling Hills' pictures that move with the music, as media players of its day had them:
//! painted here, small, from the sound itself (playback/dsp.rs `scope`), one brightness a
//! dot, coloured by a palette. visualizer.rs' clock asks for a frame only while they show.

use super::slint_ui::Visual as UiVisual;
use super::{Ctx, actions, ts};
use crate::core::config;
use crate::playback::{dsp, output};
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::f32::consts::{PI, TAU};

/// What the arrows go through. The first is the song's cover.
const NAMES: [&str; 7] = ["Album art", "Bars", "Sea mist", "Bonfire", "Scope", "Drift", "Kaleidoscope"];
const BANDS: usize = 32;
const N: usize = 1024;

thread_local! {
    static CANVAS: RefCell<Canvas> = RefCell::new(Canvas::default());
}

/// The picture picked: none (the cover) while the visualizer is off.
pub(crate) fn show(c: &Ctx) {
    let st = config::load_settings();
    let kind = if st.bass_visualizer { st.visual.min(NAMES.len() - 1) } else { 0 };
    if let Some(ui) = c.ui() {
        let v = ui.global::<UiVisual>();
        v.set_kind(kind as i32);
        v.set_name(ts(NAMES[kind]));
        // A picture of the listener's own beside the settings is the full player's wallpaper.
        if let Some(p) = ["jpg", "jpeg", "png"].iter().map(|e| config::config_dir().join(format!("rolling-hills.{e}"))).find(|p| !v.get_has_wallpaper() && p.is_file()) {
            match image::open(&p) {
                Ok(i) => {
                    let i = i.to_rgba8();
                    v.set_wallpaper(slint::Image::from_rgba8(SharedPixelBuffer::clone_from_slice(i.as_raw(), i.width(), i.height())));
                    v.set_has_wallpaper(true);
                }
                Err(e) => log::warn!("{}: {e}", p.display()),
            }
        }
    }
}

/// The arrows. Picking a moving one turns the visualizer on.
pub(crate) fn turn(c: &mut Ctx, by: i32) {
    let Some(ui) = c.ui() else { return };
    let kind = (ui.global::<UiVisual>().get_kind() + by).rem_euclid(NAMES.len() as i32) as usize;
    actions::update_settings(c, |s| {
        s.visual = kind;
        s.bass_visualizer |= kind > 0;
    });
    ui.global::<super::State>().set_s_bass_viz(config::load_settings().bass_visualizer);
    show(c);
    super::visualizer::refresh(c);
}

/// The next frame, `dt` seconds on. `pulse`: the bass (0…1), all there is of a song that
/// plays in Spotify's own page.
pub(crate) fn frame(ui: &super::AppWindow, kind: usize, pulse: f32, dt: f32) {
    let (w, h) = if ui.global::<super::State>().get_np_expanded() { (288, 288) } else { (208, 110) };
    CANVAS.with(|c| {
        let mut c = c.borrow_mut();
        c.hear(pulse, dt);
        c.paint(kind, w, h, dt);
        ui.global::<UiVisual>().set_frame(slint::Image::from_rgba8(c.colours(kind)));
    });
}

struct Canvas {
    w: usize,
    h: usize,
    kind: usize,
    /// How bright each dot is, and the frame before.
    dots: Vec<f32>,
    was: Vec<f32>,
    wave: [f32; N],
    bands: [f32; BANDS],
    caps: [f32; BANDS],
    /// The loudest of late: quiet songs fill the picture too.
    loud: f32,
    top: f32,
    bass: f32,
    /// Where in the sound tapped the ear is (samples).
    at: f64,
    t: f32,
    turn: f32,
}

impl Default for Canvas {
    fn default() -> Self {
        Self { w: 0, h: 0, kind: 0, dots: vec![], was: vec![], wave: [0.0; N], bands: [0.0; BANDS], caps: [0.0; BANDS], loud: 0.05, top: 1.0, bass: 0.0, at: 0.0, t: 0.0, turn: 0.0 }
    }
}

impl Canvas {
    fn hear(&mut self, pulse: f32, dt: f32) {
        self.t += dt;
        let (end, rate) = dsp::scope_end();
        // What's heard now went in a while ago; sound comes in lumps, the picture mustn't.
        let late = output::heard().map_or(0, |(_, d)| d) as f64 / 1000.0 * rate as f64;
        let want = end as f64 - late.min(dsp::SCOPE as f64 / 2.0);
        self.at += dt as f64 * rate as f64;
        if (self.at - want).abs() > rate as f64 * 0.2 { self.at = want } else { self.at += (want - self.at) * 0.05 }
        if !dsp::scope(self.at.max(0.0) as u64, &mut self.wave) {
            // shortcut: a tune made up from the bass, until Spotify's page passes its sound on
            let t = self.t;
            for (i, y) in self.wave.iter_mut().enumerate() {
                let x = i as f32 / N as f32 * TAU;
                *y = pulse * (0.5 * (x * 3.0 + t * 5.0).sin() + 0.3 * (x * 11.0 - t * 7.0).sin() * (t * 1.3).sin() + 0.2 * (x * 37.0 + t * 3.0).sin() * (t * 2.1).cos());
            }
        }
        let peak = self.wave.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        self.loud = peak.max(self.loud * (1.0 - 0.25 * dt)).max(0.02);
        self.wave.iter_mut().for_each(|x| *x /= self.loud);
        self.measure(dt, rate as f32);
    }

    /// The spectrum in bands, low to high, each 0…1: up at once, down slower.
    fn measure(&mut self, dt: f32, rate: f32) {
        let mut re: Vec<f32> = self.wave.iter().enumerate().map(|(i, x)| x * (0.5 - 0.5 * (TAU * i as f32 / N as f32).cos())).collect();
        let mut im = vec![0.0; N];
        fft(&mut re, &mut im);
        let edge = |i: usize| 50.0 * (280.0f32).powf(i as f32 / BANDS as f32) * N as f32 / rate;
        let raw: [f32; BANDS] = std::array::from_fn(|i| {
            let from = (edge(i) as usize).clamp(1, N / 2 - 2);
            let to = (edge(i + 1) as usize).clamp(from + 1, N / 2 - 1);
            let m = (from..to).map(|k| re[k].hypot(im[k])).fold(0.0f32, f32::max);
            // (Music has less the higher it goes: evened out.)
            m * (1.0 + i as f32 * 0.22)
        });
        self.top = raw.iter().copied().fold(self.top * (1.0 - 0.3 * dt), f32::max).max(4.0);
        for i in 0..BANDS {
            let v = (raw[i] / self.top).sqrt();
            self.bands[i] = v.max(self.bands[i] - 1.6 * dt);
            self.caps[i] = self.bands[i].max(self.caps[i] - 0.45 * dt);
        }
        self.bass = self.bands[..6].iter().sum::<f32>() / 6.0;
    }

    fn paint(&mut self, kind: usize, w: usize, h: usize, dt: f32) {
        if (w, h, kind) != (self.w, self.h, self.kind) {
            (self.w, self.h, self.kind) = (w, h, kind);
            self.dots = vec![0.0; w * h];
            self.was = vec![0.0; w * h];
        }
        std::mem::swap(&mut self.dots, &mut self.was);
        let (fw, fh) = (w as f32, h as f32);
        match kind {
            1 => {
                self.dots.fill(0.0);
                let n = (w / 9).min(BANDS);
                let step = w / n;
                for i in 0..n {
                    let b = i * BANDS / n;
                    let (up, cap) = ((self.bands[b] * fh * 0.86) as usize, (self.caps[b] * fh * 0.86) as usize);
                    for x in i * step + 1..(i + 1) * step - 1 {
                        for y in 0..up {
                            self.dots[(h - 1 - y) * w + x] = 0.25 + 0.6 * y as f32 / fh;
                        }
                        for y in cap + 2..(cap + 4).min(h) {
                            self.dots[(h - 1 - y) * w + x] = 1.0;
                        }
                    }
                }
            }
            2 | 3 => {
                // Heat that rises, spreads and cools; the spectrum feeds it: from the ground
                // for a fire, from the middle both ways for the mist.
                let mist = kind == 2;
                let ground = if mist { h / 2 } else { h - 1 };
                let cool = 1.0 - if mist { 230.0 } else { 150.0 } / fh * 0.028;
                for y in 0..h {
                    let from = if mist && y > ground { y - 1 } else { (y + 1).min(h - 1) };
                    for x in 0..w {
                        let sway = ((x as f32 * 0.09 + self.t * 3.0).sin() + (y as f32 * 0.07 - self.t * 4.0).sin()) * 0.9;
                        let sx = (x as f32 + sway).clamp(1.0, fw - 2.0) as usize;
                        let r = from * w;
                        self.dots[y * w + x] = (self.was[r + sx] * 2.0 + self.was[r + sx - 1] + self.was[r + sx + 1]) * 0.25 * cool;
                    }
                }
                for x in 0..w {
                    let at = x as f32 / fw * (BANDS - 1) as f32;
                    let (i, f) = (at as usize, at.fract());
                    let v = self.bands[i] * (1.0 - f) + self.bands[(i + 1).min(BANDS - 1)] * f;
                    let lick = 0.75 + 0.25 * (x as f32 * 0.6 + self.t * 23.0).sin() * (x as f32 * 0.23 - self.t * 17.0).sin();
                    let reach = 1 + (v * fh * if mist { 0.07 } else { 0.14 }) as usize;
                    for d in 0..reach {
                        for y in [ground.saturating_sub(d), if mist { (ground + d).min(h - 1) } else { ground - d.min(ground) }] {
                            let p = &mut self.dots[y * w + x];
                            *p = p.max((v * 1.25 * lick).min(1.0));
                        }
                    }
                }
            }
            4 => {
                self.dots.iter_mut().zip(&self.was).for_each(|(d, w)| *d = w * 0.62);
                // (From where it crosses the middle upward: the line stands still.)
                let from = (1..N / 2).find(|&i| self.wave[i - 1] <= 0.0 && self.wave[i] > 0.0).unwrap_or(0);
                let mut last = None;
                for x in 0..w {
                    let y = fh / 2.0 - self.wave[from + x * (N / 2) / w] * fh * 0.42;
                    self.line(last.unwrap_or((x as f32, y)), (x as f32, y), 1.0);
                    last = Some((x as f32, y));
                }
            }
            _ => self.swirl(kind == 6, dt),
        }
    }

    /// The frame before, turned and grown a little, dimmer, with the sound drawn over it.
    fn swirl(&mut self, mirrored: bool, dt: f32) {
        let (w, h) = (self.w, self.h);
        let (fw, fh) = (w as f32, h as f32);
        let (cx, cy, half) = (fw / 2.0, fh / 2.0, fw.min(fh) / 2.0);
        self.turn += dt * (0.25 + self.bass * 1.1) * (self.t * 0.13).sin().signum();
        let spin = if mirrored { 0.012 } else { 0.028 * (self.t * 0.31).sin() };
        let grow = if mirrored { 0.965 } else { 0.982 } - self.bass * 0.022;
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                let r = (dx * dx + dy * dy).sqrt() / half;
                let a = spin * (1.6 - r) + if mirrored { 0.0 } else { 0.02 * (r * 7.0 - self.t * 1.7).sin() };
                let (s, c) = (a, 1.0 - a * a / 2.0);
                let (sx, sy) = (cx + (dx * c - dy * s) * grow, cy + (dx * s + dy * c) * grow);
                self.dots[y * w + x] = if sx >= 0.0 && sy >= 0.0 && sx < fw - 1.0 && sy < fh - 1.0 {
                    let (i, fx, fy) = (sy as usize * w + sx as usize, sx.fract(), sy.fract());
                    let p = &self.was;
                    ((p[i] * (1.0 - fx) + p[i + 1] * fx) * (1.0 - fy) + (p[i + w] * (1.0 - fx) + p[i + w + 1] * fx) * fy) * if mirrored { 0.95 } else { 0.965 }
                } else {
                    0.0
                };
            }
        }
        if mirrored {
            // Twelve arms, every other one a mirror image, as long as the bands are loud.
            for arm in 0..12 {
                let mut last = None;
                for i in 0..BANDS {
                    let r = half * (0.06 + 0.8 * i as f32 / BANDS as f32);
                    let bend = self.bands[i] * PI / 6.0;
                    let a = self.turn + (arm / 2) as f32 * PI / 3.0 + if arm % 2 == 0 { bend } else { -bend };
                    let p = (cx + r * a.cos(), cy + r * a.sin());
                    self.line(last.unwrap_or(p), p, 0.25 + 0.75 * self.bands[i]);
                    last = Some(p);
                }
            }
        } else {
            let ring = |i: usize| {
                let a = self.turn + i as f32 / 180.0 * TAU;
                // (Its two ends meet.)
                let k = (i as f32 / 180.0 * PI).sin();
                let r = half * (0.30 + 0.22 * self.bass + 0.34 * k * self.wave[i * 4]);
                (cx + r * a.cos() * (fw / fh).min(1.6), cy + r * a.sin())
            };
            let points: Vec<_> = (0..=180).map(ring).collect();
            points.windows(2).for_each(|p| self.line(p[0], p[1], 0.95));
        }
    }

    /// A soft line, two dots thick.
    fn line(&mut self, a: (f32, f32), b: (f32, f32), v: f32) {
        let n = ((b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil() as usize).max(1);
        for i in 0..=n {
            let f = i as f32 / n as f32;
            let (x, y) = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
            if x < 0.0 || y < 0.0 || x >= self.w as f32 - 1.0 || y >= self.h as f32 - 1.0 {
                continue;
            }
            let (at, fx, fy) = (y as usize * self.w + x as usize, x.fract(), y.fract());
            for (d, k) in [(0, (1.0 - fx).max(1.0 - fy)), (1, fx), (self.w, fy)] {
                let p = &mut self.dots[at + d];
                *p = p.max(v * k.min(1.0));
            }
        }
    }

    fn colours(&self, kind: usize) -> SharedPixelBuffer<Rgba8Pixel> {
        let t = self.t;
        let hue = |shift: f32| -> [f32; 3] { std::array::from_fn(|i| 0.5 + 0.5 * (t * 0.35 + shift + i as f32 * TAU / 3.0).cos()) };
        // Black, two colours on the way, and what the brightest are.
        let (a, b, top) = match kind {
            1 => ([0.02, 0.42, 0.10], [0.45, 0.95, 0.15], [0.93, 0.97, 1.0]),
            2 => ([0.02, 0.12, 0.55], [0.15, 0.62, 0.98], [0.92, 1.0, 1.0]),
            3 => ([0.55, 0.05, 0.0], [1.0, 0.50, 0.04], [1.0, 0.97, 0.70]),
            4 => ([0.0, 0.40, 0.12], [0.20, 0.95, 0.35], [0.85, 1.0, 0.85]),
            _ => (hue(0.0).map(|x| x * 0.55), hue(1.4), [1.0, 1.0, 1.0]),
        };
        let mix = |a: [f32; 3], b: [f32; 3], f: f32| -> [f32; 3] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f) };
        let table: [Rgba8Pixel; 256] = std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            let c = if v < 0.35 { mix([0.0; 3], a, v / 0.35) } else if v < 0.75 { mix(a, b, (v - 0.35) / 0.4) } else { mix(b, top, (v - 0.75) / 0.25) };
            let [r, g, b] = c.map(|x| (x * 255.0) as u8);
            Rgba8Pixel { r, g, b, a: 255 }
        });
        let mut out = SharedPixelBuffer::new(self.w as u32, self.h as u32);
        out.make_mut_slice().iter_mut().zip(&self.dots).for_each(|(p, d)| *p = table[(d * 255.0) as u8 as usize]);
        out
    }
}

/// In place, for a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        for k in 0..len / 2 {
            let (s, c) = (-TAU * k as f32 / len as f32).sin_cos();
            for a in (k..n).step_by(len) {
                let b = a + len / 2;
                let (r, i) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                (re[b], im[b]) = (re[a] - r, im[a] - i);
                (re[a], im[a]) = (re[a] + r, im[a] + i);
            }
        }
        len *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(c: &mut Canvas, hz: f32) {
        c.wave = std::array::from_fn(|i| (i as f32 / 48_000.0 * hz * TAU).sin());
        c.measure(0.033, 48_000.0);
    }

    #[test]
    fn a_tone_lights_its_own_bar() {
        for (hz, near) in [(100.0, 3), (1000.0, 17), (8000.0, 28)] {
            let mut c = Canvas::default();
            tone(&mut c, hz);
            let top = (0..BANDS).max_by(|&a, &b| c.bands[a].total_cmp(&c.bands[b])).unwrap();
            assert!(top.abs_diff(near) <= 2, "{hz} Hz lit bar {top}");
        }
    }

    #[test]
    fn every_picture_moves_with_sound_and_goes_dark_without() {
        for kind in 1..NAMES.len() {
            for (w, h) in [(288, 288), (208, 110)] {
                let mut c = Canvas::default();
                let light = |c: &Canvas| c.dots.iter().sum::<f32>() / c.dots.len() as f32;
                for i in 0..60 {
                    tone(&mut c, 200.0 + 60.0 * i as f32);
                    c.t += 0.033;
                    c.paint(kind, w, h, 0.033);
                }
                let lit = light(&c);
                assert!(lit > 0.005, "{} shows nothing ({lit})", NAMES[kind]);
                assert!(c.dots.iter().all(|d| (0.0..=1.0).contains(d)), "{}", NAMES[kind]);
                for _ in 0..240 {
                    c.wave = [0.0; N];
                    c.measure(0.033, 48_000.0);
                    c.paint(kind, w, h, 0.033);
                }
                assert!(light(&c) < lit, "{} stays lit", NAMES[kind]);
                assert_eq!(c.colours(kind).width(), w as u32);
            }
        }
    }
}
