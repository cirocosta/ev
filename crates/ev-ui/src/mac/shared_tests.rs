use super::*;

use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_host::Script;

struct Scene {
    chunk: Rc<Chunk>,
    capture: Option<Capture>,
}

impl App for Scene {
    fn build(&mut self, ui: &mut crate::Ui) {
        ui.capture(1);
    }

    fn paint(&mut self, cx: &mut crate::PaintCx) {
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(
            Point::default(),
            Rect::new(0.0, 0.0, 64.0, 64.0),
            1.0,
        ));
        frame.draw(&self.chunk, slot);
    }

    fn captured(&mut self, tag: u64, capture: &Capture) {
        assert_eq!(tag, 1);
        self.capture = Some(Capture {
            width: capture.width,
            height: capture.height,
            bgra: capture.bgra.clone(),
        });
    }
}

fn quad_chunk(arena: &ev_draw::arena::Arena, color: Rgba) -> Rc<Chunk> {
    let mut builder = ChunkBuilder::new();
    builder.back(Instance::quad(
        Rect::new(4.0, 4.0, 8.0, 8.0),
        Paint::Literal(color),
    ));
    Rc::new(builder.finish(Size::new(16.0, 16.0), arena))
}

#[derive(Default)]
struct Pair {
    drivers: Vec<Driver<Scene, MetalPresenter>>,
    distinct: bool,
}

impl Handler for Pair {
    fn start(&mut self, host: &mut dyn Host) {
        let stack = MetalStack::new(host, &[]).expect("Metal stack");
        let arena = &stack.context.arena;
        let a = quad_chunk(arena, Rgba::new(255, 0, 0, 255));
        let (b, b_pixels) = if self.distinct {
            (quad_chunk(arena, Rgba::new(0, 255, 0, 255)), 64)
        } else {
            (Rc::clone(&a), 128)
        };
        for (timer, pixels, chunk) in [(81, 64, a), (82, b_pixels, b)] {
            let mut driver = stack
                .open_driver(
                    host,
                    |_| Scene {
                        chunk,
                        capture: None,
                    },
                    WindowOptions {
                        size: (64.0, 64.0),
                        focus_on_open: false,
                        ..WindowOptions::default()
                    },
                    |cx| Theme::dark(&*cx.shaper),
                )
                .with_frame_timer(timer);
            let presenter = driver.presenter_mut();
            presenter.offscreen = Some(
                presenter
                    .renderer
                    .borrow()
                    .create_offscreen(pixels, pixels)
                    .unwrap(),
            );
            self.drivers.push(driver);
        }
    }

    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event) {
        if let Some(driver) = self
            .drivers
            .iter_mut()
            .find(|d| d.window_id() == Some(window))
        {
            driver.event(host, window, event);
        }
    }

    fn command(&mut self, _: &mut dyn Host, _: Command) {}
    fn wake(&mut self, _: &mut dyn Host) {}
}

fn check_pixels(driver: &Driver<Scene, MetalPresenter>, scale: u32, bgra: [u8; 4]) {
    let capture = driver.app().capture.as_ref().unwrap();
    assert_eq!((capture.width, capture.height), (64 * scale, 64 * scale));
    let at = ((6 * scale * capture.width + 6 * scale) * 4) as usize;
    assert_eq!(capture.bgra[at..at + 4], bgra);
    assert_ne!(&capture.bgra[..4], &capture.bgra[at..at + 4]);
}

#[test]
fn retained_chunk_is_drawn_by_two_scripted_windows_on_one_metal_timeline() {
    let mut script = Script::new(Pair::default());
    let [a, b] = script.windows()[..] else {
        panic!("expected two windows")
    };
    assert!(script.resize(a, (64.0, 64.0), 1.0));
    assert!(script.resize(b, (64.0, 64.0), 2.0));
    let pair = &script.handler().drivers;
    check_pixels(&pair[0], 1, [0, 0, 255, 255]);
    check_pixels(&pair[1], 2, [0, 0, 255, 255]);
    // Each driver also captured its frame; those submissions do not count
    // as presentations for either driver.
    assert_eq!(pair[0].presenter().serial(), 1);
    assert_eq!(pair[1].presenter().serial(), 3);
    assert_eq!(pair[0].presenter().renderer().submitted_serial(), 4);
    assert_eq!(pair[0].presenter().gpu_time(), None);
    assert_eq!(pair[1].presenter().gpu_time(), None);

    script.handler_mut().drivers.remove(1);
    script.host_mut().close_window(b);
    assert_eq!(script.windows(), [a]);
    script.handler_mut().drivers[0].app_mut().capture = None;
    assert!(script.resize(a, (64.0, 64.0), 1.0));
    let driver = &script.handler().drivers[0];
    check_pixels(driver, 1, [0, 0, 255, 255]);
    assert_eq!(driver.presenter().serial(), 5);
}

#[test]
fn distinct_retained_scenes_alternate_on_one_metal_timeline() {
    let mut script = Script::new(Pair {
        distinct: true,
        ..Pair::default()
    });
    let [a, b] = script.windows()[..] else {
        panic!("expected two windows")
    };
    for i in 0..8 {
        let (window, bgra) = if i % 2 == 0 {
            (a, [0, 0, 255, 255])
        } else {
            (b, [0, 255, 0, 255])
        };
        assert!(script.resize(window, (64.0, 64.0), 1.0));
        let driver = &script.handler().drivers[i % 2];
        check_pixels(driver, 1, bgra);
        assert_eq!(driver.presenter().serial(), 2 * i as u64 + 1);
        assert_eq!(driver.stats().render.instances, 1);
    }
}
