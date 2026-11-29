//! A paused document fixture driven only by real cross-thread notifications.

use crate::common::{Rig, journal_titled, timeline::TimelineRig};
use ev_desk::feed::hit::Hit;
use ev_draw::geom::Point;
use ev_host::{Button, Event, Pointer, PointerKind};
use std::fmt::Write as _;

pub const COLD_SOURCE: &str =
    "```mermaid\nflowchart LR\nA-->B-->C-->D-->E-->F-->G-->H-->I-->J-->K-->L\n```\n";

const SOURCE: &str = "```mermaid\nflowchart LR\nA-->B\n```\n\nAfter the diagram.\n";

pub fn wide_source() -> String {
    let mut source = String::from("```mermaid\nflowchart LR\n");
    for n in 0..25 {
        writeln!(source, "A{n}-->A{};", n + 1).unwrap();
    }
    source.push_str("```\n");
    source
}

#[allow(clippy::float_cmp)] // the modal clip starts at exactly 48 logical pixels
pub fn cold_right_edge(rig: &mut TimelineRig, point: Point) {
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let gate = rig.desk().overview_gate();
    let refinement = rig.desk().refinement_gate();
    gate.hold(true);
    refinement.hold(true);
    let entered = gate.entered();
    pointer(rig, PointerKind::Down, Button::Left, point);
    pointer(rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    gate.wait_entered(entered);
    let modal: Vec<_> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            ev_draw::render::Drawn::Image(image, slot, _) if slot.clip[0] == 0.0 => {
                Some((image, slot))
            }
            _ => None,
        })
        .collect();
    // release held jobs before assertions can tear down the fixture.
    gate.hold(false);
    refinement.hold(false);
    assert!(
        !modal.is_empty(),
        "retained inline pixels in the cold modal"
    );
    let right = modal
        .iter()
        .map(|(image, _)| image.rect.x + image.rect.w)
        .fold(0.0f32, f32::max);
    // the canvas is the whole window; the picture fits inside its margin
    let width = modal[0].1.clip[2];
    assert_eq!(width, 1200.0, "the modal canvas is the window's width");
    let left = modal
        .iter()
        .map(|(image, _)| image.rect.x)
        .fold(f32::INFINITY, f32::min);
    // the retained pixels sit where the fitted picture does: inside the
    // margin, centered on the canvas
    assert!(
        left >= 48.0 - 1.0 && right <= width - 48.0 + 1.0,
        "fallback spans {left}..{right} in a {width} canvas"
    );
    assert!(
        (left.midpoint(right) - width / 2.0).abs() <= 1.0,
        "fallback centered: {left}..{right}"
    );
}

pub fn source_hit(desk: &ev_desk::app::Desk) -> Option<Point> {
    hit(desk, Hit::Source)
}

pub fn hit(desk: &ev_desk::app::Desk, wanted: Hit) -> Option<Point> {
    for row in desk.shown_preview()?.view.surface().shown_rows() {
        let Some(chunk) = row.chunk else { continue };
        let mut y = 1.0;
        while y < chunk.size().h {
            let mut x = 1.0;
            while x < chunk.size().w {
                if chunk.hit(Point::new(x, y)) == Some(wanted.id()) {
                    return Some(Point::new(row.rect.x + x, row.rect.y + y));
                }
                x += 4.0;
            }
            y += 4.0;
        }
    }
    None
}

pub fn fixture() -> TimelineRig {
    fixture_source(SOURCE)
}

pub fn companion_fixture() -> TimelineRig {
    fixture_with(SOURCE, true)
}

pub fn fixture_source(source: &str) -> TimelineRig {
    fixture_with(source, false)
}

fn fixture_with(source: &str, companion: bool) -> TimelineRig {
    let mut rig = TimelineRig::new(&journal_titled("Docs", &[("hi", "hello")]));
    rig.desk()
        .stage_file("README.md", source, ev_desk::file_tabs::Staged::Normal);
    if companion {
        rig.send(Event::Visibility(true));
        rig.nudge();
        rig.click_label("Open Preview");
    } else {
        rig.desk().toggle_file_preview();
        rig.send(Event::Visibility(true));
    }
    rig.wait("the ready diagram is presented", |desk| {
        desk.shown_preview()
            .is_some_and(|p| !p.asking() && p.drawn())
            && source_hit(desk).is_some()
    });
    rig
}

pub fn body(rig: &mut Rig) -> Point {
    let header = source_hit(rig.desk()).expect("ready Source control");
    let row = rig
        .desk()
        .shown_preview()
        .expect("preview")
        .view
        .surface()
        .shown_rows()
        .next()
        .expect("diagram")
        .rect;
    Point::new(row.x + row.w / 2.0, header.y + 40.0)
}

pub fn pointer(rig: &mut Rig, kind: PointerKind, button: Button, point: Point) {
    rig.send(Event::Pointer(
        Pointer::new(kind, (point.x, point.y))
            .with_button(button)
            .with_clicks(1),
    ));
}

