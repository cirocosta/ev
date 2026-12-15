//! Visible refinement is independent of the continuous overview pose.

use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use ev_draw::geom::Rect;
use ev_draw::image::{
    Demand as ImageDemand, ImageDraw, ImageKey, ImageRegistration, ImageState, RetiredImage,
};
use ev_raster::diagram::{Diagram, Themed};

use super::viewport::Viewport;
use crate::md_preview::{RetiredTiles, TileRetirement};
use crate::pictures::{Pictures, pixels_of};

const VISIBLE: usize = 64;
const ADMISSIONS: usize = VISIBLE * 2;
pub(crate) const MAX_RETIRED_TILES: usize = VISIBLE * 2;
static NEXT_DETAIL: AtomicU64 = AtomicU64::new(1);

fn raster_view(viewport: &Viewport, clip: Rect, factor: f32, density: f32) -> [f32; 4] {
    let bounds = viewport.visible_in(clip);
    [
        bounds.x * factor * density,
        bounds.y * factor * density,
        (bounds.x + bounds.w) * factor * density,
        (bounds.y + bounds.h) * factor * density,
    ]
}

#[derive(Default)]
pub(crate) struct Admissions {
    used: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
    #[cfg(feature = "probe")]
    pub(crate) gate: crate::md_preview::Gate,
}
struct Permit {
    used: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
    waker: ev_host::Waker,
}
impl Admissions {
    #[cfg(feature = "probe")]
    pub(crate) fn hold_all(&self, waker: &ev_host::Waker) -> impl FnOnce() + 'static {
        let held: Vec<_> = (0..ADMISSIONS)
            .map(|_| self.reserve(waker).unwrap())
            .collect();
        move || drop(held)
    }

    fn release_generation(&self) -> usize {
        self.released.load(Ordering::Acquire)
    }

    fn reserve(&self, waker: &ev_host::Waker) -> Option<Arc<Permit>> {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < ADMISSIONS).then_some(n + 1)
            })
            .ok()?;
        Some(Arc::new(Permit {
            used: Arc::clone(&self.used),
            released: Arc::clone(&self.released),
            waker: waker.clone(),
        }))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.used.fetch_sub(1, Ordering::AcqRel);
        self.released.fetch_add(1, Ordering::Release);
        self.waker.wake();
    }
}

struct Tile {
    registration: ImageRegistration,
    draw: ImageDraw,
    status: super::observe::Status,
    painted_ready: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Demand {
    pub layout: ImageKey,
    pub dark: bool,
    pub fit: f32,
    pub factor: f32,
    pub clip: Rect,
}

#[derive(Default)]
pub(crate) struct Refinement {
    namespace: u64,
    density: f32,
    themed: Option<Arc<Themed>>,
    current: Vec<Tile>,
    scratch: Vec<Tile>, // empty between reconciliations
    fallback: Vec<Tile>,
    denied_at: Option<usize>,
    deferred_at: Option<u64>,
}

impl Refinement {
    /// Samples only owned detail; late retired tiles cannot wake a new scene.
    pub(crate) fn changed(&mut self, pictures: &Pictures) -> bool {
        let mut changed = self.admission_changed(pictures);
        for tile in self.current.iter_mut().chain(&mut self.fallback) {
            let status = super::observe::status(pictures.store(), tile.registration.key());
            changed |= status != tile.status;
            tile.status = status;
        }
        changed
    }

    pub(crate) fn admission_changed(&mut self, pictures: &Pictures) -> bool {
        if self
            .deferred_at
            .is_some_and(|seen| seen != pictures.store().generation())
        {
            self.demand_current(pictures);
        }
        self.denied_at
            .is_some_and(|seen| seen != pictures.refinement.release_generation())
    }

    // detail has no draw until it is ready. retry only this pose's current
    // visible tiles, leaving the fallback and retired registrations alone.
    fn demand_current(&mut self, pictures: &Pictures) {
        let store = pictures.store();
        let generation = store.generation();
        self.deferred_at = self
            .current
            .iter()
            .any(|tile| store.try_demand(tile.registration.key()) == ImageDemand::Deferred)
            .then_some(generation);
    }

