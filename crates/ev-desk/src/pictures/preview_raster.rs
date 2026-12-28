//! One oriented backing and two alternating crop slots per raster preview.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak, mpsc};

use ev_draw::geom::Rect;
use ev_draw::image::{DecodedReservation, ImageDraw, ImageKey, ImageStore, Pixels};
use ev_live::{RequestError, SessionKey};
use ev_raster::decode;
use parking_lot::Mutex;

use super::{BlobReply, Fetch, pixels_of, wait_for_blob};

const MAX_BACKING_BYTES: u64 = 32 << 20;
const MAX_BACKING_SIDE: u32 = 4096;
const MAX_CROP_BYTES: u64 = 16 << 20;
const GRID: u32 = 128;
const MAX_CACHED_BLOB: usize = 16 << 20;

type CachedBlob = (SessionKey, Arc<str>, Arc<[u8]>);
type CacheBinding = (
    Arc<BlobCache>,
    (SessionKey, Arc<str>),
    tokio_util::sync::CancellationToken,
);

// One successfully decoded attachment per fetch binding. Full session
// identity keeps identical references from unrelated routes apart.
#[derive(Default)]
pub(super) struct BlobCache(Mutex<Option<CachedBlob>>);

#[derive(Default)]
struct Backing {
    pixels: OnceLock<(Pixels, DecodedReservation)>,
    requested: Mutex<[Option<Crop>; 2]>,
}

pub(crate) struct PreviewRaster {
    pub(crate) overview: ImageKey,
    pub(crate) fallback: ImageKey,
    detail: [ImageKey; 2],
    resident: Option<usize>,
    backing: Arc<Backing>,
    fetch_reply: Weak<mpsc::Sender<BlobReply>>,
    cancel: tokio_util::sync::CancellationToken,
}

impl PreviewRaster {
    pub(super) fn open_attachment(
        store: &ImageStore,
        fallback: ImageKey,
        fetch: Fetch,
        session: SessionKey,
        reference: Arc<str>,
        cache: Arc<BlobCache>,
    ) -> Self {
        let cancel = tokio_util::sync::CancellationToken::new();
        let cache_key = (session.clone(), Arc::clone(&reference));
        Self::open_fetch(
            store,
            fallback,
            Some((cache, cache_key, cancel.clone())),
            cancel,
            move |cancel, done| fetch(&session, &reference, cancel, done),
        )
    }

    pub(crate) fn open_workspace(
        store: &ImageStore,
        images: ev_live::DocumentImages,
        request: ev_live::DocumentImageRequest,
        route: Option<ev_live::DirectoryRoute>,
    ) -> Self {
        Self::open_fetch(
            store,
            ImageKey::of(b"workspace-photo-preview"),
            None,
            tokio_util::sync::CancellationToken::new(),
            move |cancel, done| {
                images.try_load_on(request.clone(), route.clone(), cancel, done);
            },
        )
    }

    fn open_fetch(
        store: &ImageStore,
        fallback: ImageKey,
        cache: Option<CacheBinding>,
        cancel: tokio_util::sync::CancellationToken,
        fetch: impl Fn(tokio_util::sync::CancellationToken, Box<dyn FnOnce(BlobReply) + Send>)
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let fetch_reply = Arc::downgrade(&tx);
        let pending = Mutex::new(Some((tx, rx)));
        let read_cancel = cancel.clone();
        let mut preview = Self::open_with_cache(store, fallback, cache, move || {
            let (tx, rx) = pending
                .lock()
                .take()
                .ok_or("Preview fetch already started")?;
            fetch(
                read_cancel.clone(),
                Box::new(move |result| {
                    let _ = tx.send(result);
                }),
            );
            let result = wait_for_blob(&rx);
            if result.is_err() {
                read_cancel.cancel();
            }
            result
        });
        preview.fetch_reply = fetch_reply;
        preview.cancel = cancel;
        preview
    }

    pub(super) fn open(
        store: &ImageStore,
        fallback: ImageKey,
        bytes: impl Fn() -> Result<Arc<[u8]>, String> + Send + Sync + 'static,
    ) -> Self {
        Self::open_with_cache(store, fallback, None, bytes)
    }

