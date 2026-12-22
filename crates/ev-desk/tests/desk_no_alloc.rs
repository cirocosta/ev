//! A steady frame and a scroll frame of the real window allocate nothing
//! on the UI thread after warm-up. The counting allocator counts per
//! thread, so each test sees only its own allocations.
//!
//! This is its own test target, not a module of `desk`: it installs a
//! global allocator and arms a process-wide allocation trap, which no
//! other test may share.

#[path = "desk/common/mod.rs"]
mod common;
// the long memory panel's world; its re-export of the field's hint is
// for the window tests
#[allow(unused_imports)]
#[path = "desk/memory_rig/mod.rs"]
mod memory_rig;

#[path = "desk/timeline_allocation_warm.rs"]
mod timeline_allocation_warm;

// the server a pull request is read from; this target uses a few routes
#[path = "../../ev-live/tests/support/fake_server.rs"]
mod fake_server;

use common::{Rig, calm};
use ev_gauge::alloc::{Counting, thread_counts};
use ev_host::Event;

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn distinct_palette_scores_do_not_allocate_per_match() {
    use ev_desk::palette::{Item, Palette, Scope};

    // 256 entries rank on this thread. each title puts z at a new offset.
    let items = (0..256)
        .map(|i| {
            Item::session(
                "x".repeat(i + 1) + " z",
                String::new(),
                String::new(),
                ev_live::SessionKey::new("desk", &i.to_string()),
            )
        })
        .collect();
    let mut palette = Palette::new(items, Scope::Sessions);
    let before = thread_counts().0;
    palette.filter("z");
    let made = thread_counts().0 - before;
    assert!(palette.current());
    assert_eq!(palette.len(), 256);
    assert!(made < 32, "{made} allocations for 256 distinct scores");
}

/// The label of the feed's jump control.
const PILL: &str = "Jump to latest";

/// A rig on a paused world, ready, with the pool quiet.
fn rig() -> Rig {
    let params = ev_live::Params {
        replay_events: 3000,
        ..calm()
    };
    let mut rig = Rig::new_paused(params, 1);
    rig.ready();
    catalogs_in(&mut rig);
    for _ in 0..30 {
        rig.nudge();
    }
    rig
}

thread_local! {
    /// Where the first allocation of the last frame that allocated came
    /// from.
    static WHERE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Allocations the closure made on this thread. The trap of the counting
/// allocator is armed meanwhile: the first allocation of a closure that
/// allocates leaves its backtrace in `where_it_was()`.
fn allocations(work: impl FnOnce()) -> u64 {
    let before = thread_counts().0;
    ev_gauge::alloc::arm_trap();
    work();
    let trace = ev_gauge::alloc::take_trap();
    let made = thread_counts().0 - before;
    if let Some(trace) = trace {
        WHERE.with(|w| *w.borrow_mut() = trace);
    }
    made
}

/// The backtrace of the first allocation of the last frame that
/// allocated, cut to the frames of the window's own code.
fn where_it_was() -> String {
    WHERE.with(|w| {
        let trace = w.borrow();
        let lines: Vec<&str> = trace.lines().map(str::trim).collect();
        let mut out = Vec::new();
        for pair in lines.windows(2) {
            if pair[1].starts_with("at ")
                && !pair[1].contains("/rustc/")
                && !pair[0].contains("ev_gauge")
                && !pair[0].starts_with("note")
            {
                out.push(format!("{} {}", pair[0], pair[1]));
            }
        }
        out.truncate(12);
        out.join("\n")
    })
}

#[derive(Default)]
struct TextureUploads(std::sync::atomic::AtomicUsize);

impl ev_draw::image::TextureFactory for TextureUploads {
    fn create(
        &self,
        _: &ev_draw::image::Pixels,
    ) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Box::new(()))
    }
}

fn warm_svg_preview() -> (Rig, std::sync::Arc<TextureUploads>) {
    use ev_desk::feed::hit::Hit;
    use ev_draw::image::ImageStore;
    use std::sync::Arc;

    let answer = "```svg\n<svg xmlns='http://www.w3.org/2000/svg' width='640' height='320'><rect width='640' height='320'/></svg>\n```";
    let store = ImageStore::new();
    let textures = Arc::new(TextureUploads::default());
    store.attach_textures(textures.clone());
    let mut setup = ev_desk::app::Setup::new(Arc::new(common::Fixture::parse(&common::journal(
        &[("draw", answer)],
    ))));
    setup.open = vec![ev_live::SessionKey::new("alpha", "fixture")];
    setup.images = Some(store);
    let mut rig = Rig::with_setup(setup, Arc::new(ev_live::Firehose::new(calm())));
    let expand = |desk: &mut ev_desk::app::Desk| {
        desk.feed()?.view().surface().shown_rows().find_map(|row| {
            let hit = row.chunk?.hit_rect(Hit::ExpandSvg.id())?;
            Some((
                row.rect.x + hit.x + hit.w / 2.0,
                row.rect.y + hit.y + hit.h / 2.0,
            ))
        })
    };
    rig.settle("ready SVG", |desk| expand(desk).is_some());
    let (x, y) = expand(rig.desk()).unwrap();
    rig.click(x, y);
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(5)));
    rig.nudge();
    for _ in 0..4 {
        rig.click_label("+");
    }
    let started = std::time::Instant::now();
    while rig.images.stats().ready < 3 {
        rig.pump();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    rig.nudge();
    (rig, textures)
}

#[test]
#[allow(clippy::too_many_lines)] // keep the warm-up and allocation measurement together
fn a_warm_svg_crop_pose_frame_allocates_nothing() {
    use ev_host::{Scroll, ScrollPhase, ScrollUnit};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let (mut rig, textures) = warm_svg_preview();
    let uploads = || textures.0.load(Ordering::Relaxed);
    let image = rig.desk().preview_drawn().unwrap().1;
    let center = (image.x + image.w / 2.0, image.y + image.h / 2.0);
    let window = rig.window;
    let before = rig.images.stats().loads;
    for delta in [0.01, -0.01].into_iter().cycle().take(20) {
        // a subpixel pan changes the UVs while keeping the same integer crop.
        rig.script.send(
            window,
            Event::Scroll(Scroll::new((delta, 0.0), ScrollUnit::Pixels).with_position(center)),
        );
        let mut drew = false;
        let count = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "measure a pose frame, not an idle poll");
        assert_eq!(count, 0, "{}", where_it_was());
    }
    assert_eq!(rig.images.stats().loads, before);

    let before = rig.images.stats();
    let before_uploads = uploads();
    let mut previous = image;
    let mut frames = [(0, 0, 0, 0); 6];
    // Keep only the worker between frames idle, not the gesture. This
    // distinguishes deferral from a worker merely being too busy to keep up.
    for (delta, sample) in [5.0, 5.0, 5.0, -7.0, -7.0, -7.0]
        .into_iter()
        .zip(&mut frames)
    {
        rig.script.advance(Duration::from_millis(20));
        let start = rig.images.stats();
        let start_uploads = uploads();
        rig.send(Event::Scroll(
            Scroll::new((delta, 0.0), ScrollUnit::Pixels).with_position(center),
        ));
        let mut drew = false;
        let count = allocations(|| drew = rig.script.frame(window));
        assert!(drew);
        let current = rig.desk().preview_drawn().unwrap().1;
        assert!((current.x - previous.x).abs() >= 4.0);
        previous = current;
        assert!(rig.images.wait_idle(std::time::Duration::from_secs(5)));
        let end = rig.images.stats();
        *sample = (
            count,
            end.loads - start.loads,
            uploads() - start_uploads,
            end.entries,
        );
    }
    eprintln!("active SVG pan frames (allocations, loads, uploads, entries): {frames:?}");
    let first_allocation = where_it_was();

    // Let the host's timer drive refinement; no synthetic redraw or new input.
    rig.script.advance(std::time::Duration::from_millis(250));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while uploads() == before_uploads {
        rig.pump();
        assert!(
            std::time::Instant::now() < deadline,
            "settled crop never uploaded"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(rig.images.wait_idle(Duration::from_secs(5)));
    rig.pump();
    let settled = rig.images.stats();
    let settled_uploads = uploads();
    let settled_pose = rig.desk().preview_drawn().unwrap().1;
    eprintln!(
        "settled SVG pan (loads, uploads): {:?}",
        (
            settled.loads - before.loads,
            settled_uploads - before_uploads
        )
    );

    // Close during a fresh sequence. A pending settle must not register
    // or upload another crop after dismissing the preview.
    rig.send(Event::Scroll(Scroll {
        phase: ScrollPhase::Began,
        ..Scroll::new((12.0, 0.0), ScrollUnit::Pixels).with_position(center)
    }));
    assert!(rig.script.frame(window));
    assert!(rig.images.wait_idle(Duration::from_secs(5)));
    rig.click_label("Close");
    rig.script.advance(std::time::Duration::from_millis(250));
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(5)));
    rig.pump();
    let closed = rig.images.stats();
    eprintln!(
        "closed SVG pan (loads, uploads, entries): {:?}",
        (
            closed.loads - settled.loads,
            uploads() - settled_uploads,
            closed.entries
        )
    );
    assert_eq!(frames, [(0, 0, 0, before.entries); 6], "{first_allocation}");
    assert_eq!(settled.loads, before.loads + 1);
    assert_eq!(settled_uploads, before_uploads + 1);
    assert_eq!(settled.ready, before.ready);
    assert_eq!(settled_pose, previous);
    assert_eq!(closed.loads, settled.loads);
    assert_eq!(uploads(), settled_uploads);
    assert_eq!(closed.entries + 2, settled.entries);
    assert!(rig.desk().preview_drawn().is_none());
}