/// Opens through the actual hit path with the independently fitted overview held.
#[allow(clippy::float_cmp)] // the modal clip starts at exactly 48 logical pixels
pub fn cold_open(rig: &mut TimelineRig, point: Point) {
    use ev_draw::render::Drawn;
    use ev_host::Magnify;
    use std::time::Duration;
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.send(Event::Visibility(true));
    rig.pump();
    let inline: Vec<_> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            Drawn::Image(image, _, _) => Some(image),
            Drawn::Instance(..) => None,
        })
        .collect();
    assert!(!inline.is_empty(), "ready inline pixels before opening");
    let gate = rig.desk().overview_gate();
    gate.hold(true);
    let refinement = rig.desk().refinement_gate();
    refinement.hold(true);
    let entered = gate.entered();
    pointer(rig, PointerKind::Down, Button::Left, point);
    pointer(rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    gate.wait_entered(entered);
    let modal = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved_all()
            .into_iter()
            .filter_map(|draw| match draw {
                Drawn::Image(image, slot, _) if slot.clip[0] == 0.0 => Some((image, slot)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let before = modal(rig);
    let panel = rig.rect_of("Expanded diagram").unwrap();
    rig.send(Event::Magnify(Magnify::new(1.0, (300.0, 300.0))));
    rig.pump();
    let zoomed = modal(rig);
    // always release workers before a failed assertion tears down the fixture.
    gate.hold(false);
    refinement.hold(false);
    assert!(
        !before.is_empty(),
        "inline pixels survive a held cold overview"
    );
    assert_ne!(
        zoomed,
        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::Slot); 0]
    );
    for (new, next_clip) in &zoomed {
        let (old, clip) = before
            .iter()
            .find(|(old, _)| old.key == new.key)
            .expect("zoom uses retained inline pixels");
        assert!(
            inline
                .iter()
                .any(|image| image.key == old.key && image.src == old.src)
        );
        assert_eq!(new.key, old.key);
        assert_eq!(new.src, old.src);
        assert!((new.rect.w - old.rect.w * 2.0).abs() < 0.01);
        assert_eq!(next_clip.clip, clip.clip);
    }
    assert_eq!(rig.rect_of("Expanded diagram").unwrap(), panel);
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.wait("fit overview finishes", |desk| desk.pictures_pending() == 0);
}

/// The app still owns its normal store, while this renderer has none. This is
/// the existing renderer path, not a new app capability or disabled setting.
pub fn no_store() -> (Rig, super::wakes::Notifications) {
    use ev_draw::{
        arena::{Arena, HeapBlocks},
        atlas::Atlas,
        render::NullRenderer,
        text::{FixedShaper, ShapeCache, Shaper},
    };
    use ev_host::{Appearance, Script, WindowOptions};
    use ev_ui::{Context, Driver, NullPresenter, surface::Pool};
    use std::sync::Arc;
    let (mut setup, firehose) = ev_desk::showcase::setup(
        ev_live::Params {
            sessions: 1,
            replay_events: 10,
            ..super::calm()
        },
        1,
    );
    firehose.pause_live();
    let images = ev_draw::image::ImageStore::new();
    setup.images = Some(images.clone());
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 16);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    let pool = Arc::new(Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
    let notifications = super::wakes::Notifications::new();
    let mut script = Script::with_waker(|waker| {
        let context = Context {
            shaper: Arc::clone(&shaper),
            shapes: Arc::new(ShapeCache::new(1 << 22)),
            atlas: atlas.clone(),
            arena: arena.clone(),
            pool: Arc::clone(&pool),
            scale: 2.0,
            waker: notifications.observe(waker),
            appearance: Appearance::Dark,
        };
        let desk = ev_desk::app::Desk::new(&context, setup);
        let theme = desk.theme();
        Driver::new(
            desk,
            NullPresenter(renderer),
            shaper,
            atlas.clone(),
            arena,
            WindowOptions {
                size: (super::WIDTH, super::HEIGHT),
                ..WindowOptions::default()
            },
            theme,
        )
    });
    let window = script.windows()[0];
    script.send(
        window,
        Event::Resized {
            size: (super::WIDTH, super::HEIGHT),
            scale: 2.0,
        },
    );
    let mut rig = Rig {
        script,
        window,
        firehose,
        pool,
        images,
        atlas,
        links: Arc::default(),
    };
    notifications.until(&mut rig, "paused source has replayed", |desk| {
        desk.feed()
            .is_some_and(|feed| matches!(feed.snapshot().status, ev_live::Status::Live))
    });
    rig.desk()
        .stage_file("README.md", SOURCE, ev_desk::file_tabs::Staged::Normal);
    rig.desk().toggle_file_preview();
    rig.send(Event::Visibility(true));
    notifications.until(&mut rig, "ready canvas without a renderer store", |desk| {
        desk.shown_preview()
            .is_some_and(|p| !p.asking() && p.drawn())
            && source_hit(desk).is_some()
    });
    (rig, notifications)
}