    pub(crate) fn close(&mut self, retired: &mut Vec<RetiredImage>) {
        self.denied_at = None;
        self.deferred_at = None;
        // cancel pending registrations before handing ready ones to retirement.
        let mut ready = |tile: &mut Tile| tile.registration.retain_ready(retired);
        self.current.retain_mut(&mut ready);
        self.fallback.retain_mut(ready);
    }

    pub fn clear(&mut self, retirement: TileRetirement<'_>) {
        let mut retired = RetiredTiles::default();
        Self::detach(&mut retired, self.current.drain(..));
        Self::detach(&mut retired, self.fallback.drain(..));
        self.density = 1.0;
        self.denied_at = None;
        self.deferred_at = None;
        retired.themed = self.themed.take();
        retirement.submit(retired);
    }

    pub(crate) fn deactivate(&mut self, retirement: TileRetirement<'_>) {
        self.clear(retirement);
        // inactive poses keep their key identity but not the tile buffers.
        self.current = Vec::new();
        self.scratch = Vec::new();
        self.fallback = Vec::new();
    }

    fn detach(retired: &mut RetiredTiles, tiles: impl Iterator<Item = Tile>) {
        for tile in tiles {
            retired.detach(tile.registration);
        }
    }

    #[cfg(feature = "probe")]
    pub(crate) fn tile_storage(&self) -> (usize, usize) {
        let buffers = [&self.current, &self.scratch, &self.fallback];
        (
            buffers.iter().map(|v| v.capacity()).sum::<usize>() * std::mem::size_of::<Tile>(),
            buffers.iter().map(|v| v.len()).sum(),
        )
    }

