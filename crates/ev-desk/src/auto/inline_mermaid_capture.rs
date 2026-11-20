//! Synthetic appearance evidence using Metal/CoreText without a host window.

use crate::app::{Desk, Setup};
use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::metal::{MetalBlocks, MetalRenderer};
use ev_draw::text::{CoreTextShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, WindowOptions};
use ev_ui::{Context, Driver, MetalPresenter, surface::Pool};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Capture;
impl crate::meter::Script for Capture {
    fn frame(&mut self, _: &mut Desk, ui: &mut ev_ui::Ui, _: Option<&crate::meter::FrameSample>) {
        ui.capture(0);
    }
}

#[test]
#[ignore = "explicit offscreen appearance capture; EV_INLINE_MERMAID_CAPTURE names output directory"]
fn native_inline_mermaid_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_INLINE_MERMAID_CAPTURE").expect("capture directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    for width in [420, 900] {
        for dark in [false, true] {
            capture(width, dark, &directory);
        }
    }
}

fn pump(script: &mut Script<Driver<Desk, MetalPresenter>>, window: ev_host::WindowId) {
    for _ in 0..64 {
        script.wake_pending();
        script.handler().app().cx.pool.run_pending(usize::MAX);
        if !script.frame(window) {
            break;
        }
    }
}

fn capture(width: u32, dark: bool, directory: &std::path::Path) {
    let (source, key) = crate::staged::diagrams();
    let images = ev_draw::image::ImageStore::new();
    let mut setup = Setup::new(Arc::new(source));
    setup.images = Some(images.clone());
    setup.open = vec![key];
    setup.forced_dark = Some(dark);
    setup.clock = crate::showcase::clock();
    let device = MetalRenderer::system_device().expect("Metal device");
    let blocks = Arc::new(MetalBlocks::new(device.clone()));
    let arena = Arena::new(blocks.clone(), 1 << 22);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(CoreTextShaper::new());
    for font in ev_fonts::all() {
        shaper.register(font.data).expect("bundled font");
    }
    let pool = Arc::new(Pool::inline(shaper.clone(), atlas.clone(), arena.clone()));
    let mut renderer = MetalRenderer::new(device.clone(), arena.clone(), blocks, atlas.clone())
        .expect("Metal renderer");
    renderer.set_images(&images);
    let presenter = MetalPresenter::offscreen(device, renderer, (width * 2) as usize, 1800)
        .expect("offscreen target");
    let captured = Arc::new(Mutex::new(None));
    let received = captured.clone();
    let size = (width as f32, 900.0);
    let mut script = Script::with_waker(|waker| {
        let cx = Context {
            shaper: shaper.clone(),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool,
            scale: 2.0,
            appearance: Appearance::Dark,
            waker,
        };
        let mut desk = Desk::new(&cx, setup);
        desk.sidebar_open = false;
        desk.set_sink(Box::new(move |_, pixels| {
            *received.lock().expect("capture") = Some(ev_ui::Capture {
                width: pixels.width,
                height: pixels.height,
                bgra: pixels.bgra.clone(),
            });
        }));
        let theme = desk.theme();
        Driver::new(
            desk,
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
    script.send(window, Event::Resized { size, scale: 2.0 });
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        pump(&mut script, window);
        let desk = script.handler_mut().app_mut();
        let ready = desk.feed().is_some_and(|feed| {
            feed.view().surface().shown_rows().any(|row| {
                row.chunk
                    .is_some_and(|chunk| chunk.hit_rect(crate::feed::hit::EXPAND_CONTROL).is_some())
            })
        });
        if ready && desk.pictures_pending() == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "ready synthetic diagram: ready={ready}, pending={}, rows={:?}",
            desk.pictures_pending(),
            desk.feed().map(|feed| feed
                .view()
                .surface()
                .shown_rows()
                .map(|row| (
                    row.id,
                    row.rect,
                    row.chunk.map(|chunk| chunk.images().len())
                ))
                .collect::<Vec<_>>())
        );
        std::thread::sleep(Duration::from_millis(5));
        script.send(window, Event::Visibility(true));
    }
    // allow ready tile notifications and the theme's raster pass to settle.
    for _ in 0..16 {
        script.send(window, Event::Visibility(true));
        pump(&mut script, window);
    }
    let name = format!(
        "inline-mermaid-{width}-{}",
        if dark { "dark" } else { "light" }
    );
    std::fs::write(
        directory.join(format!("{name}.json")),
        script.handler().layout_json(),
    )
    .expect("layout evidence");
    script.handler_mut().app_mut().set_script(Box::new(Capture));
    script.send(window, Event::Visibility(true));
    pump(&mut script, window);
    let pixels = captured
        .lock()
        .expect("capture")
        .take()
        .expect("rendered pixels");
    assert_eq!((pixels.width, pixels.height), (width * 2, 1800));
    let path = directory.join(format!("{name}.png"));
    crate::window::write_png(&path, &pixels).expect("PNG");
    eprintln!("synthetic Metal/CoreText appearance: {}", path.display());
}
