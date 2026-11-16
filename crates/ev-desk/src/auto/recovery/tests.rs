//! macOS-only scene preflight through the exact private Auto worlds.

use super::*;
use crate::app::Setup;
use crate::auto::{Auto, Pose, SHOTS, Stage};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, Waker, WindowId, WindowOptions};
use ev_ui::{Context, Driver, NullPresenter, surface::Pool};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

type Window = Script<Driver<Desk, NullPresenter>>;

struct Inspect(bool, Arc<Mutex<Option<Result<(), String>>>>);

impl crate::meter::Script for Inspect {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&crate::meter::FrameSample>) {
        *self.1.lock().expect("inspection") = Some(check(desk, ui, self.0));
    }
}

struct Expired {
    auto: Option<Auto>,
    result: Arc<Mutex<Option<ProbeResult>>>,
    next: usize,
}

struct ProbeResult {
    failures: Vec<String>,
    advanced: bool,
}

impl crate::meter::Script for Expired {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&crate::meter::FrameSample>) {
        if let Some(mut auto) = self.auto.take() {
            auto.frame(desk, ui, None);
            let advanced = matches!(auto.stage, Stage::ShotWorld(n) if n == self.next);
            *self.result.lock().expect("expired result") = Some(ProbeResult {
                failures: auto.failures,
                advanced,
            });
        }
    }
}

struct Harness {
    script: Window,
    window: WindowId,
    pool: Arc<Pool>,
    received: Receiver<()>,
}

impl Harness {
    fn new(name: &str) -> Self {
        let shot = SHOTS
            .iter()
            .find(|s| s.name == name)
            .expect("reserved shot");
        assert!(matches!(shot.pose, Pose::Recovery(_)));
        let size = shot.size.expect("sized recovery pose");
        let (source, firehose, keys) = shot.world.build();
        firehose.pause_live();
        let mut setup = Setup::new(source);
        setup.open = keys;
        setup.firehose = Some(firehose);
        setup.clock = crate::showcase::clock();
        setup.forced_dark = Some(shot.dark);
        let images = ev_draw::image::ImageStore::new();
        setup.images = Some(images.clone());
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone()).with_images(images);
        let (sent, received) = channel();
        let mut script = Script::with_waker(|forward| {
            let pending = Arc::new(AtomicBool::new(false));
            let rearm = Arc::clone(&pending);
            let waker = Waker::new(
                pending,
                Arc::new(move || {
                    rearm.store(false, Ordering::Release);
                    forward.wake();
                    let _ = sent.send(());
                }),
            );
            let pool = Arc::new(Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            ));
            let context = Context {
                shaper: Arc::clone(&shaper),
                shapes: Arc::new(ShapeCache::new(1 << 22)),
                atlas: atlas.clone(),
                arena: arena.clone(),
                pool: Arc::clone(&pool),
                scale: 2.0,
                appearance: Appearance::Dark,
                waker,
            };
            let mut desk = Desk::new(&context, setup);
            desk.set_sidebar_open(true);
            desk.set_sidebar_width(crate::theme::size::INLINE_NAVIGATION);
            let theme = desk.theme();
            Driver::new(
                desk,
                NullPresenter(renderer),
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
        let pool = Arc::clone(&script.handler().app().cx.pool);
        let window = script.windows()[0];
        script.send(window, Event::Resized { size, scale: 2.0 });
        Self {
            script,
            window,
            pool,
            received,
        }
    }

    fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    fn pump(&mut self) {
        for _ in 0..400 {
            self.script.wake_pending();
            self.pool.run_pending(usize::MAX);
            if !self.script.frame(self.window) {
                return;
            }
        }
        panic!("scene did not rest");
    }

    fn wait(&mut self, what: &str, done: impl Fn(&mut Desk) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.pump();
            if done(self.desk()) {
                return;
            }
            self.received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("waiting for {what}: {e}"));
        }
    }

    fn draw(&mut self) {
        self.script.send(self.window, Event::Visibility(true));
        self.pump();
    }

    fn probe(&mut self, n: usize) -> ProbeResult {
        let mut auto = Auto::new(None);
        auto.late = Some(0);
        auto.stage = Stage::Shot {
            n,
            ready: 20,
            posed: Some(12),
        };
        let result = Arc::new(Mutex::new(None));
        self.desk().set_script(Box::new(Expired {
            auto: Some(auto),
            result: Arc::clone(&result),
            next: n + 1,
        }));
        self.draw();
        result
            .lock()
            .expect("probe result")
            .take()
            .expect("probe ran once")
    }

    fn actual_ink(&self, text: &str, refused: bool) {
        let layout: Value =
            serde_json::from_str(&self.script.handler().layout_json()).expect("layout");
        let (width, height) = if refused {
            (640.0, 800.0)
        } else {
            (1440.0, 900.0)
        };
        let body = bounds(&layout, text, width, height).expect("declaration fits");
        let mut glyphs = 0;
        for (instance, at) in self
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(i, _)| i.glyph_slot().is_some())
        {
            let local = instance.rect();
            let rect = Rect::new(
                local.x + at.offset[0],
                local.y + at.offset[1],
                local.w,
                local.h,
            );
            if rect.x + rect.w <= body.x
                || rect.x >= body.x + body.w
                || rect.y + rect.h <= body.y
                || rect.y >= body.y + body.h
            {
                continue;
            }
            assert!(
                rect.x >= body.x - 1.0
                    && rect.y >= body.y - 1.0
                    && rect.x + rect.w <= body.x + body.w + 1.0
                    && rect.y + rect.h <= body.y + body.h + 1.0
            );
            assert!(
                rect.x >= 0.0
                    && rect.y >= 40.0
                    && rect.x + rect.w <= width
                    && rect.y + rect.h <= height
            );
            glyphs += 1;
        }
        assert_eq!(glyphs, text.chars().filter(|c| !c.is_whitespace()).count());
    }
}

