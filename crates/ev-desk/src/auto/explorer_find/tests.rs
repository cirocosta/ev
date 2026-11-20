//! Explicit offscreen Metal/CoreText captures; never create a native host window.

use super::*;
use crate::app::Setup;
use crate::auto::{Pose, SHOTS};
use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::metal::{MetalBlocks, MetalRenderer};
use ev_draw::text::{CoreTextShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, WindowOptions};
use ev_ui::{Context, Driver, MetalPresenter, surface::Pool};
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Capture;

impl crate::meter::Script for Capture {
    fn frame(&mut self, _: &mut Desk, ui: &mut ev_ui::Ui, _: Option<&crate::meter::FrameSample>) {
        ui.capture(0);
    }
}

#[test]
#[ignore = "explicit offscreen Metal/CoreText capture; EV_EXPLORER_FIND_CAPTURE names output directory"]
fn native_find_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_EXPLORER_FIND_CAPTURE").expect("capture output directory"),
    );
    std::fs::create_dir_all(&directory).expect("capture directory");
    for name in ["393-explorer-find-light", "394-explorer-find-dark"] {
        capture(name, &directory);
    }
}

fn pump(script: &mut Script<Driver<Desk, MetalPresenter>>, window: ev_host::WindowId) {
    for _ in 0..32 {
        script.wake_pending();
        if !script.frame(window) {
            break;
        }
    }
}

fn capture(name: &str, directory: &std::path::Path) {
    let shot = SHOTS
        .iter()
        .find(|shot| shot.name == name)
        .expect("auto specimen");
    assert!(matches!(shot.pose, Pose::ExplorerFind));
    let (source, firehose, keys) = shot.world.build();
    firehose.pause_live();
    let mut setup = Setup::new(source);
    setup.open = keys;
    setup.firehose = Some(firehose);
    setup.forced_dark = Some(shot.dark);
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
    let renderer = MetalRenderer::new(device.clone(), arena.clone(), blocks, atlas.clone())
        .expect("Metal renderer");
    let presenter =
        MetalPresenter::offscreen(device, renderer, 2400, 1600).expect("offscreen target");
    let captured = Arc::new(Mutex::new(None));
    let received = captured.clone();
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
                size: (1200.0, 800.0),
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let window = script.windows()[0];
    script.send(
        window,
        Event::Resized {
            size: (1200.0, 800.0),
            scale: 2.0,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        pump(&mut script, window);
        if script
            .handler_mut()
            .app_mut()
            .feed()
            .is_some_and(|feed| feed.snapshot().events > 0)
        {
            break;
        }
        assert!(Instant::now() < deadline, "synthetic session ready");
        std::thread::sleep(Duration::from_millis(5));
        script.send(window, Event::Visibility(true));
    }
    pose(script.handler_mut().app_mut());
    for _ in 0..16 {
        script.send(window, Event::Visibility(true));
        pump(&mut script, window);
    }
    let geometry = script.handler().geometry();
    let field = geometry
        .iter()
        .find(|n| n.label() == "Find in files")
        .expect("find field")
        .rect();
    assert!(
        geometry.iter().any(|n| n.label() == "1 of 20"),
        "matching rows, not occurrences"
    );
    let hit = geometry
        .iter()
        .find(|n| n.label() == "module-180-needle-needle.rs" && n.role() == ev_ui::Role::Button)
        .expect("offscreen hit revealed")
        .rect();
    assert!(
        hit.y >= field.y + field.h && hit.y + hit.h <= 800.0,
        "{hit:?} below bar {field:?}"
    );
    assert!(
        script.handler().app().file_tabs().is_empty(),
        "preview never opens file"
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
    assert_eq!((pixels.width, pixels.height), (2400, 1600));
    let path = directory.join(format!("{name}.png"));
    crate::window::write_png(&path, &pixels).expect("PNG");
    eprintln!(
        "Metal/CoreText capture: {} (2400x1600; 1200x800 points)",
        path.display()
    );
}