    #[cfg(test)]
    fn wants_frame(&self, pictures: &Pictures) -> bool {
        self.current.iter().chain(&self.fallback).any(|tile| {
            tile.painted_ready
                != matches!(
                    pictures.store().peek(tile.registration.key()),
                    ImageState::Ready(_)
                )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        pictures: &Pictures,
        diagram: &Arc<Diagram>,
        demand: Demand,
        viewport: &Viewport,
        waker: &ev_host::Waker,
        retirement: TileRetirement<'_>,
        paint: impl FnMut(ImageDraw),
    ) {
        let Demand {
            layout,
            dark,
            fit,
            factor,
            clip,
        } = demand;
        if clip.intersect(viewport.clip()).is_empty() {
            self.clear(retirement);
            return;
        }
        let density = self.choose_density(diagram, demand, viewport);
        if density <= 1.0 {
            self.clear(retirement);
            return;
        }
        self.density = density;
        let per_unit = fit * factor * density;
        let grid = diagram.grid(per_unit);
        let view = raster_view(viewport, clip, factor, density);
        self.themed
            .get_or_insert_with(|| diagram.themed(crate::theme::mermaid_colors(dark)));
        // a shared detail key can keep another pose's tree alive until the
        // last reload closure drops synchronously in detach.
        if self.namespace == 0 {
            self.namespace = NEXT_DETAIL.fetch_add(1, Ordering::Relaxed);
        }
        let mut wanted = [(ImageKey(0), 0, 0); VISIBLE];
        let mut count = 0;
        for (entry, (col, row)) in wanted.iter_mut().zip(grid.near(view, 0.0)) {
            let key = Pictures::tile_key(layout, dark, per_unit, (col, row))
                .derive(&[1121, self.namespace]);
            *entry = (key, col, row);
            count += 1;
        }
        let mut retired = RetiredTiles::default();
        self.admit(
            pictures,
            grid,
            (per_unit, factor * density),
            &wanted[..count],
            waker,
            &mut retired,
        );
        self.demand_current(pictures);
        self.draw_ready(pictures, viewport, clip, paint);
        if self.current.iter().all(|tile| tile.painted_ready)
            && self.current.len() == grid.near(view, 0.0).count()
        {
            Self::detach(&mut retired, self.fallback.drain(..));
        }
        retirement.submit(retired);
    }

    fn choose_density(&self, diagram: &Diagram, demand: Demand, viewport: &Viewport) -> f32 {
        let Demand { fit, factor, .. } = demand;
        let mut density = self.density.max(1.0);
        while viewport.zoom > density * 1.25 && density < 32.0 {
            density *= 2.0;
        }
        while viewport.zoom < density * 0.6 && density > 1.0 {
            density /= 2.0;
        }
        let bounds = viewport.visible_in(demand.clip);
        let mut per_unit = fit * factor * density;
        let mut grid = diagram.grid(per_unit);
        let view = |density: f32| {
            [
                bounds.x * factor * density,
                bounds.y * factor * density,
                (bounds.x + bounds.w) * factor * density,
                (bounds.y + bounds.h) * factor * density,
            ]
        };
        // exceptionally large windows lower density instead of dropping visible coverage.
        while grid.near(view(density), 0.0).take(VISIBLE + 1).count() > VISIBLE && density > 1.0 {
            density /= 2.0;
            per_unit = fit * factor * density;
            grid = diagram.grid(per_unit);
        }
        density
    }

    fn admit(
        &mut self,
        pictures: &Pictures,
        grid: ev_raster::diagram::Grid,
        (per_unit, pixels): (f32, f32),
        wanted: &[(ImageKey, u32, u32)],
        waker: &ev_host::Waker,
        retired: &mut RetiredTiles,
    ) {
        self.denied_at = None;
        let themed = self.themed.as_ref().expect("density has a theme");
        self.scratch.reserve(wanted.len());
        for tile in self.current.drain(..) {
            if wanted
                .iter()
                .any(|(key, _, _)| *key == tile.registration.key())
            {
                self.scratch.push(tile);
            } else if matches!(
                pictures.store().peek(tile.registration.key()),
                ImageState::Ready(_)
            ) {
                if self.fallback.len() == VISIBLE {
                    retired.detach(self.fallback.remove(0).registration);
                }
                self.fallback.push(tile);
            } else {
                // a loader can publish between peek and cancellation.
                retired.detach(tile.registration);
            }
        }
        std::mem::swap(&mut self.current, &mut self.scratch);
        // discard superseded pending owners before admitting the newest visible demand.
        for &(key, col, row) in wanted {
            if self
                .current
                .iter()
                .any(|tile| tile.registration.key() == key)
            {
                continue;
            }
            // sample before reserving so a racing release cannot be missed.
            let released = pictures.refinement.release_generation();
            let permit = pictures.refinement.reserve(waker).or_else(|| {
                // retained detail must not occupy the last admissions needed by
                // the newest demand; the overview remains available underneath.
                Self::detach(retired, self.fallback.drain(..));
                pictures.refinement.reserve(waker)
            });
            let Some(permit) = permit else {
                self.denied_at = Some(released);
                break;
            };
            let Some((x, y, w, h)) = grid.tile(col, row) else {
                continue;
            };
            let themed = Arc::clone(themed);
            #[cfg(feature = "probe")]
            let gate = pictures.refinement.gate.clone();
            let registration = pictures
                .store()
                .register_scoped(key, Some((w, h)), move |_| {
                    // the permit stays with a held loader even after its modal/registration retires.
                    let _permit = &permit;
                    #[cfg(feature = "probe")]
                    gate.wait();
                    pixels_of(themed.tile(per_unit, col, row)?)
                })
                .expect("refinement keys use scoped ownership");
            #[allow(clippy::cast_precision_loss)]
            let draw = ImageDraw::new(
                Rect::new(
                    x as f32 / pixels,
                    y as f32 / pixels,
                    w as f32 / pixels,
                    h as f32 / pixels,
                ),
                key,
            );
            self.current.push(Tile {
                registration,
                draw,
                status: super::observe::Status::Pending,
                painted_ready: false,
            });
        }
    }

    /// Paints owned detail without admitting or demanding tiles.
    pub(crate) fn draw_ready(
        &mut self,
        pictures: &Pictures,
        viewport: &Viewport,
        clip: Rect,
        mut paint: impl FnMut(ImageDraw),
    ) {
        for tile in self.fallback.iter_mut().chain(&mut self.current) {
            // remember the readiness actually used for this frame. a later
            // completion must still request paint even if admissions did not change.
            tile.painted_ready = matches!(
                pictures.store().peek(tile.registration.key()),
                ImageState::Ready(_)
            );
            if tile.painted_ready {
                let draw = viewport.refinement(tile.draw);
                if !draw.rect.intersect(clip).is_empty() {
                    paint(draw);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[global_allocator]
    static ALLOCATOR: ev_gauge::alloc::Counting = ev_gauge::alloc::Counting;

    fn hub() -> ev_live::Hub {
        ev_live::Hub::new(
            Arc::new(ev_live::Firehose::new(ev_live::Params {
                sessions: 0,
                ..Default::default()
            })),
            ev_live::Wakes::new(|| {}),
            ev_live::Config::default(),
        )
    }

    #[test]
    fn warm_refinement_reconciles_without_allocating() {
        use ev_draw::geom::{Point, Size};
        use ev_gauge::alloc::{installed, thread_counts};
        use std::time::Duration;

        assert!(installed());
        let pictures = Arc::new(Pictures::none());
        let diagram = Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B-->C").unwrap());
        let (w, h) = diagram.size();
        let mut view = Viewport::default();
        view.resize(Size::new(100.0, 80.0), Size::new(w, h));
        let center = Point::new(50.0, 40.0);
        view.magnify(3.0, center);
        let demand = Demand {
            layout: ImageKey(123),
            dark: false,
            fit: 1.0,
            factor: 1.0,
            clip: view.clip(),
        };
        let waker = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
        let mut tiles = Refinement::default();
        let hub = hub();
        let worker = crate::md_preview::Retirement::default();
        let retirement = worker.tiles(&hub);
        let mut draw = None;
        let mut paint = |view: &Viewport| {
            draw = None;
            tiles.paint(
                &pictures,
                &diagram,
                demand,
                view,
                &waker,
                retirement,
                |tile| {
                    draw = Some(tile);
                },
            );
            draw
        };
        paint(&view);
        assert!(pictures.store().wait_idle(Duration::from_secs(20)));
        paint(&view);
        let before = paint(&view).expect("warm tile");
        view.scroll((-1.0, 0.0));
        // count only the refinement pass; neither renderer nor draw sink allocates here.
        let start = thread_counts().0;
        #[cfg(feature = "probe")]
        let queued = worker.stats().queued;
        let after = paint(&view);
        #[cfg(feature = "probe")]
        assert_eq!(queued, worker.stats().queued, "warm tile does not enqueue");
        let allocations = thread_counts().0 - start;
        let after = after.expect("warm tile after pan");
        assert_eq!(before.key, after.key);
        assert!((before.rect.x - after.rect.x - 1.0).abs() < 0.01);
        assert_eq!(allocations, 0, "warm refinement allocations");
    }

    #[test]
    fn demand_only_admits_tiles_intersecting_the_effective_visible_clip() {
        use ev_draw::geom::{Point, Size};
        let pictures = Arc::new(Pictures::none());
        let diagram = Arc::new(
            ev_raster::diagram::layout("flowchart TD\nA-->B-->C-->D-->E-->F-->G-->H").unwrap(),
        );
        let (w, h) = diagram.size();
        let fit = 600.0 / h;
        let mut view = Viewport::inline(Size::new(w * fit, 600.0), Size::new(w * fit, 600.0));
        view.magnify(3.0, Point::new(0.0, 0.0));
        let clip = Rect::new(0.0, 0.0, view.clip().w, 40.0);
        let mut tiles = Refinement::default();
        let waker = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
        let hub = hub();
        let worker = crate::md_preview::Retirement::default();
        let retirement = worker.tiles(&hub);
        tiles.paint(
            &pictures,
            &diagram,
            Demand {
                layout: ImageKey(99),
                dark: true,
                fit,
                factor: 2.0,
                clip,
            },
            &view,
            &waker,
            retirement,
            |_| {},
        );
        assert!(!tiles.current.is_empty());
        for tile in &tiles.current {
            assert!(
                !view.refinement(tile.draw).rect.intersect(clip).is_empty(),
                "hidden row area cannot demand a tile"
            );
        }
        tiles.clear(retirement);
    }

    #[cfg(feature = "probe")]
    #[test]
    // density uses discrete powers of two; count exact level changes
    #[allow(clippy::float_cmp, clippy::too_many_lines)]
    fn alternating_density_and_superseded_pan_keep_held_work_bounded() {
        use ev_draw::geom::{Point, Size};
        use std::time::Duration;
        let pictures = Arc::new(Pictures::none());
        let diagram =
            Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B-->C-->D-->E-->F").unwrap());
        let mut view = Viewport::default();
        let (w, h) = diagram.size();
        let fit = (600.0 / w).min(400.0 / h).min(1.0);
        view.resize(Size::new(600.0, 400.0), Size::new(w * fit, h * fit));
        let gate = pictures.refinement.gate.clone();
        gate.hold(true);
        let waker = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
        let mut tiles = Refinement::default();
        let hub = hub();
        let worker = crate::md_preview::Retirement::default();
        let retirement = worker.tiles(&hub);
        view.magnify(4.0, Point::new(300.0, 200.0));
        let entered = gate.entered();
        tiles.paint(
            &pictures,
            &diagram,
            Demand {
                layout: ImageKey(1),
                dark: true,
                fit,
                factor: 2.0,
                clip: view.clip(),
            },
            &view,
            &waker,
            retirement,
            |_| panic!("held"),
        );
        gate.wait_entered(entered);
        assert!(!tiles.wants_frame(&pictures), "held tiles did not change");
        let mut transitions = 0;
        for n in 0..1000 {
            let prior = tiles.density;
            // cross 4 * 1.25 upward and 8 * 0.6 downward, not just jitter at 5x.
            let zoom = if n % 2 == 0 { 5.1 } else { 4.7 };
            view.magnify(zoom / view.zoom - 1.0, Point::new(300.0, 200.0));
            view.scroll((if n % 3 == 0 { 200.0 } else { -150.0 }, 0.0));
            tiles.paint(
                &pictures,
                &diagram,
                Demand {
                    layout: ImageKey(1),
                    dark: true,
                    fit,
                    factor: 2.0,
                    clip: view.clip(),
                },
                &view,
                &waker,
                retirement,
                |_| panic!("held"),
            );
            assert_eq!(tiles.density, if n % 2 == 0 { 8.0 } else { 4.0 });
            transitions += usize::from(tiles.density != prior);
            assert!(pictures.store().stats().entries <= VISIBLE * 2);
            assert!(pictures.refinement.used.load(Ordering::Acquire) <= ADMISSIONS);
        }
        assert_eq!(
            transitions, 1000,
            "both hysteresis thresholds crossed repeatedly"
        );
        let pose = (view.zoom, view.pan);
        tiles.clear(retirement);
        assert_eq!(pictures.store().stats().entries, 0);
        // a different modal can admit only the capacity not owned by held workers.
        tiles.paint(
            &pictures,
            &diagram,
            Demand {
                layout: ImageKey(2),
                dark: true,
                fit,
                factor: 2.0,
                clip: view.clip(),
            },
            &view,
            &waker,
            retirement,
            |_| panic!("held"),
        );
        assert!(pictures.refinement.used.load(Ordering::Acquire) <= ADMISSIONS);
        gate.hold(false);
        assert!(pictures.store().wait_idle(Duration::from_secs(20)));
        assert_eq!((view.zoom, view.pan), pose, "pixels never mutate pose");
        assert!(tiles.wants_frame(&pictures), "owned detail became ready");
        assert!(
            tiles.wants_frame(&pictures),
            "sampling must not consume readiness"
        );
        let mut drawn = 0;
        tiles.draw_ready(&pictures, &view, view.clip(), |_| drawn += 1);
        assert!(drawn > 0);
        assert!(!tiles.wants_frame(&pictures), "paint observed completion");
        tiles.clear(retirement);
        assert!(
            !tiles.wants_frame(&pictures),
            "retired owners do not affect paint"
        );
        assert_eq!(pictures.store().stats().entries, 0);
        assert_eq!(pictures.refinement.used.load(Ordering::Acquire), 0);
    }

    #[cfg(feature = "probe")]
    #[test]
    fn density_can_admit_with_old_pixels_held_at_full_admission() {
        use ev_draw::geom::{Point, Size};
        use std::time::{Duration, Instant};

        struct Unhold<'a>(&'a crate::md_preview::Retirement);
        impl Drop for Unhold<'_> {
            fn drop(&mut self) {
                self.0.hold(false);
            }
        }

        let pictures = Pictures::none();
        let hub = hub();
        let worker = crate::md_preview::Retirement::default();
        let retirement = worker.tiles(&hub);
        let diagram = Arc::new(ev_raster::diagram::layout("flowchart LR\nA-->B-->C").unwrap());
        let (w, h) = diagram.size();
        let mut view = Viewport::default();
        view.resize(Size::new(100.0, 80.0), Size::new(w, h));
        let center = Point::new(50.0, 40.0);
        view.magnify(3.0, center);
        let demand = Demand {
            layout: ImageKey(123),
            dark: false,
            fit: 1.0,
            factor: 1.0,
            clip: view.clip(),
        };
        let waker = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
        let mut tiles = Refinement::default();
        let paint = |tiles: &mut Refinement, view: &Viewport| {
            tiles.paint(
                &pictures,
                &diagram,
                demand,
                view,
                &waker,
                retirement,
                |_| {},
            );
        };
        paint(&mut tiles, &view);
        let limit = Duration::from_secs(20);
        assert!(pictures.store().wait_idle(limit));
        let old: Vec<_> = tiles
            .current
            .iter()
            .map(|tile| tile.registration.key())
            .collect();
        assert_ne!(old, []);
        assert!(
            old.iter()
                .all(|&key| matches!(pictures.store().peek(key), ImageState::Ready(_)))
        );
        let mut other = Refinement::default();
        paint(&mut other, &view);
        assert!(
            other
                .current
                .iter()
                .all(|tile| !old.contains(&tile.registration.key())),
            "each pose owns its own reload closures and themed tree"
        );
        assert!(pictures.store().wait_idle(limit));

        let held: Vec<_> = std::iter::from_fn(|| pictures.refinement.reserve(&waker)).collect();
        assert_eq!(pictures.refinement.used.load(Ordering::Acquire), ADMISSIONS);
        worker.hold(true);
        let unhold = Unhold(&worker);
        view.magnify(2.0, center);
        paint(&mut tiles, &view);
        assert!(old.iter().all(|&key| !pictures.store().contains(key)));
        assert!(worker.stats().pending_tile_bytes > 0);
        assert!(pictures.store().wait_idle(limit));
        assert!(
            tiles.current.iter().any(|tile| matches!(
                pictures.store().peek(tile.registration.key()),
                ImageState::Ready(_)
            )),
            "new density rasterizes while retirement is held"
        );
        assert_eq!(worker.stats().worker_drops, 0);
        let themed = Arc::downgrade(tiles.themed.as_ref().unwrap());
        tiles.clear(retirement);
        assert_eq!(
            themed.strong_count(),
            1,
            "the batch alone retains the themed tree"
        );
        assert_eq!(
            pictures.refinement.used.load(Ordering::Acquire),
            held.len() + other.current.len()
        );
        drop(unhold);
        let start = Instant::now();
        while worker.stats().worker_drops < 2 {
            assert!(start.elapsed() < limit, "worker did not retire two batches");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(worker.stats().pending_tile_bytes, 0);
        assert_eq!(themed.strong_count(), 0);
    }

    #[test]
    fn held_loaders_keep_admissions_after_registration_retirement() {
        let admissions = Admissions::default();
        let waker = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
        let owners: Vec<_> = (0..ADMISSIONS)
            .map(|_| admissions.reserve(&waker).unwrap())
            .collect();
        let held = Arc::clone(&owners[0]);
        assert!(admissions.reserve(&waker).is_none());
        drop(owners);
        let next: Vec<_> = (0..ADMISSIONS - 1)
            .map(|_| admissions.reserve(&waker).unwrap())
            .collect();
        assert!(admissions.reserve(&waker).is_none());
        drop(held);
        assert!(admissions.reserve(&waker).is_some());
        drop(next);
        assert_eq!(admissions.used.load(Ordering::Acquire), 0);
    }
}
