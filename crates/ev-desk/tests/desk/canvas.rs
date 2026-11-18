//! A blank drawing through the composer's real keys, pointer and upload.

use crate::common::{Rig, journal_titled};
use ev_desk::chrome::attach::State;
use ev_draw::instance::SEGMENT;
use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, TextEvent, Time, code,
};
use ev_live::Command;

pub(super) fn draw_arrow(rig: &mut Rig) {
    let (x, y, w, h) = rig
        .rect_of("Drawing surface")
        .expect("the sheet is presented");
    let from = (x + 0.25 * w, y + 0.25 * h);
    let to = (x + 0.75 * w, y + 0.75 * h);
    for (kind, position) in [
        (PointerKind::Down, from),
        (PointerKind::Moved, to),
        (PointerKind::Up, to),
    ] {
        rig.send(Event::Pointer(
            Pointer::new(kind, position).with_button(Button::Left),
        ));
    }
    rig.pump();
}

fn segments(rig: &Rig) -> usize {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(instance, _)| instance.flags() & SEGMENT != 0)
        .count()
}

#[test]
fn changing_a_stroke_keeps_the_clock_alive_for_one_frame() {
    let (mut rig, _) = Rig::with_bus_at(&journal_titled("Canvas", &[("hi", "hello")]), 1_000);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    let (x, y, w, h) = rig.rect_of("Drawing surface").expect("the sheet");
    let from = (x + w * 0.25, y + h * 0.25);
    let to = (x + w * 0.75, y + h * 0.75);
    let event = |kind, point| Event::Pointer(Pointer::new(kind, point).with_button(Button::Left));
    rig.send(event(PointerKind::Down, from));
    rig.pump();

    rig.send(event(PointerKind::Moved, to));
    assert!(rig.script.frame(rig.window));
    assert_eq!(segments(&rig), 3);
    assert!(rig.script.frame(rig.window), "motion keeps the clock alive");
    assert_eq!(rig.script.handler().stats().cause.kind, "paint");
    assert!(!rig.script.frame(rig.window), "a held still stroke idles");

    rig.send(event(PointerKind::Moved, from));
    rig.send(event(PointerKind::Up, to));
    assert!(rig.script.frame(rig.window));
    assert_eq!(segments(&rig), 3, "release settles the arrow");
    assert!(
        !rig.script.frame(rig.window),
        "release stops the clock tail"
    );
}

#[test]
fn a_drawing_retries_upload_and_preserves_the_next_composer_draft() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let session = rig.desk().active_key().unwrap().clone();
    rig.cmd('l', code::L);
    rig.send(Event::Text(
        TextEvent::Commit("/draw".into()),
        Time::default(),
    ));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.send(Event::Text(
        TextEvent::Commit("next draft".into()),
        Time::default(),
    ));
    rig.pump();
    assert!(rig.center_of("Drag to draw an arrow").is_some());

    draw_arrow(&mut rig);
    assert_eq!(segments(&rig), 3);
    bus.refuse_upload("fixture disk unavailable");
    rig.click_label("Attach drawing");
    let started = std::time::Instant::now();
    while rig.center_of("Retry").is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the drawing offers Retry"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(segments(&rig), 3, "upload refusal keeps the arrow");

    rig.click_label("Retry");
    rig.settle("the source accepted a ready drawing", |desk| {
        desk.feed().is_some_and(|feed| matches!(feed.composer.attach.chips(), [chip] if matches!(chip.state, State::Ready(_))))
    });
    assert_eq!(segments(&rig), 0, "the modal closed after acknowledgment");
    assert_eq!(bus.uploads_entered(), 2);
    let (owner, image) = bus.last_upload().expect("the upload");
    assert_eq!(owner, session);
    assert_eq!(image.name, "Drawing.png");
    assert_eq!(image.mime, "image/png");
    let mut png = png::Decoder::new(std::io::Cursor::new(&*image.bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; png.output_buffer_size().unwrap()];
    let frame = png.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (1024, 640));
    let middle = 4 * (320 * 1024 + 512);
    assert_eq!(&pixels[middle..middle + 4], &[239, 68, 68, 255]);
    assert_eq!(&pixels[..4], &[255; 4]);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "next draft"
    );
    assert_eq!(bus.sent(), [] as [Command; 0]);
}

