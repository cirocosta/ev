//! The attachments of messages and tool results: thumbnails of the size
//! the metadata gives, a chip for other files, images that load through
//! the data plane's blob loader into the shared store, rows that paint
//! again when an image fails, and the preview over the window.

use crate::common;

use common::{Rig, png};
use ev_desk::feed::hit::Hit;
use ev_desk::pictures::Pictures;

#[derive(Clone, Copy)]
enum Variant {
    Thumb,
    Overview,
}
use ev_draw::geom::Rect;
use ev_draw::image::ImageState;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_live::RowBody;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;
use serde_json::Value;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ev-live/tests/fixtures/attachments.jsonl"
);

/// The references of the fixture's images.
const SHOT1: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SHOT2: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const PAGE: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const SHOT3: &str = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";

/// The attachments journal with a text file besides the two screenshots
/// of the first message.
fn journal() -> String {
    let text = std::fs::read_to_string(FIXTURE).expect("fixture");
    let mut lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("an event"))
        .collect();
    lines[2]["message"]["attachments"]
        .as_array_mut()
        .expect("attachments")
        .push(serde_json::json!({
            "ref": "1111111111111111111111111111111111111111111111111111111111111111",
            "name": "notes.txt", "mime": "text/plain", "size": 1536
        }));
    lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The indexes of the attachments rows.
fn attachment_rows(rig: &mut Rig) -> Vec<usize> {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(&*r.body, RowBody::Attachments(_)))
        .map(|(at, _)| at)
        .collect()
}

fn click_hit(rig: &mut Rig, index: usize, hit: Hit) {
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .row(index)
        .expect("row")
        .id
        .0;
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(hit.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

fn ready(rig: &Rig, reference: &str, variant: Variant) -> bool {
    let key = match variant {
        Variant::Thumb => Some(Pictures::thumbnail_key(reference)),
        Variant::Overview => rig.script.handler().app().preview_overview_key(),
    };
    key.is_some_and(|key| matches!(rig.images.peek(key), ImageState::Ready(_)))
}

fn settle_ready(rig: &mut Rig, reference: &str, variant: Variant) {
    let started = std::time::Instant::now();
    while !ready(rig, reference, variant) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{reference} never became ready: {:?}",
            rig.images.stats()
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // ready in the store is not yet drawn: the last frame may still be the
    // placeholder, which a test reading the drawn rect would take as the fit.
    rig.pump();
}

#[test]
fn images_load_through_the_blob_loader_into_the_shared_store_keyed_by_their_blob() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    for (reference, w, h) in [
        (SHOT1, 640, 480),
        (SHOT2, 800, 600),
        (PAGE, 1280, 720),
        (SHOT3, 300, 200),
    ] {
        bus.set_blob(reference, png(w, h));
    }
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        settle_ready(&mut rig, reference, Variant::Thumb);
    }
    // the thumbnail is cropped to its box at twice the pixels: 80 points
    // tall and the width of the picture's shape
    let ImageState::Ready(thumb) = rig.images.peek(Pictures::thumbnail_key(SHOT1)) else {
        unreachable!()
    };
    assert_eq!(thumb.size(), (213, 160));
    // the picture with no size in its metadata is a square thumbnail
    let ImageState::Ready(square) = rig.images.peek(Pictures::thumbnail_key(SHOT3)) else {
        unreachable!()
    };
    assert_eq!(square.size(), (160, 160));
    // one image, one texture, whoever shows it: nothing else was loaded
    assert_eq!(rig.images.stats().loads, 4);
    assert_eq!(attachment_rows(&mut rig).len(), 3);
}

#[test]
fn a_row_whose_size_was_unknown_paints_again_when_it_is_known_and_when_a_load_fails() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    let rows = attachment_rows(&mut rig);
    let (first, third) = (rows[0], rows[2]);
    let before = {
        let feed = rig.desk().feed().expect("feed");
        (feed.row_rev(first), feed.row_rev(third))
    };
    // the third row's image has no size in its metadata: it learns the
    // size when the decode reads the picture; the first's load fails
    bus.set_blob(SHOT3, png(300, 200));
    bus.fail_blob(SHOT1, "the server lost it");
    bus.set_blob(SHOT2, png(800, 600));
    rig.settle("both rows were prepared again", |desk| {
        let feed = desk.feed().expect("feed");
        feed.row_rev(first) != before.0 && feed.row_rev(third) != before.1
    });
}

