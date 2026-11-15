//! The macOS presenter and the entry point that opens the first real
//! window. It uses only the safe APIs of `ev_host::mac` and
//! `ev_draw::metal`; it has no unsafe code.
//!
//! [`MetalPresenter`] draws into the window's layer (or, for perf cases,
//! into an offscreen texture). [`run`] builds the whole stack: Metal
//! device and buffers, arena, atlas, CoreText shaper, shape cache, the
//! prepare pool woken through the host's `Waker`, the renderer and the
//! [`Driver`], then runs the host loop.

use std::sync::Arc;
use std::time::Duration;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::metal::{
    Device, MetalBlocks, MetalError, MetalRenderer, Present, Target, create_target, read_target,
};
use ev_draw::render::RenderStats;
use ev_draw::text::{CoreTextShaper, DEFAULT_CACHE_BYTES, ShapeCache, Shaper};
use ev_host::mac::metal_layer;
use ev_host::{
    Command, Event, FrameKind, FrameTime, Handler, Host, Time, Window, WindowId, WindowOptions,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTLTexture;

use crate::context::Context;
use crate::present::{Capture, Presenter};
use crate::surface::Pool;
use crate::{App, Driver, Theme};

/// How long `capture` waits for the GPU before it gives up.
const CAPTURE_WAIT: Duration = Duration::from_secs(3);

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// Draws frames with Metal.
///
/// The first frame of a window configures its layer (device, pixel format)
/// once; later frames only render. A `Resize` frame is presented inside
/// the resize transaction, which blocks until the GPU has scheduled the
/// work. Presentation is tracked, so [`Presenter::presented_at`] works.
pub struct MetalPresenter {
    renderer: MetalRenderer,
    device: Device,
    /// The address of the layer that was configured.
    layer: Option<usize>,
    /// Draw here instead of into the window: perf cases.
    offscreen: Option<Texture>,
    /// The texture `capture` reads back, kept while the size holds.
    scratch: Option<Texture>,
}

impl MetalPresenter {
    /// A presenter that draws into window layers.
    pub fn new(device: Device, mut renderer: MetalRenderer) -> Self {
        renderer.track_presentation(true);
        Self {
            renderer,
            device,
            layer: None,
            offscreen: None,
            scratch: None,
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
        let texture = create_target(&device, width, height)?;
        let mut presenter = Self::new(device, renderer);
        presenter.offscreen = Some(texture);
        Ok(presenter)
    }

    /// The renderer, for its counters.
    pub fn renderer(&self) -> &MetalRenderer {
        &self.renderer
    }

    /// The renderer, mutably.
    pub fn renderer_mut(&mut self) -> &mut MetalRenderer {
        &mut self.renderer
    }

    /// Waits until the GPU has finished every submitted frame, up to
    /// [`CAPTURE_WAIT`]; returns whether it did.
    pub fn wait_idle(&self) -> bool {
        let started = std::time::Instant::now();
        while self.renderer.completed_serial() < self.renderer.submitted_serial() {
            if started.elapsed() > CAPTURE_WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        true
    }
}

impl Presenter for MetalPresenter {
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> RenderStats {
        let present = if time.kind == FrameKind::Resize {
            Present::InTransaction
        } else {
            Present::Now
        };
        let stats = if let Some(texture) = &self.offscreen {
            self.renderer
                .render_to(frame, palette, Target::Texture(texture), Present::Now)
        } else {
            let Some(layer) = metal_layer(window) else {
                return RenderStats::default();
            };
            let key = std::ptr::from_ref(&*layer).addr();
            if self.layer != Some(key) {
                self.renderer.configure_layer(&layer);
                self.layer = Some(key);
            }
            self.renderer
                .render_to(frame, palette, Target::Layer(&layer), present)
        };
        if let Some(error) = self.renderer.take_error() {
            // nothing above the presenter can act on it, and a frame is lost
            eprintln!("ev-ui: Metal skipped a frame: {error}");
        }
        stats
    }

    fn serial(&self) -> u64 {
        self.renderer.submitted_serial()
    }

    fn presented_at(&self, serial: u64) -> Option<Time> {
        let at = self.renderer.presented_time(serial)?;
        Some(Time::from_nanos(
            u64::try_from(at.as_nanos()).unwrap_or(u64::MAX),
        ))
    }

    fn gpu_time(&self) -> Option<Duration> {
        self.renderer.last_gpu_time()
    }

    fn capture(&mut self, frame: &Frame, palette: &Palette) -> Option<Capture> {
        let (size, scale) = (frame.size(), frame.scale().0);
        // device pixels of a window are far below 2^24
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (w, h) = (
            (size.w * scale).round().max(1.0) as usize,
            (size.h * scale).round().max(1.0) as usize,
        );
        let fits = |t: &Texture| t.width() == w && t.height() == h;
        if !self.scratch.as_ref().is_some_and(fits) {
            self.scratch = Some(create_target(&self.device, w, h).ok()?);
        }
        let texture = self.scratch.as_ref()?;
        self.renderer
            .render_to(frame, palette, Target::Texture(texture), Present::Now);
        if !self.wait_idle() {
            return None;
        }
        let texture = self.scratch.as_ref()?;
        Some(Capture {
            width: u32::try_from(w).ok()?,
            height: u32::try_from(h).ok()?,
            bgra: read_target(texture),
        })
    }
}

/// Everything `run` needs until the host has started.
struct Setup<F, T> {
    app: F,
    theme: T,
    options: WindowOptions,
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

impl<A, F, T> Launcher<A, F, T>
where
    A: App,
    F: FnOnce(&Context) -> A,
    T: FnOnce(&Context) -> Theme,
{
    fn build(&mut self, host: &mut dyn Host) -> Result<(), String> {
        let setup = self.setup.take().ok_or("started twice")?;
        let device = MetalRenderer::system_device().ok_or("no Metal device")?;
        let blocks = Arc::new(MetalBlocks::new(device.clone()));
        let arena = Arena::new(blocks.clone(), 1 << 22);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(CoreTextShaper::new());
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
        let renderer = MetalRenderer::new(device.clone(), arena.clone(), blocks, atlas.clone())
            .map_err(|e| e.to_string())?;
        // the window opens first: the application wants its scale
        let window = host.open_window(setup.options.clone());
        let scale = host.window(window).map_or(2.0, |w| w.scale());
        let cx = Context {
            shaper: Arc::clone(&shaper),
            shapes: cache,
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool,
            scale,
            waker,
            appearance: host.appearance(),
        };
        let app = (setup.app)(&cx);
        let theme = (setup.theme)(&cx);
        let presenter = MetalPresenter::new(device, renderer);
        let mut driver = Driver::new(app, presenter, shaper, atlas, arena, setup.options, theme);
        driver.adopt_window(window);
        self.driver = Some(driver);
        Ok(())
    }
}

impl<A, F, T> Handler for Launcher<A, F, T>
where
    A: App,
    F: FnOnce(&Context) -> A,
    T: FnOnce(&Context) -> Theme,
{
    fn start(&mut self, host: &mut dyn Host) {
        if let Err(message) = self.build(host) {
            eprintln!("ev-ui: cannot start: {message}");
            host.quit();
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
    let launcher = Launcher {
        setup: Some(Setup {
            app,
            theme,
            options,
        }),
        driver: None,
    };
    ev_host::mac::run(launcher);
    std::process::exit(0)
}