    fn open_with_cache(
        store: &ImageStore,
        fallback: ImageKey,
        cache: Option<CacheBinding>,
        bytes: impl Fn() -> Result<Arc<[u8]>, String> + Send + Sync + 'static,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let overview = fallback.derive(&[NEXT.fetch_add(1, Ordering::Relaxed), 5]);
        let detail = [overview.derive(&[5]), overview.derive(&[6])];
        let backing = Arc::<Backing>::default();
        let target = Arc::downgrade(&backing);
        let started = AtomicBool::new(false);
        let _ = store.request_isolated(overview, move |ctx| {
            if started.swap(true, Ordering::Relaxed) || target.strong_count() == 0 {
                return Err("Preview pixels are no longer resident".into());
            }
            let cached = cache.as_ref().and_then(|(cache, (session, reference), _)| {
                let entry = cache.0.lock();
                let (owner, blob, bytes) = entry.as_ref()?;
                (owner == session && blob == reference).then(|| Arc::clone(bytes))
            });
            let bytes = cached.map_or_else(&bytes, Ok)?;
            if target.strong_count() == 0 {
                return Err("Preview was dismissed".into());
            }
            let mut reservation = None;
            let (overview, original) = decode::decode_with_detail_display(
                &bytes,
                &decode::Limits::default(),
                |source, size| ctx.set_bounds(size, Some((source.width, source.height))),
                |source| {
                    let bytes = rgba_bytes(source.width, source.height);
                    if target.strong_count() != 0
                        && source.width.max(source.height) <= MAX_BACKING_SIDE
                        && bytes <= MAX_BACKING_BYTES
                    {
                        reservation = usize::try_from(bytes)
                            .ok()
                            .and_then(|n| ctx.reserve_decoded(n));
                    }
                    reservation.is_some()
                },
            )?;
            let overview = display_pixels(overview)?;
            if let (Some(original), Some(reservation)) = (original, reservation)
                && let Some(target) = target.upgrade()
            {
                let _ = target.pixels.set((display_pixels(original)?, reservation));
            }
            if let Some((cache, (session, reference), cancel)) = &cache
                && !cancel.is_cancelled()
                && bytes.len() <= MAX_CACHED_BLOB
            {
                let old = cache
                    .0
                    .lock()
                    .replace((session.clone(), Arc::clone(reference), bytes));
                drop(old);
            }
            Ok(overview)
        });
        for (index, key) in detail.into_iter().enumerate() {
            let target = Arc::downgrade(&backing);
            let _ = store.register_isolated(key, move |_| {
                let backing = target.upgrade().ok_or("Preview was dismissed")?;
                let crop = backing.requested.lock()[index].ok_or("No preview crop requested")?;
                crop.copy(&backing.pixels.get().ok_or("No preview backing pixels")?.0)
            });
        }
        Self {
            overview,
            fallback,
            detail,
            resident: None,
            backing,
            fetch_reply: Weak::new(),
            cancel: tokio_util::sync::CancellationToken::new(),
        }
    }

    pub(crate) fn has_source_pixels(&self) -> bool {
        self.backing.pixels.get().is_some()
    }

    pub(crate) fn detail(
        &mut self,
        store: &ImageStore,
        draw: ImageDraw,
        clip: Rect,
        scale: f32,
    ) -> Option<(ImageDraw, Rect)> {
        let (pixels, _) = self.backing.pixels.get()?;
        let source = (pixels.width(), pixels.height());
        let required = Crop::visible(draw.rect, clip, scale, source)?;
        let mut requested = self.backing.requested.try_lock()?;
        let covers = |index: usize| requested[index].is_some_and(|crop| crop.contains(required));
        let next = self.resident.map_or(0, |index| 1 - index);
        let covered = self
            .resident
            .filter(|&index| covers(index) && store.resolve(self.detail[index]).is_some());
        if covered.is_none() {
            if covers(next) && store.resolve(self.detail[next]).is_some() {
                self.resident = Some(next);
            } else {
                let crop = required.quantized(source);
                if store.refresh_isolated(self.detail[next]) {
                    // The worker reads the pose only after acquiring this lock.
                    requested[next] = Some(crop);
                }
            }
        }
        let index = self.resident?;
        let crop = requested[index]?;
        store.resolve(self.detail[index])?;
        let covered = if crop.contains(required) {
            clip
        } else {
            crop.screen_clip(draw.rect, scale, source).intersect(clip)
        };
        (!covered.is_empty()).then(|| {
            (
                ImageDraw::new(draw.rect, self.detail[index])
                    .radius(draw.radius)
                    .source(crop.uv(source)),
                covered,
            )
        })
    }