#[test]
fn all_recovery_poses_use_actual_reads_fit_and_reject_changed_postpose_state() {
    assert_eq!(SHOTS.len(), 275);
    assert_eq!(SHOTS[SHOTS.len() - 10].name, "195-home-empty-light");
    assert_eq!(
        SHOTS.last().expect("last").name,
        "204-home-controls-narrow-light"
    );
    for name in [
        "387-recovery-ready-light",
        "388-recovery-ready-dark",
        "389-recovery-unknown-light",
        "390-recovery-unknown-dark",
    ] {
        let mut h = Harness::new(name);
        let refused = name.contains("unknown");
        h.wait("prepared synthetic world", world_ready);
        Auto::pose(h.desk(), Pose::Recovery(refused));
        h.draw();
        if !refused {
            h.wait("accepted beta provider read", |d| provider_ready(d, "beta"));
            finish(h.desk());
            h.draw();
        }
        h.wait("actual consumer completion", |d| ready(d, refused));
        let result = Arc::new(Mutex::new(None));
        h.desk()
            .set_script(Box::new(Inspect(refused, Arc::clone(&result))));
        h.draw();
        result
            .lock()
            .expect("result")
            .take()
            .expect("checked")
            .expect("capture guard");
        h.actual_ink(
            if refused {
                NOTICE
            } else {
                "Connection details"
            },
            refused,
        );
        if refused {
            h.desk().settings.providers.set_recovery_notice(None);
        } else {
            h.desk().settings.providers.conn[3].set_text("changed after pose");
        }
        assert!(!ready(h.desk(), refused));
        h.script.advance(Duration::from_secs(41));
        let n = SHOTS.iter().position(|s| s.name == name).expect("pose");
        let result = h.probe(n);
        assert!(result.advanced);
        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0].contains("never settled"));
    }
}
