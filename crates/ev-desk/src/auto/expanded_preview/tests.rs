//! The exact showcase worlds on a 640x800 scripted window at scale two.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::image::ImageStore;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{Appearance, Event, Script, Waker, WindowId, WindowOptions};
use ev_ui::{Context, Driver, NullPresenter, surface::Pool};

use super::*;
use crate::app::Setup;
use crate::auto::{Auto, Pose, SHOTS};

type Window = Script<Driver<Desk, NullPresenter>>;

const ENABLED: u8 = 1;
const READY: u8 = 2;
const REJECTED: u8 = 4;
const OBSERVE: u8 = 8;

struct Readiness(Arc<AtomicU8>);

impl crate::meter::Script for Readiness {
    fn frame(
        &mut self,
        desk: &mut Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&crate::meter::FrameSample>,
    ) {
        let state = self.0.fetch_and(!OBSERVE, Ordering::AcqRel);
        if state & ENABLED == 0 {
            return;
        }
        // sampling may invalidate a chunk. stay in declaration, and let
        // each real wake fund one later observation of the painted result.
        // bit operations preserve a wake arriving during this callback.
        if ready(desk) {
            check(desk).expect("complete fitted panel and ready current source");
            self.0.fetch_or(READY, Ordering::Release);
        } else {
            self.0.fetch_or(REJECTED, Ordering::Release);
            self.0.fetch_and(!READY, Ordering::Release);
            if state & OBSERVE != 0 {
                ui.request_frame();
            }
        }
    }
}

struct Harness {
    script: Window,
    window: WindowId,
    pool: Arc<Pool>,
    received: Receiver<()>,
    readiness: Arc<AtomicU8>,
}

impl Harness {
    fn new(name: &str) -> Self {
        let shot = SHOTS.iter().find(|shot| shot.name == name).expect("pose");
        assert!(matches!(shot.pose, Pose::ExpandedPreview));
        assert_eq!(shot.size, Some((640.0, 800.0)));
        let (source, firehose, keys) = shot.world.build();
        firehose.pause_live();
        // appearance staging must not opt its source into command execution.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        for command in [
            ev_live::Command::Claim,
            ev_live::Command::Decide {
                approval: "synthetic".into(),
                approved: true,
                reason: String::new(),
            },
            ev_live::Command::Submit {
                text: "synthetic".into(),
                id: "pose".into(),
                mode: ev_live::SubmitMode::Steer,
                attachments: Vec::new(),
            },
        ] {
            assert_eq!(
                runtime
                    .block_on(source.request(keys[0].clone(), command))
                    .expect_err("default refusal")
                    .to_string(),
                "this source sends no commands"
            );
        }
        let images = ImageStore::new();
        let mut setup = Setup::new(source);
        setup.open = keys;
        setup.firehose = Some(firehose);
        setup.images = Some(images.clone());
        setup.forced_dark = Some(shot.dark);
        setup.clock = crate::showcase::clock();
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone()).with_images(images);
        let (sent, received) = channel();
        let readiness = Arc::new(AtomicU8::new(0));
        let mut script = Script::with_waker(|forward| {
            let pending = Arc::new(AtomicBool::new(false));
            let rearm = Arc::clone(&pending);
            let observed = Arc::clone(&readiness);
            let waker = Waker::new(
                pending,
                Arc::new(move || {
                    rearm.store(false, Ordering::Release);
                    observed.fetch_or(OBSERVE, Ordering::Release);
                    forward.wake();
                    let _ = sent.send(());
                }),
            );
            let completion = waker.clone();
            let pool = Arc::new(Pool::new(
                0,
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
                Arc::new(move || completion.wake()),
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
            desk.set_script(Box::new(Readiness(Arc::clone(&readiness))));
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
            readiness,
        }
    }

    fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    fn wait(&mut self, what: &str, mut done: impl FnMut(&mut Desk) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            for _ in 0..400 {
                self.script.wake_pending();
                self.pool.run_pending(usize::MAX);
                if !self.script.frame(self.window) {
                    break;
                }
            }
            if done(self.desk()) {
                return;
            }
            self.received
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| panic!("waiting for {what}: {error}"));
        }
    }

    fn open(&mut self) {
        self.readiness.store(0, Ordering::Release);
        pose(self.desk());
        self.script.send(self.window, Event::Visibility(true));
        self.wait("accepted ready inline source", |desk| {
            desk.shown_preview().is_some_and(|p| {
                !p.asking()
                    && p.shown().is_some()
                    && p.drawn()
                    && p.document()
                        .ids
                        .first()
                        .and_then(|row| p.expansion_key(*row))
                        .and_then(|key| desk.pictures.ready_layout(key))
                        .is_some()
            })
        });
        assert!(
            self.desk()
                .shown_preview()
                .expect("preview")
                .expanded
                .is_none()
        );
        self.wait_ready("painted current finite modal tiles");
    }

    fn wait_ready(&mut self, what: &str) {
        self.readiness.fetch_and(OBSERVE, Ordering::AcqRel);
        self.readiness.fetch_or(ENABLED, Ordering::Release);
        self.script.send(self.window, Event::Visibility(true));
        let readiness = Arc::clone(&self.readiness);
        self.wait(what, |_| readiness.load(Ordering::Acquire) & READY != 0);
    }
}

#[test]
fn both_expanded_poses_fit_the_actual_narrow_window_and_keep_commands_refused() {
    for name in ["353-preview-expanded-light", "354-preview-expanded-dark"] {
        let mut harness = Harness::new(name);
        harness.open();
        let preview = harness.desk().shown_preview_mut().expect("preview");
        preview.expanded.as_mut().expect("modal").changed();
        harness.wait_ready("new current chunk");
        assert_ne!(
            harness.readiness.load(Ordering::Acquire) & REJECTED,
            0,
            "frame callback rejected the retained prior-revision chunk"
        );
        // a real panel press owns its release; changing synthetic worlds
        // must close this owner before clearing that outstanding fence.
        harness.script.send(
            harness.window,
            Event::Pointer(
                ev_host::Pointer::new(ev_host::PointerKind::Down, (320.0, 400.0))
                    .with_button(ev_host::Button::Left),
            ),
        );
        let serial = harness.desk().views.shown_file().expect("file").serial;
        assert!(!harness.desk().expansion_pose_owned(serial));
        harness.readiness.store(0, Ordering::Release);
        Auto::start(harness.desk(), &crate::auto::DETAILED);
        assert!(
            !harness.desk().expansion.blocked(),
            "synthetic transition clears only after closing owner"
        );
        assert!(
            harness
                .desk()
                .shown_preview()
                .is_none_or(|p| p.expanded.is_none())
        );
        harness.open();
    }
}
