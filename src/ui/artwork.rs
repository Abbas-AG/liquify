//! Covers in lists and cards: which load next, how many are kept, and showing them.

use super::*;

/// Artwork loads at once (as many over the network as from the disk), and the most kept
/// waiting (older ones are dropped: a row scrolled back to asks again).
pub(super) const ART_PARALLEL: usize = 6;

pub(super) const ART_QUEUE_MAX: usize = 400;

/// Small UI-thread LRU of ready `slint::Image`s so the same cover shown in
/// several places (card + now playing + queue) shares one GPU texture.
/// Bounded by the pixels it keeps (each decoded cover stays in memory as
/// long as it's here), and emptied when the window goes to the tray.
#[derive(Default)]
pub(super) struct ImageCache {
    pub(super) map: HashMap<(String, u32), slint::Image>,
    pub(super) order: VecDeque<(String, u32)>,
    pub(super) bytes: usize,
}

impl ImageCache {
    /// ~40 screenfuls of list covers, or 14 now-playing-size ones. (It was
    /// 220 covers of any size: up to ~70 MB of pixels.)
    pub(super) const MAX_BYTES: usize = 18 << 20;

    pub(super) const MAX_ITEMS: usize = 220;

    pub(super) fn size_of(img: &slint::Image) -> usize {
        let s = img.size();
        s.width as usize * s.height as usize * 4
    }

    pub(super) fn get(&mut self, k: &(String, u32)) -> Option<slint::Image> {
        self.map.get(k).cloned()
    }