#[test]
fn a_steady_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    let mut worst = 0;
    for n in 0..200 {
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        if n >= 20 {
            assert!(drew, "frame {n} was not drawn: nothing was measured");
            worst = worst.max(allocs);
        }
    }
    assert_eq!(
        worst,
        0,
        "a steady frame allocated, first at:\n{}",
        where_it_was()
    );
}

// This test failed about once in thirty runs until the arena kept room
// for its free list (ev-draw/src/arena.rs, `FreeList::reserve`): the
// frame that released chunks could fragment the list past the largest
// count it had had, and grow it. Which chunks a frame releases follows
// how many rows the surface prepared before its time budget ended, which
// load moves; a failure here is that allocation back, or another like it.
#[test]
fn a_scroll_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    // walk the path once so that every row on it is prepared (the
    // measured walk is shorter than this one)
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
    }
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(40.0);
        rig.nudge();
    }
    // warm up: the "Jump to latest" pill is built the first time the reader
    // is far enough from the end, and that build allocates once; scroll
    // until the pill is on screen, so that what follows is steady
    let mut warm = 0;
    while rig.center_of(PILL).is_none() {
        assert!(warm < 100, "the pill never showed in {warm} frames");
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
        warm += 1;
    }
    let mut worst = 0;
    let mut total = 0;
    for n in 0..100 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "frame {n} was not drawn: nothing was measured");
        assert!(rig.center_of(PILL).is_some(), "frame {n} lost the pill");
        worst = worst.max(allocs);
        total += allocs;
    }
    assert_eq!(
        worst,
        0,
        "a scroll frame allocated ({total} in all), first at:\n{}",
        where_it_was()
    );
}

/// A card reply whose answer was lost stays on its way until Try again
/// or a reconnect: scroll frames of a long feed meanwhile allocate
/// nothing, as they do with no reply on its way.
#[test]
fn a_scroll_frame_with_a_lost_card_reply_allocates_nothing() {
    use common::async_cards::Cards;
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::with_history(dir.path(), 300);
    h.post();
    let (gate, _) = h.reply();
    h.finish(gate, Err(ev_live::RequestError::Uncertain("cut".into())));
    let mut rig = h.rig;
    let window = rig.window;
    let scroll = |rig: &mut Rig, by: f32| {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(by);
    };
    for _ in 0..200 {
        scroll(&mut rig, -40.0);
        rig.nudge();
    }
    for _ in 0..200 {
        scroll(&mut rig, 40.0);
        rig.nudge();
    }
    let mut warm = 0;
    while rig.center_of(PILL).is_none() {
        assert!(warm < 100, "the pill never showed in {warm} frames");
        scroll(&mut rig, -40.0);
        rig.nudge();
        warm += 1;
    }
    let mut worst = 0;
    let mut total = 0;
    for n in 0..100 {
        scroll(&mut rig, -40.0);
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "frame {n} was not drawn: nothing was measured");
        worst = worst.max(allocs);
        total += allocs;
    }
    assert_eq!(
        worst,
        0,
        "a scroll frame allocated ({total} in all), first at:\n{}",
        where_it_was()
    );
}

#[test]
fn a_scroll_frame_in_a_long_markdown_preview_allocates_nothing() {
    let mut rig = md_preview_open(39_990);
    assert_eq!(rig.desk().shown_preview().unwrap().failed(), None);
    let window = rig.window;
    let scroll = |rig: &mut Rig, dy: f32| {
        rig.desk()
            .shown_preview_mut()
            .expect("preview")
            .scroll_by(dy);
    };
    // walk the path once, so that what is measured is prepared
    for _ in 0..300 {
        scroll(&mut rig, 40.0);
        rig.nudge();
    }
    for _ in 0..300 {
        scroll(&mut rig, -40.0);
        rig.nudge();
    }
    let mut worst = 0;
    let mut total = 0;
    for n in 0..100 {
        scroll(&mut rig, 40.0);
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "frame {n} was not drawn: nothing was measured");
        worst = worst.max(allocs);
        total += allocs;
    }
    assert_eq!(
        worst,
        0,
        "a scroll frame of the preview allocated ({total} in all), first at:\n{}",
        where_it_was()
    );
}

#[test]
fn warm_attachment_preview_gestures_allocate_nothing() {
    use ev_desk::preview::Preview;
    use ev_host::{Magnify, Scroll, ScrollUnit};

    let mut rig = rig();
    let blob = "warm-preview";
    rig.desk().open_preview(Preview {
        session: ev_live::SessionKey::new("local", "warm-preview"),
        blob: blob.into(),
        name: "fixture.png".into(),
        size: 1800 * 1100 * 4,
        width: 1800,
        height: 1100,
    });
    let key = rig.desk().preview_overview_key().unwrap();
    rig.images
        .insert_rgba(key, 1800, 1100, vec![255; 1800 * 1100 * 4])
        .expect("preview texture");
    rig.nudge();
    let (_, fit) = rig.desk().preview_drawn().expect("preview on screen");
    let center = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    let gesture = |step| match step {
        0 => Event::Magnify(Magnify {
            phase: ev_host::ScrollPhase::Began,
            ..Magnify::new(1.0, center)
        }),
        1 => Event::Scroll(Scroll::new((12.0, -8.0), ScrollUnit::Pixels).with_position(center)),
        _ => Event::Magnify(Magnify::new(-0.5, center)),
    };
    for _ in 0..8 {
        for step in 0..3 {
            rig.send(gesture(step));
            rig.pump();
        }
    }
    let mut worst = [0; 3];
    for _ in 0..32 {
        for (step, max) in worst.iter_mut().enumerate() {
            let event = gesture(step);
            let before = rig.desk().preview_drawn();
            let mut drew = false;
            let count = allocations(|| {
                rig.send(event);
                drew = rig.script.frame(rig.window);
            });
            assert!(drew, "step {step} did not draw a frame");
            assert_ne!(
                rig.desk().preview_drawn(),
                before,
                "step {step} did not move the picture"
            );
            *max = (*max).max(count);
        }
    }
    eprintln!(
        "warm attachment preview UI allocations, worst of 32 per step (zoom in, pan, zoom out): {worst:?}"
    );
    assert_eq!(worst, [0; 3], "first allocation at:\n{}", where_it_was());
}