#[test]
fn undo_and_escape_keep_an_unapplied_drawing_out_of_the_composer() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    draw_arrow(&mut rig);
    assert_eq!(segments(&rig), 3);
    rig.cmd('z', code::Z);
    assert_eq!(segments(&rig), 0);
    draw_arrow(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Drawing surface").is_none());
    rig.type_text("kept in composer");
    let composer = &rig.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "kept in composer");
    assert!(composer.attach.is_empty());
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn cancellation_wins_over_a_queued_upload_acknowledgment() {
    for escape in [true, false] {
        let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
        rig.cmd('l', code::L);
        rig.type_text("/draw");
        rig.enter(false);
        draw_arrow(&mut rig);
        bus.hold_uploads(true);
        rig.click_label("Attach drawing");
        rig.settle("upload waits for the source", |_| {
            bus.uploads_entered() == 1
        });
        let cancel = (!escape).then(|| rig.center_of("Cancel").expect("Cancel button"));
        if let Some(at) = cancel {
            rig.send(Event::Pointer(
                Pointer::new(PointerKind::Down, (at.x, at.y)).with_button(Button::Left),
            ));
            rig.pump();
        }
        let inbox = rig.desk().inbox().clone();
        assert!(!inbox.waiting());
        bus.hold_uploads(false);
        let started = std::time::Instant::now();
        while !inbox.waiting() || bus.uploads().is_empty() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "upload acknowledgment queued"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if let Some(at) = cancel {
            rig.send(Event::Pointer(
                Pointer::new(PointerKind::Up, (at.x, at.y)).with_button(Button::Left),
            ));
            rig.pump();
        } else {
            rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
        }
        assert!(rig.center_of("Drawing surface").is_none());
        assert!(
            rig.desk().feed().unwrap().composer.attach.is_empty(),
            "canceled with Escape={escape}"
        );
    }
}

#[test]
fn archiving_the_destination_discards_a_pending_drawing() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    draw_arrow(&mut rig);
    bus.hold_uploads(true);
    rig.click_label("Attach drawing");
    rig.settle("the upload waits for acknowledgment", |_| {
        bus.uploads_entered() == 1
    });

    bus.append(r#"{"seq":99,"time":"2026-10-18T11:00:00Z","type":"close"}"#);
    rig.settle("the destination closes", |desk| {
        desk.feed().is_some_and(|feed| feed.snapshot().closed)
    });
    let closed_before_ack = rig.center_of("Drawing surface").is_none();
    let inbox = rig.desk().inbox().clone();
    bus.hold_uploads(false);
    let started = std::time::Instant::now();
    while !inbox.waiting() || bus.uploads().is_empty() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.pump();
    assert!(rig.desk().feed().unwrap().composer.attach.is_empty());
    assert!(closed_before_ack);
}

#[test]
fn a_batched_draw_and_escape_do_not_interrupt_the_turn() {
    let journal = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/idle.jsonl"
    ));
    let running = journal.lines().take(4).collect::<Vec<_>>().join("\n");
    let (mut rig, bus) = Rig::with_bus(&running);
    assert!(rig.desk().feed().unwrap().snapshot().running);
    rig.cmd('l', code::L);
    rig.send(Event::Text(
        TextEvent::Commit("/draw".into()),
        Time::default(),
    ));
    for (key, hardware) in [(Key::Enter, code::RETURN), (Key::Escape, code::ESCAPE)] {
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, key).with_code(hardware),
        ));
    }
    rig.pump();
    assert!(rig.center_of("Drawing surface").is_none());
    assert!(rig.center_of("Stopping…").is_none());
    assert_eq!(bus.sent(), [] as [Command; 0]);
}
