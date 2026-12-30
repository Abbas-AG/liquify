//! Artwork pipeline: fetch → disk cache → decode + downscale.
//!
//! * Only downscaled pixels are produced (a 176 px card thumbnail is
//!   124 KB); the original JPEG lives in the disk cache. The UI keeps the
//!   one in-memory copy (its bounded image cache), so pixels aren't held
//!   twice.
//! * Decoding runs on the blocking pool behind a small semaphore so a fast
//!   scroll can't spawn dozens of decoders at once.
//! * [`backdrop`] turns a cover into the small, heavily blurred image and
//!   palette that drive the window's lighting. The GPU scales it up, so a
//!   full-window "blur" costs one 256×256 texture instead of a per-frame blur.
//!   [`grain_tile`] is the faint grain laid over it to dither its gradients.

use super::model::Art;
use anyhow::{Result, anyhow};
use image::{DynamicImage, RgbaImage, imageops::FilterType};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Decoded, downscaled RGBA pixels.
#[derive(Clone)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

impl Pixels {
    fn from_image(img: RgbaImage) -> Self {
        let (width, height) = img.dimensions();
        Self { width, height, rgba: Arc::new(img.into_raw()) }
    }
}

/// Colours derived from a cover for the dynamic background.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Vibrant accent (buttons, progress).
    pub accent: [u8; 3],
    /// Deep base colour for the window background.
    pub base: [u8; 3],
}

impl Default for Palette {
    fn default() -> Self {
        Self { accent: [120, 140, 255], base: [22, 24, 38] }
    }
}

const DISK_BUDGET: u64 = 200 * 1024 * 1024;

pub struct ArtCache {
    http: reqwest::Client,
    dir: PathBuf,
    decode: Semaphore,
    net: Semaphore,
    /// The last small covers made from files, by what the picture is: an album's songs all
    /// carry the same one, and each decoded it again.
    made: parking_lot::Mutex<VecDeque<((u64, u32), Pixels)>>,
}

/// Those kept (at most 64 KB each).
const MADE: usize = 24;

/// A picture that failed may come later: not a file's without one, nor one its server hasn't.
/// (A song without a cover had its file read every 5 s for as long as it played.)
pub fn may_come(art: &Art, e: &anyhow::Error) -> bool {
    matches!(art, Art::Url(_)) && !e.downcast_ref::<reqwest::Error>().and_then(|e| e.status()).is_some_and(|s| s.is_client_error())
}

impl ArtCache {
    pub fn new(http: reqwest::Client, dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        Self {
            http,
            dir,
            decode: Semaphore::new(2),
            net: Semaphore::new(6),
            made: Default::default(),
        }
    }

    fn disk_path(&self, url: &str) -> PathBuf {
        let h = Sha256::digest(url.as_bytes());
        self.dir.join(h.iter().take(16).map(|b| format!("{b:02x}")).collect::<String>())
    }

    /// Whether `art` needs no network: it's in a file, or was downloaded before.
    pub fn here(&self, art: &Art) -> bool {
        match art {
            Art::Url(u) => self.disk_path(u).exists(),
            _ => true,
        }
    }

    /// Disk-cache file of a remote cover, if it has been downloaded.
    #[cfg(not(target_os = "android"))]
    pub fn disk_file(&self, art: &Art) -> Option<PathBuf> {
        match art {
            Art::Url(u) => Some(self.disk_path(u)).filter(|p| p.exists()),
            _ => None,
        }
    }

    /// Another rendition of `art` that's on disk already (the row's small one): shown while the
    /// sharp one comes.
    pub fn at_hand(&self, art: &Art) -> Option<Art> {
        let Art::Url(u) = art else { return None };
        super::model::other_sizes(u).into_iter().find(|u| self.disk_path(u).exists()).map(Art::Url)
    }

