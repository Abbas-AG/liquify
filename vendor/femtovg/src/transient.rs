//! The pool of transient offscreen images: layer backing stores, filtered
//! results, filter-chain scratches and shadow coverage.
//!
//! A transient lives until the next flush, when every one not held by an open
//! layer is deleted; a layer's images stay across the flush and return to the
//! pool when the layer ends or is discarded.
//! Between a release and that flush an image is free for the next acquire of
//! the same size and flags, so a frame's peak transient memory is what is
//! live at once - nesting depth times layer size - not the sum over every
//! layer, chain and shadow it draws. Reuse needs no synchronization: commands
//! execute in order, so a later layer drawing into an image an earlier
//! layer's composite reads is well-defined, and each consumer clears or fully
//! overwrites the image it takes.

use crate::image::ImageStore;
use crate::renderer::Renderer;
use crate::{ErrorKind, ImageFlags, ImageId, ImageInfo, PixelFormat};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(crate) struct FreeImages {
    by_info: HashMap<ImageInfo, Vec<ImageId>>,
    ids: HashSet<ImageId>,
}

impl FreeImages {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn contains(&self, id: &ImageId) -> bool {
        self.ids.contains(id)
    }

    fn insert(&mut self, info: ImageInfo, id: ImageId) {
        let inserted = self.ids.insert(id);
        debug_assert!(inserted, "transient released twice");
        self.by_info.entry(info).or_default().push(id);
    }

    fn take_exact(&mut self, info: ImageInfo) -> Option<ImageId> {
        let bucket = self.by_info.get_mut(&info)?;
        let id = bucket.pop()?;
        let empty = bucket.is_empty();
        self.ids.remove(&id);
        if empty {
            self.by_info.remove(&info);
        }
        Some(id)
    }

    /// Removes a specific free image; false if it isn't free.
    fn take_exact_id(&mut self, info: ImageInfo, id: ImageId) -> bool {
        if !self.ids.remove(&id) {
            return false;
        }
        if let Some(bucket) = self.by_info.get_mut(&info) {
            bucket.retain(|&i| i != id);
            if bucket.is_empty() {
                self.by_info.remove(&info);
            }
        }
        true
    }
}

/// Default cap on live transient memory. A Raspberry Pi Zero's GPU share is
/// 64-128 MB in total, so integrations targeting it set a smaller budget; see
/// [`crate::Canvas::set_transient_image_budget`].
pub(crate) const DEFAULT_BUDGET: usize = 128 * 1024 * 1024;

/// Transients used in a frame stay pooled across the flush, up to this many
/// estimated bytes, instead of being deleted. A frame that repeats its
/// offscreen work (every animation frame of a backdrop blur, a fading layer,
/// a shadow) then reuses the same images - and, on OpenGL, their cached
/// framebuffer objects - instead of creating and destroying them each frame.
/// Some drivers spend several milliseconds per framebuffer setup (NVIDIA
/// busy-waits in it), which made blurred UIs miss frames at high refresh
/// rates. A pooled image unused for RETAIN_FLUSHES flushes is deleted (some
/// integrations flush more than once per frame), so idle retention is
/// bounded by the last few frames' working set and this cap.
/// (Liquify patch; 0 in femtovg's own unit tests, which assert per-flush
/// deletion.)
pub(crate) const DEFAULT_RETAIN: usize = if cfg!(test) { 0 } else { 48 * 1024 * 1024 };

/// Flushes a pooled image may stay unused before it is deleted.
pub(crate) const RETAIN_FLUSHES: u64 = 8;

/// LIQUIFY-PATCH: a pooled image used within this many seconds stays pooled
/// however many flushes went by. A window that redraws a progress bar a few
/// times a second flushed eight times between two animations and recreated
/// every scratch at the next animation's first frame (9-11 ms on NVIDIA,
/// a missed refresh at 144 Hz).
pub(crate) const RETAIN_SECS: f32 = 4.0;