#[test]
fn failed_thumbnails_wait_for_their_machine_to_reconnect() {
    use ev_live::MachineStatus;

    let (mut rig, bus) = Rig::with_bus(&journal());
    let directory = rig.desk().hub().directory();
    let listed = directory.load();
    let machine = rig.desk().active_key().unwrap().machine.clone();
    let publish = |status| {
        let mut next = (*listed).clone();
        next.machines = [ev_live::MachineSnap {
            name: machine.clone(),
            status,
            sessions: 1,
        }]
        .into();
        directory.publish(std::sync::Arc::new(next));
    };
    let key = Pictures::thumbnail_key(SHOT1);
    bus.fail_blob(SHOT1, "connection reset");
    for reference in [SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(16, 16));
    }
    for reference in [SHOT2, PAGE, SHOT3] {
        settle_ready(&mut rig, reference, Variant::Thumb);
    }
    let images = rig.images.clone();
    rig.settle(
        "thumbnail shows its failure",
        |_| matches!(images.peek(key), ImageState::Failed(why) if &*why == "connection reset"),
    );
    publish(MachineStatus::Lost("connection reset".into()));
    rig.nudge();
    let loads = rig.images.stats().loads;
    bus.set_blob(SHOT1, png(640, 480));
    for _ in 0..3 {
        rig.nudge();
    }
    assert_eq!(rig.images.stats().loads, loads);
    assert!(matches!(rig.images.peek(key), ImageState::Failed(_)));

    publish(MachineStatus::Connected);
    settle_ready(&mut rig, SHOT1, Variant::Thumb);
}

#[test]
fn preview_retry_works_with_enter_and_space() {
    use ev_draw::image::{ImageKey, Pixels};
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    for (key, hardware) in [(Key::Enter, code::RETURN), (Key::Space, code::SPACE)] {
        let (mut rig, bus) = Rig::with_bus(&journal());
        for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
            bus.set_blob(reference, png(16, 16));
        }
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        rig.images
            .request_isolated(ImageKey(0), move |_| {
                entered.send(()).unwrap();
                let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(20));
                Pixels::from_straight(1, 1, vec![0; 4])
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(20)).unwrap();
        for n in 1..=32 {
            rig.images
                .request_isolated(ImageKey(n), |_| Pixels::from_straight(1, 1, vec![0; 4]))
                .unwrap();
        }
        let first = attachment_rows(&mut rig)[0];
        click_hit(&mut rig, first, Hit::Preview(0));
        let overview = rig.desk().preview_overview_key().unwrap();
        assert!(rig.images.isolated_can_retry(overview));
        rig.nudge();
        let driver = rig.script.handler();
        let retry = driver
            .geometry()
            .iter()
            .find(|n| n.label() == "Retry")
            .unwrap()
            .id();
        for _ in 0..8 {
            if rig.script.handler().focused_node_id() == Some(retry) {
                break;
            }
            rig.key(Key::Tab, Modifiers::NONE, code::TAB);
        }
        assert_eq!(rig.script.handler().focused_node_id(), Some(retry));
        rig.images.remove(ImageKey(1));
        rig.key(key, Modifiers::NONE, hardware);
        assert!(
            !matches!(rig.images.peek(overview), ImageState::Failed(_)),
            "{key:?} must start the retry"
        );
        drop(release);
        settle_ready(&mut rig, SHOT1, Variant::Overview);
    }
}

fn has_overlay(rig: &Rig, rect: Rect) -> bool {
    let theme = rig.script.handler().app().theme();
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .any(|(instance, slot)| {
            let drawn = instance.rect().translate(slot.offset[0], slot.offset[1]);
            let same = [
                drawn.x - rect.x,
                drawn.y - rect.y,
                drawn.w - rect.w,
                drawn.h - rect.h,
            ]
            .into_iter()
            .all(|difference| difference.abs() < 0.51);
            same && (instance.fill_paint() == theme.hover || instance.fill_paint() == theme.press)
        })
}

#[test]
fn preview_fills_the_window_below_one_row_of_controls() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(3000, 2000));
    rig.send(Event::Resized {
        size: (1440.0, 900.0),
        scale: 1.0,
    });
    rig.pump();
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.pump();
    let (panel, fit) = rig.desk().preview_drawn().unwrap();
    let stage = picture_clip(&rig, fit);
    eprintln!("1440×900: panel {panel:?}, stage {stage:?}, fit {fit:?}");
    assert_eq!(panel, Rect::new(16.0, 16.0, 1408.0, 868.0));
    assert_eq!(stage, Rect::new(28.0, 72.0, 1384.0, 800.0));
    assert_eq!(fit.intersect(stage), fit);
    assert!((fit.h - stage.h).abs() < 0.01);
    let close = rig.center_of("Close").unwrap();
    let fit_button = rig.center_of("Fit").unwrap();
    assert_eq!(close.y, fit_button.y);
    assert!(close.y < stage.y);

    let at = (fit.x + fit.w * 0.4, fit.y + fit.h * 0.6);
    pinch(&mut rig, ev_host::ScrollPhase::Began, at, 1.0);
    let (zoom_panel, zoom) = rig.desk().preview_drawn().unwrap();
    assert_eq!(zoom_panel, panel);
    assert!((zoom.x + zoom.w * 0.4 - at.0).abs() < 0.01);
    assert!((zoom.y + zoom.h * 0.6 - at.1).abs() < 0.01);
    assert_eq!(zoom.intersect(stage), stage);
    rig.click_label("Fit");
    assert_eq!(rig.desk().preview_drawn(), Some((panel, fit)));
}

fn picture_clip(rig: &Rig, picture: Rect) -> Rect {
    use ev_draw::render::Drawn;
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .rev()
        .find_map(|draw| match draw {
            Drawn::Image(image, slot, _) if image.rect == picture => {
                let [x, y, w, h] = slot.clip;
                Some(Rect::new(x, y, w, h))
            }
            _ => None,
        })
        .expect("presented picture clip")
}