    /// Fetches a medium rendition of each of `arts` that has none here: a song a few quick
    /// skips away has a picture the moment it's in sight.
    pub async fn keep_at_hand(&self, arts: Vec<Art>) {
        for art in arts {
            let Art::Url(u) = &art else { continue };
            if self.disk_path(u).exists() || self.at_hand(&art).is_some() {
                continue;
            }
            // (The sharpest's next size down: 300 px, or 360 from YouTube Music.)
            if let Some(medium) = super::model::other_sizes(&super::model::sharper_url(u, 500)).into_iter().next() {
                let _ = self.bytes(&Art::Url(medium)).await;
            }
        }
    }

    /// Original encoded bytes of an artwork source.
    pub async fn bytes(&self, art: &Art) -> Result<Vec<u8>> {
        match art {
            Art::None => Err(anyhow!("no artwork")),
            Art::File(p) => {
                let p = PathBuf::from(p);
                tokio::task::spawn_blocking(move || super::library::artwork_for_path(&p)).await?.ok_or_else(|| anyhow!("file has no artwork"))
            }
            Art::Url(u) => {
                // https only (plus loopback, used by local test servers).
                if !u.starts_with("https://") && !u.starts_with("http://127.0.0.1:") {
                    return Err(anyhow!("refusing non-https artwork URL"));
                }
                let path = self.disk_path(u);
                if let Ok(b) = tokio::fs::read(&path).await {
                    return Ok(b);
                }
                let _permit = self.net.acquire().await?;
                let resp = super::net::send(self.http.get(u).timeout(Duration::from_secs(15))).await?.error_for_status()?;
                let b = resp.bytes().await?.to_vec();
                super::net::heard();
                if b.len() < 8 * 1024 * 1024 {
                    let tmp = path.with_extension("part");
                    if tokio::fs::write(&tmp, &b).await.is_ok() {
                        let _ = tokio::fs::rename(&tmp, &path).await;
                    }
                }
                Ok(b)
            }
        }
    }

    /// The picture in `bytes`. What isn't one (a hotel Wi-Fi's sign-in page, half a file) goes
    /// from the disk cache, so the cover is fetched again next time.
    fn decoder(&self, art: &Art, bytes: Vec<u8>) -> impl FnOnce() -> Result<DynamicImage> + use<> {
        let kept = if let Art::Url(u) = art { Some(self.disk_path(u)) } else { None };
        move || {
            image::load_from_memory(&bytes).map(without_bars).map_err(|e| {
                if let Some(p) = kept {
                    let _ = std::fs::remove_file(p);
                }
                e.into()
            })
        }
    }

    /// The cover for a square of `size` px (physical): its short side is no larger than that.
    pub async fn load(&self, art: &Art, size: u32) -> Result<Pixels> {
        let bytes = self.bytes(art).await?;
        let key = (matches!(art, Art::File(_)) && size <= 128).then(|| {
            let mut h = std::hash::DefaultHasher::new();
            bytes.hash(&mut h);
            (h.finish(), size)
        });
        let decode = self.decoder(art, bytes);
        let _permit = self.decode.acquire().await?;
        if let Some((_, p)) = key.and_then(|k| self.made.lock().iter().find(|(m, _)| *m == k).cloned()) {
            return Ok(p);
        }
        let p = tokio::task::spawn_blocking(move || -> Result<Pixels> {
            let img = decode()?;
            Ok(Pixels::from_image(downscale(img, size)))
        })
        .await??;
        if let Some(k) = key {
            let mut made = self.made.lock();
            made.push_back((k, p.clone()));
            if made.len() > MADE {
                made.pop_front();
            }
        }
        Ok(p)
    }

    /// A cover for Now Playing, from one decode: at most `size` px, a copy of at most `small`,
    /// and the blurred backdrop with its palette.
    pub async fn now_playing(&self, art: &Art, size: u32, small: u32) -> Result<(Pixels, Pixels, Pixels, Palette)> {
        let decode = self.decoder(art, self.bytes(art).await?);
        let _permit = self.decode.acquire().await?;
        tokio::task::spawn_blocking(move || {
            let img = decode()?;
            let (wash, palette) = backdrop(&img);
            let cover = Pixels::from_image(downscale(img, size));
            let thumb = shrink(&cover, small);
            Ok((cover, thumb, wash, palette))
        })
        .await?
    }

