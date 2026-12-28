//! Synthetic appearance evidence using Metal/CoreText without a host window.

use crate::app::{Desk, Setup};
use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::metal::{MetalBlocks, MetalRenderer};
use ev_draw::text::{CoreTextShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Button, Event, Pointer, PointerKind, Script, WindowOptions};
use ev_ui::{Context, Driver, MetalPresenter, surface::Pool};
use std::path::Path;
use std::sync::{Arc, Mutex};

struct Capture(bool);
impl crate::meter::Script for Capture {
    fn frame(&mut self, _: &mut Desk, ui: &mut ev_ui::Ui, _: Option<&crate::meter::FrameSample>) {
        if std::mem::take(&mut self.0) {
            ui.capture(0);
        }
    }
}

pub(super) struct Window {
    pub script: Script<Driver<Desk, MetalPresenter>>,
    pub id: ev_host::WindowId,
    captured: Arc<Mutex<Option<ev_ui::Capture>>>,
    dimensions: (u32, u32),
}

impl Window {
    pub fn new(mut setup: Setup, width: u16, height: u16, dark: bool) -> Self {
        setup.forced_dark = Some(dark);
        setup
            .images
            .get_or_insert_with(ev_draw::image::ImageStore::new);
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
        renderer.set_images(setup.images.as_ref().expect("capture image store"));
        let presenter = MetalPresenter::offscreen(
            device,
            renderer,
            usize::from(width) * 2,
            usize::from(height) * 2,
        )
        .expect("offscreen target");
        let captured = Arc::new(Mutex::new(None));
        let received = captured.clone();
        let size = (f32::from(width), f32::from(height));
        let mut script = Script::with_waker(|waker| {
            let cx = Context {
                shaper: shaper.clone(),
                shapes: Arc::new(ShapeCache::new(1 << 22)),
                atlas: atlas.clone(),
                arena: arena.clone(),
                pool,
                scale: 2.0,
                appearance: if dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                },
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
        Self {
            script,
            id: window,
            captured,
            dimensions: (u32::from(width) * 2, u32::from(height) * 2),
        }
    }

    pub fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    pub fn send(&mut self, event: Event) {
        self.script.send(self.id, event);
    }

    /// Clicks the middle of the first widget named `label`.
    pub fn click(&mut self, label: &str) {
        let geometry = self.script.handler().geometry();
        let node = geometry.iter().find(|node| node.label() == label);
        let rect = node.unwrap_or_else(|| panic!("no {label:?}")).rect();
        self.click_at((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0));
    }

    pub fn click_at(&mut self, at: (f32, f32)) {
        for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
            self.send(Event::Pointer(
                Pointer::new(kind, at)
                    .with_button(Button::Left)
                    .with_clicks(1),
            ));
            self.draw();
        }
        self.draw();
    }

    pub fn draw(&mut self) {
        self.script.send(self.id, Event::Visibility(true));
        for _ in 0..64 {
            self.script.handler().app().cx.pool.run_pending(usize::MAX);
            self.script.wake_pending();
            if !self.script.frame(self.id) {
                break;
            }
        }
    }

    /// Time each requested offscreen frame, including input and rendering.
    pub fn measured_draw(&mut self, samples: &mut Vec<(u128, u64, usize)>) {
        self.script.send(self.id, Event::Visibility(true));
        for _ in 0..64 {
            self.script.handler().app().cx.pool.run_pending(usize::MAX);
            self.script.wake_pending();
            let start = std::time::Instant::now();
            if !self.script.frame(self.id) {
                break;
            }
            let wall = start.elapsed().as_nanos();
            let stats = self.script.handler().stats();
            let p = &stats.phases;
            samples.push((
                wall,
                p.input + p.build + p.layout + p.hash + p.paint,
                self.script.handler().geometry().len(),
            ));
        }
    }

    /// The pixels of the window as it is now, with their alpha.
    pub fn pixels(&mut self) -> ev_ui::Capture {
        self.desk().set_script(Box::new(Capture(true)));
        self.draw();
        let pixels = self
            .captured
            .lock()
            .expect("capture")
            .take()
            .expect("presented frame");
        assert_eq!((pixels.width, pixels.height), self.dimensions);
        pixels
    }

    pub fn save(&mut self, directory: &Path, name: &str) {
        let pixels = self.pixels();
        crate::window::write_png(&directory.join(format!("{name}.png")), &pixels).expect("PNG");
        std::fs::write(
            directory.join(format!("{name}.json")),
            self.script.handler().layout_json(),
        )
        .expect("layout evidence");
    }
}

pub(super) fn watch_empty_directory(
    cancel: tokio_util::sync::CancellationToken,
    out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
) -> ev_live::BoxFuture<'static, ()> {
    Box::pin(async move {
        let _ = out
            .send(ev_live::DirectoryUpdate::Listing {
                machine: "".into(),
                sessions: Vec::new(),
            })
            .await;
        cancel.cancelled().await;
    })
}
