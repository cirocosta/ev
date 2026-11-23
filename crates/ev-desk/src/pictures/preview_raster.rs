//! One oriented backing and one visible crop per open raster preview.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak, mpsc};

use ev_draw::geom::Rect;
use ev_draw::image::{ImageDraw, ImageKey, ImageStore, Pixels};
use ev_live::{RequestError, SessionKey};
use ev_raster::decode;
use parking_lot::Mutex;

use super::{BlobReply, Fetch, pixels_of, wait_for_blob};

const MAX_BACKING_BYTES: u64 = 32 << 20;
const MAX_BACKING_SIDE: u32 = 4096;
const MAX_CROP_BYTES: u64 = 16 << 20;
const GRID: u32 = 128;

#[derive(Default)]
struct Backing {
    pixels: OnceLock<Pixels>,
    requested: Mutex<Option<Crop>>,
}

pub(crate) struct PreviewRaster {
    pub(crate) overview: ImageKey,
    pub(crate) fallback: ImageKey,
    detail: ImageKey,
    backing: Arc<Backing>,
    fetch_reply: Weak<mpsc::Sender<BlobReply>>,
}

impl PreviewRaster {
    pub(super) fn open_attachment(
        store: &ImageStore,
        fallback: ImageKey,
        fetch: Fetch,
        session: SessionKey,
        reference: String,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let fetch_reply = Arc::downgrade(&tx);
        let pending = Mutex::new(Some((tx, rx)));
        let mut preview = Self::open(store, fallback, move || {
            let (tx, rx) = pending
                .lock()
                .take()
                .ok_or("Preview fetch already started")?;
            fetch(
                &session,
                &reference,
                Box::new(move |reply| {
                    let _ = tx.send(reply);
                }),
            );
            wait_for_blob(&rx)
        });
        preview.fetch_reply = fetch_reply;
        preview
    }

    pub(super) fn open(
        store: &ImageStore,
        fallback: ImageKey,
        bytes: impl Fn() -> Result<Arc<[u8]>, String> + Send + Sync + 'static,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let overview = fallback.derive(&[NEXT.fetch_add(1, Ordering::Relaxed), 5]);
        let detail = overview.derive(&[5]);
        let backing = Arc::<Backing>::default();
        let target = Arc::downgrade(&backing);
        let started = AtomicBool::new(false);
        let _ = store.request_isolated(overview, move |ctx| {
            if started.swap(true, Ordering::Relaxed) || target.strong_count() == 0 {
                return Err("Preview pixels are no longer resident".into());
            }
            let bytes = bytes()?;
            if target.strong_count() == 0 {
                return Err("Preview was dismissed".into());
            }
            let (overview, original) = decode::decode_with_detail(
                &bytes,
                &decode::Limits::default(),
                |source, size| ctx.set_bounds(size, Some((source.width, source.height))),
                |source| {
                    target.strong_count() != 0
                        && source.width.max(source.height) <= MAX_BACKING_SIDE
                        && rgba_bytes(source.width, source.height) <= MAX_BACKING_BYTES
                },
            )?;
            let overview = pixels_of(overview)?;
            if let Some(original) = original
                && let Some(target) = target.upgrade()
            {
                let _ = target.pixels.set(pixels_of(original)?);
            }
            Ok(overview)
        });
        let target = Arc::downgrade(&backing);
        let _ = store.register_isolated(detail, move |_| {
            let backing = target.upgrade().ok_or("Preview was dismissed")?;
            let crop = (*backing.requested.lock()).ok_or("No preview crop requested")?;
            crop.copy(backing.pixels.get().ok_or("No preview backing pixels")?)
        });
        Self {
            overview,
            fallback,
            detail,
            backing,
            fetch_reply: Weak::new(),
        }
    }

    pub(crate) fn has_source_pixels(&self) -> bool {
        self.backing.pixels.get().is_some()
    }

    pub(crate) fn detail(
        &self,
        store: &ImageStore,
        draw: ImageDraw,
        clip: Rect,
        scale: f32,
    ) -> Option<ImageDraw> {
        let pixels = self.backing.pixels.get()?;
        let source = (pixels.width(), pixels.height());
        let required = Crop::visible(draw.rect, clip, scale, source)?;
        let mut requested = self.backing.requested.try_lock()?;
        if let Some(crop) = *requested
            && crop.contains(required)
        {
            // Protect the texture through presentation and don't demand an
            // evicted or failed crop again while it still covers this view.
            store.resolve(self.detail)?;
            return Some(
                ImageDraw::new(draw.rect, self.detail)
                    .radius(draw.radius)
                    .source(crop.uv(source)),
            );
        }
        let crop = required.quantized(source);
        let previous = requested.replace(crop);
        if !store.refresh_isolated(self.detail) {
            // A running crop keeps its inputs. Its completion wakes paint,
            // which will ask for the latest visible region, not a pan queue.
            *requested = previous;
        }
        None
    }

