//! Offscreen diagnostic: real Desk Controls, Composers and a scripted feed on Linux.

#[cfg(target_os = "linux")]
mod packet;
#[cfg(target_os = "linux")]
mod presenter;
#[cfg(target_os = "linux")]
mod raster;

#[cfg(target_os = "linux")]
#[global_allocator]
static COUNTER: ev_gauge::alloc::Counting = ev_gauge::alloc::Counting;

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use ev_desk::app::Desk;
    use ev_desk::chrome::gallery::Section;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{LinuxShaper, ShapeCache, Shaper};
    use ev_host::{Appearance, Event, Script, WindowOptions};
    use ev_ui::{Context, Driver, surface::Pool};
    use std::sync::Arc;

    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, section, theme, width] = args.as_slice() else {
        return Err("usage: linux_capture OUT.png controls|composers|feed light|dark WIDTH".into());
    };
    let section = match section.as_str() {
        "controls" => Some(Section::Buttons),
        "composers" => Some(Section::Composers),
        "feed" => None,
        _ => return Err("expected controls, composers or feed".into()),
    };
    let (dark, appearance) = match theme.as_str() {
        "light" => (false, Appearance::Light),
        "dark" => (true, Appearance::Dark),
        _ => return Err("expected light or dark".into()),
    };
    let replay = std::env::var_os("EV_LINUX_GL_PACKET");
    let series = std::env::var_os("EV_LINUX_GL_SERIES").map(std::path::PathBuf::from);
    if series.is_some() && section.is_some() {
        return Err("EV_LINUX_GL_SERIES requires the feed scenario".into());
    }
    let width: u16 = width.parse()?;
    if !(420..=1600).contains(&width) {
        return Err("capture width must be 420..=1600 points".into());
    }

    let direct = std::env::var_os("EV_LINUX_DIRECT_EGL").is_some();
    if direct && (replay.is_some() || series.is_some()) {
        return Err("direct EGL cannot be used as the CPU packet witness".into());
    }
    let atlas = Atlas::default();
    let (arena, backend) = if direct {
        #[cfg(feature = "linux-egl-capture")]
        {
            use ev_draw::linux_egl::{RetainedBlocks, RetainedGl};
            let blocks = Arc::new(RetainedBlocks::default());
            let arena = Arena::new(blocks.clone(), ev_draw::arena::DEFAULT_BLOCK_CAPACITY);
            let renderer =
                RetainedGl::new(blocks, arena.clone(), atlas.clone(), i32::from(width), 800)
                    .map_err(std::io::Error::other)?;
            println!("direct retained EGL: {}", renderer.adapter());
            let backend = presenter::Backend::Gl(Box::new(presenter::Direct {
                renderer,
                width: usize::from(width),
                height: 800,
                measuring: false,
                frames: Vec::with_capacity(32),
                allocations: [0; 2],
            }));
            (arena, backend)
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
    let shaper: Arc<dyn Shaper> = Arc::new(LinuxShaper::new());
    let pool = Arc::new(Pool::inline(shaper.clone(), atlas.clone(), arena.clone()));
    let feed = section.is_none();
    let (mut setup, firehose) = ev_desk::showcase::setup(
        ev_live::Params {
            sessions: usize::from(feed),
            replay_events: if feed { 5_000 } else { 0 },
            summary_changes_per_sec: 0.0,
            events_per_sec: 0.0,
            ..ev_live::Params::default()
        },
        usize::from(feed),
    );
    firehose.pause_live();
    setup.gallery = section;
    setup.forced_dark = Some(dark);
    let size = (f32::from(width), 800.0);
    let mut script = Script::with_waker(|waker| {
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool,
            scale: 1.0,
            appearance,
            waker,
        };
        let desk = Desk::new(&cx, setup);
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
    script.set_appearance(appearance);
    for _ in 0..16 {
        script.wake_pending();
        if !script.frame(window) {
            break;
        }
    }
    if feed {
        use ev_host::{Pointer, PointerKind, Scroll, ScrollUnit};
        use std::time::{Duration, Instant};

        let start = Instant::now();
        loop {
            script.wake_pending();
            script.frame(window);
            if script
                .handler_mut()
                .app_mut()
                .feed()
                .is_some_and(|tab| tab.snapshot().events >= 5_000 && tab.view().layout().is_some())
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "waiting for real feed replay"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let point = (f32::from(width) * 0.7, 400.0);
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
        script.handler_mut().presenter_mut().start_measure();
        for step in 1..=24 {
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
        if direct {
            wall.sort_unstable();
            println!(
                "whole scripted gesture us n=24 p50={} p95={} max={}; thread allocations={} requested bytes={}",
                wall[11],
                wall[22],
                wall[23],
                allocs.iter().sum::<u64>(),
                bytes.iter().sum::<u64>()
            );
            script.handler().presenter().report();
        }
        let after = row(&mut script);
        assert!(
            after < before,
            "wheel reached older actual feed rows: {before} -> {after}"
        );
        println!("real feed after 24 wheel steps: visible first row {before} -> {after}");
    } else {
        assert!(
            script
                .handler()
                .geometry()
                .iter()
                .any(|n| n.label() == "Synthetic component states")
        );
    }
    let handler = script.handler();
    let image = handler.presenter().snapshot()?;
    assert_eq!((image.width, image.height), (usize::from(width), 800));
    assert!(
        image.rgba.chunks_exact(4).any(|p| p != &image.rgba[..4]),
        "nonuniform screenshot"
    );
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path)?,
        u32::try_from(image.width)?,
        u32::try_from(image.height)?,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&image.rgba)?;
    if let Some(replay) = replay {
        handler
            .presenter()
            .export(std::io::BufWriter::new(std::fs::File::create(replay)?))?;
    }
    std::fs::write(format!("{path}.json"), handler.layout_json())?;
    println!(
        "actual Desk, {}×{} offscreen; {} non-atlas images and {} segments omitted; no display timing",
        image.width, image.height, image.images_omitted, image.segments_omitted
    );
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This diagnostic example runs on Linux only.");
    std::process::exit(2);
}