/// LIQUIFY-PATCH: how long a recycled image (`Canvas::recycle_image`) waits
/// for its next use, and how many estimated bytes of them are kept.
pub(crate) const RECYCLE_SECS: f32 = 4.0;
pub(crate) const RECYCLE_BYTES: usize = 32 * 1024 * 1024;

/// LIQUIFY-PATCH: released images of `Canvas::recycle_image`, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Recycled {
    images: Vec<(ImageInfo, ImageId, usize, std::time::Instant)>,
    bytes: usize,
}

impl Recycled {
    /// The most recently released image matching `info`.
    pub(crate) fn take(&mut self, info: ImageInfo) -> Option<ImageId> {
        let at = self.images.iter().rposition(|(i, ..)| *i == info)?;
        let (_, id, bytes, _) = self.images.remove(at);
        self.bytes = self.bytes.saturating_sub(bytes);
        Some(id)
    }

    pub(crate) fn put(&mut self, info: ImageInfo, id: ImageId, bytes: usize, now: std::time::Instant) {
        self.images.push((info, id, bytes, now));
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// The images to delete now: waiting too long, or the oldest past the cap.
    pub(crate) fn expire(&mut self, now: std::time::Instant) -> Vec<ImageId> {
        let mut gone = Vec::new();
        while let Some(&(_, id, bytes, at)) = self.images.first() {
            if now.duration_since(at).as_secs_f32() < RECYCLE_SECS && self.bytes <= RECYCLE_BYTES {
                break;
            }
            self.images.remove(0);
            self.bytes = self.bytes.saturating_sub(bytes);
            gone.push(id);
        }
        gone
    }
}

/// Layer stores round up to this many pixels per axis. Sibling layers whose
/// scissors or blur reaches differ by a few pixels then request the same
/// size and share one pooled store instead of each holding its own; the cost
/// is at most 63 px per axis (a tenth of a 1080 px layer) and the extra area
/// is clipped away at the composite.
pub(crate) const LAYER_GRANULARITY: usize = 64;

/// Shadow coverage rounds more finely. Shadows are many, small and
/// differently sized (text, icons), and their coverage images are cleared and
/// blurred over their whole area: modelled on a frame of 600 glyph-sized
/// shadows, exact sizes allocate 650 images per frame, 8 px rounding 60 (for
/// 18 % more fill), 64 px rounding 8 (for 235 % more fill).
pub(crate) const SHADOW_GRANULARITY: usize = 8;

pub(crate) fn round_up(n: usize, granularity: usize) -> usize {
    debug_assert_ne!(granularity, 0);
    n.checked_add(granularity - 1)
        .and_then(|n| n.checked_div(granularity))
        .and_then(|n| n.checked_mul(granularity))
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::round_up;

    #[test]
    fn round_up_saturates_instead_of_wrapping() {
        assert_eq!(round_up(65, 64), 128);
        assert_eq!(round_up(usize::MAX, 64), usize::MAX);
    }
}

#[derive(Debug)]
pub(crate) struct TransientPool {
    /// Every live transient, deleted at the flush.
    pub(crate) images: Vec<ImageId>,
    /// Transients whose last consumer command has been recorded; a subset of
    /// `images`, taken by the next acquire of the same size and flags.
    pub(crate) free: FreeImages,
    /// Images already referenced by a recorded command in this frame. A
    /// failed reservation may delete only images absent from this set.
    recorded: HashSet<ImageId>,
    /// Backend-estimated allocation charged for `images`.
    bytes: usize,
    budget: usize,
    /// Flush count at which each image was last acquired.
    last_used: HashMap<ImageId, u64>,
    /// LIQUIFY-PATCH: and when (see RETAIN_SECS).
    last_used_at: HashMap<ImageId, std::time::Instant>,
    retain_secs: f32,
    flushes: u64,
    /// Bytes of used, released images kept across a flush (see DEFAULT_RETAIN).
    retain: usize,
}

impl TransientPool {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            images: Vec::new(),
            free: FreeImages::default(),
            recorded: HashSet::new(),
            bytes: 0,
            budget,
            last_used: HashMap::new(),
            last_used_at: HashMap::new(),
            retain_secs: RETAIN_SECS,
            flushes: 0,
            retain: DEFAULT_RETAIN,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_retain(&mut self, bytes: usize) {
        self.retain = bytes;
    }

