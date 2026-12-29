//! only the expansion cases attach images and completion wakes. existing
//! matched-case world's assembly and sampling methods remain unchanged.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::geom::Rect;
use ev_draw::image::{ImageKey, ImageStore};
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, Waker, WindowOptions};
use ev_ui::{Context, Driver, NullPresenter, Presentation, surface::Pool};

use super::super::{Bench, CALM, HEIGHT, Present, Spec, WIDTH, World};
#[cfg(test)]
use super::inline_point;
use super::{Desk, inline_point_with};

#[cfg(test)]
mod tests;

const INLINE: u8 = 1;
const MODAL: u8 = 2;
const PHASE: u8 = 3;
const READY: u8 = 4;
const OBSERVE: u8 = 8;
const REJECTED: u8 = 16;

struct Readiness(Arc<AtomicU8>);
impl crate::meter::Script for Readiness {
    fn frame(
        &mut self,
        desk: &mut Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&crate::meter::FrameSample>,
    ) {
        let state = self.0.fetch_and(!OBSERVE, Ordering::AcqRel);
        if state & PHASE == 0 {
            return;
        }
        let ready = match state & PHASE {
            INLINE => {
                inline_point_with(desk, |key| desk.pictures.ready_layout(key).is_some()).is_some()
            }
            MODAL => {
                desk.observe_expansion();
                modal_ready(desk, ui.input().size.w, ui.input().size.h)
            }
            _ => false,
        };
        if ready {
            self.0.fetch_or(READY, Ordering::Release);
        } else {
            self.0.fetch_or(REJECTED, Ordering::Release);
            self.0.fetch_and(!READY, Ordering::Release);
            // a completed prepare may paint in this frame. its real wake
            // funds one later observation, without an idle polling loop.
            if state & OBSERVE != 0 {
                ui.request_frame();
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Expected {
    pub canvas: Rect,
    pub tiles: u32,
    pub fit: f32,
    pub key: ImageKey,
    size: (f32, f32),
}

fn expected(
    desk: &Desk,
    width: f32,
    height: f32,
    layout: impl FnOnce(ImageKey) -> Option<Arc<ev_raster::diagram::Diagram>>,
) -> Option<Expected> {
    let preview = desk.shown_preview()?;
    let row = *preview.document().ids.first()?;
    let key = preview.expansion_key(row)?;
    let scene = layout(key)?;
    // the picture is fitted inside the window's margin and drawn on the
    // dim over the whole window, with no panel around it
    let (_, _, fit) = crate::md_preview::expanded::fitted(scene.size(), (width, height));
    let grid = scene.grid(fit * 2.0);
    Some(Expected {
        canvas: Rect::new(0.0, 0.0, width, height),
        tiles: grid.cols * grid.rows,
        fit,
        key,
        size: scene.size(),
    })
}

fn modal_ready(desk: &Desk, width: f32, height: f32) -> bool {
    let Some(expected) = expected(desk, width, height, |key| desk.pictures.ready_layout(key))
    else {
        return false;
    };
    let Some(preview) = desk.shown_preview() else {
        return false;
    };
    let Some(view) = &preview.expanded else {
        return false;
    };
    let near = |a: f32, b: f32| (a - b).abs() <= 0.5;
    // the fitted picture, centred in the canvas, which is the window
    let (w, h) = expected.size;
    let (w, h) = (w * expected.fit, h * expected.fit);
    let canvas = expected.canvas;
    view.drawn.is_some_and(|picture| {
        near(picture.x, canvas.x + (canvas.w - w) / 2.0)
            && near(picture.y, canvas.y + (canvas.h - h) / 2.0)
            && near(picture.w, w)
            && near(picture.h, h)
    }) && view.pose_ready(expected.key, preview.document())
}

pub(super) struct ImageWorld<P: Present> {
    pub world: World<P>,
    pub images: ImageStore,
    received: Receiver<()>,
    slot: Arc<AtomicU8>,
    width: f32,
    drain: fn(&P) -> bool,
}

impl<P: Present> ImageWorld<P> {
    pub fn inline(&mut self) {
        self.phase(INLINE);
        self.wait("current inline ready canvas", false);
    }

    pub fn modal(&mut self) {
        self.wait("current fitted modal and resolved tiles", true);
    }

    pub fn arm_modal(&mut self, width: f32) {
        self.width = width;
        self.phase(MODAL);
    }

    fn phase(&mut self, phase: u8) {
        self.slot.fetch_and(OBSERVE, Ordering::AcqRel);
        self.slot.fetch_or(phase, Ordering::Release);
        self.world.nudge();
    }

    pub fn expected(&self) -> Expected {
        let desk = self.world.script.handler().app();
        expected(desk, self.width, HEIGHT, |key| {
            desk.pictures.fixture_ready_layout(key)
        })
        .expect("accepted diagram key")
    }

    pub fn pump(&mut self) -> u32 {
        let mut count = 0;
        let world = &mut self.world;
        loop {
            world.deliver();
            if !world
                .script
                .window(world.window)
                .is_some_and(ev_host::ScriptWindow::frame_requested)
            {
                break;
            }
            // an identical scene can reuse its pixels without reporting any
            // image counts. require fresh evidence on this requested frame.
            world.script.handler_mut().force_present();
            assert!(world.script.frame(world.window), "preview window closed");
            count += 1;
            assert!(
                count <= 400,
                "expansion fixture requested frames without converging"
            );
        }
        count
    }

    fn wait(&mut self, phase: &str, modal: bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.pump();
            let stats = self.world.stats().render;
            let ready = self.slot.load(Ordering::Acquire) & READY != 0;
            let visible = !modal
                || (ready && stats.images >= self.expected().tiles && stats.images_missing == 0);
            if ready && visible {
                assert!(!stats.skipped, "{phase}: renderer skipped its frame");
                assert_eq!(
                    self.world.script.handler().last_presentation(),
                    Some(Presentation::Submitted),
                    "{phase}: renderer did not submit its frame"
                );
                return;
            }
            // App may decline a raw known-size image wake after its own
            // states have settled. spend that actual completion once on
            // a render observation; a wake racing this clear stays set.
            if self.slot.fetch_and(!OBSERVE, Ordering::AcqRel) & OBSERVE != 0 {
                self.world.nudge();
                continue;
            }
            if let Err(error) = self
                .received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                panic!(
                    "{phase}: {error}; slot={} images={:?} frame={stats:?}; {}",
                    self.slot.load(Ordering::Acquire),
                    self.images.stats(),
                    self.diagnostic()
                );
            }
        }
    }

    fn diagnostic(&mut self) -> String {
        let Some(p) = self.world.desk().shown_preview() else {
            return "no preview".into();
        };
        let surface = p.view.surface();
        let mut images = Vec::new();
        for row in surface.shown_rows() {
            if let Some(chunk) = row.chunk {
                for image in chunk.images() {
                    let rect = Rect::new(
                        row.rect.x + image.rect.x,
                        row.rect.y + image.rect.y,
                        image.rect.w,
                        image.rect.h,
                    );
                    if !rect.intersect(surface.shown_viewport()).is_empty() || !image.is_valid() {
                        let state = match self.images.peek(image.key) {
                            ev_draw::image::ImageState::Ready(_) => "ready",
                            ev_draw::image::ImageState::Pending { .. } => "pending",
                            ev_draw::image::ImageState::Failed(_) => "failed",
                        };
                        images.push((image.key, image.is_valid(), rect, state));
                    }
                }
            }
        }
        format!(
            "shown={:?} asking={} drawn={} failed={:?} viewport={:?} row={:?} modal={:?} inline_images={images:?}",
            p.shown(),
            p.asking(),
            p.drawn(),
            p.failed(),
            p.view.surface().shown_viewport(),
            p.view.surface().shown_rows().next().map(|r| r.rect),
            p.expanded.as_ref().and_then(|v| v.drawn)
        )
    }

    fn try_idle(&self) -> bool {
        (self.drain)(self.world.script.handler().presenter())
    }

    pub fn idle(&self) {
        assert!(self.try_idle(), "expansion perf GPU completion timed out");
    }
}

impl<P: Present> Drop for ImageWorld<P> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // preserve the original failure while still attempting the drain.
            // neither a timeout nor another panic is successful completion.
            let drained =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.try_idle()));
            if !matches!(drained, Ok(true)) {
                eprintln!("expansion perf GPU drain failed during unwinding");
            }
        } else {
            self.idle();
        }
    }
}