#[test]
fn preview_zoom_anchors_and_pan_clamps_until_fit() {
    use ev_host::{Scroll, ScrollPhase, ScrollUnit};
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(2000, 1200));
    for reference in [SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(640, 480));
    }
    // settle unrelated thumbnail loads before taking the store-wide counter.
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        settle_ready(&mut rig, reference, Variant::Thumb);
    }
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.pump();
    let (panel, fit) = rig.desk().preview_drawn().expect("fit picture");
    let at = (fit.x + fit.w / 4.0, fit.y + fit.h / 3.0);
    let stage = picture_clip(&rig, fit);
    let loads = rig.images.stats().loads;
    for (amount, scale) in [(1.0, 2.0), (-0.5, 1.0), (1.0, 2.0)] {
        pinch(&mut rig, ScrollPhase::Began, at, amount);
        let (still, draw) = rig.desk().preview_drawn().expect("zoom picture");
        assert_eq!(still, panel);
        assert_eq!((draw.w, draw.h), (fit.w * scale, fit.h * scale));
        assert!((draw.x + draw.w / 4.0 - at.0).abs() < 0.01);
        assert!((draw.y + draw.h / 3.0 - at.1).abs() < 0.01);
    }
    for (phase, delta, pos) in [
        (ScrollPhase::Began, (0.0, 0.0), at),
        (ScrollPhase::Ended, (0.0, 0.0), at),
        (ScrollPhase::Momentum, (9999.0, -9999.0), (4.0, 4.0)),
    ] {
        rig.send(Event::Scroll(Scroll {
            phase,
            ..Scroll::new(delta, ScrollUnit::Pixels).with_position(pos)
        }));
    }
    rig.pump();
    let (_, draw) = rig.desk().preview_drawn().expect("panned picture");
    assert_eq!(draw.x, stage.x);
    assert_eq!(draw.y + draw.h, stage.y + stage.h);
    assert_eq!(draw.intersect(stage), stage);
    let button = rig.center_of("Fit").expect("Fit button");
    rig.left_pointer(PointerKind::Down, (button.x, button.y));
    rig.send(Event::Scroll(
        Scroll::new((0.0, -10.0), ScrollUnit::Pixels)
            .with_position(at)
            .with_phase(ScrollPhase::Momentum),
    ));
    rig.pump();
    rig.left_pointer(PointerKind::Up, (button.x, button.y));
    assert_eq!(rig.desk().preview_drawn(), Some((panel, fit)));
    assert_eq!(rig.images.stats().loads, loads);
}

fn pinch(rig: &mut Rig, phase: ev_host::ScrollPhase, position: (f32, f32), amount: f32) {
    rig.send(Event::Magnify(ev_host::Magnify {
        phase,
        ..ev_host::Magnify::new(amount, position)
    }));
    rig.pump();
}

fn pinch_preview() -> (Rig, Rect, Rect) {
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(2000, 1200));
    for reference in [SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(640, 480));
    }
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    let (panel, fit) = rig.desk().preview_drawn().unwrap();
    (rig, panel, fit)
}

#[test]
fn preview_pinch_cannot_acquire_the_picture_from_the_caption() {
    use ev_host::ScrollPhase as Phase;
    let (mut rig, panel, fit) = pinch_preview();
    let inside = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    let caption = (inside.0, rig.center_of("Close").unwrap().y);
    pinch(&mut rig, Phase::Began, caption, 0.0);
    pinch(&mut rig, Phase::Changed, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn(), Some((panel, fit)));
    pinch(&mut rig, Phase::Cancelled, inside, 1.0);
    pinch(&mut rig, Phase::Began, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn().unwrap().1.w, 2.0 * fit.w);
}

#[test]
fn preview_pinch_keeps_the_picture_after_crossing_into_the_caption() {
    use ev_host::ScrollPhase as Phase;
    let (mut rig, panel, fit) = pinch_preview();
    let inside = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    let caption = (fit.x + fit.w / 4.0, rig.center_of("Close").unwrap().y);
    pinch(&mut rig, Phase::Began, inside, 0.0);
    pinch(&mut rig, Phase::Changed, caption, 1.0);
    let zoom = rig.desk().preview_drawn().unwrap().1;
    assert_eq!(zoom.w, 2.0 * fit.w);
    assert!((zoom.x + zoom.w / 4.0 - caption.0).abs() < 0.01);
    pinch(&mut rig, Phase::Ended, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn(), Some((panel, zoom)));
}

#[test]
fn preview_pinch_tail_does_not_reach_a_reopened_preview() {
    use ev_host::ScrollPhase as Phase;
    let (mut rig, panel, fit) = pinch_preview();
    let inside = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    pinch(&mut rig, Phase::Began, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn().unwrap().1.w, 2.0 * fit.w);
    rig.click_label("Close");
    assert!(rig.desk().preview().is_none());
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    rig.settle("the reopened overview is painted at fit", |desk| {
        desk.preview_drawn() == Some((panel, fit))
    });
    pinch(&mut rig, Phase::Changed, inside, 1.0);
    pinch(&mut rig, Phase::Ended, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn(), Some((panel, fit)));
    pinch(&mut rig, Phase::Began, inside, 1.0);
    assert_eq!(rig.desk().preview_drawn().unwrap().1.w, 2.0 * fit.w);
}