    #[cfg(test)]
    pub(crate) fn set_retain_secs(&mut self, secs: f32) {
        self.retain_secs = secs;
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether `id` is a live transient: a layer's store or scratch.
    pub(crate) fn owns(&self, id: ImageId) -> bool {
        self.images.contains(&id)
    }

    pub(crate) fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
    }

    /// A pooled image of exactly `width` x `height` with `flags` if one is
    /// free, otherwise a fresh RGBA8 image counted against the budget.
    pub(crate) fn acquire<T: Renderer>(
        &mut self,
        images: &mut ImageStore<T::Image>,
        renderer: &mut T,
        width: usize,
        height: usize,
        flags: ImageFlags,
    ) -> Result<ImageId, ErrorKind> {
        self.acquire_reserving(images, renderer, width, height, flags, 0)
    }

    pub(crate) fn acquire_reserving<T: Renderer>(
        &mut self,
        images: &mut ImageStore<T::Image>,
        renderer: &mut T,
        width: usize,
        height: usize,
        flags: ImageFlags,
        headroom: usize,
    ) -> Result<ImageId, ErrorKind> {
        let info = ImageInfo::new(flags, width, height, PixelFormat::Rgba8);
        if self.bytes.saturating_add(headroom) > self.budget {
            // Pooled images kept from earlier frames must not crowd out new work.
            self.evict_free(images, renderer, headroom);
            if self.bytes.saturating_add(headroom) > self.budget {
                return Err(ErrorKind::TransientImageBudgetExceeded);
            }
        }
        if let Some(id) = self.free.take_exact(info) {
            self.last_used.insert(id, self.flushes);
            self.last_used_at.insert(id, std::time::Instant::now());
            return Ok(id);
        }
        let id = self.allocate(images, renderer, info, headroom)?;
        // LIQUIFY-PATCH: LIQUIFY_FBO_LOG names what a new framebuffer is for.
        static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *LOG.get_or_init(|| std::env::var_os("LIQUIFY_FBO_LOG").is_some()) {
            log::info!("new transient {width}x{height} (pool holds {} B)", self.bytes);
        }
        self.last_used.insert(id, self.flushes);
        self.last_used_at.insert(id, std::time::Instant::now());
        Ok(id)
    }

    /// Deletes free (pooled, unreferenced this frame) images until `extra`
    /// more bytes fit the budget, oldest-unused first.
    fn evict_free<T: Renderer>(&mut self, images: &mut ImageStore<T::Image>, renderer: &mut T, extra: usize) {
        let mut evictable: Vec<ImageId> = self
            .images
            .iter()
            .copied()
            .filter(|id| self.free.contains(id) && !self.recorded.contains(id))
            .collect();
        evictable.sort_by_key(|id| self.last_used.get(id).copied().unwrap_or(0));
        for id in evictable {
            if self.bytes.saturating_add(extra) <= self.budget {
                break;
            }
            let Some(info) = images.info(id) else { continue };
            if self.free.take_exact_id(info, id) {
                self.bytes = self.bytes.saturating_sub(image_cost(images, renderer, id));
                self.images.retain(|&i| i != id);
                self.last_used.remove(&id);
            self.last_used_at.remove(&id);
                images.remove(renderer, id);
            }
        }
    }

