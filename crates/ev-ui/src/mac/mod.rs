//! The macOS presenter and the entry point that opens the first real
//! window. It uses only the safe APIs of `ev_host::mac` and
//! `ev_draw::metal`; it has no unsafe code.
//!
//! [`MetalPresenter`] draws into the window's layer (or, for perf cases,
//! into an offscreen texture). [`run`] builds the whole stack: Metal
//! device and buffers, arena, atlas, CoreText shaper, shape cache, the
//! prepare pool woken through the host's `Waker`, the renderer and the
//! [`Driver`], then runs the host loop.

use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::image::ImageStore;
use ev_draw::metal::{
    Device, MetalBlocks, MetalError, MetalRenderer, OffscreenTarget, Present, Target,
};
use ev_draw::render::RenderStats;
#[cfg(feature = "perf")]
use ev_draw::render::RenderTiming;
use ev_draw::text::{CoreTextShaper, DEFAULT_CACHE_BYTES, ShapeCache, Shaper};
use ev_host::mac::{is_confirmed_occluded, metal_layer};
use ev_host::{
    Command, Event, FrameKind, FrameTime, Handler, Host, Time, Window, WindowId, WindowOptions,
};

use crate::context::Context;
use crate::present::{Capture, Presenter};
use crate::surface::Pool;
use crate::{App, Driver, Theme};

#[cfg(test)]
mod shared_tests;

/// How long `capture` waits for the GPU before it gives up.
const CAPTURE_WAIT: Duration = Duration::from_secs(3);

/// Draws frames with Metal.
///
/// The first frame of a window configures its layer (device, pixel format)
/// once; later frames only render. A `Resize` frame is presented inside
/// the resize transaction, which blocks until the GPU has scheduled the
/// work. Presentation is tracked, so [`Presenter::presented_at`] works.
pub struct MetalPresenter {
    renderer: Rc<RefCell<MetalRenderer>>,
    /// The last submission by this presenter, excluding captures.
    serial: u64,
    shared: bool,
    /// The address of the layer that was configured.
    layer: Option<usize>,
    /// Draw here instead of into the window: perf cases.
    offscreen: Option<OffscreenTarget>,
    /// The target `capture` reads back, kept while the size holds.
    scratch: Option<OffscreenTarget>,
    covered: bool,
}

impl MetalPresenter {
    /// A presenter that draws into window layers. The device is the
    /// renderer's own; the parameter stays for the callers that pass it.
    pub fn new(_device: Device, mut renderer: MetalRenderer) -> Self {
        renderer.track_presentation(true);
        Self::with_renderer(Rc::new(RefCell::new(renderer)), false)
    }

    fn with_renderer(renderer: Rc<RefCell<MetalRenderer>>, shared: bool) -> Self {
        Self {
            renderer,
            serial: 0,
            shared,
            layer: None,
            offscreen: None,
            scratch: None,
            covered: false,
        }
    }

    /// A presenter that draws into an offscreen texture of `width` by
    /// `height` device pixels, whatever the window: for perf cases.
    pub fn offscreen(
        device: Device,
        renderer: MetalRenderer,
        width: usize,
        height: usize,
    ) -> Result<Self, MetalError> {
        let target = renderer.create_offscreen(width, height)?;
        let mut presenter = Self::new(device, renderer);
        presenter.offscreen = Some(target);
        Ok(presenter)
    }