#[test]
fn preview_ignores_feed_momentum_and_keeps_its_own_pan_across_the_edge() {
    use ev_host::{Scroll, ScrollPhase as Phase, ScrollUnit};
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(2000, 1200));
    let first = attachment_rows(&mut rig)[0];
    let scroll = |rig: &mut Rig, phase, at, dx| {
        rig.send(Event::Scroll(Scroll {
            phase,
            ..Scroll::new((dx, 0.0), ScrollUnit::Pixels).with_position(at)
        }));
        rig.pump();
    };
    scroll(&mut rig, Phase::Began, (400.0, 300.0), 0.0);
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    let (_, fit) = rig.desk().preview_drawn().unwrap();
    let inside = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    let caption = (inside.0, rig.center_of("Close").unwrap().y);
    pinch(&mut rig, Phase::Began, inside, 1.0);
    let zoom = rig.desk().preview_drawn().unwrap().1;
    scroll(&mut rig, Phase::Momentum, inside, 20.0);
    assert_eq!(rig.desk().preview_drawn().unwrap().1, zoom);
    scroll(&mut rig, Phase::MomentumEnded, inside, 0.0);
    scroll(&mut rig, Phase::Began, inside, 0.0);
    scroll(&mut rig, Phase::Changed, caption, 20.0);
    let panned = rig.desk().preview_drawn().unwrap().1;
    assert_ne!(panned.x, zoom.x);
    scroll(&mut rig, Phase::MomentumEnded, caption, 0.0);
    scroll(&mut rig, Phase::Began, caption, 0.0);
    scroll(&mut rig, Phase::Changed, inside, -20.0);
    assert_eq!(rig.desk().preview_drawn().unwrap().1, panned);
}

#[test]
fn preview_magnify_packets_do_not_cancel_a_button_press() {
    use ev_host::ScrollPhase;
    let (mut rig, panel, fit) = pinch_preview();
    let inside = (fit.x + fit.w / 2.0, fit.y + fit.h / 2.0);
    for (phase, position) in [
        (ScrollPhase::Ended, inside),
        (ScrollPhase::Began, (4.0, 4.0)),
        (ScrollPhase::Changed, inside),
    ] {
        pinch(&mut rig, ScrollPhase::Began, inside, 1.0);
        let zoom = rig.desk().preview_drawn().unwrap().1;
        assert_eq!(zoom.w, 2.0 * fit.w);
        let button = rig.center_of("Fit").unwrap();
        rig.left_pointer(PointerKind::Down, (button.x, button.y));
        pinch(&mut rig, phase, position, 0.25);
        if phase == ScrollPhase::Ended || position != inside {
            assert_eq!(rig.desk().preview_drawn(), Some((panel, zoom)));
        } else {
            assert_eq!(rig.desk().preview_drawn().unwrap().1.w, 2.5 * fit.w);
        }
        rig.left_pointer(PointerKind::Up, (button.x, button.y));
        assert_eq!(
            rig.desk().preview_drawn(),
            Some((panel, fit)),
            "{phase:?} at {position:?}"
        );
    }
}

#[test]
fn preview_controls_use_source_pixels_and_live_backing_scale() {
    use ev_host::{KeyEvent, KeyState};
    let (mut rig, bus) = Rig::with_bus(&journal());
    // The attachment's declared size is not this image's source size.
    bus.set_blob(SHOT1, png(3000, 1000));
    for reference in [SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(64, 48));
    }
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    let key = rig.desk().preview_overview_key().unwrap();
    assert_eq!(rig.images.size(key), Some((2048, 683)));
    assert_eq!(rig.images.source_size(key), Some((3000, 1000)));
    let set_scale = |rig: &mut Rig, scale| {
        rig.send(Event::Resized {
            size: (1000.0, 750.0),
            scale,
        });
        rig.pump();
    };
    let key = |rig: &mut Rig, key, modifiers| {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, key).with_modifiers(modifiers),
        ));
        rig.pump();
    };
    let width = |rig: &mut Rig| rig.desk().preview_drawn().unwrap().1.w;
    set_scale(&mut rig, 2.0);
    let fit = width(&mut rig);
    assert!(fit > 0.0 && fit < 1500.0);
    rig.click_label("1:1");
    assert_eq!(width(&mut rig), 1500.0);
    assert!(rig.rect_of("100%").is_some());
    set_scale(&mut rig, 1.0);
    assert_eq!(width(&mut rig), 3000.0);
    key(&mut rig, Key::char('0'), Modifiers::META);
    assert_eq!(width(&mut rig), fit);
    let plus = Key::Char {
        base: '=',
        typed: '+',
    };
    key(&mut rig, plus, Modifiers::META | Modifiers::SHIFT);
    assert_eq!(width(&mut rig), fit * 1.25);
    key(&mut rig, Key::char('-'), Modifiers::META);
    assert_eq!(width(&mut rig), fit);
    key(&mut rig, Key::char('1'), Modifiers::META);
    assert_eq!(width(&mut rig), 3000.0);
    rig.click_label("−");
    assert_eq!(width(&mut rig), 2400.0);
    rig.click_label("+");
    assert_eq!(width(&mut rig), 3000.0);
}