#[test]
fn attachment_crop_boundary_frames_allocate_nothing() {
    use ev_desk::preview::Preview;
    use ev_host::{Scroll, ScrollUnit};
    use std::time::{Duration, Instant};

    let (mut rig, bus) = Rig::with_bus(include_str!("../../ev-live/tests/fixtures/table.jsonl"));
    let blob = "crop-allocation";
    bus.set_blob(blob, common::png(3420, 2148));
    rig.send(Event::Resized {
        size: (1000.0, 750.0),
        scale: 1.0,
    });
    rig.pump();
    rig.desk().open_preview(Preview {
        session: ev_live::SessionKey::new("alpha", "fixture"),
        blob: blob.into(),
        name: "fixture.png".into(),
        size: 0,
        width: 3420,
        height: 2148,
    });
    let limit = Duration::from_secs(5);
    let overview = rig.desk().preview_overview_key().unwrap();
    let started = Instant::now();
    while rig.images.resolve(overview).is_none() {
        assert!(started.elapsed() < limit, "overview never loaded");
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.nudge();
    rig.click_label("1:1");
    let started = Instant::now();
    while !rig.images.wait_idle(Duration::ZERO) {
        assert!(
            started.elapsed() < limit,
            "initial crop and thumbnails did not settle"
        );
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.pump();
    let (_, image) = rig.desk().preview_drawn().unwrap();
    let center = (image.x + image.w / 2.0, image.y + image.h / 2.0);
    // Start at the left clamp, then traverse distinct crops. Toggling
    // between two poses would reuse the two resident crop slots.
    rig.send(Event::Scroll(
        Scroll::new((4000.0, 0.0), ScrollUnit::Pixels).with_position(center),
    ));
    rig.pump();
    assert!(rig.images.wait_idle(limit));
    rig.pump();
    let mut frame_times = Vec::with_capacity(16);
    let mut crop_times = Vec::with_capacity(16);
    for _ in 0..16 {
        let before = rig.images.stats();
        let event =
            Event::Scroll(Scroll::new((-140.0, 0.0), ScrollUnit::Pixels).with_position(center));
        let started = Instant::now();
        let count = allocations(|| {
            rig.send(event);
            assert!(rig.script.frame(rig.window));
        });
        frame_times.push(started.elapsed());
        assert_eq!(count, 0, "cold crop submission:\n{}", where_it_was());
        assert!(rig.images.wait_idle(limit));
        let after = rig.images.stats();
        assert_eq!(
            after.loads - before.loads,
            1,
            "pan crossed a real crop boundary"
        );
        crop_times.push(after.load_time.saturating_sub(before.load_time));
        rig.pump();
    }
    eprintln!(
        "16 cold crop submissions: zero UI allocations; max scripted event+frame {:?}; max CPU worker load {:?}",
        frame_times.iter().max().unwrap(),
        crop_times.iter().max().unwrap()
    );
}

/// Frames that each move the Timeline on screen by `step` (a pan of a
/// fraction of the window, or a zoom factor about its middle) allocate
/// nothing once the path was walked and its words built: the spans are
/// laid out from the snapshot each frame, and the words are kept.
fn timeline_frames_allocate_nothing(
    what: &str,
    step: fn(&mut ev_desk::timeline::TimelineView, bool),
) {
    let mut rig = timeline_open();
    let window = rig.window;
    // zoomed in, so that a pan has room and a zoom out stays zoomed
    rig.desk()
        .shown_timeline_mut()
        .expect("timeline")
        .zoom_about(6.0, 0.3);
    rig.nudge();
    let walk = |rig: &mut Rig| {
        for forth in [true, false] {
            for _ in 0..40 {
                step(rig.desk().shown_timeline_mut().expect("timeline"), forth);
                rig.nudge();
                timeline_allocation_warm::ready(rig);
            }
        }
    };
    walk(&mut rig);
    rig.settle(
        "the path's words are built",
        ev_desk::app::Desk::timeline_drawn,
    );
    walk(&mut rig);
    rig.settle("still built", ev_desk::app::Desk::timeline_drawn);
    let mut worst = 0;
    let mut total = 0;
    for forth in [true, false] {
        for n in 0..40 {
            step(rig.desk().shown_timeline_mut().expect("timeline"), forth);
            rig.script.send(window, Event::Visibility(true));
            let mut drew = false;
            let allocs = allocations(|| {
                drew = rig.script.frame(window);
            });
            assert!(drew, "{what} frame {n} was not drawn: nothing was measured");
            worst = worst.max(allocs);
            total += allocs;
        }
    }
    assert_eq!(
        worst,
        0,
        "a {what} frame of the timeline allocated ({total} in all), first at:\n{}",
        where_it_was()
    );
}

#[test]
fn a_pan_frame_of_the_timeline_allocates_nothing() {
    timeline_frames_allocate_nothing("pan", |view, forth| {
        view.pan(if forth { 0.02 } else { -0.02 });
    });
}

#[test]
fn a_zoom_frame_of_the_timeline_allocates_nothing() {
    timeline_frames_allocate_nothing("zoom", |view, forth| {
        view.zoom_about(if forth { 1.05 } else { 1.0 / 1.05 }, 0.5);
    });
}

// ---- the states of the window, one frame each, unchanged ----

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// The instant the journal rigs stand at: after the fixtures' events.
const NOW_MS: i64 = 1_792_324_800_000;

/// The first `n` lines of a fixture journal.
fn head(name: &str, n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

/// A finished turn: nothing runs, nothing waits.
fn calm_session() -> String {
    head("idle", 10)
}

/// A rig whose pool is quiet and whose first frames are behind it.
fn warmed(mut rig: Rig) -> Rig {
    rig.firehose.pause_live();
    rig.pump();
    rig
}

/// The most allocations one frame of the state made, over frames that
/// changed nothing: the state is warmed by frames of its own kind first,
/// which may build what a state builds once. A frame in which the
/// directory moved (the data plane's listing arrives on its own
/// threads, late under load) is the world changing and is not counted.
fn steady(rig: &mut Rig, name: &str) -> u64 {
    let window = rig.window;
    let mut worst = 0;
    let mut counted = 0;
    for n in 0..4000 {
        rig.script.send(window, Event::Visibility(true));
        let before = rig.desk().sidebar().snapshot().generation;
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        if n < 60 || rig.desk().sidebar().snapshot().generation != before {
            continue;
        }
        assert!(
            drew,
            "{name}: frame {n} was not drawn: nothing was measured"
        );
        worst = worst.max(allocs);
        counted += 1;
        if counted == 100 {
            break;
        }
    }
    assert_eq!(counted, 100, "{name}: the directory never held still");
    eprintln!("steady-frame allocations: {name}: {worst}");
    if worst > 0 {
        eprintln!("first at:\n{}", where_it_was());
    }
    worst
}

fn slash(text: &str) -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.cmd('l', ev_host::code::L);
    rig.type_text(text);
    // a slash asks for the machine's models (`/model` and `/effort` list
    // them), and the menu is made again when they arrive
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig
}

/// A box with images above it, one of each state, and a message typed.
fn chips() -> Rig {
    use ev_desk::chrome::attach::State;
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("what is this");
    let ready = ev_protocol::Attachment {
        reference: "screenshot".into(),
        mime: "image/png".into(),
        size: 84_213,
        ..ev_protocol::Attachment::default()
    };
    rig.desk().stage_chips(&[
        ("Screenshot 1", State::Ready(ready), true),
        ("Screenshot 2", State::Uploading(62), true),
        ("diagram.png", State::Preparing, false),
        ("broken.webp", State::Failed("not an image".into()), false),
    ]);
    rig.nudge();
    assert!(
        rig.rect_of("Edit image Screenshot 1").is_some(),
        "ready PNG exposes its edit control"
    );
    rig
}

fn palette(text: &str) -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.cmd('k', ev_host::code::K);
    if !text.is_empty() {
        rig.type_text(text);
    }
    rig
}

/// The find bar floating over the feed, a query typed and its matches
/// painted.
fn find_bar() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.cmd('f', ev_host::code::F);
    rig.type_text("e");
    rig.settle("the scan is done", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(_, n)| n > 0))
    });
    rig
}

fn effort_choices() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/effort ");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig
}

fn second_question() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&head("question", 6), NOW_MS));
    rig.click_label("React");
    rig.click_label("Next question");
    assert!(rig.center_of("Answering question \u{b7} 2 of 2").is_some());
    rig
}

