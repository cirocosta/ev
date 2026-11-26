//! Real scoped tile ownership through scripted Desk input and paint.

use std::any::Any;
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ev_draw::geom::Point;
use ev_draw::image::{ImageKey, ImageState, Pixels, TextureFactory};
use ev_draw::render::Drawn;
use ev_host::{Button, Event, Magnify, PointerKind, Scroll, ScrollPhase, ScrollUnit};

use crate::common::preview_expand::{body, pointer, source_hit};
use crate::common::rest::assert_rests;
use crate::common::timeline::TimelineRig;
use crate::common::{Rig, journal_titled};

const LIMIT: Duration = Duration::from_secs(20);

struct DropEvent {
    id: usize,
    bytes: usize,
    thread: ThreadId,
}

struct Texture {
    id: usize,
    bytes: usize,
    drops: mpsc::Sender<DropEvent>,
}

impl Drop for Texture {
    fn drop(&mut self) {
        let _ = self.drops.send(DropEvent {
            id: self.id,
            bytes: self.bytes,
            thread: thread::current().id(),
        });
    }
}

struct Factory {
    next: AtomicUsize,
    drops: mpsc::Sender<DropEvent>,
}

impl TextureFactory for Factory {
    fn create(&self, pixels: &Pixels) -> Result<Box<dyn Any + Send + Sync>, String> {
        Ok(Box::new(Texture {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            bytes: pixels.bytes(),
            drops: self.drops.clone(),
        }))
    }
}

// Same 101-node tall scene as the preview expansion performance case.
fn fixture(textures: Option<Arc<dyn TextureFactory>>) -> TimelineRig {
    let mut rig = TimelineRig::new(&journal_titled("Docs", &[("hi", "hello")]));
    if let Some(textures) = textures {
        rig.images.attach_textures(textures);
    }
    let mut source = String::from("```mermaid\nflowchart TB\n");
    for n in 0..100 {
        writeln!(source, "A{n}-->A{};", n + 1).unwrap();
    }
    source.push_str("```\n");
    rig.desk()
        .stage_file("README.md", &source, ev_desk::file_tabs::Staged::Normal);
    rig.desk().toggle_file_preview();
    rig.send(Event::Visibility(true));
    rig.wait("the ready diagram is presented", |desk| {
        desk.shown_preview()
            .is_some_and(|p| !p.asking() && p.drawn())
            && source_hit(desk).is_some()
    });
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.wait("modal overview raster completes", |desk| {
        desk.pictures_pending() == 0
    });
    settle_tiles(&mut rig);
    assert!(!modal_keys(&rig).is_empty(), "fitted overview was painted");
    rig
}

fn settle_tiles(rig: &mut Rig) {
    rig.pump();
    assert!(rig.images.wait_idle(LIMIT));
    rig.pump();
}

fn modal_keys(rig: &Rig) -> HashSet<ImageKey> {
    let geometry = rig.script.handler().geometry();
    let canvas = geometry
        .iter()
        .find(|node| {
            node.role() == ev_ui::Role::List
                && node
                    .parent()
                    .and_then(|at| geometry.node(at))
                    .is_some_and(|parent| parent.label() == "Expanded diagram")
        })
        .expect("modal canvas")
        .rect();
    let clip = [canvas.x, canvas.y, canvas.w, canvas.h].map(f32::to_bits);
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            Drawn::Image(_, slot, key) if slot.clip.map(f32::to_bits) == clip => Some(key),
            _ => None,
        })
        .collect()
}

fn anchor(rig: &Rig) -> (f32, f32) {
    let (x, y, w, h) = rig.rect_of("Expanded diagram").unwrap();
    (x + w / 2.0, y + h / 2.0)
}

fn zoom(rig: &mut Rig, by: f32, at: (f32, f32)) {
    rig.send(Event::Magnify(Magnify::new(by, at)));
    settle_tiles(rig);
}

fn fit_down(rig: &mut Rig) -> Point {
    let fit = rig.center_of("Fit").expect("Fit control");
    rig.send(Event::Pointer(ev_host::Pointer::new(
        PointerKind::Moved,
        (fit.x, fit.y),
    )));
    rig.pump();
    pointer(rig, PointerKind::Down, Button::Left, fit);
    rig.pump();
    fit
}

struct ReleaseGate(ev_desk::md_preview::Gate);

impl Drop for ReleaseGate {
    fn drop(&mut self) {
        self.0.hold(false);
    }
}