#[test]
fn preview_hides_actual_size_without_source_pixels() {
    use ev_host::{KeyEvent, KeyState};
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(4097, 16));
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    let key = rig.desk().preview_overview_key().unwrap();
    assert_eq!(rig.images.source_size(key), Some((4097, 16)));
    assert!(rig.rect_of("1:1").is_none());
    assert!(rig.rect_of("100%").is_none());
    let fit = rig.desk().preview_drawn().unwrap().1;
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('1')).with_modifiers(Modifiers::META),
    ));
    rig.pump();
    assert_eq!(rig.desk().preview_drawn().unwrap().1, fit);
}

#[test]
fn preview_backing_is_charged_and_released_on_close() {
    use ev_draw::image::Budgets;
    let (mut rig, bus) = Rig::with_bus(&journal());
    bus.set_blob(SHOT1, png(3000, 1000));
    for reference in [SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(64, 48));
    }
    let first = attachment_rows(&mut rig)[0];
    rig.images.set_budgets(Budgets {
        decoded: 0,
        ..Budgets::default()
    });
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.nudge();
    assert!(rig.rect_of("1:1").is_none(), "no budget for source pixels");
    rig.click_label("Close");

    rig.images.set_budgets(Budgets::default());
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.nudge();
    assert!(rig.rect_of("1:1").is_some());
    // finish the last visible crop before aging its cache entry.
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    rig.images.set_budgets(Budgets {
        decoded: 0,
        ..Budgets::default()
    });
    for _ in 0..3 {
        rig.images.advance_frame();
    }
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(10)));
    assert_eq!(rig.images.stats().decoded_bytes, 3000 * 1000 * 4);
    rig.desk().close_preview();
    let start = std::time::Instant::now();
    while rig.images.stats().decoded_bytes != 0 {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "backing charge survived close"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn shown_picture(rig: &Rig) -> (ev_draw::image::ImageDraw, ev_draw::image::ImageKey) {
    use ev_draw::render::Drawn;
    rig.script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .rev()
        .find_map(|draw| match draw {
            Drawn::Image(image, _, key)
                if image.radius.to_bits() == 10.0_f32.to_bits() && image.rect.w > 120.0 =>
            {
                Some((image, key))
            }
            _ => None,
        })
        .expect("preview picture")
}

fn shown_picture_key(rig: &Rig) -> ev_draw::image::ImageKey {
    shown_picture(rig).1
}

const NATIVE_SIZE: (u32, u32) = (3420, 2148);

fn native_pixel(x: u32, y: u32) -> [u8; 4] {
    [
        x.to_le_bytes()[0],
        y.to_le_bytes()[0],
        if (x ^ y) & 1 == 0 { 0 } else { 255 },
        255,
    ]
}

fn native_png() -> Vec<u8> {
    let mut out = Vec::new();
    let (w, h) = NATIVE_SIZE;
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    let rgba: Vec<_> = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| native_pixel(x, y)))
        .collect();
    writer.write_image_data(&rgba).unwrap();
    drop(writer);
    assert!(out.len() < 8 << 20);
    out
}