    /// A page's cover, at most `size` px, with its palette.
    pub async fn header(&self, art: &Art, size: u32) -> Result<(Pixels, Palette)> {
        let decode = self.decoder(art, self.bytes(art).await?);
        let _permit = self.decode.acquire().await?;
        tokio::task::spawn_blocking(move || {
            let img = decode()?;
            let palette = palette(&tiny(&img));
            Ok((Pixels::from_image(downscale(img, size)), palette))
        })
        .await?
    }

    /// Trim the disk cache to its budget, oldest files first. Run at startup.
    pub fn prune_disk(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= DISK_BUDGET {
            return;
        }
        files.sort_by_key(|f| f.0);
        for (_, len, p) in files {
            if total <= DISK_BUDGET * 8 / 10 {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
            }
        }
    }
}

/// A smaller copy of decoded pixels (Lanczos), for a place that draws the
/// same picture much smaller: a GPU shrinking it several times over, without
/// mipmaps, shimmers and looks rough.
pub fn shrink(p: &Pixels, size: u32) -> Pixels {
    if p.width <= size && p.height <= size {
        return p.clone();
    }
    match RgbaImage::from_raw(p.width, p.height, p.rgba.to_vec()) {
        Some(img) => Pixels::from_image(downscale(DynamicImage::ImageRgba8(img), size)),
        None => p.clone(),
    }
}

/// A video's still without the black bars a wide film has above and below: they stayed in the
/// square cut out of its middle.
fn without_bars(img: DynamicImage) -> DynamicImage {
    let DynamicImage::ImageRgb8(p) = &img else { return img };
    let (w, h) = p.dimensions();
    if w * 3 < h * 4 {
        return img;
    }
    let black = |y: &u32| (0..w).step_by(4).all(|x| p.get_pixel(x, *y).0.iter().all(|c| *c < 24));
    let top = (0..h / 4).take_while(black).count() as u32;
    let bottom = (h - h / 4..h).rev().take_while(black).count() as u32;
    // (Bars are as high as each other; a dark picture's own black rarely is.)
    if top.min(bottom) * 25 < h || top.abs_diff(bottom) * 40 > h {
        return img;
    }
    // (Two more lines each: JPEG smears a bar's edge.)
    img.crop_imm(0, top + 2, w, h - top - bottom - 4)
}

fn downscale(img: DynamicImage, size: u32) -> RgbaImage {
    let (w, h) = (img.width(), img.height());
    // Covers fill a square: a video's wide picture had 54 px of height for a row's 96. (A
    // banner's long side stops at three times the square's.)
    let k = (size as f32 / w.min(h).max(1) as f32).min(size as f32 * 3.0 / w.max(h).max(1) as f32);
    if k >= 1.0 {
        return img.into_rgba8();
    }
    let to = |n: u32| ((n as f32 * k).round() as u32).max(1);
    // Lanczos3 keeps covers crisp (bilinear softens text and edges at the 2-10x reductions
    // thumbnails need). It runs once per size, off the UI thread.
    lanczos(&img.into_rgba8(), to(w), to(h))
}