fn pending_inputs() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    bus.append(
        r#"{"seq":11,"time":"2026-10-18T11:00:00Z","type":"input","input":{"id":"q1","text":"write the docs","mode":"queue"}}"#,
    );
    rig.settle("the queued line", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().pending.len() == 1)
    });
    rig.pump();
    assert!(rig.center_of("Queued").is_some());
    rig
}

/// Plan mode with a presented plan whose file the server holds at
/// `version`: the Plan line, ready or changed.
fn plan_line(version: &str) -> Rig {
    let lines = [
        r#"{"seq":11,"time":"2026-10-18T11:00:00Z","type":"planning","planning":{"enabled":true}}"#,
        r#"{"seq":12,"time":"2026-10-18T11:00:01Z","type":"input","input":{"id":"p1","text":"plan it","mode":"queue"}}"#,
        r#"{"seq":13,"time":"2026-10-18T11:00:02Z","type":"turn.start","turn_start":{"id":"t3"}}"#,
        r#"{"seq":14,"time":"2026-10-18T11:00:03Z","type":"message","message":{"role":"user","text":"plan it","input":"p1"}}"#,
        r#"{"seq":15,"time":"2026-10-18T11:00:04Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"pp","name":"present_plan","arguments":{}}]}}"#,
        r#"{"seq":16,"time":"2026-10-18T11:00:05Z","type":"message","message":{"role":"tool","tool_call_id":"pp","facts":{"proposal":{"version":"v1"}}}}"#,
        r#"{"seq":17,"time":"2026-10-18T11:00:06Z","type":"turn.end","turn_end":{"id":"t3","status":"done"}}"#,
    ];
    let journal = format!("{}\n{}", calm_session(), lines.join("\n"));
    let (rig, bus) = Rig::with_bus_at(&journal, NOW_MS);
    let mut rig = warmed(rig);
    rig.settle("the draft is asked for", |_| !bus.file_calls().is_empty());
    bus.answer_read(0, Ok(("# Plan\nDo it.", version)));
    rig.settle("the line shows", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().facts.planning_busy.is_none())
    });
    let label = if version == "v1" {
        "Implement until complete"
    } else {
        "Plan changed; review and present it again"
    };
    let started = std::time::Instant::now();
    while rig.center_of(label).is_none() {
        rig.pump();
        assert!(started.elapsed().as_secs() < 20, "never showed {label}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig
}

/// A goal that works: the box takes its color and its footer says so.
fn goal_mode() -> Rig {
    let goal = r#"{"seq":11,"time":"2026-10-18T11:00:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;
    let rig = warmed(Rig::with_journal_at(
        &format!("{}\n{goal}", calm_session()),
        NOW_MS,
    ));
    assert!(rig.center_of("Goal mode").is_some());
    rig
}

fn details_open() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.desk().show_details();
    rig.desk()
        .unfold_details(&["Files", "Linked sessions", "Skills"]);
    rig.nudge();
    rig.settle("the memory section is listed", |desk| desk.memory_listed());
    rig.pump();
    rig
}

/// The machine page of `alpha` between polls: its host rows with their
/// four charts drawn, its memory listed.
fn machine_page() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    bus.host.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the first poll is in", |desk| {
        desk.machine_page_polls() >= 1
    });
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    let quads = rig.desk().machine_chart_quads();
    assert!(
        quads.iter().all(|n| *n > 0),
        "the charts are drawn: {quads:?}"
    );
    rig
}

/// The Details view with its memory panel listed: a dozen facts of the
/// session that wrap, with a code span, as the store lists them.
fn details_memory() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    bus.facts.lock().expect("facts").extend((1..=12).map(|n| {
        format!(
            "Fact number {n}: the tests need the `subprocess` harness, and it wraps \
             onto a second line when the column is narrow."
        )
    }));
    rig.desk().show_details();
    rig.nudge();
    rig.settle("the memory panel is listed", |desk| desk.memory_listed());
    rig.pump();
    let first = "Fact number 1: the tests need the subprocess harness, and it wraps onto a \
                 second line when the column is narrow.";
    // the words show without the code span's backticks
    assert!(rig.rect_of(first).is_some(), "the facts are drawn");
    rig
}

fn files_folder_open() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    rig.desk().show_files(&["src"]);
    rig.settle("the root and src are asked for", |_| {
        bus.dir_calls().len() == 2
    });
    bus.answer_dir(0, Ok(&["src/", "README.md"]));
    bus.answer_dir(1, Ok(&["main.rs", "lib.rs"]));
    rig.settle("the listing shows", |desk| desk.listings_consumed() >= 2);
    rig.pump();
    rig
}

/// A Rust file open in a file tab from the Files tree, NORMAL mode, its
/// highlighting answered, nothing typed.
fn file_tab_open() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["main.rs"]));
    rig.settle("the listing shows", |desk| desk.listings_consumed() >= 1);
    rig.pump();
    rig.click_label("main.rs");
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let text = "fn f(a: u32) -> u32 { a + 1 } // a line\n".repeat(40);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok((&text, "v1")));
    rig.settle("the file arrived", |desk| {
        desk.documents_consumed() > before
    });
    // the highlighter answers on its own thread
    let started = std::time::Instant::now();
    while !rig
        .desk()
        .file_tabs()
        .shown_tab()
        .is_some_and(|tab| tab.host.editor().highlighted())
    {
        assert!(started.elapsed().as_secs() < 20, "never highlighted");
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rig.pump();
    rig
}

/// The file tab with its find bar open on a query that matches: the
/// count is written when it changes, not each frame.
fn file_find_bar() -> Rig {
    let mut rig = file_tab_open();
    rig.cmd('f', ev_host::code::F);
    rig.type_text("line");
    rig.settle("the matches arrived", |desk| {
        desk.file_tabs().shown_tab().is_some_and(|tab| {
            let editor = tab.host.editor();
            editor
                .document()
                .find()
                .has_matches(editor.document().buffer().revision())
        })
    });
    rig.pump();
    rig
}

/// The draft editor open (Ctrl-G) on a draft of 40 lines, loaded, idle,
/// with the keyboard in it.
fn draft_editor_open() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .set_text(&"a line of the draft, long enough to matter\n".repeat(40));
    rig.cmd('l', ev_host::code::L);
    rig.key(
        ev_host::Key::char('g'),
        ev_host::Modifiers::CTRL,
        ev_host::code::G,
    );
    rig.settle("the draft is loaded", |desk| {
        desk.keyboard_in_draft()
            && desk.feed().is_some_and(|f| {
                f.composer.field_id.is_none()
                    && f.composer
                        .draft
                        .as_ref()
                        .is_some_and(|d| *d.host.phase() == ev_desk::document::Phase::Ready)
            })
    });
    rig.pump();
    rig
}

/// The draft editor opened and closed again: a closed one costs nothing.
fn draft_editor_closed() -> Rig {
    let mut rig = draft_editor_open();
    for c in ":q".chars() {
        let event = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char(c))
            .with_text(&c.to_string());
        rig.send(Event::Key(event));
        rig.pump();
    }
    rig.enter(false);
    assert!(
        rig.desk()
            .feed()
            .is_some_and(|f| f.composer.draft.is_none()),
        "the editor closed"
    );
    rig.pump();
    rig
}

/// The Transcript over a conversation whose requests were recorded.
fn transcript_page() -> Rig {
    let (staged, key) = ev_desk::staged::prompted();
    let mut setup = ev_desk::app::Setup::new(std::sync::Arc::new(staged));
    setup.clock = std::sync::Arc::new(|| NOW_MS);
    setup.open = vec![key.clone()];
    let firehose = std::sync::Arc::new(ev_live::Firehose::new(calm()));
    let mut rig = warmed(Rig::with_setup(setup, firehose));
    rig.desk().open_transcript(&key, None);
    rig.settle("the page has its lines", |desk| desk.transcript_loaded());
    rig.click_label("Context");
    rig.pump();
    assert!(rig.center_of("Instructions").is_some());
    rig
}

/// The Transcript's journal with words in its find field.
fn transcript_search() -> Rig {
    let mut rig = transcript_page();
    rig.click_label("Journal");
    rig.cmd('f', ev_host::code::F);
    rig.type_text("the");
    rig.pump();
    let page = rig.desk().views().transcript().expect("the page");
    assert_eq!(page.searched(), Some("the"));
    rig
}

