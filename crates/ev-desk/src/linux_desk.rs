//! Experimental SDL/X11 Desk preview and offscreen diagnostic runner.

#[cfg(all(target_os = "linux", feature = "linux-sdl-capture"))]
#[path = "bin/linux_capture/capture_writer.rs"]
mod capture_writer;
#[cfg(all(target_os = "linux", feature = "linux-sdl-capture"))]
#[path = "bin/linux_capture/live.rs"]
mod live;
#[cfg(all(target_os = "linux", feature = "linux-sdl-capture"))]
#[path = "bin/linux_capture/metrics.rs"]
mod metrics;
#[cfg(target_os = "linux")]
#[path = "bin/linux_capture/packet.rs"]
mod packet;
#[cfg(target_os = "linux")]
#[path = "bin/linux_capture/presenter.rs"]
mod presenter;
#[cfg(target_os = "linux")]
#[path = "bin/linux_capture/raster.rs"]
mod raster;
#[cfg(all(target_os = "linux", feature = "linux-sdl-capture"))]
#[path = "bin/linux_capture/replay.rs"]
mod replay;
#[cfg(target_os = "linux")]
#[path = "bin/linux_capture/term_probe.rs"]
mod term_probe;
#[cfg(all(target_os = "linux", feature = "linux-sdl-capture"))]
#[path = "bin/linux_capture/timeline.rs"]
mod timeline;
#[cfg(all(target_os = "linux", feature = "linux-egl-capture"))]
#[path = "bin/linux_capture/worker.rs"]
mod worker;