/// `img` made smaller, by Lanczos3 (image's own gives the same picture, but took a phone three
/// times as long: a start spent a second of two cores on it).
fn lanczos(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    // Fewer rows, and the picture laid on its side: done twice, it's smaller both ways and
    // upright. (Whole rows at a time, four together: the compiler does many bytes at once.) A
    // value keeps four more bits than a byte, and goes past its ends, until the end.
    fn fewer_rows<T: Copy + Into<i32>>(px: &[T], w: usize, h: usize, to: usize, bits: u32) -> Vec<i16> {
        let scale = h as f32 / to as f32;
        let sinc = |x: f32| if x == 0.0 { 1.0 } else { x.sin() / x };
        let lanczos3 = |x: f32| if x.abs() < 3.0 { sinc(x * PI) * sinc(x * PI / 3.0) } else { 0.0 };
        let (mut out, mut sums) = (vec![0; to * w * 4], vec![0i32; w * 4]);
        for y in 0..to {
            let mid = (y as f32 + 0.5) * scale;
            let rows = (mid - 3.0 * scale).max(0.0) as usize..((mid + 3.0 * scale).ceil() as usize).min(h);
            let weight = |r: usize| lanczos3((r as f32 + 0.5 - mid) / scale);
            let all: f32 = rows.clone().map(weight).sum();
            // (Past the last one: the last one again, for nothing.)
            let tap = |r: usize| (&px[r.min(rows.end - 1) * w * 4..][..w * 4], if r < rows.end { (weight(r) / all * 16384.0).round() as i32 } else { 0 });
            sums.fill(1 << bits >> 1);
            for r in rows.clone().step_by(4) {
                let ((a, i), (b, j), (c, k), (d, l)) = (tap(r), tap(r + 1), tap(r + 2), tap(r + 3));
                for ((((s, &a), &b), &c), &d) in sums.iter_mut().zip(a).zip(b).zip(c).zip(d) {
                    *s += a.into() * i + b.into() * j + c.into() * k + d.into() * l;
                }
            }
            for (x, s) in sums.as_chunks::<4>().0.iter().enumerate() {
                out[(x * to + y) * 4..][..4].copy_from_slice(&s.map(|v| (v >> bits) as i16));
            }
        }
        out
    }
    use std::f32::consts::PI;
    let (w0, h0) = (img.width() as usize, img.height() as usize);
    let side = fewer_rows(img.as_raw(), w0, h0, h as usize, 10);
    let out = fewer_rows(&side, h as usize, w0, w as usize, 14);
    RgbaImage::from_raw(w, h, out.into_iter().map(|v| ((v + 8) >> 4).clamp(0, 255) as u8).collect()).unwrap_or_default()
}

/// Side of the backdrop image, in pixels.
pub const BACKDROP: u32 = 256;

fn tiny(img: &DynamicImage) -> RgbaImage {
    if img.width() < 192 || img.height() < 192 {
        return img.resize_exact(24, 24, FilterType::Triangle).into_rgba8();
    }
    // (An average first: the filter alone took a phone 20 ms.)
    img.thumbnail_exact(96, 96).resize_exact(24, 24, FilterType::Triangle).into_rgba8()
}

/// The cover as a 256×256 heavily blurred, slightly darkened wash + palette.
///
/// The window stretches it ~5× (it was 128 px and stretched ~10×, which
/// showed bilinear steps). It's worked in floating point: blurred small,
/// brought up to 256 px with a cubic filter (so the GPU's linear stretch
/// adds no visible creases), and dithered once on the way to 8 bits, since
/// rounding a dark, slow gradient to 8 bits at every step leaves rings.
pub fn backdrop(img: &DynamicImage) -> (Pixels, Palette) {
    let small = tiny(img);
    let palette = palette(&small);
    let f = DynamicImage::ImageRgba32F(DynamicImage::ImageRgba8(small).into_rgba32f());
    // σ 6 at 64 px is the old σ 12 at 128 px: the same softness.
    let soft = f.resize_exact(64, 64, FilterType::CatmullRom).blur(6.0);
    let up = soft.resize_exact(BACKDROP, BACKDROP, FilterType::CatmullRom).into_rgba32f();
    let mut out = RgbaImage::new(BACKDROP, BACKDROP);
    let mut rng = 0x2545_f491_u32;
    for (o, p) in out.pixels_mut().zip(up.pixels()) {
        let [r, g, b, _] = p.0.map(|c| c.clamp(0.0, 1.0) * 255.0);
        // Lift saturation a little and darken so white text always reads.
        let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let sat = |c: f32| (l + (c - l) * 1.25).clamp(0.0, 255.0) * 0.62;
        // Triangular dither, ±1 level: no rings once the GPU stretches it.
        let mut dither = || {
            let a = xorshift(&mut rng) as f32 / u32::MAX as f32;
            let b = xorshift(&mut rng) as f32 / u32::MAX as f32;
            a - b
        };
        let q = |c: f32, d: f32| (c + d).round().clamp(0.0, 255.0) as u8;
        o.0 = [q(sat(r), dither()), q(sat(g), dither()), q(sat(b), dither()), 255];
    }
    (Pixels::from_image(out), palette)
}