    fn allocate<T: Renderer>(
        &mut self,
        images: &mut ImageStore<T::Image>,
        renderer: &mut T,
        info: ImageInfo,
        headroom: usize,
    ) -> Result<ImageId, ErrorKind> {
        let bytes = renderer.transient_image_cost(info);
        if self.bytes.saturating_add(bytes).saturating_add(headroom) > self.budget {
            self.evict_free(images, renderer, bytes.saturating_add(headroom));
            if self.bytes.saturating_add(bytes).saturating_add(headroom) > self.budget {
                return Err(ErrorKind::TransientImageBudgetExceeded);
            }
        }
        let id = images.alloc(renderer, info)?;
        self.bytes = self.bytes.saturating_add(bytes);
        self.images.push(id);
        Ok(id)
    }

    /// Returns an image to the pool once every command that reads it has
    /// been recorded. Whoever takes it next must clear or overwrite it.
    pub(crate) fn release<I>(&mut self, images: &ImageStore<I>, id: ImageId) {
        debug_assert!(self.images.contains(&id), "released image is not a transient");
        debug_assert!(!self.free.contains(&id), "transient released twice");
        self.recorded.insert(id);
        self.free
            .insert(images.info(id).expect("a transient has image info"), id);
    }

    /// Rolls back an admission that recorded no commands. A fresh image can
    /// be deleted immediately; a reused one may still back an earlier command.
    pub(crate) fn rollback<T: Renderer>(&mut self, images: &mut ImageStore<T::Image>, renderer: &mut T, id: ImageId) {
        debug_assert!(self.images.contains(&id), "rolled back image is not a transient");
        debug_assert!(!self.free.contains(&id), "transient rolled back twice");
        if self.recorded.contains(&id) {
            self.free
                .insert(images.info(id).expect("a transient has image info"), id);
            return;
        }
        if let Some(at) = self.images.iter().position(|&image| image == id) {
            self.images.swap_remove(at);
            self.bytes = self.bytes.saturating_sub(image_cost(images, renderer, id));
            images.remove(renderer, id);
        }
    }

    /// Deletes every transient except those in `held` (the images of layers
    /// still open across the flush), which stay live and in use.
    pub(crate) fn release_all<T: Renderer>(
        &mut self,
        images: &mut ImageStore<T::Image>,
        renderer: &mut T,
        held: &[ImageId],
    ) {
        let held: HashSet<ImageId> = held.iter().copied().collect();
        let free = std::mem::take(&mut self.free);
        let flushes = self.flushes;
        // Most recently used first, so the retention cap keeps the hot set.
        let mut order: Vec<ImageId> = std::mem::take(&mut self.images);
        order.sort_by_key(|id| std::cmp::Reverse(self.last_used.get(id).copied().unwrap_or(0)));
        let mut kept = Vec::new();
        let mut retained = 0usize;
        for id in order {
            if held.contains(&id) {
                kept.push(id);
                continue;
            }
            let cost = image_cost(images, renderer, id);
            let recent = self.last_used.get(&id).is_some_and(|&at| flushes.saturating_sub(at) < RETAIN_FLUSHES)
                || (self.retain > 0
                    && self.last_used_at.get(&id).is_some_and(|at| at.elapsed().as_secs_f32() < self.retain_secs));
            // Released and used recently: keep it pooled for the next frames.
            if free.contains(&id) && recent && retained.saturating_add(cost) <= self.retain {
                if let Some(info) = images.info(id) {
                    retained += cost;
                    self.free.insert(info, id);
                    self.recorded.remove(&id);
                    kept.push(id);
                    continue;
                }
            }
            self.bytes = self.bytes.saturating_sub(cost);
            self.recorded.remove(&id);
            self.last_used.remove(&id);
            self.last_used_at.remove(&id);
            images.remove(renderer, id);
        }
        self.images = kept;
        self.flushes += 1;
    }
}

/// Backend-estimated allocation charged for an image.
fn image_cost<I, R: Renderer<Image = I>>(images: &ImageStore<I>, renderer: &R, id: ImageId) -> usize {
    images
        .info(id)
        .map(|info| renderer.transient_image_cost(info))
        .unwrap_or(0)
}
