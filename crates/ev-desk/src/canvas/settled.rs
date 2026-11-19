//! A backing-scale preview of costly, settled marks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ev_draw::geom::Size;
use ev_draw::image::{ImageKey, ImageState, ImageStore, Pixels};
use ev_draw::text::Shaper;
use tiny_skia::Pixmap;

use super::{Mark, export::stroke_marks};

const MAX_PIXELS: f32 = 3_000_000.0;
const RASTER_FREEHAND_SEGMENTS: usize = 512;
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(super) struct Raster {
    store: ImageStore,
    key: ImageKey,
    cancel: Arc<AtomicBool>,
    ready: bool,
}

impl Raster {
    pub(super) fn request(
        store: &ImageStore,
        marks: &[Mark],
        paper: Size,
        fit: Size,
        backing: f32,
        shaper: &Arc<dyn Shaper>,
    ) -> Option<Self> {
        let (w, h) = ((paper.w * backing).round(), (paper.h * backing).round());
        if !(w >= 1.0 && h >= 1.0 && w * h <= MAX_PIXELS) {
            return None;
        }
        // the segment shader quantizes the logical radius to sixteenths.
        let width = move |mark: &Mark| (mark.width_at(fit) * 8.0).round() / 8.0 * backing;
        let scale = Size::new(fit.w * backing, fit.h * backing);
        let coverage: f32 = marks
            .iter()
            .filter_map(|mark| {
                let (_, r) = mark.ellipse()?;
                Some((r.w * scale.w).max(r.h * scale.h) * width(mark))
            })
            .sum();
        // four long radii bound each ellipse's perimeter from below.
        let paths: usize = marks.iter().map(Mark::freehand_segments).sum();
        if paths < RASTER_FREEHAND_SEGMENTS && 4.0 * coverage <= 2.0 * w * h {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (w, h) = (w as u32, h as u32);
        let key = ImageKey::of(b"canvas-settled").derive(&[NEXT.fetch_add(1, Ordering::Relaxed)]);
        let layer = Self {
            store: store.clone(),
            key,
            cancel: Arc::default(),
            ready: false,
        };
        let cancel = Arc::clone(&layer.cancel);
        let marks = marks.to_vec();
        let shaper = Arc::clone(shaper);
        store
            .request_isolated(key, move |_| {
                if cancel.load(Ordering::Relaxed) {
                    return Err("canvas raster retired".into());
                }
                let mut pixmap = Pixmap::new(w, h).ok_or("canvas raster allocation failed")?;
                let marks = marks.iter().take_while(|_| !cancel.load(Ordering::Relaxed));
                stroke_marks(&mut pixmap, marks, scale, width, &*shaper);
                if cancel.load(Ordering::Relaxed) {
                    return Err("canvas raster retired".into());
                }
                Pixels::from_premultiplied(w, h, pixmap.take())
            })
            .ok()?;
        Some(layer)
    }

    pub(super) fn wake(&mut self) -> bool {
        let ready = matches!(self.store.peek(self.key), ImageState::Ready(_));
        ready != std::mem::replace(&mut self.ready, ready)
    }

    pub(super) fn image(&mut self) -> Option<ImageKey> {
        self.ready = matches!(self.store.get(self.key), ImageState::Ready(_));
        self.ready.then_some(self.key)
    }
}

impl Drop for Raster {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.store.remove(self.key);
    }
}