    pub(crate) fn remove(self, store: &ImageStore) {
        store.remove(self.overview);
        for key in self.detail {
            store.remove(key);
        }
    }
}

impl Drop for PreviewRaster {
    fn drop(&mut self) {
        self.cancel.cancel();
        // Wake the isolated worker without waiting for the runtime to cancel the GET.
        // Keep only a weak sender so Hub shutdown still disconnects the wait.
        if let Some(reply) = self.fetch_reply.upgrade() {
            let _ = reply.send(Err(RequestError::new("Preview was dismissed")));
        }
    }
}

fn display_pixels(decoded: decode::DecodedRaster) -> Result<Pixels, String> {
    let (raster, opaque) = decoded.into_parts();
    if opaque {
        Pixels::from_premultiplied(raster.width, raster.height, raster.rgba)
    } else {
        pixels_of(raster)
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

    #[allow(clippy::cast_precision_loss)] // bounded sides
    fn screen_clip(self, image: Rect, scale: f32, (w, h): (u32, u32)) -> Rect {
        let axis = |at: f32, extent: f32, lo: u32, hi: u32, size: u32| {
            let start = at * scale;
            let end = (at + extent) * scale;
            let edge =
                |px: u32, start: f32, end: f32| start + (end - start) * px as f32 / size as f32;
            // Exclude an artificial edge's guard texel. Account for both
            // the snapped and unsnapped image transform, as in visible().
            let lo = lo + u32::from(lo > 0);
            let hi = hi - u32::from(hi < size);
            let snap = |v: f32| (v + 0.5).floor();
            let left = edge(lo, start, end)
                .max(edge(lo, snap(start), snap(end)))
                .ceil()
                / scale;
            let right = edge(hi, start, end)
                .min(edge(hi, snap(start), snap(end)))
                .floor()
                / scale;
            (left, (right - left).max(0.0))
        };
        let (x, w) = axis(image.x, image.w, self.left, self.right, w);
        let (y, h) = axis(image.y, image.h, self.top, self.bottom, h);
        Rect::new(x, y, w, h)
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgb, Rgba};
    use std::io::Cursor;

    #[test]
    fn display_pixels_match_stock_conversion_for_opaque_and_straight_alpha() {
        let fixtures = [
            (
                DynamicImage::ImageRgb8(ImageBuffer::from_pixel(2050, 4, Rgb([231, 111, 19]))),
                [231, 111, 19, 255],
            ),
            (
                DynamicImage::ImageRgba8(ImageBuffer::from_pixel(
                    2050,
                    4,
                    Rgba([231, 111, 19, 128]),
                )),
                [116, 56, 10, 128],
            ),
        ];
        for (image, expected) in fixtures {
            let mut png = Cursor::new(Vec::new());
            image.write_to(&mut png, ImageFormat::Png).unwrap();
            let (overview, original) = decode::decode_with_detail_display(
                png.get_ref(),
                &decode::Limits::default(),
                |_, _| {},
                |_| true,
            )
            .unwrap();
            let (stock, stock_original) = decode::decode_with_detail(
                png.get_ref(),
                &decode::Limits::default(),
                |_, _| {},
                |_| true,
            )
            .unwrap();
            for (actual, stock) in [
                (overview, stock),
                (original.unwrap(), stock_original.unwrap()),
            ] {
                let actual = display_pixels(actual).unwrap();
                let stock = pixels_of(stock).unwrap();
                assert_eq!(
                    (actual.width(), actual.height(), actual.data()),
                    (stock.width(), stock.height(), stock.data())
                );
                assert!(
                    actual
                        .data()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|px| *px == expected)
                );
            }
        }
    }
}
