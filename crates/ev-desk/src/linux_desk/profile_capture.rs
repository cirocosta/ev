//! Replay real EV protocol journals through Desk and read the Linux GL drawable.
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, DEFAULT_BLOCK_CAPACITY};
use ev_draw::atlas::Atlas;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::geom::Rect;
use ev_draw::image::ImageStore;
use ev_draw::linux_egl::{GraphicsConfig, Offscreen, RetainedBlocks};
use ev_draw::render::RenderStats;
use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
use ev_host::{
    Appearance, Button, Event, FrameTime, Modifiers, Pointer, PointerKind, Script, Window,
    WindowId, WindowOptions,
};
use ev_ui::{Context, Driver, Presenter, Role, surface::Pool};

use crate::app::{Desk, Setup};
use crate::staged::TimelineWorld;
use crate::timeline::Mode;

const WIDTH: u16 = 1280;
const HEIGHT: u16 = 800;
const TICK: Duration = Duration::from_millis(17);

struct Capture(Offscreen);

impl Presenter for Capture {
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        _: &mut dyn Window,
        _: &FrameTime,
    ) -> RenderStats {
        let size = frame.size();
        let scale = frame.scale().0;
        if (size.w * scale).round() != f32::from(WIDTH)
            || (size.h * scale).round() != f32::from(HEIGHT)
        {
            return RenderStats {
                skipped: true,
                ..RenderStats::default()
            };
        }
        self.0.render(frame, palette).expect("offscreen draw");
        RenderStats::default()
    }
}

pub(super) fn run(name: &str, path: &Path) -> Result<(), Box<dyn Error>> {
    let (name, appearance) = name
        .strip_suffix("-light")
        .map_or((name, Appearance::Dark), |scenario| {
            (scenario, Appearance::Light)
        });
    let (staged, key) = match name {
        "serial" | "parallel" | "zoomed" => crate::staged::profile_fixture(name == "parallel"),
        "running" => crate::staged::timeline(TimelineWorld::Running),
        "dense" => crate::staged::timeline(TimelineWorld::Dense),
        _ => {
            return Err(
                "profile capture expects serial, parallel, running, zoomed or dense".into(),
            );
        }
    };
    let images = ImageStore::new();
    let mut setup = Setup::new(Arc::new(staged));
    setup.images = Some(images.clone());
    setup.clock = crate::showcase::clock();
    setup.launch = crate::cli::Launch::Activate;
    setup.open.push(key);
    let blocks = Arc::new(RetainedBlocks::default());
    let arena = Arena::new(blocks.clone(), DEFAULT_BLOCK_CAPACITY);
    let atlas = Atlas::default();
    let presenter = Capture(
        Offscreen::new(GraphicsConfig {
            blocks,
            arena: arena.clone(),
            atlas: atlas.clone(),
            pixel_size: (i32::from(WIDTH), i32::from(HEIGHT)),
            images,
        })
        .map_err(std::io::Error::other)?,
    );
    let size = (f32::from(WIDTH), f32::from(HEIGHT));
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new());
    let mut script = Script::with_waker(move |waker| {
        let wake = waker.clone();
        let pool = Pool::new(
            2,
            shaper.clone(),
            atlas.clone(),
            arena.clone(),
            Arc::new(move || wake.wake()),
        );
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::new(pool),
            scale: 1.0,
            appearance,
            waker,
        };
        let app = Desk::new(&cx, setup);
        let theme = app.theme();
        Driver::new(
            app,
            presenter,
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
    script.set_appearance(appearance);
    script.resize(window, size, 1.0);
    let expires = Instant::now() + Duration::from_secs(25);
    let mut posed = false;
    let mut settled = 0;
    while Instant::now() < expires {
        let driver = script.handler_mut();
        if !posed {
            driver.app_mut().open_timeline_view();
            if let Some(view) = driver.app_mut().shown_timeline_mut() {
                view.mode = Mode::Graph;
                if name == "parallel" {
                    view.set_details(true);
                }
                posed = true;
            }
        }
        if let Some(view) = driver.app_mut().shown_timeline_mut()
            && let Some(profile) = view.breakdown.profile()
            && let Some(root) = profile.root()
        {
            if settled == 0 {
                println!(
                    "{name}: activity={}ms window={}ms depth={}",
                    root.weight(),
                    profile.window_ms,
                    profile.depth()
                );
            }
            settled += 1;
            if settled >= 8 {
                break;
            }
        }
        script.wake_pending();
        script.frame_now(window);
        if posed {
            script.resize(window, size, 1.0);
        }
        script.advance(TICK);
        std::thread::sleep(Duration::from_millis(8));
    }
    if settled < 8 {
        return Err("profiler replay did not settle".into());
    }
    if name == "zoomed" {
        let rect = button_rect(&script, "Hot paths").ok_or("missing grouping control")?;
        click(&mut script, window, rect);
        let check = Instant::now() + Duration::from_secs(3);
        while button_rect(&script, "Validate the release build").is_none() && Instant::now() < check
        {
            script.wake_pending();
            script.resize(window, size, 1.0);
            std::thread::sleep(Duration::from_millis(8));
        }
        if button_rect(&script, "By turn").is_none()
            || button_rect(&script, "Validate the release build").is_none()
        {
            return Err("the grouping switch did not publish the selected scope".into());
        }
    }
    let mut samples = Vec::with_capacity(40);
    if matches!(name, "serial" | "zoomed") {
        let a = "Process lifetime";
        let b = "After measured exit";
        let mut hover = Vec::with_capacity(32);
        for i in 0..40 {
            let label = if i % 2 == 0 { b } else { a };
            let rect = button_rect(&script, label).ok_or("missing hover target")?;
            let before = ev_gauge::alloc::thread_counts().0;
            pointer(&mut script, window, rect, PointerKind::Moved);
            let frame = script.frame(window);
            let ui_ns = ui_time(&script);
            let allocations = ev_gauge::alloc::thread_counts().0 - before;
            if i >= 8 && frame {
                hover.push((ui_ns, allocations));
            }
        }
        report("hover", &mut hover, script.handler().stats().nodes);
        for i in 0..40 {
            let label = if i % 2 == 0 { b } else { a };
            let rect = button_rect(&script, label).ok_or("missing process phase control")?;
            let allocations = ev_gauge::alloc::thread_counts().0;
            click(&mut script, window, rect);
            let ui_ns = ui_time(&script);
            let allocations = ev_gauge::alloc::thread_counts().0 - allocations;
            if i >= 8 {
                samples.push((ui_ns, allocations));
            }
        }
        let selected = script
            .handler_mut()
            .app_mut()
            .shown_timeline_mut()
            .and_then(|view| {
                view.breakdown
                    .pick
                    .and_then(|id| view.breakdown.profile()?.frame(id))
            })
            .ok_or("phase click did not select a frame")?;
        if selected.label.as_ref() != a || selected.weight() != 25_000 {
            return Err("phase selected the wrong interval".into());
        }
        if name == "zoomed" {
            let rect = button_rect(&script, "Zoom to frame").ok_or("missing zoom control")?;
            click(&mut script, window, rect);
            let reset = button_rect(&script, "Reset zoom").ok_or("zoom did not show reset")?;
            click(&mut script, window, reset);
            let shell = button_rect(&script, "cargo build --release")
                .ok_or("reset did not restore the shell invocation")?;
            click(&mut script, window, shell);
            let rect =
                button_rect(&script, "Zoom to frame").ok_or("missing zoom control after reset")?;
            click(&mut script, window, rect);
            if button_rect(&script, a).is_none()
                || button_rect(&script, "Before first output").is_some()
            {
                return Err("shell zoom failed to keep only the invocation's own phases".into());
            }
        }
    } else if name == "running" {
        let rect = button_rect(
            &script,
            "cargo run --release -p ev-desk -- perf desk.timeline",
        )
        .ok_or("missing running command frame")?;
        click(&mut script, window, rect);
    } else {
        for _ in 0..32 {
            let alloc = ev_gauge::alloc::thread_counts().0;
            script.resize(window, size, 1.0);
            let ui_ns = ui_time(&script);
            samples.push((ui_ns, ev_gauge::alloc::thread_counts().0 - alloc));
        }
    }
    if script.handler().stats().duplicate_ids != 0 {
        return Err("duplicate Desk control identities".into());
    }
    report(name, &mut samples, script.handler().stats().nodes);
    let stride = usize::from(WIDTH) * 4;
    let mut rgba = vec![0; stride * usize::from(HEIGHT)];
    script
        .handler()
        .presenter()
        .0
        .pixels(&mut rgba)
        .map_err(std::io::Error::other)?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path)?),
        u32::from(WIDTH),
        u32::from(HEIGHT),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    use std::io::Write as _;
    for row in rgba.chunks_exact(stride).rev() {
        stream.write_all(row)?;
    }
    stream.finish()?;
    println!("wrote Linux OpenGL capture: {}", path.display());
    Ok(())
}