    pub(crate) fn remove(self, store: &ImageStore) {
        store.remove(self.overview);
        store.remove(self.detail);
    }
}

impl Drop for PreviewRaster {
    fn drop(&mut self) {
        // Wake the isolated worker even if the Hub's GET is still held.
        // Keep only a weak sender so Hub shutdown still disconnects the wait.
        if let Some(reply) = self.fetch_reply.upgrade() {
            let _ = reply.send(Err(RequestError::new("Preview was dismissed")));
        }
    }
}

const fn rgba_bytes(w: u32, h: u32) -> u64 {
    w as u64 * h as u64 * 4
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Crop {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl Crop {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn visible(image: Rect, clip: Rect, scale: f32, (w, h): (u32, u32)) -> Option<Self> {
        if clip.is_empty() || !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let axis = |at: f32, extent: f32, clip_at: f32, clip_extent: f32, pixels: u32| {
            // Include the unsnapped and snapped footprints plus a texel for
            // linear filtering at artificial edges of the crop.
            let lo = at * scale;
            let hi = (at + extent) * scale;
            let clip_lo = clip_at * scale;
            let clip_hi = (clip_at + clip_extent) * scale;
            let snap = |edge: f32| (edge + 0.5).floor();
            let map = |pos: f32, low: f32, high: f32| (pos - low) / (high - low) * pixels as f32;
            let start = map(clip_lo, lo, hi).min(map(clip_lo, snap(lo), snap(hi)));
            let end = map(clip_hi, lo, hi).max(map(clip_hi, snap(lo), snap(hi)));
            (
                (start.floor() - 1.0).clamp(0.0, pixels as f32) as u32,
                (end.ceil() + 1.0).clamp(0.0, pixels as f32) as u32,
            )
        };
        let (left, right) = axis(image.x, image.w, clip.x, clip.w, w);
        let (top, bottom) = axis(image.y, image.h, clip.y, clip.h, h);
        let crop = Self {
            left,
            top,
            right,
            bottom,
        };
        (left < right && top < bottom && crop.bytes() <= MAX_CROP_BYTES).then_some(crop)
    }

    fn quantized(self, (w, h): (u32, u32)) -> Self {
        let padded = Self {
            left: self.left / GRID * GRID,
            top: self.top / GRID * GRID,
            right: (self.right.div_ceil(GRID) * GRID).min(w),
            bottom: (self.bottom.div_ceil(GRID) * GRID).min(h),
        };
        if padded.bytes() <= MAX_CROP_BYTES {
            padded
        } else {
            self
        }
    }

    fn contains(self, inner: Self) -> bool {
        self.left <= inner.left
            && self.right >= inner.right
            && self.top <= inner.top
            && self.bottom >= inner.bottom
    }

    fn bytes(self) -> u64 {
        rgba_bytes(self.right - self.left, self.bottom - self.top)
    }

    #[allow(clippy::cast_precision_loss)] // bounded sides
    fn uv(self, (w, h): (u32, u32)) -> Rect {
        // Keep the full rectangle (and its rounded corners). The viewport
        // clip discards the part of this mapping outside the crop.
        let cw = (self.right - self.left) as f32;
        let ch = (self.bottom - self.top) as f32;
        Rect::new(
            -(self.left as f32) / cw,
            -(self.top as f32) / ch,
            w as f32 / cw,
            h as f32 / ch,
        )
    }

    fn copy(self, pixels: &Pixels) -> Result<Pixels, String> {
        let (width, height) = (self.right - self.left, self.bottom - self.top);
        let pitch = pixels.width() as usize * 4;
        let start = self.left as usize * 4;
        let end = self.right as usize * 4;
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for row in self.top as usize..self.bottom as usize {
            rgba.extend_from_slice(&pixels.data()[row * pitch + start..row * pitch + end]);
        }
        Pixels::from_premultiplied(width, height, rgba)
    }
}