fn build<P: Present>(
    shaper: Arc<dyn Shaper>,
    atlas: Atlas,
    arena: Arena,
    images: ImageStore,
    presenter: P,
    drain: fn(&P) -> bool,
) -> ImageWorld<P> {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    let (mut setup, firehose) = crate::showcase::setup(spec.params(), spec.follows);
    firehose.pause_live();
    setup.persist = None;
    setup.images = Some(images.clone());
    let (sent, received) = channel();
    let slot = Arc::new(AtomicU8::new(0));
    let mut script = Script::with_waker(|forward| {
        let pending = Arc::new(AtomicBool::new(false));
        let rearm = Arc::clone(&pending);
        let observed = Arc::clone(&slot);
        let waker = Waker::new(
            pending,
            Arc::new(move || {
                rearm.store(false, Ordering::Release);
                observed.fetch_or(OBSERVE, Ordering::Release);
                forward.wake();
                let _ = sent.send(());
            }),
        );
        let complete = waker.clone();
        let pool = Arc::new(Pool::new(
            0,
            Arc::clone(&shaper),
            atlas.clone(),
            arena.clone(),
            Arc::new(move || complete.wake()),
        ));
        let context = Context {
            shaper: Arc::clone(&shaper),
            shapes: Arc::new(ShapeCache::new(ev_draw::text::DEFAULT_CACHE_BYTES)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool,
            scale: 2.0,
            waker,
            appearance: Appearance::Dark,
        };
        let mut desk = Desk::new(&context, setup);
        desk.set_script(Box::new(Readiness(Arc::clone(&slot))));
        let theme = desk.theme();
        Driver::new(
            desk,
            presenter,
            shaper,
            atlas,
            arena,
            WindowOptions {
                size: (WIDTH, HEIGHT),
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let pool = Arc::clone(&script.handler().app().cx.pool);
    let window = script.windows()[0];
    script.send(
        window,
        Event::Resized {
            size: (WIDTH, HEIGHT),
            scale: 2.0,
        },
    );
    ImageWorld {
        world: World {
            script,
            window,
            pool,
            _firehose: firehose,
            clock: None,
        },
        images,
        received,
        slot,
        width: WIDTH,
        drain,
    }
}

impl ImageWorld<NullPresenter> {
    pub fn null() -> Self {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 20);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let images = ImageStore::new();
        let renderer =
            NullRenderer::new(arena.clone(), heap, atlas.clone()).with_images(images.clone());
        eprintln!("preview expansion backend: NullRenderer/FixedShaper");
        build(
            shaper,
            atlas,
            arena,
            images,
            NullPresenter(renderer),
            |_| true,
        )
    }
}

#[cfg(target_os = "macos")]
impl ImageWorld<ev_ui::MetalPresenter> {
    pub fn metal() -> Option<Self> {
        use ev_draw::metal::{MetalBlocks, MetalRenderer};
        use ev_draw::text::CoreTextShaper;
        let device = MetalRenderer::system_device()?;
        let blocks = Arc::new(MetalBlocks::new(device.clone()));
        let arena = Arena::new(blocks.clone(), 1 << 22);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(CoreTextShaper::new());
        let images = ImageStore::new();
        let mut renderer =
            MetalRenderer::new(device.clone(), arena.clone(), blocks, atlas.clone()).ok()?;
        renderer.set_images(&images);
        let presenter = ev_ui::MetalPresenter::offscreen(device, renderer, 2400, 1600).ok()?;
        eprintln!("preview expansion backend: offscreen Metal/CoreText");
        Some(build(
            shaper,
            atlas,
            arena,
            images,
            presenter,
            ev_ui::MetalPresenter::wait_idle,
        ))
    }
}