#[test]
fn fit_retires_ready_detail_textures_off_the_caller() {
    let (drops, dropped) = mpsc::channel();
    let mut rig = fixture(Some(Arc::new(Factory {
        next: AtomicUsize::new(0),
        drops,
    })));
    let overview = modal_keys(&rig);
    let at = anchor(&rig);
    zoom(&mut rig, 7.0, at);
    let warm = modal_keys(&rig);
    let detail: Vec<_> = warm.difference(&overview).copied().collect();
    assert!(detail.len() > 1, "expected multiple ready detail tiles");
    // Take only IDs: retaining an Image here would move the last drop into the test.
    let mut expected: BTreeSet<_> = detail
        .iter()
        .map(|key| {
            let ImageState::Ready(image) = rig.images.peek(*key) else {
                panic!("presented detail was not resident");
            };
            image.gpu::<Texture>().expect("mock texture").id
        })
        .collect();
    let gate = rig.desk().refinement_gate();
    gate.hold(true);
    let held = ReleaseGate(gate.clone());
    let entered = gate.entered();
    rig.send(Event::Magnify(Magnify::new(1.0, at)));
    rig.pump();
    gate.wait_entered(entered);
    let mixed = modal_keys(&rig);
    assert!(
        !overview.is_disjoint(&mixed),
        "keep visible overview tiles while detail is held"
    );
    assert!(
        detail.iter().any(|key| mixed.contains(key)),
        "draw old detail as fallback"
    );
    assert!(
        rig.images.stats().pending > 1,
        "admit several new detail tiles"
    );

    let caller = thread::current().id();
    let fit = fit_down(&mut rig);
    // The headless renderer releases its previous frame on the caller. Hold
    // retirement through resolve so this test isolates store-side ownership.
    rig.desk().hold_preview_retirement(true);
    pointer(&mut rig, PointerKind::Up, Button::Left, fit);
    rig.pump();
    rig.desk().hold_preview_retirement(false);
    assert_eq!(
        modal_keys(&rig),
        overview,
        "Fit retains only overview draws"
    );
    assert!(
        detail.iter().all(|&key| !rig.images.contains(key)),
        "Fit unregisters the old detail immediately"
    );
    assert_eq!(rig.images.stats().pending, 0, "Fit cancels queued demand");
    assert!(
        !rig.images.wait_idle(Duration::ZERO),
        "the running loader is still held"
    );
    drop(held);
    settle_tiles(&mut rig);
    assert_eq!(modal_keys(&rig), overview, "the late tiles cannot undo Fit");

    let deadline = Instant::now() + LIMIT;
    let mut caller_drops = 0;
    let mut caller_bytes = 0;
    while !expected.is_empty() {
        let event = dropped
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| panic!("missing drops: {expected:?}"));
        if expected.remove(&event.id) && event.thread == caller {
            caller_drops += 1;
            caller_bytes += event.bytes;
        }
    }
    assert_eq!(
        (caller_drops, caller_bytes),
        (0, 0),
        "Fit destroyed detail textures on the foreground caller (drops, raster bytes)"
    );
    assert_rests(&mut rig, "fit after retiring detail");
}

#[derive(Default)]
struct Samples {
    dispatch: Vec<Duration>,
    paint: Vec<Duration>,
}

fn paint(rig: &mut Rig) -> Duration {
    let start = Instant::now();
    let painted = rig.script.frame(rig.window);
    let elapsed = start.elapsed();
    assert!(painted, "gesture must request a frame");
    elapsed
}

impl Samples {
    fn step(&mut self, rig: &mut Rig, dispatch: impl FnOnce(&mut Rig)) {
        let start = Instant::now();
        dispatch(rig);
        self.dispatch.push(start.elapsed());
        let elapsed = paint(rig);
        self.paint.push(elapsed);
    }

    fn report(self, label: &str) {
        report(label, "dispatch", self.dispatch);
        report(label, "first_paint", self.paint);
    }
}

fn report(label: &str, phase: &str, mut values: Vec<Duration>) {
    values.sort_unstable();
    let n = values.len();
    let us = |p: usize| values[(n * p).div_ceil(100) - 1].as_secs_f64() * 1e6;
    eprintln!(
        "{label:8} {phase:16} n={n} p95={:.2}us p99={:.2}us max={:.2}us",
        us(95),
        us(99),
        us(100)
    );
}

#[test]
#[ignore = "manual headless timing: run alone, using the same profile before and after"]
fn gesture_and_paint_timing() {
    let mut rig = fixture(None);
    let at = anchor(&rig);
    let overview = modal_keys(&rig);
    let (mut pan, mut density, mut fit) =
        (Samples::default(), Samples::default(), Samples::default());
    let mut density_ready = Vec::new();
    let scroll = |dy, phase| {
        Event::Scroll(
            Scroll::new((0.0, dy), ScrollUnit::Pixels)
                .with_position(at)
                .with_phase(phase),
        )
    };
    for _ in 0..100 {
        zoom(&mut rig, 7.0, at);
        let old = modal_keys(&rig);
        assert!(
            old.difference(&overview).count() > 1,
            "warm detail before pan"
        );
        let (_, _, _, height) = rig.rect_of("Expanded diagram").unwrap();
        pan.step(&mut rig, |rig| {
            rig.send(scroll(-height * 0.6, ScrollPhase::Began));
        });
        settle_tiles(&mut rig);
        let panned = modal_keys(&rig);
        assert!(
            old.difference(&panned).any(|key| !overview.contains(key)),
            "pan must retire a visible detail tile"
        );
        assert!(
            panned.difference(&old).any(|key| !overview.contains(key)),
            "pan must demand a new detail tile"
        );
        rig.send(scroll(0.0, ScrollPhase::Ended));
        rig.pump();

        density.step(&mut rig, |rig| {
            rig.send(Event::Magnify(Magnify::new(1.0, at)));
        });
        // Worker waits, wake delivery and sample validation are outside the timing.
        // In the normal path the old density may survive until the ready paint.
        assert!(rig.images.wait_idle(LIMIT));
        rig.script.wake_pending();
        if rig.script.window(rig.window).unwrap().frame_requested() {
            density_ready.push(paint(&mut rig));
        }
        settle_tiles(&mut rig);
        let sharper = modal_keys(&rig);
        assert!(
            panned
                .difference(&sharper)
                .any(|key| !overview.contains(key)),
            "density must retire old detail"
        );
        assert!(
            sharper.difference(&panned).count() > 1,
            "density must draw new detail"
        );

        let button = fit_down(&mut rig);
        fit.step(&mut rig, |rig| {
            pointer(rig, PointerKind::Up, Button::Left, button);
        });
        settle_tiles(&mut rig);
        assert_eq!(modal_keys(&rig), overview, "Fit must remove detail");
    }
    eprintln!("101-node Mermaid, Script/NullPresenter, no native presentation");
    pan.report("pan");
    density.report("density");
    if !density_ready.is_empty() {
        report("density", "ready_paint", density_ready);
    }
    fit.report("fit");
}