fn xorshift(s: &mut u32) -> u32 {
    *s ^= *s << 13;
    *s ^= *s >> 17;
    *s ^= *s << 5;
    *s
}

/// A tile of very faint grain, laid over the whole backdrop at 1:1: white
/// and black specks of at most 7/255 opacity, which dither the last 8-bit
/// steps of the dark gradients (light, veil) the GPU blends on top of the
/// image. Tiled, so it's one 128×128 texture for any window size.
pub fn grain_tile() -> Pixels {
    const N: u32 = 128;
    let mut img = RgbaImage::new(N, N);
    let mut s = 0x9e37_79b9_u32;
    for p in img.pixels_mut() {
        let r = xorshift(&mut s);
        let v = if r & 1 == 1 { 255 } else { 0 };
        p.0 = [v, v, v, ((r >> 8) % 8) as u8];
    }
    Pixels::from_image(img)
}

fn hsv(c: [u8; 3]) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|x| x as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, if max == 0.0 { 0.0 } else { d / max }, max)
}

fn from_hsv(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8]
}

/// The palette of a picture that's shown already (RGBA).
pub fn palette_of(rgba: &[u8], width: u32, height: u32) -> Palette {
    palette(&RgbaImage::from_raw(width, height, rgba.to_vec()).map(|i| tiny(&DynamicImage::ImageRgba8(i))).unwrap_or_default())
}