    /// The renderer, for its counters. Release the borrow before driving
    /// a frame on this or any peer presenter.
    pub fn renderer(&self) -> Ref<'_, MetalRenderer> {
        self.renderer.borrow()
    }

    /// The renderer, mutably. Release the borrow before driving a frame on
    /// this or any peer presenter.
    pub fn renderer_mut(&mut self) -> RefMut<'_, MetalRenderer> {
        self.renderer.borrow_mut()
    }

    /// Waits until the GPU has finished every submitted frame, up to
    /// [`CAPTURE_WAIT`]; returns whether it did.
    pub fn wait_idle(&self) -> bool {
        let started = std::time::Instant::now();
        let renderer = self.renderer.borrow();
        while renderer.completed_serial() < renderer.submitted_serial() {
            if started.elapsed() > CAPTURE_WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        true
    }

    fn draw(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
        #[cfg(feature = "perf")] timing: Option<&mut RenderTiming>,
    ) -> RenderStats {
        self.covered = false;
        let mut renderer = self.renderer.borrow_mut();
        let present = if time.kind == FrameKind::Resize {
            Present::InTransaction
        } else {
            Present::Now
        };
        let layer;
        let (target, present) = if let Some(target) = &mut self.offscreen {
            (Target::Offscreen(target), Present::Now)
        } else {
            if time.kind != FrameKind::Resize && is_confirmed_occluded(window) {
                self.covered = true;
                return RenderStats {
                    skipped: true,
                    ..RenderStats::default()
                };
            }
            let Some(window_layer) = metal_layer(window) else {
                return RenderStats::default();
            };
            layer = window_layer;
            let key = std::ptr::from_ref(&*layer).addr();
            if self.layer != Some(key) {
                renderer.configure_layer(&layer);
                self.layer = Some(key);
            }
            (Target::Layer(&layer), present)
        };
        let previous = renderer.submitted_serial();
        #[cfg(feature = "perf")]
        let stats = if let Some(timing) = timing {
            let (stats, report) = renderer.render_measured(frame, palette, target, present);
            *timing = report;
            stats
        } else {
            renderer.render_to(frame, palette, target, present)
        };
        #[cfg(not(feature = "perf"))]
        let stats = renderer.render_to(frame, palette, target, present);
        let serial = renderer.submitted_serial();
        if serial != previous {
            self.serial = serial;
        }
        if let Some(error) = renderer.take_error() {
            // nothing above the presenter can act on it, and a frame is lost
            eprintln!("ev-ui: Metal skipped a frame: {error}");
        }
        stats
    }
}

impl Presenter for MetalPresenter {
    fn finish_frame(&mut self, frame: &mut Frame) {
        if self.covered {
            self.renderer.borrow_mut().discard_frame(frame);
        }
    }

    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> RenderStats {
        self.draw(
            frame,
            palette,
            window,
            time,
            #[cfg(feature = "perf")]
            None,
        )
    }