fn button_rect(script: &Script<Driver<Desk, Capture>>, label: &str) -> Option<Rect> {
    let geometry = script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == Role::Button && node.label() == label && node.interactive())
        .map(|node| node.rect().intersect(node.clip()))
        .filter(|rect| !rect.is_empty())
}

fn pointer(
    script: &mut Script<Driver<Desk, Capture>>,
    window: WindowId,
    rect: Rect,
    kind: PointerKind,
) {
    let position = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    script.send(
        window,
        Event::Pointer(Pointer {
            kind,
            position,
            button: (kind != PointerKind::Moved).then_some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }),
    );
}

fn click(script: &mut Script<Driver<Desk, Capture>>, window: WindowId, rect: Rect) {
    for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
        pointer(script, window, rect, kind);
    }
    // Paint selection and navigation after the normal input dispatch.
    script.frame(window);
    script.frame(window);
}

fn report(case: &str, samples: &mut [(u64, u64)], nodes: u32) {
    if samples.is_empty() {
        return;
    }
    samples.sort_unstable();
    let (p95, _) = samples[(samples.len() * 95).div_ceil(100) - 1];
    let allocs = samples.iter().map(|&(_, count)| count).max().unwrap_or(0);
    println!(
        "{case}: {} warm samples, UI p95={p95}ns, max_thread_allocations={allocs}, visible_nodes={nodes}",
        samples.len(),
    );
}

fn ui_time(script: &Script<Driver<Desk, Capture>>) -> u64 {
    let phases = script.handler().stats().phases;
    phases.input + phases.build + phases.layout + phases.hash + phases.paint
}