#[test]
fn dismissed_remote_fetch_does_not_hold_the_next_preview() {
    use crate::fake_server::{FakeServer, machine, session};
    use ev_desk::app::Setup;
    use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const ID: &str = "0123456789abcdef0123456789abcdef";
    let local = FakeServer::start("alpha");
    let remote = FakeServer::start("ssh:beta");
    local.set_machines(vec![
        machine("alpha", true, None),
        machine("ssh:beta", false, Some(remote.path())),
    ]);
    remote.set_sessions(&[session(ID, "Remote images", "idle", "2026-10-20T12:00:00Z")]);
    remote.set_journal(
        ID,
        journal()
            .replace("synthetic-attachments", ID)
            .lines()
            .map(str::to_owned)
            .collect(),
    );
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        remote.set_blob(ID, reference, &png(640, 480));
    }
    let config = ClientConfig::new("ev-desk-attachment-route-test").socket(local.path());
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![SessionKey::new("ssh:beta", ID)];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.ready();
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        settle_ready(&mut rig, reference, Variant::Thumb);
    }

    let first = attachment_rows(&mut rig)[0];
    let mut held = remote.hold_next_blob(ID, SHOT1);
    click_hit(&mut rig, first, Hit::Preview(0));
    let old = rig.desk().preview_overview_key().unwrap();
    rig.settle("A's preview GET reached the remote server", |_| {
        held.entered.try_recv().is_ok()
    });
    assert!(matches!(rig.images.peek(old), ImageState::Pending { .. }));
    rig.key(Key::Escape, Modifiers::NONE, 0);
    assert!(!rig.images.contains(old));

    click_hit(&mut rig, first, Hit::Preview(1));
    let fresh = rig.desk().preview_overview_key().unwrap();
    assert_ne!(fresh, old);
    let start = Instant::now();
    while !ready(&rig, SHOT2, Variant::Overview) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "B's overview must be ready before A's response is released"
        );
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.nudge();
    assert_eq!(shown_picture_key(&rig), fresh);
    assert!(held.release.send(()).is_ok(), "A was still held");
    assert!(!rig.images.contains(old));

    let path = format!("/v1/sessions/{ID}/blobs/{SHOT2}");
    let count = remote.seen_where("GET", &path).len();
    rig.key(Key::Escape, Modifiers::NONE, 0);
    click_hit(&mut rig, first, Hit::Preview(1));
    settle_ready(&mut rig, SHOT2, Variant::Overview);
    assert_eq!(
        remote.seen_where("GET", &path).len(),
        count,
        "reopen reused encoded bytes"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one fixture covers held close/reopen and held pan
fn preview_keeps_overview_during_detail_upload_and_discards_a_late_result() {
    use ev_draw::image::{Pixels, TextureFactory};
    use ev_host::{Scroll, ScrollUnit};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    struct HoldDetail(mpsc::Sender<()>, Mutex<mpsc::Receiver<()>>);
    impl TextureFactory for HoldDetail {
        fn create(&self, pixels: &Pixels) -> Result<Box<dyn std::any::Any + Send + Sync>, String> {
            if pixels.width() < 2048 && pixels.height() >= 598 {
                let _ = self.0.send(());
                let _ = self.1.lock().unwrap().recv_timeout(Duration::from_secs(10));
                return Ok(Box::new(pixels.data().to_vec()));
            }
            Ok(Box::new(()))
        }
    }

    let (mut rig, bus) = Rig::with_bus(&journal());
    rig.send(Event::Resized {
        size: (1000.0, 750.0),
        scale: 1.0,
    });
    rig.pump();
    bus.set_blob(SHOT1, native_png());
    bus.set_blob(SHOT2, png(5000, 500)); // decodable, but exceeds the detail side cap
    for reference in [PAGE, SHOT3] {
        bus.set_blob(reference, png(64, 48));
    }
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        settle_ready(&mut rig, reference, Variant::Thumb);
    }
    let first = attachment_rows(&mut rig)[0];
    let (started, entered) = mpsc::channel();
    let (release, held) = mpsc::channel();
    rig.images
        .attach_textures(Arc::new(HoldDetail(started, Mutex::new(held))));
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.nudge();
    let old = rig.desk().preview_overview_key().unwrap();
    rig.click_label("1:1");
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("native upload started");
    assert_eq!(
        shown_picture_key(&rig),
        old,
        "held native pixels use the overview"
    );

    rig.click_label("Close");
    assert!(!rig.images.contains(old));
    click_hit(&mut rig, first, Hit::Preview(1));
    release.send(()).unwrap();
    // Ready pixels can precede the worker's wake. Drain the upload and
    // its notification before pumping the frame whose picture we inspect.
    assert!(rig.images.wait_idle(Duration::from_secs(5)));
    rig.pump();
    let oversize = rig.desk().preview_overview_key().unwrap();
    assert_ne!(oversize, old);
    assert_eq!(
        rig.images.stats().entries,
        7,
        "only thumbnails, the new overview and two idle detail slots"
    );
    assert!(rig.rect_of("1:1").is_none());
    assert_eq!(
        shown_picture_key(&rig),
        oversize,
        "oversize uses the overview"
    );
    assert_eq!(rig.images.stats().entries, 7);

    rig.click_label("Close");
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.pump();
    let overview = rig.desk().preview_overview_key().unwrap();
    assert_ne!(overview, old);
    // Neither this crop nor the next pan may need encoded source bytes.
    bus.set_blob(SHOT1, b"no longer a PNG".to_vec());
    let initial = rig.images.stats();
    rig.click_label("1:1");
    entered
        .recv_timeout(Duration::from_secs(5))
        .expect("new crop upload started");
    assert_eq!(shown_picture_key(&rig), overview);

    // Cross a crop boundary while the first upload is held. The old job may
    // finish, but its crop must never be presented in the new position.
    let picture = rig.desk().preview_drawn().unwrap().1;
    let center = (picture.x + picture.w / 2.0, picture.y + picture.h / 2.0);
    rig.send(Event::Scroll(
        Scroll::new((-600.0, 0.0), ScrollUnit::Pixels).with_position(center),
    ));
    rig.pump();
    assert_eq!(shown_picture_key(&rig), overview);
    release.send(()).unwrap();
    let started = Instant::now();
    loop {
        rig.pump();
        assert_eq!(shown_picture_key(&rig), overview, "stale crop presented");
        if entered.try_recv().is_ok() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "panned crop never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    release.send(()).unwrap();
    let (draw, detail) = loop {
        rig.pump();
        let shown = shown_picture(&rig);
        if shown.1 != overview {
            break shown;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "panned crop never presented"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let (width, height) = rig.images.size(detail).unwrap();
    assert_eq!((width, height), (1024, 768));
    assert_eq!(rig.images.size(overview), Some((2048, 1286)));
    assert!((draw.rect.w - 3420.0).abs() < 0.01);
    assert!((draw.rect.h - 2148.0).abs() < 0.01);
    let (x, y) = (1792, 640);
    assert!((-draw.src.x * 1024.0 - 1792.0).abs() < 0.01);
    assert!((-draw.src.y * 768.0 - 640.0).abs() < 0.01);
    let image = rig.images.resolve(detail).unwrap();
    let rgba = image.gpu::<Vec<u8>>().unwrap();
    for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        assert_eq!(*pixel, native_pixel(x + i % width, y + i / width));
    }
    let final_stats = rig.images.stats();
    assert_eq!(
        final_stats.loads - initial.loads,
        2,
        "one crop per covered pose"
    );
    assert!(image.bytes() <= 16 << 20);

    // Unlike the first upload, this one has a previously presented crop.
    // It must keep drawing at its own UV while the new crop is held.
    rig.send(Event::Scroll(
        Scroll::new((300.0, 0.0), ScrollUnit::Pixels).with_position(center),
    ));
    rig.pump();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let resolved = rig.script.handler().presenter().0.resolved_all();
    assert!(
        resolved.into_iter().any(|item| match item {
            ev_draw::render::Drawn::Image(held, _, key) => key == detail && held.src == draw.src,
            ev_draw::render::Drawn::Instance(..) => false,
        }),
        "the old crop keeps its own source mapping during replacement"
    );
    release.send(()).unwrap();
    eprintln!(
        "crop {width}×{height} from ({x}, {y}): {} exact bytes; 2 held worker loads",
        rgba.len()
    );
    rig.click_label("Close");
    assert!(!rig.images.contains(detail));
    assert_eq!(rig.images.stats().entries, 4);
}

#[test]
#[allow(clippy::too_many_lines)] // one preview owns commands across open, first paint, and dismissal
fn preview_owns_commands_before_first_frame_and_through_dismissal() {
    use ev_desk::keys::Action;
    use ev_host::{Command, KeyEvent, KeyState, Scroll, ScrollPhase, ScrollUnit, TextEvent};
    let (mut rig, bus) = Rig::with_bus(&journal());
    let sidebar = rig.desk().sidebar_open();
    let (thumbnail, anchor) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = surface
            .shown_rows()
            .find_map(|row| {
                let hit = row.chunk?.hit_rect(Hit::Preview(0).id())?;
                Some((
                    row.rect.x + hit.x + hit.w / 2.0,
                    row.rect.y + hit.y + hit.h / 2.0,
                ))
            })
            .expect("presented thumbnail");
        (point, surface.anchor())
    };
    rig.cmd('l', code::L);
    let paste = || {
        Event::Key(KeyEvent::new(KeyState::Down, Key::char('v')).with_modifiers(Modifiers::META))
    };
    let commit = |text: &str| Event::Text(TextEvent::Commit(text.into()), ev_host::Time::default());
    let reads = |rig: &mut Rig| {
        let host = rig.script.host_mut();
        (host.clipboard_text_reads, host.clipboard_image_reads)
    };
    rig.send(Event::Text(
        TextEvent::Compose {
            text: "preedit".into(),
            selection: (7, 7),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .field
            .composition()
            .is_some()
    );
    let before = reads(&mut rig);
    rig.send(commit("確定"));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Left)));
    rig.script.host_mut().clipboard = Some(" pasted".into());
    rig.send(paste());
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Backspace)));
    rig.send(commit("!"));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Enter)));
    rig.queue_paste(None, Some(png(8, 8)));
    rig.queue_paste(None, Some(png(16, 16)));
    assert_eq!(reads(&mut rig), (before.0 + 3, before.1 + 2));
    // No frame may drain the accepted edits before the same batch opens the modal.
    rig.send(Event::Pointer(Pointer::new(PointerKind::Down, thumbnail)));
    assert!(rig.desk().preview().is_none(), "opening waits for release");
    rig.send(Event::Pointer(Pointer::new(PointerKind::Up, thumbnail)));
    rig.send(paste());
    rig.send(commit("must not reach composer"));
    assert_eq!(reads(&mut rig), (before.0 + 3, before.1 + 2));
    let command = || Command::Menu(Action::ToggleSidebar.menu_id());
    rig.script.command(command());
    assert_eq!(rig.desk().sidebar_open(), sidebar, "opening owns commands");
    rig.pump();
    let composer = &rig.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "確 paste!定");
    assert!(composer.field.composition().is_none());
    assert!(bus.sent().is_empty(), "opening must not replay Enter");
    assert_eq!(composer.attach.chips().len(), 2);
    let (_, picture) = rig
        .desk()
        .preview_drawn()
        .expect("preview after real click");
    let at = (picture.x + picture.w / 2.0, picture.y + picture.h / 2.0);
    rig.send(Event::Scroll(
        Scroll::new((-10.0, -20.0), ScrollUnit::Pixels)
            .with_position(at)
            .with_phase(ScrollPhase::Began),
    ));
    rig.left_pointer(PointerKind::Down, at);
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.script.command(command());
    rig.pump();
    assert!(rig.desk().preview().is_none());
    // the next frame alone must not release a press made on the preview.
    rig.script.command(command());
    assert_eq!(
        rig.desk().sidebar_open(),
        sidebar,
        "dismissal owns commands"
    );
    rig.left_pointer(PointerKind::Up, at);
    rig.send(Event::Scroll(
        Scroll::new((0.0, 900.0), ScrollUnit::Pixels)
            .with_position(thumbnail)
            .with_phase(ScrollPhase::Momentum),
    ));
    rig.pump();
    assert_eq!(rig.desk().feed().unwrap().view().surface().anchor(), anchor);
    rig.script.command(command());
    assert_ne!(rig.desk().sidebar_open(), sidebar, "ownership released");
}