/// The page of a start whose setup failed, with a message held behind it
/// and words in the box.
fn failed_setup_with_a_held_message() -> Rig {
    let mut rig = home();
    rig.type_text("@code=git:https://github.com/acme/app.git#main review it");
    rig.click_label("Start");
    rig.settle("setup failed", |desk| desk.start_failure().is_some());
    rig.type_text("then run the tests");
    rig.enter(false);
    rig.type_text("not entered");
    rig.pump();
    assert!(rig.center_of("Queued").is_some());
    rig
}

fn closed_session() -> Rig {
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let rig = warmed(Rig::with_journal_at(
        &format!("{}\n{closed}", calm_session()),
        NOW_MS,
    ));
    assert!(rig.center_of("This session is closed").is_some());
    rig
}

fn home() -> Rig {
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    rig.pump();
    catalogs_in(&mut rig);
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig
}

/// Waits until each of the firehose's three machines answered for its
/// catalog and the window took the last publish. The window asks every
/// machine it sees, Home or not; the firehose refuses, and a refusal is
/// published like an answer, one per machine, on the hub's runtime: a
/// frame that takes one is the world changing, not a steady frame.
fn catalogs_in(rig: &mut Rig) {
    catalogs_in_wait(rig, |rig, done| {
        rig.settle("every machine answered for its catalog", done);
    });
}

fn catalogs_in_wait(
    rig: &mut Rig,
    wait: impl FnOnce(&mut Rig, fn(&mut ev_desk::app::Desk) -> bool),
) {
    wait(rig, |desk| {
        let machines = desk.sidebar().snapshot().machines.len() as u64;
        machines == 3
            && desk.hub().projects().generation() == machines
            && !desk.hub().projects_asking()
    });
    // the frame that takes the last publish
    rig.nudge();
}

#[test]
fn home_consumes_a_delayed_catalog_before_measurement() {
    let (mut rig, release, notifications) = common::held_catalog::home();
    common::held_catalog::publish(&mut rig, release);
    // the newly published refusal changes the catalog. consume it before
    // measuring even the first frame, rather than warming past it
    catalogs_in_wait(&mut rig, |rig, done| {
        notifications.until(rig, "every machine answered for its catalog", done);
    });
    let window = rig.window;
    rig.script.send(window, Event::Visibility(true));
    let mut drew = false;
    let allocs = allocations(|| drew = rig.script.frame(window));
    assert!(drew, "the first measured frame was drawn");
    assert_eq!(
        allocs,
        0,
        "a catalog arrived inside measurement:\n{}",
        where_it_was()
    );
    assert_eq!(steady(&mut rig, "Home after its delayed catalog"), 0);
}

/// Home with a mention taken (a chip in the box, the line naming its
/// machine) and the picker open on a new query.
fn home_picker() -> Rig {
    let mut rig = home();
    rig.type_text("@beta");
    rig.enter(false);
    assert_eq!(rig.desk().start_mentions(), ["beta"]);
    // the session would run on beta now: Home asks beta for its lists
    rig.settle("Home has beta's lists", |desk| desk.start_lists_in());
    rig.type_text("go @");
    rig.pump();
    assert!(rig.desk().start_picker().is_some());
    rig
}

/// Home with the caret in a reference that reads: its strip is shown and
/// Tab would attach it.
fn home_ready_token() -> Rig {
    let mut rig = home();
    rig.type_text("look at @acme/app#dev");
    rig.pump();
    assert!(
        rig.desk()
            .home_strip()
            .is_some_and(|s| s.contains("acme/app"))
    );
    rig
}

/// Home with two sources attached and a reference that does not read:
/// the screen reader's snapshot is published once and then left alone,
/// so its idle frames build nothing.
fn home_sources() -> Rig {
    let mut rig = home();
    rig.type_text("fix @gh:a/core and @gh:b/core then @gh:nope ok");
    rig.pump();
    let window = rig.script.window(rig.window).expect("window");
    let snapshot = window.semantics().expect("Home published its snapshot");
    assert_eq!(snapshot.nodes.len(), 6, "message, list, three items, Start");
    rig
}

/// Home with its lists in and the permission picker open.
fn home_permission_picker() -> Rig {
    let mut rig = home();
    rig.settle("Home has its machine's lists", |desk| desk.start_lists_in());
    rig.pump();
    rig.click_label("Permissions: ask");
    assert!(rig.center_of("Full access").is_some(), "the menu is open");
    rig
}

/// Home after the server refused a start: the words stay, one line says
/// what failed, Retry beside it (the firehose starts no sessions).
fn home_refused() -> Rig {
    let mut rig = home();
    rig.type_text("hello");
    rig.enter(false);
    rig.settle("the refusal shows", |desk| desk.start_failure().is_some());
    rig.pump();
    assert!(rig.center_of("Retry").is_some());
    rig
}

/// A terminal tab on a synthetic shell that ran `program`, live and
/// drawn, its output on the screen.
fn terminal(program: &str, marker: &str) -> (Rig, std::sync::Arc<ev_live::SyntheticTerminals>) {
    let (mut setup, firehose) = ev_desk::showcase::setup(calm(), 1);
    let source = ev_live::SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    catalogs_in(&mut rig);
    rig.key(
        ev_host::Key::char('`'),
        ev_host::Modifiers::CTRL,
        ev_host::code::BACKQUOTE,
    );
    rig.settle("the shell is live", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status.is_live() && t.focused())
    });
    rig.type_text(program);
    rig.enter(false);
    rig.settle("the program printed", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.contains(marker)))
    });
    // the first frames of a screen build its lines, once
    for _ in 0..30 {
        rig.nudge();
    }
    (rig, source)
}

fn terminal_with_colors() -> Rig {
    terminal("colors", "text text").0
}

fn terminal_lost() -> Rig {
    let (mut rig, source) = terminal("echo steady", "steady");
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    source.drop_connection(&id, "connection reset");
    rig.settle("lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| matches!(t.snapshot().status, ev_live::terminal::Status::Lost(_)))
    });
    assert!(rig.center_of("Reconnect").is_some());
    rig
}

fn terminal_on_a_signal() -> Rig {
    let (mut rig, _source) = terminal("echo steady", "steady");
    rig.type_text("kill");
    rig.enter(false);
    rig.settle("the signal", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status == ev_live::terminal::Status::Exited)
    });
    assert!(rig.center_of("exited on a signal").is_some());
    rig
}

/// The Settings page on a tab, idle: both files read, a machine's
/// providers read when the tab needs them. The files are scratch and go
/// when the page has read them.
fn settings(tab: &str) -> Rig {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = ev_desk::showcase::setup(calm(), 1);
    setup.files = ev_desk::settings::Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    catalogs_in(&mut rig);
    let before = rig.desk().settings_consumed();
    rig.cmd(',', ev_host::code::COMMA);
    let reads = if matches!(tab, "Providers" | "Defaults") {
        3
    } else {
        2
    };
    if tab != "General" {
        rig.settle("the files read", |d| d.settings_consumed() >= before + 2);
        rig.click_label(tab);
    }
    rig.settle("the page read", |d| d.settings_consumed() >= before + reads);
    drop(dir);
    for _ in 0..30 {
        rig.nudge();
    }
    rig
}

fn settings_general_with_workers() -> Rig {
    let mut rig = settings("General");
    rig.click_label("SSH workers");
    rig.click_label("Add SSH worker");
    rig.type_text("mini");
    rig
}

fn settings_providers_with_a_connection() -> Rig {
    let mut rig = settings("Providers");
    rig.click_label("Router");
    rig
}

/// A conversation and eleven files open from it: the strip holds more
/// tabs than fit and scrolls, with the conversation shown.
fn overflowing_strip() -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    for n in 0..11 {
        rig.desk().open_file(&format!("notes-{n}.txt"), 0);
        rig.settle("the file is asked for", |_| bus.file_calls().len() == n + 1);
    }
    rig.desk().activate_tab(0);
    rig.pump();
    rig
}

