//! One guarded SVG crop for the latest presented pose.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use ev_draw::geom::Rect;
use ev_draw::image::{Demand, ImageDraw, ImageKey, ImageRegistration, ImageStore};
use ev_raster::svg::{self, Svg};

use crate::pictures::pixels_of;

type Prepared = Arc<OnceLock<Result<Svg, String>>>;

pub(super) struct PreviewSvg {
    overview: ImageRegistration,
    pub fallback: ImageKey,
    prepared: Prepared,
    detail: Option<Detail>,
    rejected: Option<Crop>,
}

struct Detail {
    crop: Crop,
    registration: ImageRegistration,
    load: Load,
}

enum Load {
    Initial,
    Requested,
    Ready,
    Retried,
}

impl Detail {
    // the crop has no draw while pending. a full queue spends neither the
    // first request nor the single retry allowed after eviction.
    fn demand(&mut self, store: &ImageStore) {
        let next = match self.load {
            Load::Initial => Load::Requested,
            Load::Ready => Load::Retried,
            Load::Requested | Load::Retried => return,
        };
        if store.try_demand(self.registration.key()) != Demand::Deferred {
            self.load = next;
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Crop {
    scale: f32,
    origin: (u32, u32),
    size: (u32, u32),
}

impl PreviewSvg {
    pub fn open(store: &ImageStore, source: Arc<str>, fallback: ImageKey) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let size = store.size(fallback)?;
        let key = fallback.derive(&[0x5356_4750, NEXT.fetch_add(1, Ordering::Relaxed)]);
        let prepared = Prepared::default();
        let tree = Arc::clone(&prepared);
        let overview = store
            .register_scoped(key, Some(size), move |_| {
                let svg = tree
                    .get_or_init(|| svg::prepare(&source))
                    .as_ref()
                    .map_err(Clone::clone)?;
                pixels_of(svg.render(size.0, size.1)?)
            })
            .ok()?;
        Some(Self {
            overview,
            fallback,
            prepared,
            detail: None,
            rejected: None,
        })
    }

    pub fn key(&self) -> ImageKey {
        self.overview.key()
    }

    pub fn logical_size(&self) -> Option<(f32, f32)> {
        Some(self.prepared.get()?.as_ref().ok()?.logical_size())
    }

    pub fn detail(
        &mut self,
        store: &ImageStore,
        admission: &mut Weak<()>,
        image: Rect,
        clip: Rect,
        backing: f32,
        gesturing: bool,
    ) -> Option<ImageDraw> {
        let svg = self.prepared.get()?.as_ref().ok()?;
        let tree = svg.tree_size();
        let overview = store.size(self.key())?;
        let visible = image.intersect(clip);
        let wanted = Crop::for_view(svg, image, visible, backing, overview);
        // use the overview when the retained crop no longer covers this pose.
        // leave its registration alone until motion settles.
        let same_crop = self.detail.as_ref().is_some_and(|d| Some(d.crop) == wanted);
        if gesturing {
            if !same_crop {
                return None;
            }
        } else {
            if !same_crop
                && let Some(Detail {
                    crop,
                    registration,
                    load,
                }) = self.detail.take()
                && let Err(registration) = registration.try_retire()
            {
                self.detail = Some(Detail {
                    crop,
                    registration,
                    load,
                });
                return None;
            }
            if self.rejected != wanted {
                self.rejected = None;
            }
        }
        let crop = wanted?;
        if self.detail.is_none() && self.rejected.is_none() && admission.upgrade().is_none() {
            let key = self.key().derive(&[
                u64::from(crop.scale.to_bits()),
                u64::from(crop.origin.0),
                u64::from(crop.origin.1),
                u64::from(crop.size.0),
                u64::from(crop.size.1),
            ]);
            let tree = Arc::clone(&self.prepared);
            let permit = Arc::new(());
            let ticket = Arc::downgrade(&permit);
            if let Ok(registration) = store.register_scoped(key, Some(crop.size), move |_| {
                // the worker retains this loader through texture publication.
                #[allow(clippy::no_effect_underscore_binding)]
                // capture until the worker releases the loader
                let _permit = &permit;
                pixels_of(
                    tree.get()
                        .unwrap()
                        .as_ref()
                        .map_err(Clone::clone)?
                        .render_region(crop.scale, crop.origin, crop.size)?,
                )
            }) {
                *admission = ticket;
                self.detail = Some(Detail {
                    crop,
                    registration,
                    load: Load::Initial,
                });
            } else {
                self.rejected = Some(crop);
            }
        }
        let detail = self.detail.as_mut()?;
        let key = detail.registration.key();
        // resolve protects a ready texture for this frame.
        if store.resolve(key).is_some() {
            if matches!(detail.load, Load::Requested) {
                detail.load = Load::Ready;
            }
            Some(crop.draw(tree, image, visible, key))
        } else {
            if !gesturing {
                detail.demand(store);
            }
            None
        }
    }
}

impl Crop {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // checked canvas bounds
    fn for_view(
        svg: &Svg,
        image: Rect,
        visible: Rect,
        backing: f32,
        overview: (u32, u32),
    ) -> Option<Self> {
        if visible.is_empty() {
            return None;
        }
        let (w, h) = svg.tree_size();
        let (scale, canvas) = svg.region_scale((image.w / w).max(image.h / h) * backing)?;
        let (sx, sy) = (
            f64::from(w) * f64::from(scale),
            f64::from(h) * f64::from(scale),
        );
        if sx + 0.5 < f64::from(overview.0)
            || sy + 0.5 < f64::from(overview.1)
            || (sx <= f64::from(overview.0) + 0.5 && sy <= f64::from(overview.1) + 0.5)
        {
            return None;
        }
        // keep a pixel of sampling room outside the viewport when panned.
        let axis = |start: f32, length: f32, at: f32, extent: f32, scaled: f64, cap: u32| {
            let lo = f64::from((start - at) / extent) * scaled;
            let hi = (f64::from(start - at) + f64::from(length)) / f64::from(extent) * scaled;
            let origin = (lo.floor() - 1.0).clamp(0.0, f64::from(cap - 1)) as u32;
            let end = (hi.ceil() + 1.0).clamp(f64::from(origin + 1), f64::from(cap)) as u32;
            (origin, end - origin)
        };
        let (x, w) = axis(visible.x, visible.w, image.x, image.w, sx, canvas.0);
        let (y, h) = axis(visible.y, visible.h, image.y, image.h, sy, canvas.1);
        Some(Self {
            scale,
            origin: (x, y),
            size: (w, h),
        })
    }

    #[allow(clippy::cast_precision_loss)] // bounded crop dimensions
    fn draw(self, tree: (f32, f32), image: Rect, visible: Rect, key: ImageKey) -> ImageDraw {
        let (sx, sy) = (tree.0 * self.scale / image.w, tree.1 * self.scale / image.h);
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let src = Rect::new(
            ((visible.x - image.x) * sx - self.origin.0 as f32) / w,
            ((visible.y - image.y) * sy - self.origin.1 as f32) / h,
            visible.w * sx / w,
            visible.h * sy / h,
        );
        ImageDraw::new(visible, key).source(src)
    }
}
