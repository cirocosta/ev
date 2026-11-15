//! A headless rig: the real `Desk` on the scripted host, the null
//! presenter, the fixed-metrics shaper and a firehose with a fixed seed.

// each test file uses a different part of this module
#![allow(dead_code)]

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ev_desk::app::{Desk, Setup};
use ev_desk::showcase;
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::geom::Point;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_host::{
    Appearance, Button, Event, Host, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind,
    Script, Waker, WindowId, WindowOptions, code,
};
use ev_live::{Firehose, Params, SessionKey, Status};
use ev_ui::surface::Pool;
use ev_ui::{Context, Driver, NullPresenter, Theme};

pub type Rigged = Script<Driver<Desk, NullPresenter>>;

pub const WIDTH: f32 = 1200.0;
pub const HEIGHT: f32 = 800.0;

pub struct Rig {
    pub script: Rigged,
    pub window: WindowId,
    pub firehose: Arc<Firehose>,
    pub pool: Arc<Pool>,
    pending: Arc<AtomicBool>,
}

/// A calm world: small, deterministic, nothing streams unless asked.
pub fn calm() -> Params {
    Params {
        seed: 3,
        sessions: 40,
        summary_changes_per_sec: 0.0,
        replay_events: 300,
        events_per_sec: 50.0,
        approval_every: 0,
        question_every: 0,
        client: "firehose".into(),
        rich: true,
    }
}

impl Rig {
    pub fn new(params: Params, follows: usize) -> Rig {
        let (setup, firehose) = showcase::setup(params, follows);
        Self::with_setup(setup, firehose)
    }

    pub fn with_setup(setup: Setup, firehose: Arc<Firehose>) -> Rig {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let pool = Arc::new(Pool::inline(
            Arc::clone(&shaper),
            atlas.clone(),
            arena.clone(),
        ));
        // the scripted host makes its waker with the host: this one
        // forwards to it once the script exists
        let late: Arc<OnceLock<Waker>> = Arc::new(OnceLock::new());
        let pending = Arc::new(AtomicBool::new(false));
        let forward = Arc::clone(&late);
        let waker = Waker::new(
            Arc::clone(&pending),
            Arc::new(move || {
                if let Some(host) = forward.get() {
                    host.wake();
                }
            }),
        );
        let context = Context {
            shaper: Arc::clone(&shaper),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::clone(&pool),
            scale: 2.0,
            waker,
            appearance: Appearance::Dark,
        };
        let desk = Desk::new(&context, setup);
        let theme: Theme = desk.theme();
        let options = WindowOptions {
            size: (WIDTH, HEIGHT),
            ..WindowOptions::default()
        };
        let driver = Driver::new(
            desk,
            NullPresenter(renderer),
            shaper,
            atlas,
            arena,
            options,
            theme,
        );
        let mut script = Script::new(driver);
        let window = script.windows()[0];
        let host_waker = script.host().waker();
        let _ = late.set(host_waker);
        // a wake that came before the forward was set is lost: take the
        // flag back and wake once
        pending.store(false, std::sync::atomic::Ordering::SeqCst);
        script.host().waker().wake();
        script.send(
            window,
            Event::Resized {
                size: (WIDTH, HEIGHT),
                scale: 2.0,
            },
        );
        let mut rig = Rig {
            script,
            window,
            firehose,
            pool,
            pending,
        };
        rig.pump();
        rig
    }

    pub fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    /// Delivers pending wakes and draws frames until the window asks for
    /// no more; returns how many frames it drew.
    pub fn pump(&mut self) -> u32 {
        let mut drawn = 0;
        for _ in 0..400 {
            // the host clears its own flag; this rig's forwarding waker
            // has one of its own to clear when the wake is delivered
            self.pending
                .store(false, std::sync::atomic::Ordering::SeqCst);
            self.script.wake_pending();
            self.pool.run_pending(usize::MAX);
            if !self.script.frame(self.window) {
                break;
            }
            drawn += 1;
        }
        drawn
    }

    /// Pumps, with short sleeps for the runtime's threads, until `done`.
    pub fn settle(&mut self, what: &str, mut done: impl FnMut(&mut Desk) -> bool) {
        let started = Instant::now();
        loop {
            self.pump();
            if done(self.desk()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "never settled: {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the first listing arrived, the tabs are live and their
    /// rows are in view.
    pub fn ready(&mut self) {
        self.settle("live and drawn", |desk| {
            !desk.sidebar().is_empty()
                && desk.feed().is_none_or(|f| {
                    matches!(f.snapshot().status, Status::Live)
                        && f.view().layout().is_some_and(|l| {
                            !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                        })
                })
        });
    }

    /// Asks for a frame without changing anything, as a test that moves a
    /// view directly must (the host's events would have asked).
    pub fn nudge(&mut self) -> u32 {
        self.send(Event::Visibility(true));
        self.pump()
    }

    pub fn frames(&self) -> u64 {
        self.script.frames_delivered(self.window)
    }

    pub fn send(&mut self, event: Event) {
        self.script.send(self.window, event);
    }

    /// A click at a window point.
    pub fn click(&mut self, x: f32, y: f32) {
        let at = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (x, y),
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        self.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
        self.pump();
        self.send(at(PointerKind::Down));
        self.pump();
        self.send(at(PointerKind::Up));
        self.pump();
    }

    /// The centre of the node with this label, from the frame on screen.
    pub fn center_of(&self, label: &str) -> Option<Point> {
        let geometry = self.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == label)
            .map(|n| {
                let r = n.rect();
                Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0)
            })
    }

    pub fn click_label(&mut self, label: &str) {
        let p = self
            .center_of(label)
            .unwrap_or_else(|| panic!("no node labelled {label:?}"));
        self.click(p.x, p.y);
    }

    pub fn key(&mut self, key: Key, modifiers: Modifiers, hardware: u16) {
        let event = KeyEvent::new(KeyState::Down, key)
            .with_modifiers(modifiers)
            .with_code(hardware);
        self.send(Event::Key(event));
        self.pump();
    }

    pub fn cmd(&mut self, c: char, hardware: u16) {
        self.key(Key::char(c), Modifiers::META, hardware);
    }
}

/// The key of session `n` of the rig's firehose.
pub fn key_of(rig: &Rig, n: usize) -> SessionKey {
    rig.firehose.key(n).expect("session").clone()
}

pub fn digit(n: u8) -> (char, u16) {
    let hardware = [
        code::DIGIT_0,
        code::DIGIT_1,
        code::DIGIT_2,
        code::DIGIT_3,
        code::DIGIT_4,
        code::DIGIT_5,
        code::DIGIT_6,
        code::DIGIT_7,
        code::DIGIT_8,
        code::DIGIT_9,
    ];
    (char::from(b'0' + n), hardware[usize::from(n)])
}