/// The strip's view menu, open over a conversation.
fn view_menu_open() -> Rig {
    let mut rig = warmed(Rig::with_journal_at(&calm_session(), NOW_MS));
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    rig
}

/// The same with an API key typed in the masked field: the field has
/// the keyboard, so its caret blinks and its bullets are painted.
fn settings_providers_with_a_key() -> Rig {
    use ev_host::{Event, Pointer, PointerKind, Scroll, ScrollUnit};
    let mut rig = settings_providers_with_a_connection();
    // the page is taller than the window: scroll the field into view
    for _ in 0..10 {
        let (_, y, _, h) = rig.rect_of("Paste a key").expect("the key field");
        if y + h < Rig::window_size().1 - 8.0 {
            break;
        }
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (700.0, 400.0),
        )));
        rig.pump();
        rig.send(Event::Scroll(
            Scroll::new((0.0, -200.0), ScrollUnit::Pixels).with_position((700.0, 400.0)),
        ));
        rig.pump();
    }
    rig.click_label("Paste a key");
    rig.type_text("sk-live-0123456789");
    rig
}

/// The Archives page over the records of a world of 600 sessions (about
/// one in thirty is archived), one of them selected.
/// A Markdown document of about `lines` lines: headings, prose with
/// marks and links, lists, a table and code, repeated.
fn markdown(lines: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("---\ntitle: A long document\nowner: docs\n---\n");
    let mut n = 0;
    while out.lines().count() < lines {
        let _ = write!(
            out,
            "## Section {n}\n\nSome *prose* with `code` and a [link](https://example.com/{n}), \
             long enough to wrap in the reading column at least once.\n\n\
             - first item {n}\n- second item\n\n\
             | a | b |\n| --- | --- |\n| {n} | two |\n\n\
             ```rust\nfn f{n}() -> u32 {{ {n} }}\n```\n\n"
        );
        n += 1;
    }
    out
}

/// A Markdown file tab shown as its preview, its rows drawn; `lines`
/// lines long.
fn md_preview_open(lines: usize) -> Rig {
    md_preview_text(&markdown(lines))
}

fn md_preview_text(text: &str) -> Rig {
    let (rig, bus) = Rig::with_bus_at(&calm_session(), NOW_MS);
    let mut rig = warmed(rig);
    rig.desk().open_file("README.md", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok((text, "v1")));
    rig.settle("the file arrived", |desk| {
        desk.documents_consumed() > before
    });
    rig.desk().toggle_file_preview();
    rig.nudge();
    rig.settle("the preview is drawn", |desk| {
        desk.shown_preview().is_some_and(|p| {
            p.shown().is_some() && !p.asking() && (p.failed().is_some() || p.drawn())
        })
    });
    rig.pump();
    rig
}

/// The Timeline view of a finished session with three shell commands and
/// a subagent, wide (no sidebar), every word drawn and a span picked.
fn timeline_open() -> Rig {
    let journal = std::fs::read_to_string(format!("{FIXTURES}/timed.jsonl")).expect("fixture");
    let (rig, _bus) = Rig::with_bus_at(&journal, NOW_MS);
    let mut rig = warmed(rig);
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    rig.desk().open_timeline_view();
    rig.settle("the spans are laid out", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|v| v.snapshot().spans > 0)
    });
    rig.key(
        ev_host::Key::Right,
        ev_host::Modifiers::NONE,
        ev_host::code::ARROW_RIGHT,
    );
    rig.key(
        ev_host::Key::Down,
        ev_host::Modifiers::NONE,
        ev_host::code::ARROW_DOWN,
    );
    rig.settle("every word is drawn", ev_desk::app::Desk::timeline_drawn);
    rig.pump();
    rig
}

fn archives_page() -> Rig {
    let params = ev_live::Params {
        sessions: 600,
        ..calm()
    };
    let mut rig = Rig::new(params, 0);
    rig.firehose.pause_live();
    rig.ready();
    catalogs_in(&mut rig);
    rig.desk().open_archives();
    rig.settle("the records", |desk| {
        desk.archive_records().is_some_and(|n| n > 5) && desk.archive_ready()
    });
    rig.pump();
    rig
}

/// One test per state: each is measured the same way and must not
/// allocate.
macro_rules! states {
    ($($name:ident => $make:expr;)*) => {
        $(
            #[test]
            fn $name() {
                let mut rig = $make;
                let worst = steady(&mut rig, stringify!($name));
                assert_eq!(worst, 0, "{}: a steady frame allocated", stringify!($name));
            }
        )*
    };
}

/// The window with words typed in the sidebar's search: the filter the
/// rows follow is the one sent, and a steady frame builds no other.
fn sidebar_searched() -> Rig {
    let mut rig = rig();
    rig.click_label("Search sessions");
    rig.type_text("fix");
    for _ in 0..30 {
        rig.nudge();
    }
    rig
}

fn narrow_credentials(compact: bool) -> Rig {
    let mut rig = common::credentials::rig(compact, false);
    rig.resize(640.0, 800.0);
    rig
}

fn narrow_composer(running: bool) -> Rig {
    let journal = head("idle", if running { 4 } else { 10 });
    let mut rig = warmed(Rig::with_journal_at(&journal, NOW_MS));
    rig.resize(640.0, 800.0);
    rig
}

states! {
    recovered_credential_settings_allocates_nothing => common::settings_recovery::recovered();
    refused_credential_settings_notice_allocates_nothing => common::settings_recovery::refused();
    a_details_connection_loss_reason_allocates_nothing => common::connection_display::lost_details();
    a_details_missing_reason_allocates_nothing => common::missing_reason::details();
    a_long_pending_mcp_approval_allocates_nothing => common::feed_mcp::steady(false);
    a_long_decided_mcp_approval_allocates_nothing => common::feed_mcp::steady(true);
    a_closed_answered_question_allocates_nothing => common::feed_wait_states::question(false, false);
    an_expanded_answered_question_allocates_nothing => common::feed_wait_states::question(false, true);
    a_closed_withdrawn_question_allocates_nothing => common::feed_wait_states::question(true, false);
    an_expanded_withdrawn_question_allocates_nothing => common::feed_wait_states::question(true, true);
    a_readonly_pending_question_allocates_nothing => common::feed_wait_states::readonly_question();
    an_accepted_approval_awaiting_journal_allocates_nothing => common::approval_waits::journal_wait(false);
    an_uncertain_approval_awaiting_journal_allocates_nothing => common::approval_waits::journal_wait(true);
    missing_key_prompt_with_footer_allocates_nothing => narrow_credentials(false);
    missing_key_compaction_with_footer_allocates_nothing => narrow_credentials(true);
    a_narrow_running_composer_allocates_nothing => narrow_composer(true);
    a_narrow_idle_composer_allocates_nothing => narrow_composer(false);
    the_view_menu_open_allocates_nothing => view_menu_open();
    the_slash_menu_on_a_slash_allocates_nothing => slash("/");
    a_slash_query_with_no_match_allocates_nothing => slash("/zzzz");
    the_effort_choices_open_allocate_nothing => effort_choices();
    pending_inputs_listed_allocate_nothing => pending_inputs();
    attachment_chips_allocate_nothing => chips();
    the_details_tab_with_sections_open_allocates_nothing => details_open();
    the_details_memory_panel_with_facts_allocates_nothing => details_memory();
    a_memory_panel_of_200_facts_allocates_nothing => long_memory().0;
    an_idle_machine_page_allocates_nothing => machine_page();
    the_files_tab_with_a_folder_open_allocates_nothing => files_folder_open();
    an_open_idle_file_tab_allocates_nothing => file_tab_open();
    a_file_tabs_find_bar_allocates_nothing => file_find_bar();
    an_open_idle_draft_editor_allocates_nothing => draft_editor_open();
    a_closed_draft_editor_allocates_nothing => draft_editor_closed();
    a_strip_that_overflows_allocates_nothing => overflowing_strip();
    a_closed_session_allocates_nothing => closed_session();
    home_allocates_nothing => home();
    a_sidebar_search_allocates_nothing => sidebar_searched();
    home_with_a_chip_and_the_picker_open_allocates_nothing => home_picker();
    home_with_the_caret_in_a_ready_reference_allocates_nothing => home_ready_token();
    home_with_sources_for_a_screen_reader_allocates_nothing => home_sources();
    home_with_the_permission_picker_open_allocates_nothing => home_permission_picker();
    home_after_a_refused_start_allocates_nothing => home_refused();
    a_goal_mode_footer_allocates_nothing => goal_mode();
    a_ready_plan_line_allocates_nothing => plan_line("v1");
    a_changed_plan_line_allocates_nothing => plan_line("v2");
    the_transcript_page_allocates_nothing => transcript_page();
    a_searched_transcript_allocates_nothing => transcript_search();
    a_failed_setup_with_a_held_message_allocates_nothing => failed_setup_with_a_held_message();
    the_second_question_allocates_nothing => second_question();
    the_palette_with_an_empty_query_allocates_nothing => palette("");
    the_palette_with_a_typed_query_allocates_nothing => palette("toggle");
    the_find_bar_open_allocates_nothing => find_bar();
    a_terminal_tab_with_a_screen_of_colors_allocates_nothing => terminal_with_colors();
    a_terminal_tab_that_lost_its_connection_allocates_nothing => terminal_lost();
    a_terminal_tab_whose_shell_died_on_a_signal_allocates_nothing => terminal_on_a_signal();
    the_settings_general_tab_with_a_worker_allocates_nothing => settings_general_with_workers();
    the_settings_shortcuts_tab_allocates_nothing => settings("Shortcuts");
    the_settings_providers_tab_with_a_connection_allocates_nothing => settings_providers_with_a_connection();
    the_settings_defaults_tab_allocates_nothing => settings("Defaults");
    the_settings_providers_tab_with_a_typed_key_allocates_nothing => settings_providers_with_a_key();
    the_archives_page_allocates_nothing => archives_page();
    an_idle_markdown_preview_allocates_nothing => md_preview_open(200);
    a_refused_markdown_preview_allocates_nothing => md_preview_text(&"- item\n".repeat(1281));
    a_diagram_source_fallback_allocates_nothing => md_preview_text(&format!("```mermaid\n{}\n```\n\nAfter.\n", "A-->B;".repeat(300)));
    an_idle_timeline_tab_with_a_span_picked_allocates_nothing => timeline_open();
}