    #[cfg(feature = "perf")]
    fn present_measured(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> (RenderStats, Option<RenderTiming>) {
        let mut timing = RenderTiming::default();
        let stats = self.draw(frame, palette, window, time, Some(&mut timing));
        (stats, timing.atlas.is_some().then_some(timing))
    }

    fn serial(&self) -> u64 {
        self.serial
    }

    fn presented_at(&self, serial: u64) -> Option<Time> {
        let at = self.renderer.borrow().presented_time(serial)?;
        Some(Time::from_nanos(
            u64::try_from(at.as_nanos()).unwrap_or(u64::MAX),
        ))
    }

    fn gpu_time(&self) -> Option<Duration> {
        // the renderer's latest time is not associated with a submission ID
        if self.shared {
            return None;
        }
        self.renderer.borrow().last_gpu_time()
    }

    fn capture(&mut self, frame: &Frame, palette: &Palette) -> Option<Capture> {
        let (size, scale) = (frame.size(), frame.scale().0);
        // device pixels of a window are far below 2^24
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (w, h) = (
            (size.w * scale).round().max(1.0) as usize,
            (size.h * scale).round().max(1.0) as usize,
        );
        let mut renderer = self.renderer.borrow_mut();
        let fits = |t: &OffscreenTarget| t.width() == w && t.height() == h;
        if !self.scratch.as_ref().is_some_and(fits) {
            self.scratch = Some(renderer.create_offscreen(w, h).ok()?);
        }
        let target = self.scratch.as_mut()?;
        let submitted_before = renderer.submitted_serial();
        renderer.render_to(frame, palette, Target::Offscreen(target), Present::Now);
        if renderer.submitted_serial() == submitted_before {
            return None;
        }
        // the target waits for its own frame
        let bgra = target.read().ok()?;
        Some(Capture {
            width: u32::try_from(w).ok()?,
            height: u32::try_from(h).ok()?,
            bgra,
        })
    }
}

/// Everything `run` needs until the host has started.
struct Setup<F, T> {
    app: F,
    theme: T,
    options: WindowOptions,
    /// Font files the shaper registers before anything is shaped.
    fonts: Vec<&'static [u8]>,
}

/// Registers `fonts` with `shaper`, each once, before a font is requested.
/// A file the backend refuses is reported and skipped: text then draws in
/// the system font, which is a worse window and not a reason to stop.
fn register_fonts(shaper: &dyn Shaper, fonts: &[&'static [u8]]) {
    for (n, bytes) in fonts.iter().enumerate() {
        if let Err(error) = shaper.register(bytes) {
            eprintln!("ev-ui: font {n} not registered: {error}");
        }
    }
}

/// Builds the stack when the host starts, then forwards to the driver.
struct Launcher<A: App, F, T> {
    setup: Option<Setup<F, T>>,
    driver: Option<Driver<A, MetalPresenter>>,
}

fn pool_threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    (cores / 2).saturating_sub(1).max(2)
}

/// Opens one native window on a running macOS host and builds its driver.
/// Call on the main thread. `app` and `theme` receive the window's context
/// after font registration, with its initial scale and the host's appearance.
///
/// Each call builds independent drawing and preparation resources; keep
/// prepared chunks with the context that built them. Using a single host,
/// the drivers share its wake and the process image store.
///
/// Forward events for the returned driver's `window_id`; do not call its
/// `Handler::start`, which opens a window. Configure a distinct frame timer
/// for each driver before dispatch. The driver quits on unhandled close, so
/// a coordinator must handle secondary-window close requests itself.
pub fn open_driver<A: App>(
    host: &mut dyn Host,
    fonts: &[&'static [u8]],
    app: impl FnOnce(&Context) -> A,
    options: WindowOptions,
    theme: impl FnOnce(&Context) -> Theme,
) -> Result<Driver<A, MetalPresenter>, String> {
    let stack = MetalStack::new(host, fonts)?;
    let mut driver = stack.open_driver(host, app, options, theme);
    driver.presenter_mut().shared = false;
    Ok(driver)
}

/// Main-thread drawing resources for multiple drivers on one host.
///
/// Drivers made from this stack can draw the same retained chunks. They share
/// one Metal queue and completion timeline so a buffer used by any of them
/// stays alive until the GPU is finished with it. Input, layout, and layer
/// configuration remain local to each driver. Forward callbacks serially
/// through the host's handler (as the native and scripted hosts do). Do not
/// call a peer driver from within a frame callback: frame spans borrow arena
/// ranges through the end of the callback, including optional capture.
pub struct MetalStack {
    context: Context,
    renderer: Rc<RefCell<MetalRenderer>>,
}

impl MetalStack {
    /// Prepares drawing resources without opening any windows. The stack and
    /// its drivers must be used with this host, which receives prepare wakes.
    pub fn new(host: &dyn Host, fonts: &[&'static [u8]]) -> Result<Self, String> {
        let device = MetalRenderer::system_device().ok_or("no Metal device")?;
        let blocks = Arc::new(MetalBlocks::new(device.clone()));
        let arena = Arena::new(blocks.clone(), 1 << 22);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(CoreTextShaper::new());
        // before the pool, the context and the theme ask for any font
        register_fonts(&*shaper, fonts);
        let cache = Arc::new(ShapeCache::new(DEFAULT_CACHE_BYTES));
        let waker = host.waker();
        let wake = waker.clone();
        let pool = Arc::new(Pool::new(
            pool_threads(),
            Arc::clone(&shaper),
            atlas.clone(),
            arena.clone(),
            Arc::new(move || wake.wake()),
        ));
        let mut renderer = MetalRenderer::new(device, arena.clone(), blocks, atlas.clone())
            .map_err(|e| e.to_string())?;
        renderer.track_presentation(true);
        let images = ImageStore::process();
        let image_wake = waker.clone();
        images.set_waker(Arc::new(move || image_wake.wake()));
        renderer.set_images(&images);
        Ok(Self {
            context: Context {
                shaper,
                shapes: cache,
                atlas,
                arena,
                pool,
                scale: 1.0,
                waker,
                appearance: host.appearance(),
            },
            renderer: Rc::new(RefCell::new(renderer)),
        })
    }

    /// Opens a window and creates its dedicated driver. Both factories get the
    /// new window's scale and current appearance. Before dispatch, assign a
    /// distinct frame timer per driver and route events by window ID; handle
    /// secondary close requests in the coordinator, not the driver.
    pub fn open_driver<A: App>(
        &self,
        host: &mut dyn Host,
        app: impl FnOnce(&Context) -> A,
        options: WindowOptions,
        theme: impl FnOnce(&Context) -> Theme,
    ) -> Driver<A, MetalPresenter> {
        let window = host.open_window(options.clone());
        let cx = Context {
            scale: host.window(window).map_or(2.0, |w| w.scale()),
            appearance: host.appearance(),
            ..self.context.clone()
        };
        let mut driver = Driver::new(
            app(&cx),
            MetalPresenter::with_renderer(Rc::clone(&self.renderer), true),
            Arc::clone(&cx.shaper),
            cx.atlas.clone(),
            cx.arena.clone(),
            options,
            theme(&cx),
        );
        driver.adopt_window(window);
        driver
    }
}

impl<A, F, T> Handler for Launcher<A, F, T>
where
    A: App,
    F: FnOnce(&Context) -> A,
    T: FnOnce(&Context) -> Theme,
{
    fn start(&mut self, host: &mut dyn Host) {
        let result = self
            .setup
            .take()
            .ok_or_else(|| "started twice".to_owned())
            .and_then(|setup| {
                open_driver(host, &setup.fonts, setup.app, setup.options, setup.theme)
            });
        match result {
            Ok(driver) => self.driver = Some(driver),
            Err(message) => {
                eprintln!("ev-ui: cannot start: {message}");
                host.quit();
            }
        }
    }

    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
        if let Some(driver) = &mut self.driver {
            driver.event(host, window, event);
        }
    }

    fn wake(&mut self, host: &mut dyn Host) {
        if let Some(driver) = &mut self.driver {
            driver.wake(host);
        }
    }

    fn command(&mut self, host: &mut dyn Host, command: Command) {
        if let Some(driver) = &mut self.driver {
            driver.command(host, command);
        }
    }
}

/// Opens the window and runs the application until it quits, then exits
/// the process with status 0.
///
/// `app` builds the application and `theme` the theme once the stack is
/// up, each with the [`Context`] (the theme needs the shaper that draws it,
/// because a font id belongs to one shaper). The stack: a Metal device and
/// buffers, an arena of 2^22 instances per block, the atlas, the CoreText
/// shaper, a shape cache, a prepare pool of `max(2, cores / 2 - 1)`
/// threads that wakes the UI thread through the host's `Waker`, the
/// renderer, and the driver.
///
/// The window's `options` decide how frames are paced; their defaults are
/// the measured best (no frame lead, two drawables; see the Host section
/// of docs/ev-desk/README.md).
///
/// Must be called on the main thread. Without a Metal device it prints a
/// message and exits.
pub fn run<A: App + 'static>(
    app: impl FnOnce(&Context) -> A + 'static,
    options: WindowOptions,
    theme: impl FnOnce(&Context) -> Theme + 'static,
) -> ! {
    run_with_fonts(Vec::new(), app, options, theme)
}

/// [`run`] with application fonts: the shaper registers each of `fonts`
/// (the bytes of a TrueType or OpenType file) before `app` and `theme`
/// run, so both can ask for them by family name. With none, text uses the
/// system fonts, which is what [`run`] does.
pub fn run_with_fonts<A: App + 'static>(
    fonts: Vec<&'static [u8]>,
    app: impl FnOnce(&Context) -> A + 'static,
    options: WindowOptions,
    theme: impl FnOnce(&Context) -> Theme + 'static,
) -> ! {
    let launcher = Launcher {
        setup: Some(Setup {
            app,
            theme,
            options,
            fonts,
        }),
        driver: None,
    };
    ev_host::mac::run(launcher);
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use ev_draw::text::FixedShaper;

    use super::register_fonts;

    #[test]
    fn every_font_is_registered_once_in_order() {
        static A: [u8; 1] = [1];
        static B: [u8; 2] = [2, 2];
        register_fonts(&FixedShaper, &[&A, &B]);
        assert_eq!(FixedShaper::registered(), vec![&A[..], &B[..]]);
    }

    #[test]
    fn no_fonts_register_nothing() {
        register_fonts(&FixedShaper, &[]);
        assert_eq!(FixedShaper::registered().len(), 0);
    }

    #[test]
    fn a_refusing_backend_is_survived() {
        use ev_draw::atlas::{Bitmap, GlyphKey};
        use ev_draw::text::{FontId, FontMetrics, ShapedGlyph, Shaper, StyleRun};
        // refuses the default way: the loop reports and goes on
        struct Bare;
        impl Shaper for Bare {
            fn font(&self, _: &str, _: u16, _: bool) -> FontId {
                FontId(0)
            }
            fn metrics(&self, _: FontId) -> FontMetrics {
                FontMetrics {
                    ascent: 1.0,
                    descent: 0.0,
                    line_gap: 0.0,
                }
            }
            fn shape(&self, _: &str, _: &[StyleRun], _: &mut Vec<ShapedGlyph>) {}
            fn rasterize(&self, _: GlyphKey, _: &mut Bitmap) {}
        }
        register_fonts(&Bare, &[b"a", b"b"]);
    }
}