    pub(super) fn put(&mut self, k: (String, u32), img: slint::Image) {
        self.bytes += Self::size_of(&img);
        match self.map.insert(k.clone(), img) {
            Some(old) => self.bytes -= Self::size_of(&old),
            None => self.order.push_back(k),
        }
        while self.order.len() > Self::MAX_ITEMS || (self.bytes > Self::MAX_BYTES && self.order.len() > 1) {
            if let Some(old) = self.order.pop_front()
                && let Some(img) = self.map.remove(&old)
            {
                self.bytes -= Self::size_of(&img);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// A row's cover, logical px.
pub(crate) const ROW_ART: f32 = if cfg!(target_os = "android") { 48.0 } else { 42.0 };

/// Pixels a list's covers may hold: more than any screen shows, so what's in view stays.
pub(super) const ROW_COVERS: usize = 12 << 20;

pub(super) const CARD_COVERS: usize = 64 << 20;

/// Which of the covers waiting is next: the newest, but one at hand needn't wait for those
/// that come over a slow line (`waiting`: whether each is at hand, `running`: see `Ctx`).
pub(super) fn next_cover(mut waiting: impl DoubleEndedIterator<Item = bool> + ExactSizeIterator, running: [usize; 2]) -> Option<usize> {
    waiting.rposition(|here| running[here as usize] < ART_PARALLEL)
}

/// `idx` holds its cover now: those that give theirs back, when more than `max` do (the ones
/// more than half of that away).
pub(super) fn cover_kept(held: &mut BTreeSet<usize>, idx: usize, max: usize) -> Vec<usize> {
    held.insert(idx);
    if held.len() <= max {
        return vec![];
    }
    let far: Vec<usize> = held.iter().copied().filter(|i| i.abs_diff(idx) > max / 2).collect();
    held.retain(|i| i.abs_diff(idx) <= max / 2);
    far
}

pub fn to_image(p: &Pixels) -> slint::Image {
    slint::Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&p.rgba, p.width, p.height))
}

/// Physical pixel size for a logical size (HiDPI / fractional scaling).
pub(super) fn px(ui: &AppWindow, logical: f32) -> u32 {
    let scale = ui.window().scale_factor();
    crate::core::model::set_display_scale(scale);
    (logical * scale).ceil().clamp(32.0, 1400.0) as u32
}

impl Ctx {
    /// A row's cover as it's shown (the playing song's own list of one: the player's).
    pub(super) fn row_picture(&self, list: &str, idx: usize) -> Option<slint::Image> {
        if list == "np-current" {
            let ui = self.ui()?;
            let s = ui.global::<State>();
            return s.get_np_has_art().then(|| s.get_np_art());
        }
        match self.lists.get(list)? {
            ListData::Rows { model, .. } => model.row_data(idx).filter(|r| r.has_image).map(|r| r.image),
            _ => None,
        }
    }

    pub(super) fn thumb_px(&self, logical: f32) -> u32 {
        self.ui().map(|u| px(&u, logical)).unwrap_or(logical as u32 * 2)
    }

    /// The size a cover drawn at `logical` is decoded at (and kept under).
    pub(super) fn art_px(&self, logical: f32) -> u32 {
        self.thumb_px(logical.max(32.0)).div_ceil(16) * 16
    }

    /// Lazy artwork for a card/row that just became visible.
    /// `logical`: the size it's drawn at, so it's decoded at exactly the
    /// pixels it covers (16 px steps; a larger texture minified without
    /// mipmaps shimmers, a smaller one is soft).
    pub fn request_art(&mut self, list: &str, idx: usize, logical: f32) {
        let key = (list.to_string(), idx);
        if self.art_inflight.contains(&key) {
            return;
        }
        let art = match self.lists.get(list) {
            Some(ListData::Cards { items, .. }) => items.get(idx).map(|c| c.art.clone()),
            Some(ListData::Rows { items, .. }) => items.get(idx).map(|t| t.art.clone()),
            None => None,
        };
        let Some(art) = art.filter(|a| !a.is_none()) else { return };
        let size = self.art_px(logical);
        if matches!(self.lists.get(list), Some(ListData::Cards { .. })) && self.card_px.get(list) != Some(&size) {
            self.card_px.insert(list.to_string(), size);
        }
        if let Some(img) = self.images.get(&(art.key(), size)) {
            self.apply_art(list, idx, img);
            return;
        }
        self.art_inflight.insert(key);
        let here = self.svc.art.here(&art.for_px(size));
        self.art_queue.push((here, list.to_string(), idx, art, size));
        if self.art_queue.len() > ART_QUEUE_MAX {
            for (_, l, i, _, _) in self.art_queue.drain(..self.art_queue.len() - ART_QUEUE_MAX) {
                self.art_inflight.remove(&(l, i));
            }
        }
        self.pump_art();
    }

    /// Start queued artwork loads, newest first (see `next_cover`).
    pub(super) fn pump_art(&mut self) {
        while let Some(at) = next_cover(self.art_queue.iter().map(|q| q.0), self.art_running) {
            let (here, list_s, idx, art, size) = self.art_queue.remove(at);
            // The list was replaced meanwhile: the row shows something else now.
            if self.art_at(&list_s, idx).as_ref() != Some(&art) {
                self.art_inflight.remove(&(list_s, idx));
                continue;
            }
            if let Some(img) = self.images.get(&(art.key(), size)) {
                self.art_inflight.remove(&(list_s.clone(), idx));
                self.apply_art(&list_s, idx, img);
                continue;
            }
            self.art_running[here as usize] += 1;
            let cache = self.svc.art.clone();
            // Fetched at a rendition at least as large as it's drawn.
            let a2 = art.for_px(size);
            self.spawn(async move { cache.load(&a2, size).await }, move |c, res| {
                c.art_running[here as usize] -= 1;
                c.art_inflight.remove(&(list_s.clone(), idx));
                match res {
                    Ok(p) => {
                        let img = to_image(&p);
                        c.images.put((art.key(), size), img.clone());
                        // The list may have been replaced or patched while this
                        // loaded: only paint the row if it still shows this art.
                        if c.art_at(&list_s, idx).as_ref() == Some(&art) {
                            c.apply_art(&list_s, idx, img);
                        }
                    }
                    Err(e) => {
                        log::debug!("artwork: {e}");
                        // (Not one asked for again: that's its server, not the connection.)
                        if !here && e.downcast_ref::<reqwest::Error>().is_some_and(|e| e.is_connect() || e.is_timeout()) {
                            c.art_missed.push((true, list_s, idx, art, size));
                            net::doubt(c);
                        }
                    }
                }
                c.pump_art();
            });
        }
    }

    /// The connection is back: the covers that couldn't come are asked for once more (among
    /// those at hand, so one that fails again is told apart).
    pub(super) fn art_again(&mut self) {
        let missed = std::mem::take(&mut self.art_missed);
        let over = missed.len().saturating_sub(ART_QUEUE_MAX);
        self.art_inflight.extend(missed[over..].iter().map(|m| (m.1.clone(), m.2)));
        self.art_queue.extend(missed.into_iter().skip(over));
        self.pump_art();
    }

    pub(super) fn art_at(&self, list: &str, idx: usize) -> Option<Art> {
        match self.lists.get(list)? {
            ListData::Cards { items, .. } => items.get(idx).map(|c| c.art.clone()),
            ListData::Rows { items, .. } => items.get(idx).map(|t| t.art.clone()),
        }
    }

    /// Row `idx` of `list` gets its cover, and rows far from it in a long list give theirs
    /// back: a list held every cover it ever showed (~37 KB a row, 0.5 MB a card at 2x). They
    /// ask again when they're scrolled back to.
    pub(super) fn apply_art(&mut self, list: &str, idx: usize, img: slint::Image) {
        let budget = if matches!(self.lists.get(list), Some(ListData::Rows { .. })) { ROW_COVERS } else { CARD_COVERS };
        let far = cover_kept(self.covered.entry(list.to_string()).or_default(), idx, budget / ImageCache::size_of(&img).max(1));
        if !far.is_empty() {
            for i in far {
                self.set_cover(list, i, None);
            }
            self.schedule_trim();
        }
        self.set_cover(list, idx, Some(img));
    }

    pub(super) fn set_cover(&self, list: &str, idx: usize, img: Option<slint::Image>) {
        let has = img.is_some();
        let img = img.unwrap_or_default();
        match self.lists.get(list) {
            Some(ListData::Cards { model, .. }) => {
                if let Some(mut c) = model.row_data(idx) {
                    c.image = img;
                    c.has_image = has;
                    model.set_row_data(idx, c);
                }
            }
            Some(ListData::Rows { model, .. }) => {
                if let Some(mut r) = model.row_data(idx) {
                    r.image = img;
                    r.has_image = has;
                    model.set_row_data(idx, r);
                }
            }
            None => {}
        }
    }
}

/// Cover for "Liked Songs": a white heart on one plain red, drawn at 256 px so it stays
/// sharp on the phone's big tiles.
pub(super) fn liked_cover() -> slint::Image {
    thread_local! {
        // Drawn once: every card list built afterwards shares it.
        static COVER: slint::Image = draw_liked_cover();
    }
    COVER.with(|c| c.clone())
}

pub(super) fn draw_liked_cover() -> slint::Image {
    let n = 256u32;
    let mut buf = SharedPixelBuffer::<slint::Rgba8Pixel>::new(n, n);
    let nf = n as f32;
    // The heart (x² + y² − 1)³ − x²y³ ≤ 0, centred, ~44 % of the tile wide.
    let scale = nf * 0.19;
    let (cx, cy) = (nf * 0.5, nf * 0.53);
    let inside = |x: f32, y: f32| {
        let (hx, hy) = ((x - cx) / scale, (cy - y) / scale);
        let a = hx * hx + hy * hy - 1.0;
        a * a * a - hx * hx * hy * hy * hy <= 0.0
    };
    const SS: u32 = 4; // 4×4 samples a pixel: a smooth edge
    for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
        let (ix, iy) = (i as u32 % n, i as u32 / n);
        let bg = [214.0, 58.0, 72.0];
        let mut cover = 0u32;
        for sy in 0..SS {
            for sx in 0..SS {
                let (x, y) = (ix as f32 + (sx as f32 + 0.5) / SS as f32, iy as f32 + (sy as f32 + 0.5) / SS as f32);
                cover += u32::from(inside(x, y));
            }
        }
        let k = cover as f32 / (SS * SS) as f32;
        let mix = |c: f32| (c + (255.0 - c) * k).round().clamp(0.0, 255.0) as u8;
        *px = slint::Rgba8Pixel { r: mix(bg[0]), g: mix(bg[1]), b: mix(bg[2]), a: 255 };
    }
    slint::Image::from_rgba8(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cover_at_hand_doesnt_wait_for_a_slow_line() {
        let next = |waiting: &[bool], running| next_cover(waiting.iter().copied(), running);
        assert_eq!(next(&[true, false, false], [0, 0]), Some(2), "the newest first");
        assert_eq!(next(&[true, false, false], [ART_PARALLEL, 0]), Some(0));
        assert_eq!(next(&[false, true], [0, ART_PARALLEL]), Some(0));
        assert_eq!(next(&[false, true], [ART_PARALLEL, ART_PARALLEL]), None);
        assert_eq!(next(&[], [0, 0]), None);
    }

    #[test]
    fn a_long_list_keeps_only_covers_near_the_one_in_view() {
        let mut held = BTreeSet::new();
        for i in 0..3000 {
            for far in cover_kept(&mut held, i, 100) {
                assert!(i - far > 50, "a row in view kept its cover");
            }
            assert!(held.len() <= 101);
        }
        // A jump back to the top: only what's up there stays.
        for i in 0..60 {
            cover_kept(&mut held, i, 100);
        }
        assert!(held.iter().all(|i| *i <= 110), "{held:?}");
        // A short list keeps all of them.
        let mut held = BTreeSet::new();
        assert!((0..100).all(|i| cover_kept(&mut held, i, 100).is_empty()));
    }
}