#[test]
fn a_machine_page_waiting_for_refresh_allocates_nothing() {
    use common::machine::{self, Call};
    let (mut rig, server) = machine::page();
    let Call::Info(_old) = server.next() else {
        panic!("the initial poll is held");
    };
    rig.click_label("Refresh");
    rig.nudge();
    assert!(rig.rect_of("Refreshing\u{2026}").is_some());
    assert_eq!(steady(&mut rig, "machine page refreshing"), 0);
    server.no_call();
}

/// What taking in the progress of an upload costs the UI thread. A mail
/// that changes nothing (the same percent again, or the late answer of a
/// chip that is gone) allocates nothing in a whole frame. One that changes
/// the chip's text allocates nothing in the chip, which writes the text
/// into the buffer it has: that is measured around the chip's own call,
/// so it does not depend on naming the allocator's callers. The frame that
/// then shapes the new label allocates in the toolkit, which this test
/// does not hold to zero.
#[test]
fn progress_mails_for_an_uploading_chip_allocate_nothing_of_their_own() {
    use ev_desk::Step;
    use ev_desk::wiring::{Asked, Mail};
    let mut rig = chips();
    let key = ev_live::SessionKey::new("alpha", "fixture");
    let ticket = rig.desk().feed().expect("feed").composer.attach.chips()[1].ticket();
    let waker = ev_host::Waker::new(std::sync::Arc::default(), std::sync::Arc::new(|| {}));
    let inbox = std::sync::Arc::clone(rig.desk().inbox());
    let window = rig.window;
    let take = |rig: &mut Rig, ticket: u64, percent: u8| -> u64 {
        let asked = Asked {
            key: key.clone(),
            ticket,
        };
        inbox.push(Mail::Attach(asked, Step::Progress(percent)), &waker);
        rig.script.send(window, Event::Visibility(true));
        let taken = rig.desk().attachments_consumed();
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "progress {percent}: nothing was drawn");
        assert_eq!(rig.desk().attachments_consumed(), taken + 1, "taken in");
        allocs
    };
    // settle the frames after the chips appeared
    for _ in 0..30 {
        rig.nudge();
    }
    take(&mut rig, ticket, 70);
    let shows = |rig: &mut Rig| {
        rig.desk().feed().expect("feed").composer.attach.chips()[1]
            .detail
            .clone()
    };
    assert_eq!(shows(&mut rig), "70%");
    // the same percent again, and a chip that is not there
    for _ in 0..3 {
        assert_eq!(take(&mut rig, ticket, 70), 0, "the same percent");
        assert_eq!(take(&mut rig, ticket + 1_000_000, 80), 0, "a late answer");
    }
    assert_eq!(shows(&mut rig), "70%");
    // a new percent: the chip's own work allocates nothing
    let own = allocations(|| {
        rig.desk()
            .feed()
            .expect("feed")
            .composer
            .attach
            .progress(ticket, 75);
    });
    assert_eq!(own, 0, "the chip allocated:\n{}", where_it_was());
    assert_eq!(shows(&mut rig), "75%");
}

/// A fact of the long memory panel: a code span, so its row has spans.
fn long_fact(n: usize, edit: &str) -> ev_protocol::Fact {
    common::memory_cache::fact(
        &format!("f{n}"),
        &format!("Fact {n}{edit} needs the `subprocess` harness."),
    )
}

/// The Details view of a session with 200 facts of its own, listed: the
/// panel shows 40 and "Show 160 more".
fn long_memory() -> (Rig, common::memory_cache::Server) {
    let (mut rig, server, initial) = common::memory_cache::details_held();
    common::memory_cache::listed(
        &mut rig,
        initial,
        (0..200).map(|n| long_fact(n, "")).collect(),
    );
    let rig = warmed(rig);
    assert!(rig.rect_of("Show 160 more").is_some(), "the list is long");
    (rig, server)
}

/// Measures exactly the frame that consumes an already-published gated
/// listing. The publication barrier draws nothing.
fn take_memory(rig: &mut Rig) -> ev_gauge::Sample {
    let window = rig.window;
    assert_eq!(
        rig.desk().memory_unseen(),
        Some(true),
        "the exact listing is unseen"
    );
    rig.script.send(window, Event::Visibility(true));
    let (drew, sample) = ev_gauge::measure(|| rig.script.frame(window));
    assert!(drew, "the frame was not drawn");
    assert_eq!(rig.desk().memory_unseen(), None, "it took the rows");
    sample
}

/// What a memory panel of 200 facts costs the UI thread when its rows
/// change: the frame that takes the listing, and the frame that takes a
/// snapshot in which another client edited one fact (the store is
/// listed again, so every row is new to the panel). The edit costs that
/// row, not the list.
fn memory_samples() -> (ev_gauge::Sample, ev_gauge::Sample) {
    use common::memory_cache;
    // calibrate counter reads outside either measured frame
    ev_gauge::measure(|| ());
    let (mut rig, server, initial) = memory_cache::details_held();
    let mut facts: Vec<_> = (0..200).map(|n| long_fact(n, "")).collect();
    let slot = rig.desk().memory_panel_slot().expect("the panel watches");
    initial
        .send(memory_cache::list(facts.clone()))
        .expect("the initial listing was held");
    common::slots::wait(&slot, |snap| snap.listed && snap.rows.len() == 200);
    let listing = take_memory(&mut rig);
    rig.nudge();
    let stream = server.stream();
    facts[3] = long_fact(3, " (edited)");
    stream
        .send(ev_protocol::Version {
            fact: facts[3].clone(),
            change: "update".into(),
            seq: 10,
            ..ev_protocol::Version::default()
        })
        .expect("the stream is live");
    let replacement = server.listing();
    replacement
        .send(memory_cache::list(facts))
        .expect("the replacement listing was held");
    common::slots::wait(&slot, |snap| {
        snap.rows
            .iter()
            .any(|row| row.fact.text == long_fact(3, " (edited)").text)
    });
    let edit = take_memory(&mut rig);
    assert!(
        rig.rect_of("Fact 3 (edited) needs the subprocess harness.")
            .is_some(),
        "the edit shows"
    );
    (listing, edit)
}