/// Accent = most saturated reasonably bright pixel (normalised to a
/// readable brightness); base = average colour pushed dark.
pub fn palette(img: &RgbaImage) -> Palette {
    let mut best = (0.0f32, [120u8, 140, 255]);
    let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
    for p in img.pixels() {
        let c = [p.0[0], p.0[1], p.0[2]];
        sr += c[0] as u64;
        sg += c[1] as u64;
        sb += c[2] as u64;
        n += 1;
        let (_, s, v) = hsv(c);
        let score = s * (0.35 + v) * if v < 0.18 { 0.2 } else { 1.0 };
        if score > best.0 {
            best = (score, c);
        }
    }
    let n = n.max(1);
    let avg = [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8];
    let (h, s, _) = hsv(best.1);
    // Bright enough to read as text on the dark glass, still clearly tinted.
    let accent = if best.0 < 0.08 { [200, 205, 220] } else { from_hsv(h, s.clamp(0.32, 0.5), 1.0) };
    let (bh, bs, _) = hsv(avg);
    let base = from_hsv(bh, (bs * 0.9).min(0.7), 0.16);
    Palette { accent, base }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    #[test]
    fn hsv_roundtrip() {
        for c in [[255u8, 0, 0], [10, 200, 30], [30, 60, 250], [128, 128, 128]] {
            let (h, s, v) = hsv(c);
            let back = from_hsv(h, s, v);
            for i in 0..3 {
                assert!((back[i] as i32 - c[i] as i32).abs() <= 2, "{c:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn palette_picks_vivid_accent_and_dark_base() {
        let mut img = RgbaImage::from_pixel(8, 8, image::Rgba([40, 40, 40, 255]));
        img.put_pixel(3, 3, image::Rgba([230, 30, 40, 255]));
        let p = palette(&img);
        assert!(p.accent[0] > 240 && p.accent[1] < 140 && p.accent[2] < 140, "{:?}", p.accent);
        assert!(p.base.iter().all(|&c| c < 60), "{:?}", p.base);
        // grey cover → neutral accent
        let grey = RgbaImage::from_pixel(4, 4, image::Rgba([90, 90, 90, 255]));
        assert_eq!(palette(&grey).accent, [200, 205, 220]);
    }

    #[tokio::test]
    async fn covers_ahead_are_kept_in_a_medium_size_once() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let asked = std::sync::Arc::new(parking_lot::Mutex::new(vec![]));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = [0; 1024];
                let n = s.read(&mut b).await.unwrap();
                seen.lock().push(String::from_utf8_lossy(&b[..n]).split(' ').nth(1).unwrap_or("").to_string());
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\njpg").await;
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(reqwest::Client::new(), dir.path().into());
        let small = Art::Url(format!("{at}/image/ab67616d00004851aa"));
        let arts = || vec![small.clone(), Art::File("/m/a.mp3".into()), Art::Url(format!("{at}/other.jpg")), Art::None];
        assert!(cache.at_hand(&small).is_none());
        cache.keep_at_hand(arts()).await;
        cache.keep_at_hand(arts()).await;
        assert_eq!(*asked.lock(), ["/image/ab67616d00001e02aa"]);
        assert_eq!(cache.at_hand(&small.for_px(640)), Some(Art::Url(format!("{at}/image/ab67616d00001e02aa"))));
    }

    #[test]
    fn a_wide_films_bars_are_cut_off_its_still() {
        let still = |w, h, bar| DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb(if y < bar || y >= h - bar { [3, 3, 3] } else { [90, 60, (x % 200) as u8] })));
        assert_eq!(without_bars(still(400, 225, 28)).dimensions(), (400, 225 - 2 * 30));
        // Nothing to cut, only a hair's breadth, a square cover's own black frame
        for (w, h, bar) in [(400, 225, 0), (400, 225, 4), (544, 544, 60)] {
            assert_eq!(without_bars(still(w, h, bar)).dimensions(), (w, h), "{w}x{h} with {bar}");
        }
        // Black above only: a dark sky
        let sky = DynamicImage::ImageRgb8(image::RgbImage::from_fn(400, 225, |_, y| image::Rgb(if y < 40 { [0; 3] } else { [120; 3] })));
        assert_eq!(without_bars(sky).dimensions(), (400, 225));
    }

    /// A cover fills a square: its short side has the pixels. Two steps look like one.
    #[test]
    fn a_cover_is_scaled_for_the_square_it_fills() {
        let img = |w, h| DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, if (x / 9 + y / 7) % 2 == 0 { 230 } else { 20 }])));
        assert_eq!(downscale(img(400, 225), 96).dimensions(), (171, 96));
        assert_eq!(downscale(img(3000, 300), 96).dimensions(), (288, 29));
        assert_eq!(downscale(img(60, 60), 96).dimensions(), (60, 60));
        assert_eq!(downscale(img(640, 640), 96).dimensions(), (96, 96));
        // The same picture as image's own Lanczos3 (`--release --nocapture` shows the time).
        for (big, w, h) in [(img(544, 544), 96, 96), (img(800, 800), 630, 630), (img(853, 479), 171, 96), (img(97, 97), 96, 96)] {
            let big = big.into_rgba8();
            let t = std::time::Instant::now();
            let ours = lanczos(&big, w, h);
            let took = t.elapsed();
            let theirs = image::imageops::resize(&big, w, h, FilterType::Lanczos3);
            println!("{}x{} to {w}x{h}: {took:?}, image's {:?}", big.width(), big.height(), t.elapsed() - took);
            assert_eq!(ours.dimensions(), (w, h));
            assert!(ours.iter().zip(theirs.iter()).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
    }

    #[test]
    fn backdrop_is_small() {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(640, 640, image::Rgba([200, 100, 50, 255])));
        let (px, _) = backdrop(&img);
        assert_eq!((px.width, px.height), (BACKDROP, BACKDROP));
        assert_eq!(px.rgba.len(), (BACKDROP * BACKDROP * 4) as usize);
        // A flat cover gives a flat wash (dither stays within a level).
        let first = &px.rgba[..3];
        assert!(px.rgba.chunks(4).all(|p| p[..3].iter().zip(first).all(|(a, b)| a.abs_diff(*b) <= 2)));
        let g = grain_tile();
        assert!(g.rgba.chunks(4).all(|p| p[3] < 8));
    }

    #[test]
    fn a_cover_that_isnt_there_is_not_asked_for_again() {
        let e = anyhow::anyhow!("file has no artwork");
        assert!(!may_come(&Art::File("/m/x.flac".into()), &e) && !may_come(&Art::None, &e));
        assert!(may_come(&Art::Url("https://i.scdn.co/x".into()), &e), "the network was away");
    }

    #[tokio::test]
    async fn a_cover_that_isnt_a_picture_isnt_kept() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(reqwest::Client::new(), dir.path().into());
        let art = Art::Url("https://example.invalid/cover.jpg".into());
        let kept = cache.disk_path("https://example.invalid/cover.jpg");
        std::fs::write(&kept, "<html>Sign in to the Wi-Fi</html>").unwrap();
        assert!(cache.load(&art, 64).await.is_err());
        assert!(!kept.exists());
    }

    /// One decode gives what each of its parts gave alone (`--nocapture` shows the time saved).
    #[tokio::test]
    async fn covers_made_from_one_decode_are_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(reqwest::Client::new(), dir.path().into());
        let img = RgbaImage::from_fn(1400, 1400, |x, y| image::Rgba([(x / 6) as u8, (y / 6) as u8, ((x * y) >> 9) as u8, 255]));
        DynamicImage::ImageRgba8(img).into_rgb8().save(dir.path().join("cover.jpg")).unwrap();
        for s in ["a.flac", "b.flac"] {
            std::fs::write(dir.path().join(s), b"x").unwrap();
        }
        let art = |s: &str| Art::File(dir.path().join(s).to_string_lossy().into());
        let same = |a: &Pixels, b: &Pixels| (a.width, a.height) == (b.width, b.height) && a.rgba[..] == b.rgba[..];
        let t = std::time::Instant::now();
        let cover = cache.load(&art("a.flac"), 560).await.unwrap();
        let alone = t.elapsed();
        let (c, thumb, wash, palette) = cache.now_playing(&art("a.flac"), 560, 112).await.unwrap();
        assert!(same(&c, &cover) && same(&thumb, &shrink(&cover, 112)) && wash.width == BACKDROP);
        let (h, p) = cache.header(&art("a.flac"), 560).await.unwrap();
        assert!(same(&h, &cover) && p.accent == palette.accent && p.base == palette.base);
        let first = cache.load(&art("a.flac"), 64).await.unwrap();
        let t = std::time::Instant::now();
        let again = cache.load(&art("b.flac"), 64).await.unwrap();
        println!("a decode {alone:?}; the album's next song {:?}", t.elapsed());
        assert!(same(&first, &again) && std::sync::Arc::strong_count(&first.rgba) > 1, "made once");
    }

    #[tokio::test]
    async fn local_art_is_downscaled_and_insecure_urls_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(reqwest::Client::new(), dir.path().into());
        // a local "audio file" whose folder art is a 1000x1000 png
        let song = dir.path().join("a.flac");
        std::fs::write(&song, b"x").unwrap();
        RgbaImage::from_pixel(1000, 1000, image::Rgba([1, 2, 3, 255])).save(dir.path().join("cover.png")).unwrap();
        let px = cache.load(&Art::File(song.to_string_lossy().into()), 160).await.unwrap();
        assert_eq!((px.width, px.height), (160, 160));
        assert_eq!(px.rgba.len(), 160 * 160 * 4);
        assert!(cache.load(&Art::Url("http://insecure.example/x.jpg".into()), 10).await.is_err());
    }
}
