//! macOS-only scene preflight through the exact private Auto worlds.

use super::*;
use crate::app::Setup;
use crate::auto::{Auto, Pose, SHOTS, Stage};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::color::Paint;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, Waker, WindowId, WindowOptions};
use ev_ui::{Context, Driver, NullPresenter, surface::Pool};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

type Window = Script<Driver<Desk, NullPresenter>>;

struct Inspect(Arc<Mutex<Option<Result<(), String>>>>);

impl crate::meter::Script for Inspect {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&crate::meter::FrameSample>) {
        *self.0.lock().expect("inspection") = Some(check(desk, ui));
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
        assert!(matches!(shot.pose, Pose::MissingDetails));
        assert_eq!(shot.size, Some((640.0, 800.0)));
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
                    size: (640.0, 800.0),
                    ..WindowOptions::default()
                },
                theme,
            )
        });
        let pool = Arc::clone(&script.handler().app().cx.pool);
        let window = script.windows()[0];
        script.send(
            window,
            Event::Resized {
                size: (640.0, 800.0),
                scale: 2.0,
            },
        );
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
        let deadline = Instant::now() + Duration::from_secs(90);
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

    fn actual_ink_fits(&self) {
        let layout: Value =
            serde_json::from_str(&self.script.handler().layout_json()).expect("layout");
        let word = bounds(&layout, "Stopped").expect("word bounds");
        let reason = bounds(&layout, WHY).expect("reason bounds");
        let mut reason_ink = 0;
        let mut word_ink = 0;
        let mut bottom = reason.y;
        for (instance, at) in self
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(i, _)| i.glyph_slot().is_some())
        {
            let local = instance.rect();
            let r = Rect::new(
                local.x + at.offset[0],
                local.y + at.offset[1],
                local.w,
                local.h,
            );
            // include intersections and overflow, not just glyphs that already fit.
            if r.x + r.w <= crate::theme::size::INLINE_NAVIGATION
                || r.y + r.h <= reason.y
                || r.y >= reason.y + reason.h
            {
                continue;
            }
            assert!(
                r.x >= word.x - 1.0 && r.x + r.w <= reason.x + reason.w + 1.0,
                "state/reason actual glyph exceeds body max width: {r:?} in {word:?}/{reason:?}"
            );
            assert!(
                r.y >= reason.y - 1.0 && r.y + r.h <= reason.y + reason.h + 1.0,
                "actual glyph exceeds wrapped line block: {r:?} in {reason:?}"
            );
            assert!(r.x >= 272.0 && r.y >= 40.0 && r.x + r.w <= 640.0 && r.y + r.h <= 800.0);
            if r.x < word.x + word.w {
                assert_eq!(
                    instance.fill_paint(),
                    Paint::indexed(crate::theme::slots::FAILED)
                );
                word_ink += 1;
            } else {
                reason_ink += 1;
                bottom = bottom.max(r.y + r.h);
            }
        }
        assert_eq!(word_ink, "Stopped".chars().count());
        assert_eq!(
            reason_ink,
            WHY.chars().filter(|c| !c.is_whitespace()).count(),
            "every nonblank ASCII glyph from this FixedShaper scene is in the bounded line band"
        );
        assert!(bottom > reason.y + 20.0, "the long reason actually wraps");
        eprintln!(
            "Missing actual render: {word_ink} failed word glyphs, {reason_ink} reason glyphs, last ink y={bottom}; body={reason:?}"
        );
    }
}

#[test]
fn both_missing_poses_fit_and_a_broken_postpose_is_bounded() {
    assert_eq!(WHY.chars().count(), 60);
    assert!(
        WHY.chars().count() < 80,
        "layout dump retains the complete reason"
    );
    assert_eq!(SHOTS.len(), 271);
    assert_eq!(SHOTS[SHOTS.len() - 10].name, "195-home-empty-light");
    assert_eq!(
        SHOTS.last().expect("last").name,
        "204-home-controls-narrow-light"
    );
    for name in ["385-missing-details-light", "386-missing-details-dark"] {
        let mut h = Harness::new(name);
        h.wait(
            "normal supervisor Missing publication consumed",
            world_ready,
        );
        Auto::pose(h.desk(), Pose::MissingDetails);
        h.draw();
        assert!(ready(h.desk()));
        let result = Arc::new(Mutex::new(None));
        h.desk().set_script(Box::new(Inspect(Arc::clone(&result))));
        h.draw();
        result
            .lock()
            .expect("result")
            .take()
            .expect("checked")
            .expect("complete capture geometry");
        h.actual_ink_fits();
        let n = SHOTS
            .iter()
            .position(|s| s.name == name)
            .expect("shot index");
        h.script.send(
            h.window,
            Event::Resized {
                size: (640.0, 799.0),
                scale: 2.0,
            },
        );
        h.pump();
        assert!(
            ready(h.desk()),
            "source remains ready at the wrong actual height"
        );
        let ProbeResult { failures, advanced } = h.probe(n);
        assert!(advanced, "invalid capture geometry did not advance");
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains("unexpected actual window/scale"));
        h.script.send(
            h.window,
            Event::Resized {
                size: (640.0, 800.0),
                scale: 2.0,
            },
        );
        h.pump();
        h.desk()
            .feed()
            .expect("feed")
            .composer
            .field
            .set_text("changed after pose");
        assert!(
            !ready(h.desk()),
            "capture readiness rejects the changed draft"
        );
        let ProbeResult { failures, advanced } = h.probe(n);
        assert_eq!(failures, [] as [String; 0]);
        assert!(!advanced, "changed draft passed capture-time readiness");
        // host frame time only; the live runtime's normal grace is untouched.
        h.script.advance(Duration::from_secs(41));
        let ProbeResult { failures, advanced } = h.probe(n);
        assert!(advanced, "expired post-pose failure did not advance");
        assert_eq!(failures, [format!("{name} never settled")]);
        h.pump();
        assert!(!h.script.window(h.window).expect("window").frame_requested());
    }
}