#[test]
fn annotate_hands_off_to_the_photo_canvas() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(640, 480));
    }
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.click_label("Annotate");
    assert!(rig.desk().preview().is_none());
    assert!(rig.rect_of("Drawing surface").is_some());
}

#[test]
fn preview_surfaces_absorb_clicks_without_hover_or_press_overlays() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    for reference in [SHOT1, SHOT2, PAGE, SHOT3] {
        bus.set_blob(reference, png(640, 480));
    }
    settle_ready(&mut rig, SHOT1, Variant::Thumb);
    let first = attachment_rows(&mut rig)[0];
    click_hit(&mut rig, first, Hit::Preview(0));
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    rig.pump();
    let (panel, picture) = rig.desk().preview_drawn().expect("preview");
    assert!(panel.w > 0.0 && picture.w > 0.0 && picture.h > 0.0);
    let padding = (panel.x + 3.0, panel.y + panel.h / 2.0);
    for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
        rig.left_pointer(kind, padding);
        assert!(!has_overlay(&rig, panel), "the preview panel must not tint");
        assert!(rig.desk().preview().is_some(), "panel absorbs clicks");
    }
    let window = Rect::new(0.0, 0.0, common::WIDTH, common::HEIGHT);
    for kind in [PointerKind::Moved, PointerKind::Down] {
        rig.left_pointer(kind, (4.0, 4.0));
        assert!(!has_overlay(&rig, window), "the scrim must not tint");
    }
    rig.left_pointer(PointerKind::Up, (4.0, 4.0));
    assert!(rig.desk().preview().is_none());
}