#[cfg(target_os = "linux")]
// keep diagnostic setup, measurement, and teardown in execution order.
#[allow(clippy::too_many_lines)]
pub fn capture() -> Result<(), Box<dyn std::error::Error>> {
    use ev_desk::app::Desk;
    use ev_desk::chrome::gallery::Section;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
    use ev_host::{Appearance, Event, Script, WindowOptions};
    use ev_ui::{Context, Driver, surface::Pool};
    use std::os::unix::fs::FileTypeExt;
    use std::sync::Arc;

    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, section, theme, width] = args.as_slice() else {
        return Err(
            "usage: linux_capture OUT.png controls|composers|changes|changes-history|images|hit-probe|feed|terminal|terminal-top|session light|dark WIDTH".into(),
        );
    };
    let pulls = matches!(
        section.as_str(),
        "changes-pulls" | "changes-pulls-empty" | "changes-pulls-denied"
    );
    if pulls && !cfg!(feature = "probe") {
        return Err("pull request capture requires the probe feature".into());
    }
    let real_session = section == "session";
    let terminal_busy = section == "terminal-top";
    let terminal = terminal_busy || section == "terminal";
    let section = match section.as_str() {
        "controls" => Some(Section::Buttons),
        "composers" => Some(Section::Composers),
        "changes"
        | "changes-history"
        | "changes-pulls"
        | "changes-pulls-empty"
        | "changes-pulls-denied" => Some(Section::Changes),
        "images" => Some(Section::Images),
        "hit-probe" => Some(Section::HitProbe),
        "feed" | "terminal" | "terminal-top" | "session" => None,
        _ => {
            return Err(
                "expected controls, composers, changes, changes-history, images, hit-probe, feed, terminal, terminal-top or session"
                    .into(),
            );
        }
    };
    let (dark, appearance) = match theme.as_str() {
        "light" => (false, Appearance::Light),
        "dark" => (true, Appearance::Dark),
        _ => return Err("expected light or dark".into()),
    };
    let replay = std::env::var_os("EV_LINUX_GL_PACKET");
    let series = std::env::var_os("EV_LINUX_GL_SERIES").map(std::path::PathBuf::from);
    if replay.is_some() && section == Some(Section::Changes) {
        return Err("legacy GL packet verifier does not draw Changes segments".into());
    }
    if series.is_some() && section.is_some() {
        return Err("EV_LINUX_GL_SERIES requires the feed scenario".into());
    }
    let worker_override: Option<usize> = std::env::var("EV_LINUX_PREPARE_WORKERS")
        .ok()
        .map(|v| v.parse())
        .transpose()?;
    let step_us: u64 = std::env::var("EV_LINUX_EGL_STEP_US")
        .ok()
        .map_or(Ok(0), |v| v.parse())?;
    let neutral = std::env::var_os("EV_LINUX_NEUTRAL_SNAPSHOT").is_some();
    let trace_at: usize = std::env::var("EV_LINUX_ALLOC_TRACE_AT")
        .ok()
        .map_or(Ok(0), |v| v.parse())?;
    if trace_at > 24 || (trace_at != 0 && section.is_some()) {
        return Err("allocation tracing can sample one feed gesture, 1..=24".into());
    }
    let width: u16 = width.parse()?;
    if !(420..=1600).contains(&width) {
        return Err("capture width must be 420..=1600 points".into());
    }

    let height: u16 = std::env::var("EV_LINUX_CAPTURE_HEIGHT")
        .ok()
        .map_or(Ok(800), |v| v.parse())?;
    if !(360..=1600).contains(&height) {
        return Err("capture height must be 360..=1600 points".into());
    }

    let direct = std::env::var_os("EV_LINUX_DIRECT_EGL").is_some();
    let sdl = std::env::var_os("EV_LINUX_SDL").is_some();
    let quarters: u16 = match std::env::var("EV_LINUX_CAPTURE_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("1") => 4,
        Ok("1.25") => 5,
        Ok("1.5") => 6,
        Ok("2") => 8,
        _ => return Err("capture scale must be 1, 1.25, 1.5 or 2".into()),
    };
    if sdl && quarters != 4 {
        return Err(
            "fractional/HiDPI capture is offscreen only; SDL still needs a 1x drawable".into(),
        );
    }
    let scale = f32::from(quarters) / 4.0;
    let pixels = |points: u16| (u32::from(points) * u32::from(quarters) + 2) / 4;
    let (pixel_width, pixel_height) = (pixels(width), pixels(height));
    if sdl && !cfg!(feature = "linux-sdl-capture") {
        return Err("EV_LINUX_SDL needs feature linux-sdl-capture".into());
    }
    if sdl && !direct {
        return Err("EV_LINUX_SDL needs EV_LINUX_DIRECT_EGL".into());
    }
    let live_ms: u64 = std::env::var("EV_LINUX_SDL_LIVE_MS")
        .ok()
        .map_or(Ok(0), |v| v.parse())?;
    if live_ms > 300_000 || (live_ms != 0 && (!sdl || step_us != 0 || trace_at != 0)) {
        return Err("SDL live mode requires its drawable, no scorer, and at most 300000 ms".into());
    }
    // Interactive windows should not rasterize and prepare feed rows on
    // the foreground. Keep the offscreen default deterministic; zero is
    // available explicitly as an A/B control.
    let workers = worker_override.unwrap_or(if live_ms == 0 { 0 } else { 2 });
    if workers > 8 || step_us > 50_000 {
        return Err(
            "diagnostic bounds: up to 8 prepare workers and 50,000 microseconds per step".into(),
        );
    }
    if series.is_some() && (workers != 0 || neutral) {
        return Err(
            "frame tape uses the deterministic inline pool and original pointer pose".into(),
        );
    }
    // The live session can contain private output. No startup image or
    // layout export; F12 is a deliberate capture to a local path.
    let skip_start_capture =
        real_session || std::env::var_os("EV_LINUX_SDL_NO_START_CAPTURE").is_some();
    let socket = if real_session {
        if live_ms == 0
            || series.is_some()
            || replay.is_some()
            || std::env::var_os("EV_LINUX_SDL_REPLAY_COUNT").is_some()
            || std::env::var_os("EV_LINUX_SDL_TRACE").is_some()
        {
            return Err("session requires live SDL and no replay, trace, or packet export".into());
        }
        let socket = std::path::PathBuf::from(
            std::env::var_os("EV_LINUX_SESSION_SOCKET")
                .ok_or("session requires EV_LINUX_SESSION_SOCKET")?,
        );
        if !socket.is_absolute()
            || !std::fs::metadata(&socket).is_ok_and(|m| m.file_type().is_socket())
        {
            return Err(
                "EV_LINUX_SESSION_SOCKET must name an existing absolute Unix socket".into(),
            );
        }
        Some(socket)
    } else {
        None
    };
    if skip_start_capture && live_ms == 0 {
        return Err("no-start-capture requires native live mode".into());
    }
    let pipelined = std::env::var_os("EV_LINUX_EGL_PIPELINE").is_some();
    let test_hold = std::env::var_os("EV_LINUX_EGL_TEST_HOLD").is_some();
    if (pipelined && !direct) || (test_hold && !pipelined) {
        return Err("use DIRECT_EGL before PIPELINE, and PIPELINE before TEST_HOLD".into());
    }
    if direct && (replay.is_some() || series.is_some()) {
        return Err("direct EGL cannot be used as the CPU packet witness".into());
    }
    let graphics_worker = std::env::var_os("EV_LINUX_GRAPHICS_WORKER").is_some();
    let selection_replay = std::env::var_os("EV_LINUX_SDL_SELECTION_REPLAY").is_some();
    if selection_replay
        && !(sdl
            && graphics_worker
            && section.is_none()
            && !terminal
            && !real_session
            && live_ms >= 3_500
            && skip_start_capture
            && !neutral)
    {
        return Err("selection replay requires the synthetic native feed, a graphics worker, no capture, and 3500 ms".into());
    }
    let fault_us: u64 = std::env::var("EV_LINUX_GRAPHICS_PAUSE_US")
        .ok()
        .map_or(Ok(0), |v| v.parse())?;
    if (graphics_worker && (!direct || pipelined))
        || fault_us > 50_000
        || (fault_us != 0 && !graphics_worker)
    {
        return Err(
            "graphics-worker needs DIRECT_EGL, not PIPELINE; pause is bounded to 50000 us".into(),
        );
    }
    if section == Some(Section::HitProbe) && !(sdl && graphics_worker && live_ms != 0) {
        return Err("hit-probe needs a live SDL graphics worker".into());
    }
    let graphics_wake = Arc::new(std::sync::OnceLock::<ev_host::Waker>::new());
    let atlas_page = std::env::var("EV_LINUX_ATLAS_PAGE")
        .ok()
        .map(|v| v.parse::<u16>())
        .transpose()?;
    let atlas = if let Some(edge) = atlas_page {
        if !matches!(edge, 256 | 512 | 1024 | 2048) || !direct {
            return Err("atlas page lab needs direct GL and edge 256, 512, 1024 or 2048".into());
        }
        Atlas::new(edge)
    } else {
        Atlas::default()
    };
    let image_fixture = section == Some(Section::Images);
    if image_fixture && !direct {
        return Err("the separate-image gallery needs the direct or worker GL backend".into());
    }
    let images = if image_fixture {
        use ev_desk::chrome::gallery::LAB_IMAGE_KEY;
        use ev_draw::image::{ImageState, ImageStore, Pixels};
        use ev_raster::decode::{Limits, Target, decode};
        let store = ImageStore::new();
        let bytes = include_bytes!("../../../perf/linux-desk/evidence/native-resize-narrow.png");
        store.request(LAB_IMAGE_KEY, move |ctx| {
            let image = decode(bytes, &Limits::default(), Target::default(), |w, h| {
                ctx.set_size(w, h);
            })?;
            if image.premultiplied {
                Pixels::from_premultiplied(image.width, image.height, image.rgba)
            } else {
                Pixels::from_straight(image.width, image.height, image.rgba)
            }
        });
        // Proof only: all builds start with the same ready decoded
        // asset. ImageStore did the decode on its workers, before opening
        // the interactive window.
        if !store.wait_idle(std::time::Duration::from_secs(2))
            || !matches!(store.peek(LAB_IMAGE_KEY), ImageState::Ready(_))
        {
            return Err("lab image fixture did not decode".into());
        }
        Some(store)
    } else if real_session {
        Some(ev_draw::image::ImageStore::new())
    } else {
        None
    };
    let (arena, mut backend) = if direct {
        #[cfg(feature = "linux-egl-capture")]
        {
            use ev_draw::linux_egl::{RetainedBlocks, RetainedGl};
            let blocks = Arc::new(RetainedBlocks::default());
            let arena = Arena::new(blocks.clone(), ev_draw::arena::DEFAULT_BLOCK_CAPACITY);
            if graphics_worker {
                let signal = graphics_wake.clone();
                let size = (i32::try_from(pixel_width)?, i32::try_from(pixel_height)?);
                let config = ev_draw::linux_egl::GraphicsConfig {
                    blocks,
                    arena: arena.clone(),
                    atlas: atlas.clone(),
                    pixel_size: size,
                    delay: std::time::Duration::from_micros(fault_us),
                    images: images.clone(),
                    native_swap_first: sdl && std::env::var_os("EV_LINUX_X11_SWAP_FIRST").is_some(),
                };
                let notify = move || {
                    if let Some(wake) = signal.get() {
                        wake.wake();
                    }
                };
                #[cfg(feature = "linux-sdl-capture")]
                let renderer = if sdl {
                    // SAFETY: this dedicated diagnostic main has not used
                    // SDL or Xlib; the worker's owner is the only window.
                    #[allow(unsafe_code)]
                    let native = unsafe {
                        ev_draw::linux_egl::GraphicsWorker::start_x11(
                            config.clone(),
                            notify.clone(),
                        )
                    }
                    .map_err(std::io::Error::other)?;
                    Some(native)
                } else {
                    None
                };
                #[cfg(not(feature = "linux-sdl-capture"))]
                let renderer = None;
                let renderer = match renderer {
                    Some(renderer) => renderer,
                    None => ev_draw::linux_egl::GraphicsWorker::start(config, notify)
                        .map_err(std::io::Error::other)?,
                };
                let target = if sdl {
                    "native SDL/X11"
                } else {
                    "surfaceless EGL"
                };
                println!("separate graphics worker: {target}; diagnostic delay={fault_us} us");
                (
                    arena,
                    presenter::Backend::Worker(Box::new(worker::Worker::new(
                        renderer,
                        usize::try_from(pixel_width)?,
                        usize::try_from(pixel_height)?,
                        sdl,
                    ))),
                )
            } else {
                #[cfg(feature = "linux-sdl-capture")]
                let renderer = if sdl {
                    let (renderer, driver) = RetainedGl::new_sdl(
                        blocks.clone(),
                        arena.clone(),
                        atlas.clone(),
                        i32::try_from(pixel_width)?,
                        i32::try_from(pixel_height)?,
                    )
                    .map_err(std::io::Error::other)?;
                    println!(
                        "SDL video driver: {driver}; timed swaps are not presentation feedback"
                    );
                    Some(renderer)
                } else {
                    None
                };
                #[cfg(not(feature = "linux-sdl-capture"))]
                let renderer: Option<RetainedGl> = None;
                let renderer = match renderer {
                    Some(renderer) => renderer,
                    None => RetainedGl::new(
                        blocks,
                        arena.clone(),
                        atlas.clone(),
                        i32::try_from(pixel_width)?,
                        i32::try_from(pixel_height)?,
                    )
                    .map_err(std::io::Error::other)?,
                };
                let renderer = if let Some(images) = images.clone() {
                    renderer.with_images(images)
                } else {
                    renderer
                };
                println!("direct retained EGL: {}", renderer.adapter());
                let backend = presenter::Backend::Gl(Box::new(presenter::Direct {
                    renderer,
                    width: usize::try_from(pixel_width)?,
                    height: usize::try_from(pixel_height)?,
                    measuring: false,
                    frames: Vec::with_capacity(32),
                    allocations: [0; 2],
                    pipelined,
                    test_hold: 0,
                    retry: false,
                    skipped: 0,
                    high_water: 0,
                    completions: Vec::with_capacity(32),
                    #[cfg(feature = "linux-sdl-capture")]
                    live: None,
                }));
                (arena, backend)
            }
        }
        #[cfg(not(feature = "linux-egl-capture"))]
        return Err("EV_LINUX_DIRECT_EGL needs feature linux-egl-capture".into());
    } else {
        let blocks = Arc::new(HeapBlocks::new());
        let arena = Arena::new(blocks.clone(), 1 << 18);
        (
            arena,
            presenter::Backend::Cpu(Box::new(raster::Raster::new(
                blocks,
                atlas.clone(),
                replay.is_some() || series.is_some(),
            ))),
        )
    };
    let reuse = std::env::var_os("EV_LINUX_SHAPE_REUSE").is_some();
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new().with_plan_reuse(reuse));
    let feed = section.is_none() && !terminal && !real_session;
    let follows = usize::from(feed || terminal);
    let mut setup = if let Some(socket) = socket {
        let config = ev_live::ClientConfig::default().socket(socket);
        let client = config.client_id.clone();
        let terminals = ev_live::ClientTerminals::new(&config);
        let mut setup = ev_desk::app::Setup::new(Arc::new(ev_live::ClientSource::new(config)));
        setup.config.client = client.into();
        setup.terminals = Some(Arc::new(terminals));
        if let Ok(id) = std::env::var("EV_LINUX_SESSION_ID")
            && !id.is_empty()
        {
            setup.launch = ev_desk::cli::Launch::Local(id);
        }
        setup
    } else {
        let (setup, firehose) = ev_desk::showcase::setup(
            ev_live::Params {
                sessions: follows,
                replay_events: if feed { 5_000 } else { 0 },
                summary_changes_per_sec: 0.0,
                events_per_sec: 0.0,
                ..ev_live::Params::default()
            },
            follows,
        );
        firehose.pause_live();
        setup
    };
    setup.gallery = section;
    setup.images = images;
    setup.forced_dark = Some(dark);
    let size = (f32::from(width), f32::from(height));
    // Without a live frontend the scripted runner keeps its original
    // deterministic wake behavior.
    let signal: Arc<dyn Fn() + Send + Sync> = {
        #[cfg(feature = "linux-sdl-capture")]
        if live_ms != 0 {
            let wake = backend.enable_window_events()?;
            Arc::new(move || wake.signal())
        } else {
            Arc::new(|| {})
        }
        #[cfg(not(feature = "linux-sdl-capture"))]
        {
            let _ = &mut backend;
            Arc::new(|| {})
        }
    };
    let mut script = Script::with_wake_signal(signal, |waker| {
        if graphics_worker {
            let _ = graphics_wake.set(waker.clone());
        }
        let wake = waker.clone();
        let pool = if workers == 0 {
            Pool::inline(shaper.clone(), atlas.clone(), arena.clone())
        } else {
            Pool::new(
                workers,
                shaper.clone(),
                atlas.clone(),
                arena.clone(),
                Arc::new(move || wake.wake()),
            )
        };
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::new(pool),
            scale,
            appearance,
            waker,
        };
        let desk = Desk::new(&cx, setup);
        let theme = desk.theme();
        Driver::new(
            desk,
            backend,
            shaper,
            atlas.clone(),
            arena,
            WindowOptions {
                size,
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let window = script.windows()[0];
    let settle = |script: &mut Script<Driver<Desk, presenter::Backend>>| {
        #[cfg(feature = "linux-egl-capture")]
        if graphics_worker {
            return worker::settle(script, window);
        }
        script.handler_mut().presenter_mut().finish_pending()
    };
    script.send(window, Event::Resized { size, scale });
    script.set_appearance(appearance);
    for _ in 0..16 {
        script.wake_pending();
        if !script.frame(window) {
            break;
        }
    }
    let history = section == Some(Section::Changes) && args[1] == "changes-history";
    let click = |script: &mut Script<Driver<Desk, presenter::Backend>>,
                 label: &str|
     -> Result<(), Box<dyn std::error::Error>> {
        use ev_host::{Button, Pointer, PointerKind};
        let rect = script
            .handler()
            .geometry()
            .iter()
            .find(|node| node.interactive() && node.label() == label)
            .ok_or_else(|| format!("{label} missing from Changes gallery"))?
            .rect();
        let point = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        for kind in [PointerKind::Down, PointerKind::Up] {
            script.send(
                window,
                Event::Pointer(
                    Pointer::new(kind, point)
                        .with_button(Button::Left)
                        .with_clicks(1),
                ),
            );
        }
        for _ in 0..16 {
            script.wake_pending();
            if !script.frame(window) {
                break;
            }
        }
        Ok(())
    };
    if history {
        click(&mut script, "History")?;
    }
    if pulls {
        match args[1].as_str() {
            "changes-pulls-empty" => click(&mut script, "Empty")?,
            "changes-pulls-denied" => click(&mut script, "PR access denied")?,
            _ => {}
        }
        click(&mut script, "Pull Requests")?;
        let expected = match args[1].as_str() {
            "changes-pulls-empty" => "No open pull requests.",
            "changes-pulls-denied" => "Retry",
            _ => {
                click(&mut script, "#42 Keep the selected repository on refresh")?;
                "Start session"
            }
        };
        if !script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == expected)
        {
            return Err(format!("{expected} missing from Pull Requests capture").into());
        }
    }
    if terminal {
        let term = term_probe::prepare(&mut script, window, terminal_busy)?;
        println!(
            "synthetic terminal ready: {}x{} visible={} busy={terminal_busy}",
            term.cols, term.rows, term.visible
        );
    }
    if feed {
        use ev_host::{Pointer, PointerKind, Scroll, ScrollUnit};
        use std::time::{Duration, Instant};

        let start = Instant::now();
        loop {
            script.wake_pending();
            script.frame(window);
            if script.handler_mut().app_mut().feed().is_some_and(|tab| {
                tab.snapshot().events >= 5_000
                    && tab.snapshot().status == ev_live::Status::Live
                    && tab.view().layout().is_some()
            }) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "waiting for real feed replay"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let point = (f32::from(width) * 0.7, f32::from(height) * 0.5);
        script.send(
            window,
            Event::Pointer(Pointer::new(PointerKind::Moved, point)),
        );
        script.frame(window);
        let row = |s: &mut Script<Driver<Desk, presenter::Backend>>| {
            s.handler_mut()
                .app_mut()
                .feed()
                .unwrap()
                .view()
                .layout()
                .unwrap()
                .rows_in_view
                .start
        };
        if step_us != 0 {
            // Use the same warmed viewport and chunk path in both modes.
            // Mere arrival of the tail does not guarantee the deferred
            // "place on latest message" anchor ran on this exact callback.
            settle(&mut script)?;
            script.handler_mut().presenter_mut().pipeline(false);
            let tail = |s: &mut Script<Driver<Desk, presenter::Backend>>| {
                s.handler_mut().app_mut().feed().unwrap().follow_latest();
                s.send(window, Event::Visibility(true));
                for _ in 0..4 {
                    s.wake_pending();
                    s.frame(window);
                }
            };
            tail(&mut script);
            for _ in 0..24 {
                script.wake_pending();
                script.send(
                    window,
                    Event::Scroll(
                        Scroll::new((0.0, 196.0), ScrollUnit::Pixels).with_position(point),
                    ),
                );
                script.frame(window);
            }
            tail(&mut script);
            script.handler_mut().presenter_mut().pipeline(pipelined);
        }
        let before = row(&mut script);
        let emit = |frame: usize,
                    visible: usize,
                    driver: &Driver<Desk, presenter::Backend>|
         -> std::io::Result<()> {
            if let Some(directory) = &series {
                let path = directory.join(format!("{frame:03}.evgl"));
                driver
                    .presenter()
                    .export(std::io::BufWriter::new(std::fs::File::create(path)?))?;
                println!(
                    "series {frame:03}: visible first row {visible}; Desk frame {}",
                    driver.stats().frames
                );
            }
            Ok(())
        };
        if let Some(directory) = &series {
            std::fs::create_dir_all(directory)?;
        }
        emit(0, before, script.handler())?;
        let mut previous = before;
        let mut allocs = [0u64; 24];
        let mut bytes = [0u64; 24];
        let mut wall = [0u128; 24];
        if graphics_worker {
            settle(&mut script)?;
        }
        script.handler_mut().presenter_mut().start_measure();
        let first_issue = Instant::now();
        for step in 1..=24 {
            if step_us != 0 {
                let at = first_issue + Duration::from_micros(step_us * (step as u64 - 1));
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
            }
            if workers != 0 {
                script.wake_pending();
            }
            if test_hold && step == 22 {
                let start = Instant::now();
                while script.handler().presenter().retry_pending() {
                    assert!(
                        start.elapsed() < Duration::from_secs(2),
                        "pre-fault redraw did not settle"
                    );
                    script.frame(window);
                    std::thread::sleep(Duration::from_millis(1));
                }
                script.handler_mut().presenter_mut().hold_test_fences()?;
            }
            if step == trace_at {
                ev_gauge::alloc::arm_trace();
            }
            let initial = ev_gauge::alloc::thread_counts();
            let start = Instant::now();
            script.send(
                window,
                Event::Scroll(Scroll::new((0.0, 196.0), ScrollUnit::Pixels).with_position(point)),
            );
            script.frame(window);
            wall[step - 1] = start.elapsed().as_micros();
            let after = ev_gauge::alloc::thread_counts();
            allocs[step - 1] = after.0 - initial.0;
            bytes[step - 1] = after.1 - initial.1;
            if step == trace_at {
                let traces = ev_gauge::alloc::take_trace();
                let keep = &[
                    "ev_ui::",
                    "ev_desk::",
                    "ev_draw::",
                    "rustybuzz::",
                    "tiny_skia::",
                ];
                println!(
                    "unscored allocation trace at gesture {step}: {} stack(s)",
                    traces.len()
                );
                for (count, site) in ev_gauge::alloc::sites(&traces, keep, 2)
                    .into_iter()
                    .take(14)
                {
                    println!("{count:4} {site}");
                }
            }
            let visible = row(&mut script);
            if series.is_some() {
                assert!(
                    visible < previous,
                    "wheel step {step} did not change visible rows: {visible} >= {previous}"
                );
            }
            previous = visible;
            emit(step, visible, script.handler())?;
        }
        if direct && trace_at == 0 {
            wall.sort_unstable();
            println!(
                "whole scripted gesture us n=24 p50={} p95={} max={}; thread allocations={} requested bytes={}",
                wall[11],
                wall[22],
                wall[23],
                allocs.iter().sum::<u64>(),
                bytes.iter().sum::<u64>()
            );
        }
        if test_hold {
            assert!(
                script.handler().presenter().retry_pending(),
                "last gesture had to wait for a slot"
            );
        }
        if pipelined {
            let wait = Instant::now();
            // No more input. A saturated last gesture must still end up
            // in the on-demand pbuffer after its slot becomes free.
            while script.handler().presenter().retry_pending() {
                assert!(
                    wait.elapsed() < Duration::from_secs(2),
                    "final redraw failed to recover"
                );
                script.frame(window);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        settle(&mut script)?;
        if direct && trace_at == 0 {
            script.handler().presenter().report();
        }
        let after = row(&mut script);
        assert!(
            after < before,
            "wheel reached older actual feed rows: {before} -> {after}"
        );
        println!("real feed after 24 wheel steps: visible first row {before} -> {after}");
        if neutral {
            // Solely to normalize the final comparison: mouse position
            // affects the hover rail after a deferred repaint. Deactivating
            // this synthetic window removes caret blink phase. Retry above
            // was completed with no extra input.
            script.handler_mut().presenter_mut().stop_measure();
            script.send(
                window,
                Event::Pointer(Pointer::new(PointerKind::Moved, (2.0, 35.0))),
            );
            script.send(window, Event::Focus(false));
            script.frame(window);
            script.wake_pending();
            script.frame(window);
            assert_eq!(row(&mut script), after, "neutral hover never scrolls");
        }
    } else if !terminal && !real_session {
        assert!(
            script
                .handler()
                .geometry()
                .iter()
                .any(|n| n.label() == "Synthetic component states")
        );
    }
    settle(&mut script)?;
    // Keep witness generation separate from the measurement-only
    // native path. F12 still requests an explicit capture from the UI.
    let evidence_begin = std::time::Instant::now();
    if !skip_start_capture {
        #[cfg(feature = "linux-sdl-capture")]
        if sdl && graphics_worker {
            use ev_host::Host;
            if let presenter::Backend::Worker(worker) = script.handler_mut().presenter_mut() {
                worker.request_capture();
            }
            if let Some(w) = script.host_mut().window(window) {
                w.request_frame();
            }
            script.frame_now(window);
            settle(&mut script)?;
        }
        let handler = script.handler();
        if image_fixture {
            handler.presenter().report_images();
        }
        let image = handler.presenter().snapshot()?;
        assert_eq!(
            (image.width, image.height),
            (
                usize::try_from(pixel_width)?,
                usize::try_from(pixel_height)?
            )
        );
        assert!(
            image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p.as_slice() != &image.rgba[..4]),
            "nonuniform screenshot"
        );
        write_png(std::path::Path::new(path), &image)?;
        if let Some(replay) = replay {
            handler
                .presenter()
                .export(std::io::BufWriter::new(std::fs::File::create(replay)?))?;
        }
        std::fs::write(format!("{path}.json"), handler.layout_json())?;
        println!(
            "actual Desk, {}×{} render target; {} non-atlas images omitted; no display timing",
            image.width, image.height, image.images_omitted
        );
        if let Some(n) = image.reference_segments {
            if history {
                assert!(
                    n > 0,
                    "Changes History must contain the actual commit graph"
                );
            }
            println!("CPU reference rendered {n} segments");
        }
    }
    if live_ms != 0 {
        println!(
            "native lab startup witness: enabled={} duration_us={}",
            !skip_start_capture,
            evidence_begin.elapsed().as_micros()
        );
    }
    if let Some(edge) = atlas_page {
        println!("atlas page lab at startup edge={edge}: {:?}", atlas.stats());
    }
    #[cfg(feature = "linux-sdl-capture")]
    if sdl {
        script.handler().presenter().swap_window()?;
        println!("SDL accepted final swap; not proof of scanout");
    }
    #[cfg(feature = "linux-sdl-capture")]
    if live_ms != 0 {
        live::run(
            &mut script,
            window,
            live::Mode::Diagnostic {
                span: std::time::Duration::from_millis(live_ms),
                capture: std::path::PathBuf::from(format!("{path}.live.png")),
                terminal_busy,
                selection_replay,
            },
        )?;
    }
    if let Some(edge) = atlas_page {
        println!("atlas page lab at exit edge={edge}: {:?}", atlas.stats());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn write_png(path: &std::path::Path, image: &presenter::Snapshot<'_>) -> std::io::Result<()> {
    encode_png(std::fs::File::create(path)?, image)
}

#[cfg(target_os = "linux")]
fn encode_png(out: impl std::io::Write, image: &presenter::Snapshot<'_>) -> std::io::Result<()> {
    let mut encoder = png::Encoder::new(
        out,
        u32::try_from(image.width).map_err(std::io::Error::other)?,
        u32::try_from(image.height).map_err(std::io::Error::other)?,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    Ok(encoder.write_header()?.write_image_data(&image.rgba)?)
}

/// Opens the experimental Linux window. Unlike capture, this runs until closed
/// and ignores diagnostic environment settings.
#[cfg(feature = "linux-sdl-capture")]
// keep window setup and graphics worker ownership together.
#[allow(clippy::too_many_lines)]
pub fn preview(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::FileTypeExt;
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use ev_draw::arena::{Arena, DEFAULT_BLOCK_CAPACITY};
    use ev_draw::atlas::Atlas;
    use ev_draw::image::ImageStore;
    use ev_draw::linux_egl::{GraphicsConfig, GraphicsWorker, RetainedBlocks};
    use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
    use ev_host::{Appearance, Event, Script, Waker, WindowOptions};
    use ev_ui::{Context, Driver, surface::Pool};

    let socket = match args {
        [] => None,
        [mode] if mode == "--demo" => None,
        [flag, path] if flag == "--socket" => {
            let path = PathBuf::from(path);
            if !path.is_absolute() || !path.metadata().is_ok_and(|m| m.file_type().is_socket()) {
                return Err("--socket must name an existing absolute Unix socket".into());
            }
            Some(path)
        }
        _ => return Err("usage: ev-view --linux-preview [--demo | --socket ABSOLUTE_PATH]".into()),
    };

    let mut setup = if let Some(socket) = socket {
        let config = ev_live::ClientConfig::default().socket(socket);
        let client = config.client_id.clone();
        let terminals = ev_live::ClientTerminals::new(&config);
        let mut setup = crate::app::Setup::new(Arc::new(ev_live::ClientSource::new(config)));
        setup.config.client = client.into();
        setup.terminals = Some(Arc::new(terminals));
        setup
    } else {
        let (setup, firehose) = crate::showcase::setup(
            ev_live::Params {
                sessions: 1,
                replay_events: 1_000,
                summary_changes_per_sec: 0.0,
                events_per_sec: 0.0,
                ..ev_live::Params::default()
            },
            1,
        );
        firehose.pause_live();
        setup
    };

    let images = ImageStore::new();
    setup.images = Some(images.clone());
    let (width, height) = (1120_u16, 760_u16);
    let size = (f32::from(width), f32::from(height));
    let blocks = Arc::new(RetainedBlocks::default());
    let arena = Arena::new(blocks.clone(), DEFAULT_BLOCK_CAPACITY);
    let atlas = Atlas::default();
    let wake = Arc::new(OnceLock::<Waker>::new());
    let graphics = GraphicsConfig {
        blocks,
        arena: arena.clone(),
        atlas: atlas.clone(),
        pixel_size: (i32::from(width), i32::from(height)),
        delay: Duration::ZERO,
        images: Some(images),
        native_swap_first: false,
    };
    let notify = {
        let wake = wake.clone();
        move || {
            if let Some(wake) = wake.get() {
                wake.wake();
            }
        }
    };
    // SAFETY: the preview is dispatched at process entry, before any SDL or Xlib use.
    #[allow(unsafe_code)]
    let graphics = unsafe { GraphicsWorker::start_x11_with_title(graphics, c"ev", notify) }
        .map_err(std::io::Error::other)?;
    let mut backend = presenter::Backend::Worker(Box::new(worker::Worker::new(
        graphics,
        usize::from(width),
        usize::from(height),
        true,
    )));
    let signal = backend.enable_window_events()?;
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new());
    let mut script = Script::with_wake_signal(Arc::new(move || signal.signal()), |waker| {
        let _ = wake.set(waker.clone());
        let prepare_wake = waker.clone();
        let pool = Pool::new(
            2,
            shaper.clone(),
            atlas.clone(),
            arena.clone(),
            Arc::new(move || prepare_wake.wake()),
        );
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::new(pool),
            scale: 1.0,
            appearance: Appearance::Dark,
            waker,
        };
        let desk = crate::app::Desk::new(&cx, setup);
        let theme = desk.theme();
        Driver::new(
            desk,
            backend,
            shaper,
            atlas,
            arena,
            WindowOptions {
                size,
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let window = script.windows()[0];
    script.send(window, Event::Resized { size, scale: 1.0 });
    script.set_appearance(Appearance::Dark);
    live::run(&mut script, window, live::Mode::Preview)?;
    Ok(())
}