#[test]
fn a_one_fact_edit_in_a_long_memory_panel_costs_that_fact() {
    let (listing, edit) = memory_samples();
    eprintln!("memory panel of 200 facts: listing {listing:?}, one-fact edit {edit:?}");
    assert!(
        edit.allocs * 4 < listing.allocs,
        "an edit of one fact allocated {}, the listing {}",
        edit.allocs,
        listing.allocs
    );
}

/// A bounded report for comparing the same fixture with two Inline
/// implementations. Timing is evidence, never a test assertion.
#[test]
#[ignore = "explicit memory cache measurement: eight gated fixture pairs"]
fn report_memory_cache_frame_samples() {
    for trial in 0..8 {
        let (listing, edit) = memory_samples();
        for (name, sample) in [("listing", listing), ("one-fact-edit", edit)] {
            eprintln!(
                "memory-cache trial={trial} case={name} nanos={} allocations={} bytes={}",
                sample.nanos, sample.allocs, sample.alloc_bytes
            );
        }
    }
}

/// Both new steady notices and a retained editor must keep the steady contract.
#[test]
fn a_rebound_memory_warning_and_orphaned_editor_allocate_nothing() {
    use common::{machine, memory_retarget as world};
    let (mut rig, server) = world::page();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, world::facts("old fact"));
    rig.click_label("old fact");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("retained draft");
    rig.enter(false);
    let old = server.write();
    server.select(1);
    rig.click_label("Refresh");
    server.bind().ready();
    machine::published(&mut rig, |snap| snap.refreshed == 1);
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    assert_eq!(rig.desk().machine_memory_field(), Some("retained draft"));
    assert!(
        rig.rect_of(ev_desk::chrome::memory::CONNECTION_WARNING)
            .is_some()
    );
    assert_eq!(steady(&mut rig, "rebound memory editor"), 0);
    assert!(
        rig.desk()
            .pose_machine_memory(ev_desk::chrome::memory::Scene::PreviousUndo)
    );
    rig.nudge();
    assert_eq!(steady(&mut rig, "previous connection Undo notice"), 0);
    assert!(
        rig.desk()
            .pose_machine_memory(ev_desk::chrome::memory::Scene::Unverified)
    );
    rig.nudge();
    assert_eq!(
        steady(&mut rig, "unverified connection warning and draft"),
        0
    );

    old.answer
        .send(Err(ev_live::RequestError::new("old answer")))
        .expect("old request lives");
    world::answer_consumed(&mut rig);
}

#[test]
fn a_completed_undo_waiting_for_verification_allocates_nothing() {
    use common::memory_retarget as world;
    let (mut rig, server) = world::page();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, world::facts("old fact"));
    assert!(
        rig.desk()
            .pose_machine_memory(ev_desk::chrome::memory::Scene::UndoUnverified)
    );
    rig.nudge();
    assert_eq!(steady(&mut rig, "completed Undo pending verification"), 0);
}

#[test]
fn an_expanded_markdown_diagram_allocates_nothing_and_goes_idle() {
    use common::preview_expand::{body, fixture, pointer};
    use ev_host::{Button, PointerKind};
    let mut rig = fixture();
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(rig.rect_of("Expanded diagram").is_some());
    common::rest::assert_rests(&mut rig, "expanded diagram images ready");
    assert_eq!(steady(&mut rig, "expanded Markdown diagram"), 0);
    common::rest::assert_rests(&mut rig, "expanded diagram after measured frames");
}

#[test]
fn split_panes_steady_frames_allocate_nothing() {
    let mut rig = rig();
    let current = rig.desk().active_key().cloned().unwrap();
    let other = (0..3)
        .map(|at| common::key_of(&rig, at))
        .find(|key| *key != current)
        .unwrap();
    let origin = rig.desk().panes().command();
    rig.desk().open_session_beside(origin, &other);
    rig.nudge();
    rig.ready();
    catalogs_in(&mut rig);
    for _ in 0..40 {
        rig.nudge();
    }
    assert_eq!(rig.desk().panes().panes().len(), 2);
    let window = rig.window;
    for _ in 0..100 {
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let made = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "a real two-pane frame was measured");
        assert_eq!(made, 0, "two panes allocated:\n{}", where_it_was());
    }
}

/// A pull request tab on its summary: the card, an opened check list, the
/// folded description and the timeline with a thread.
fn pull_summary() -> (Rig, fake_server::FakeServer) {
    use ev_live::{ClientConfig, ClientSource, SessionKey};
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    let server = fake_server::FakeServer::start("alpha");
    server.set_route(
        "POST",
        "/v1/git/review",
        200,
        json!({"kind":"repository","value":{"root":"/pulls","refs":[]}}),
    );
    server.set_git_hub_repository(json!({"kind":"git_hub_repository","value":{
        "web_url":"https://github.com","owner":"example","name":"pulls"}}));
    let item = json!({"number":42,"title":"Fix pulls","state":"open","author":{"login":"maya"}});
    let path = "/v1/github/repos/example/pulls/pulls";
    server.set_route(
        "GET",
        path,
        200,
        json!({"repository":"example/pulls","items":[item],"next":null}),
    );
    let body = (0..30).fold(String::new(), |all, n| all + &format!("Paragraph {n}.\n\n"));
    let mut detail = item;
    detail["body"] = json!(body);
    detail["head_sha"] = json!("1".repeat(40));
    detail["labels"] = json!(["desk", "server"]);
    detail["created_at"] = json!("2026-10-18T10:00:00Z");
    server.set_route(
        "GET",
        &format!("{path}/42"),
        200,
        json!({
            "repository":"example/pulls","item":detail,"complete":true,
            "checks":{"total":2,"items":[
                {"name":"unit","outcome":"passed"},{"name":"lint","outcome":"failed"}]},
            "comments":[{"author":{"login":"eli"},"body":"A note.","created_at":"2026-10-18T11:00:00Z"}],
            "reviews":[{"author":{"login":"ada"},"state":"APPROVED","body":"","submitted_at":"2026-10-18T12:00:00Z"}],
            "threads":[{"path":"src/a.rs","line":1,"resolved":false,"outdated":false,
                "comments":[{"author":{"login":"eli"},"body":"Here.","created_at":"2026-10-18T13:00:00Z"}]}],
        }),
    );
    server.set_sessions(&[fake_server::session(
        ID,
        "pulls",
        "idle",
        "2026-10-18T10:00:03Z",
    )]);
    let journal = common::journal(&[("hello", "hi")]);
    server.set_journal(ID, journal.lines().map(str::to_owned).collect());
    let key = SessionKey::new("alpha", ID);
    let mut setup = ev_desk::app::Setup::new(std::sync::Arc::new(ClientSource::new(
        ClientConfig::new("pull-allocations").socket(server.path()),
    )));
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, std::sync::Arc::new(ev_live::Firehose::new(calm())));
    rig.resize(1280.0, 900.0);
    rig.settle("the session is open", |desk| {
        desk.active_key() == Some(&key)
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().status == ev_live::Status::Live && feed.snapshot().events >= 6
            })
    });
    rig.key(
        ev_host::Key::char('c'),
        ev_host::Modifiers::META | ev_host::Modifiers::SHIFT,
        ev_host::code::C,
    );
    let shows = |rig: &mut Rig, label: &str| {
        for _ in 0..500 {
            rig.nudge();
            if rig.center_of(label).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("missing {label}");
    };
    shows(&mut rig, "Pull Requests");
    rig.click_label("Pull Requests");
    shows(&mut rig, "#42 Fix pulls");
    // the row, not the tab that will carry the same words
    rig.click_label("#42 Fix pulls");
    shows(&mut rig, "1 of 2 checks failed");
    rig.click_label("1 of 2 checks failed");
    shows(&mut rig, "lint: Failed");
    shows(&mut rig, "View more");
    (rig, server)
}

#[test]
fn a_steady_pull_summary_frame_allocates_nothing() {
    let (mut rig, _server) = pull_summary();
    assert_eq!(steady(&mut rig, "pull summary"), 0);
}