#[test]
fn clicking_a_thumbnail_opens_the_preview_and_escape_a_click_outside_or_close_dismisses_it() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    for (reference, w, h) in [
        (SHOT1, 640, 480),
        (SHOT2, 800, 600),
        (PAGE, 1280, 720),
        (SHOT3, 300, 200),
    ] {
        bus.set_blob(reference, png(w, h));
    }
    settle_ready(&mut rig, SHOT1, Variant::Thumb);
    let first = attachment_rows(&mut rig)[0];
    assert!(rig.desk().preview().is_none());
    click_hit(&mut rig, first, Hit::Preview(0));
    rig.pump();
    let preview = rig.desk().preview().cloned().expect("the preview opened");
    assert_eq!(&*preview.name, "Screenshot 1");
    assert_eq!(&*preview.blob, SHOT1);
    // the full picture loads on the store, and the caption names it
    settle_ready(&mut rig, SHOT1, Variant::Overview);
    assert!(
        rig.center_of("Close").is_some(),
        "the preview shows its Close button"
    );
    // the frame drew the panel and, inside it, the picture at the size
    // that fits: 640x480 pixels at two to a point
    rig.pump();
    let (drawn_panel, drawn_picture) = rig.desk().preview_drawn().expect("the preview was drawn");
    assert_eq!((drawn_picture.w, drawn_picture.h), (320.0, 240.0));
    assert!(drawn_panel.x <= drawn_picture.x && drawn_panel.y < drawn_picture.y);
    assert!(drawn_panel.x + drawn_panel.w >= drawn_picture.x + drawn_picture.w);
    assert!(drawn_panel.y + drawn_panel.h >= drawn_picture.y + drawn_picture.h);
    // a click on the panel does not dismiss it
    let panel = rig.center_of("Preview").expect("the panel");
    rig.click(panel.x, panel.y);
    assert!(rig.desk().preview().is_some(), "the panel absorbs a click");
    // Escape does
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().preview().is_none(), "Escape dismissed it");
    // so does the Close button
    click_hit(&mut rig, first, Hit::Preview(1));
    rig.pump();
    assert_eq!(rig.desk().preview().map(|p| &*p.name), Some("Screenshot 2"));
    rig.click_label("Close");
    assert!(rig.desk().preview().is_none());
    // and the focusable backdrop also responds to keyboard activation.
    click_hit(&mut rig, first, Hit::Preview(0));
    rig.pump();
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(
        rig.desk().preview().is_none(),
        "keyboard dismissed the scrim"
    );
    // and a click on the scrim, outside the panel
    click_hit(&mut rig, first, Hit::Preview(0));
    rig.pump();
    assert!(rig.desk().preview().is_some());
    rig.click(4.0, 4.0);
    assert!(rig.desk().preview().is_none(), "a click outside closed it");
    rig.pump();
    assert!(
        rig.desk().preview_drawn().is_none(),
        "nothing is drawn once closed"
    );
}
