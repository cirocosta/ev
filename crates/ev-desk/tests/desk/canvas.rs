//! Drawing and annotating through the composer's keys, pointer and upload.

use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::common::{Bus, Rig, journal_titled, png};
use ev_desk::chrome::attach::State;
use ev_desk::chrome::composer::Outcome;
use ev_desk::wiring::Mail;
use ev_draw::atlas::{Bitmap, GlyphKey};
use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::Point;
use ev_draw::instance::{GLYPH_IMAGE, SEGMENT};
use ev_draw::text::{FixedShaper, FontError, FontId, FontMetrics, ShapedGlyph, Shaper, StyleRun};
use ev_host::{
    Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit,
    TextEvent, Time, code,
};
use ev_live::Command;

const ORIGINAL: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CHIP_NAME: &str = "Screenshot 1";

pub(super) fn draw_arrow(rig: &mut Rig) {
    draw_between(rig, (0.25, 0.25), (0.75, 0.75));
}

fn draw_between(rig: &mut Rig, from: (f32, f32), to: (f32, f32)) {
    let (x, y, w, h) = rig
        .rect_of("Drawing surface")
        .expect("the sheet is presented");
    let from = (x + from.0 * w, y + from.1 * h);
    let to = (x + to.0 * w, y + to.1 * h);
    queue_stroke(rig, from, to);
    rig.pump();
}

fn queue_stroke(rig: &mut Rig, from: (f32, f32), to: (f32, f32)) {
    for (kind, position) in [
        (PointerKind::Down, from),
        (PointerKind::Moved, to),
        (PointerKind::Up, to),
    ] {
        rig.send(Event::Pointer(
            Pointer::new(kind, position).with_button(Button::Left),
        ));
    }
}

fn pick_mark(rig: &mut Rig, u: f32, v: f32) {
    let (x, y, width, height) = rig.rect_of("Drawing surface").unwrap();
    rig.click(x + width * u, y + height * v);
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

fn stage_ready_chip(rig: &mut Rig, bus: &Bus, bytes: Vec<u8>) -> u64 {
    stage_chip(rig, bus, bytes, (320, 160))
}

fn stage_chip(rig: &mut Rig, bus: &Bus, bytes: Vec<u8>, (width, height): (u32, u32)) -> u64 {
    let owner = rig.desk().active_key().unwrap().clone();
    let size = bytes.len() as u64;
    bus.set_blob_for(owner, ORIGINAL, bytes);
    rig.desk().stage_chips(&[(
        CHIP_NAME,
        State::Ready(ev_protocol::Attachment {
            reference: ORIGINAL.into(),
            name: CHIP_NAME.into(),
            mime: "image/png".into(),
            size,
            width,
            height,
        }),
        true,
    )]);
    rig.nudge();
    rig.desk().feed().unwrap().composer.attach.chips()[0].id
}

fn annotate_ready_chip(rig: &mut Rig, bus: &Bus) -> u64 {
    let id = stage_ready_chip(rig, bus, png(320, 160));
    rig.click_label("Edit image Screenshot 1");
    let started = std::time::Instant::now();
    while rig.center_of("Loading image…").is_some()
        || !rig
            .rect_of("Drawing surface")
            .is_some_and(|(_, _, w, h)| (w - 2.0 * h).abs() < 1.0)
    {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "canvas loaded the original"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    draw_arrow(rig);
    assert_eq!(segments(rig), 3);
    id
}

#[test]
fn an_outside_review_request_only_closes_an_empty_drawing() {
    use ev_desk::instance::Request;
    use ev_host::Host;

    for marked in [true, false] {
        let (mut rig, _) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
        rig.cmd('l', code::L);
        rig.type_text("/draw");
        rig.enter(false);
        if marked {
            draw_arrow(&mut rig);
        }
        let before = if marked { 3 } else { 0 };
        assert_eq!(segments(&rig), before);
        assert!(rig.rect_of("Drawing surface").is_some());

        let waker = rig.script.host().waker();
        rig.desk()
            .inbox()
            .push(Mail::Request(Request::Review { root: "/w".into() }), &waker);
        rig.pump();

        assert_eq!(segments(&rig), before, "the request must keep the marks");
        assert_eq!(rig.rect_of("Drawing surface").is_some(), marked);
    }
}

#[test]
fn a_staged_image_pill_opens_annotate_and_carries_no_extra_icons() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Pill", &[("hi", "hello")]));
    let chip = stage_ready_chip(&mut rig, &bus, png(320, 160));
    // the pill is one control and a remove cross: no edit or preview icon
    assert!(rig.rect_of("Preview image").is_none());
    rig.click_label("Edit image Screenshot 1");
    assert!(rig.rect_of("Cancel").is_some(), "the click opened annotate");
    let staged = &rig.desk().feed().unwrap().composer.attach.chips()[0];
    assert_eq!(staged.id, chip);
}

#[test]
fn restored_image_can_open_canvas_after_owner_verification() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let key = rig.desk().active_key().unwrap().clone();
    let incarnation = rig
        .desk()
        .hub()
        .submit_binding(&key)
        .incarnation()
        .unwrap()
        .to_owned();
    bus.set_blob_for(key, ORIGINAL, png(320, 160));
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&[ev_desk::record::workbench::SavedChip {
            name: CHIP_NAME.into(),
            attachment: Some(ev_protocol::Attachment {
                reference: ORIGINAL.into(),
                name: CHIP_NAME.into(),
                mime: "image/png".into(),
                width: 320,
                height: 160,
                ..Default::default()
            }),
            incarnation: Some(incarnation),
            path: None,
        }]);
    rig.nudge();
    rig.click_label("Edit image Screenshot 1");
    assert!(rig.rect_of("Cancel").is_some());
    bus.retire_follow();
    rig.nudge();
    assert!(
        rig.center_of("The session owner changed; reopen the image.")
            .is_some()
    );
    assert!(rig.center_of("Retry image").is_none());
}

#[test]
fn drawing_requires_a_live_session_owner_and_keeps_the_command() {
    for retired in [false, true] {
        let journal = journal_titled("Canvas", &[("hi", "hello")]);
        let journal = if retired {
            journal
        } else {
            journal.replace(r#","incarnation":"fixture-life""#, "")
        };
        let (mut rig, bus) = Rig::with_bus(&journal);
        if retired {
            bus.retire_follow();
        }
        rig.cmd('l', code::L);
        rig.type_text("/draw");
        rig.enter(false);
        assert!(rig.rect_of("Drawing surface").is_none());
        assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "/draw");
        assert_eq!(
            rig.desk().notice(),
            Some("Wait for the session to reconnect before opening a drawing.")
        );
        assert_eq!(bus.uploads_entered(), 0);
    }
}

#[test]
fn drawing_does_not_upload_after_its_route_is_retired() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    draw_arrow(&mut rig);
    bus.retire_follow();
    rig.click_label("Attach drawing");
    let started = Instant::now();
    while rig
        .center_of("The session owner changed; this drawing cannot be uploaded.")
        .is_none()
    {
        assert!(started.elapsed() < Duration::from_secs(20));
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn cancel_stays_put_when_a_portrait_decodes() {
    cancel_during_decode((800, 1200), Some((800, 1200)));
}

#[test]
fn cancel_stays_put_when_a_wide_image_decodes() {
    cancel_during_decode((1200, 320), Some((1200, 320)));
}

#[test]
fn cancel_stays_put_when_decoded_size_differs() {
    cancel_during_decode((1200, 320), Some((800, 1200)));
}

#[test]
fn cancel_stays_put_when_decode_fails() {
    cancel_during_decode((1200, 320), None);
}

fn cancel_during_decode(advertised: (u32, u32), decoded: Option<(u32, u32)>) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    let composer_focus = rig.script.handler().focused_node_id().unwrap();
    let owner = rig.desk().active_key().unwrap().clone();
    let bytes = decoded.map_or_else(|| b"not a PNG".to_vec(), |(w, h)| png(w, h));
    let chip = stage_chip(&mut rig, &bus, bytes.clone(), advertised);
    // withhold the canvas worker's source bytes until the pointer is down
    assert!(bus.blobs.lock().unwrap().remove(ORIGINAL).is_some());
    let revision = rig.desk().feed().unwrap().composer.attach.saved_revision();
    rig.click_label("Edit image Screenshot 1");
    assert!(rig.rect_of("Loading image…").is_some());
    assert!(rig.rect_of("Apply").is_some());
    assert_ne!(rig.script.handler().focused_node_id(), Some(composer_focus));

    let geometry = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        let cancel = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|node| node.in_float() && node.label() == "Cancel")
            .unwrap();
        (
            geometry.node(cancel.parent().unwrap()).unwrap().rect(),
            cancel.rect(),
        )
    };
    let (footer, cancel) = geometry(&rig);
    let point = (cancel.x + cancel.w - 1.0, cancel.y + cancel.h / 2.0);
    let pointer = |kind| Event::Pointer(Pointer::new(kind, point).with_button(Button::Left));
    rig.send(pointer(PointerKind::Down));
    rig.pump();
    bus.set_blob_for(owner, ORIGINAL, bytes);
    assert!(rig.images.wait_idle(Duration::from_secs(20)));
    rig.script.wake_pending();
    assert!(rig.script.frame(rig.window));
    assert!(rig.rect_of("Loading image…").is_none());
    assert!(
        rig.rect_of(if decoded.is_some() {
            "Apply"
        } else {
            "Retry image"
        })
        .is_some()
    );
    if let Some((width, height)) = decoded {
        let (_, _, w, h) = rig.rect_of("Drawing surface").expect("decoded surface");
        let expected_width = f64::from(h) * f64::from(width) / f64::from(height);
        assert!(
            (f64::from(w) - expected_width).abs() < 1.0,
            "decoded aspect ratio"
        );
    }
    let (after_footer, after_cancel) = geometry(&rig);
    let marks = segments(&rig);

    rig.send(pointer(PointerKind::Up));
    rig.pump();
    assert_eq!(after_footer, footer, "footer moved during decode");
    assert_eq!(after_cancel, cancel, "Cancel moved during decode");
    assert!(rig.rect_of("Drawing surface").is_none());
    assert_eq!(marks, 0);
    assert_eq!(segments(&rig), 0);
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer_focus));
    let attach = &rig.desk().feed().unwrap().composer.attach;
    assert_eq!(attach.saved_revision(), revision);
    let [staged] = attach.chips() else {
        panic!("the original chip remains")
    };
    assert_eq!(staged.id, chip);
    assert!(matches!(&staged.state, State::Ready(attachment) if attachment.reference == ORIGINAL));
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn portrait_uses_the_room_left_by_the_compact_controls() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    stage_chip(&mut rig, &bus, png(800, 1200), (800, 1200));
    rig.click_label("Edit image Screenshot 1");
    let started = std::time::Instant::now();
    let (_, _, width, height) = loop {
        if let Some(sheet) = rig.rect_of("Drawing surface")
            && rig.center_of("Loading image…").is_none()
            && (sheet.2 * 1.5 - sheet.3).abs() <= 1.0
        {
            break sheet;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "portrait loaded"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!((width - 155.0).abs() <= 1.0 && (height - 232.0).abs() <= 1.0);
    for label in [
        "Annotate",
        "Select",
        "Arrow",
        "Line",
        "Rectangle",
        "Ellipse",
        "Ink color",
        "Stroke width",
        "Cancel",
        "Apply",
    ] {
        let (x, y, w, h) = rig.rect_of(label).expect(label);
        assert!(
            x >= 0.0 && x + w <= 640.0 && y >= 0.0 && y + h <= 420.0,
            "{label} fits"
        );
    }
}

#[test]
fn ink_palette_supports_keyboard_selection_and_dismissal_without_drawing() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);

    rig.click_label("Ink color");
    for color in [
        "Red", "Orange", "Yellow", "Green", "Teal", "Blue", "Purple", "Pink", "Black", "White",
    ] {
        assert!(rig.center_of(&format!("{color} ink")).is_some());
    }
    let right = |label| {
        let (x, _, width, _) = rig.rect_of(label).unwrap();
        x + width
    };
    assert!(right("White ink") <= right("Stroke width"));
    let (x, y, width, height) = rig.rect_of("Red ink").unwrap();
    rig.click(x + width + 2.0, y + height / 2.0);
    assert!(
        rig.center_of("White ink").is_some(),
        "the swatch gap is inside the palette"
    );
    rig.click_label("Red ink");
    rig.click_label("Ink color");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.enter(false);
    assert!(rig.center_of("White ink").is_none());
    draw_arrow(&mut rig);
    let orange = Paint::Literal(Rgba::new(249, 115, 22, 255));
    assert!(
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .any(|(instance, _)| {
                instance.flags() & SEGMENT != 0 && instance.fill_paint() == orange
            }),
        "Tab from the selected red swatch picked orange",
    );

    rig.click_label("Ink color");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("White ink").is_none());
    assert!(rig.center_of("Drawing surface").is_some());
    rig.enter(false);
    assert!(
        rig.center_of("White ink").is_some(),
        "Escape restored trigger focus"
    );
    draw_between(&mut rig, (0.125, 0.875), (0.875, 0.875));
    assert_eq!(
        segments(&rig),
        3,
        "the first outside drag dismisses the palette"
    );
    assert!(rig.center_of("White ink").is_none());
}

#[test]
fn a_ready_chip_name_opens_the_editor_and_remove_only_removes() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let id = stage_ready_chip(&mut rig, &bus, png(320, 160));

    // exercise Escape separately from the pointer dismissal
    let dismiss = |rig: &mut Rig| {
        rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
        assert!(rig.center_of("Drawing surface").is_none());
    };
    rig.click_label(CHIP_NAME);
    assert!(rig.center_of("Drawing surface").is_some());
    dismiss(&mut rig);
    let chip = &rig.desk().feed().unwrap().composer.attach.chips()[0];
    assert_eq!(chip.id, id);
    let detail = chip.detail.clone();

    let (x, y, w, h) = rig.rect_of("Edit image Screenshot 1").unwrap();
    let size = rig.center_of(&detail).unwrap();
    for (x, y) in [
        (x + 1.0, y + h / 2.0),  // leading padding
        (x + 14.0, y + h / 2.0), // thumbnail
        (size.x, size.y),
        (x + w - 14.0, y + h / 2.0), // pencil
    ] {
        rig.click(x, y);
        assert!(rig.center_of("Drawing surface").is_some());
        dismiss(&mut rig);
    }

    let edit = (x + w / 2.0, y + h / 2.0);
    let remove = rig.center_of("Remove").unwrap();
    let remove = (remove.x, remove.y);
    for (down, up) in [(remove, edit), (edit, remove)] {
        queue_stroke(&mut rig, down, up);
        rig.pump();
        assert!(rig.center_of("Drawing surface").is_none());
        assert_eq!(rig.desk().feed().unwrap().composer.attach.chips()[0].id, id);
    }

    rig.enter(false);
    assert!(rig.center_of("Drawing surface").is_some());
    dismiss(&mut rig);

    let (x, y, w, h) = rig.rect_of("Remove").unwrap();
    rig.click(x + w - 1.0, y + h / 2.0);
    assert!(rig.center_of("Drawing surface").is_none());
    assert!(rig.desk().feed().unwrap().composer.attach.is_empty());
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn annotating_a_ready_chip_preserves_it_on_refusal_and_replaces_it_on_retry() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    rig.cmd('l', code::L);
    rig.type_text("Keep this draft");
    let chip = stage_chip(&mut rig, &bus, png(800, 1200), (800, 1200));
    rig.click_label("Edit image Screenshot 1");
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    draw_arrow(&mut rig);
    assert_eq!(segments(&rig), 3);
    let attach = &rig.desk().feed().unwrap().composer.attach;
    let before = attach.saved_revision();
    let ticket = attach.chips()[0].ticket();
    let reason = "The server declined the replacement.\nThe original image is still stored.\nWait for the session connection to recover.\nThen retry the annotation.";
    bus.refuse_upload(reason);
    rig.click_label("Apply");
    let started = std::time::Instant::now();
    while rig.center_of("Retry").is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "can retry the replacement"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let attach = &rig.desk().feed().unwrap().composer.attach;
    assert_eq!(attach.saved_revision(), before);
    assert_eq!(
        attach.saved()[0].attachment.as_ref().unwrap().reference,
        ORIGINAL
    );
    assert_eq!(segments(&rig), 3, "the annotation stays on screen");

    let status = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        let label = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|node| node.label().ends_with(reason))
            .expect("full upload error");
        (label.rect(), label.clip())
    };
    let (text, viewport) = status(&rig);
    assert!(
        text.y + text.h > viewport.y + viewport.h,
        "the reason overflows"
    );
    rig.send(Event::Scroll(
        Scroll::new((0.0, -500.0), ScrollUnit::Pixels)
            .with_position((viewport.x + viewport.w / 2.0, viewport.y + viewport.h / 2.0)),
    ));
    rig.pump();
    let (text, viewport) = status(&rig);
    assert!(
        text.y + text.h <= viewport.y + viewport.h + 1.0,
        "the last line is reachable"
    );
    for label in ["Cancel", "Retry"] {
        let (x, y, width, height) = rig.rect_of(label).expect(label);
        assert!(x >= 0.0 && x + width <= 640.0 && y >= 0.0 && y + height <= 420.0);
    }
    rig.click_label("Select");
    // back over the dimmed window's own stop, around to Retry
    rig.key(Key::Tab, Modifiers::SHIFT, code::TAB);
    rig.key(Key::Tab, Modifiers::SHIFT, code::TAB);
    rig.enter(false);
    rig.settle("the chip was replaced", |desk| {
        let attach = &desk.feed().unwrap().composer.attach;
        attach.saved_revision() > before
    });
    let attach = &rig.desk().feed().unwrap().composer.attach;
    assert_eq!(attach.saved_revision(), before + 1);
    let [now] = attach.chips() else {
        panic!("one chip after replacement")
    };
    assert_eq!(now.id, chip);
    assert_ne!(now.ticket(), ticket);
    assert_eq!(now.name, CHIP_NAME);
    assert!(now.icon);
    let saved = attach.saved().pop().unwrap().attachment.unwrap();
    assert_ne!(saved.reference, ORIGINAL);
    assert_eq!(saved.name, "Screenshot 1.png");
    assert_eq!(saved.mime, "image/png");
    assert_eq!(bus.uploads_entered(), 2);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "Keep this draft"
    );
}

#[test]
fn an_animated_png_cannot_be_replaced_with_one_frame() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 320, 160);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_animated(2, 0).unwrap();
    let mut writer = encoder.write_header().unwrap();
    let mut pixels = vec![255; 320 * 160];
    writer.write_image_data(&pixels).unwrap();
    pixels.fill(0);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    stage_ready_chip(&mut rig, &bus, bytes);

    rig.click_label("Edit image Screenshot 1");
    assert!(rig.images.wait_idle(std::time::Duration::from_secs(20)));
    rig.pump();
    assert!(rig.center_of("Animated images can’t be replaced").is_some());
    rig.click_label("Cancel");
    let saved = rig.desk().feed().unwrap().composer.attach.saved();
    let [saved] = saved.as_slice() else {
        panic!("one chip after cancel")
    };
    assert_eq!(saved.attachment.as_ref().unwrap().reference, ORIGINAL);
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn a_late_annotation_does_not_replace_the_attachment_a_send_locked() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let chip = annotate_ready_chip(&mut rig, &bus);
    bus.hold_uploads(true);
    rig.click_label("Apply");
    rig.settle("the replacement upload waits for acknowledgment", |_| {
        bus.uploads_entered() == 1
    });

    bus.hold(true);
    // Simulate the send already going out when an upload acknowledgment arrives.
    rig.desk().composer_outcome(&Outcome {
        submitted: Some(false),
        ..Outcome::default()
    });
    bus.await_entered(1);
    assert_eq!(rig.desk().feed().unwrap().composer.locked_chips(), &[chip]);
    bus.hold_uploads(false);
    rig.settle("the late replacement was discarded", |desk| {
        desk.feed().unwrap().composer.notice()
            == Some("This attachment changed while you were annotating it.")
    });
    let attach = &rig.desk().feed().unwrap().composer.attach;
    assert_eq!(attach.chips()[0].id, chip);
    assert_eq!(
        attach.saved()[0].attachment.as_ref().unwrap().reference,
        ORIGINAL
    );

    bus.hold(false);
    rig.settle("the original send was accepted", |desk| {
        !desk.feed().unwrap().composer.sending()
    });
    assert!(matches!(
        bus.sent().as_slice(),
        [Command::PlanQueue { expected_planning: false, attachments, .. }] if attachments.len() == 1 && attachments[0].reference == ORIGINAL
    ));
    assert!(rig.desk().feed().unwrap().composer.attach.is_empty());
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
        rig.key(Key::char('v'), Modifiers::NONE, code::V);
        pick_mark(&mut rig, 0.5, 0.5);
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
fn apply_keeps_a_selected_mark_when_a_later_delete_is_batched() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    draw_arrow(&mut rig);
    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    pick_mark(&mut rig, 0.5, 0.5);

    let at = rig.center_of("Attach drawing").unwrap();
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (at.x, at.y)).with_button(Button::Left),
        ));
    }
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    rig.settle("Attach processes its mark before the later key", |desk| {
        desk.feed()
            .is_some_and(|feed| !feed.composer.attach.is_empty())
    });
    assert_eq!(bus.uploads_entered(), 1);
}

#[test]
fn an_ineligible_canvas_apply_cannot_become_eligible_after_undo() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    draw_arrow(&mut rig);
    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    pick_mark(&mut rig, 0.5, 0.5);
    let at = rig.center_of("Attach drawing").unwrap();
    bus.hold_uploads(true);
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Backspace).with_code(code::BACKSPACE),
    ));
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (at.x, at.y)).with_button(Button::Left),
        ));
    }
    rig.cmd('z', code::Z);

    assert_eq!(segments(&rig), 3);
    assert!(rig.center_of("Preparing drawing…").is_none());
    assert!(rig.center_of("Uploading drawing…").is_none());
    assert_eq!(bus.uploads_entered(), 0);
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

#[test]
fn annotating_can_redo_until_a_new_arrow_is_drawn() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.script.resize(rig.window, (640.0, 420.0), 2.0);
    rig.pump();
    let original = annotate_ready_chip(&mut rig, &bus);
    let shifted_z = Key::Char {
        base: 'z',
        typed: 'Z',
    };
    let redo_keys = Modifiers::META | Modifiers::SHIFT;

    rig.cmd('z', code::Z);
    assert_eq!(segments(&rig), 0);
    rig.key(shifted_z, redo_keys, code::Z);
    assert_eq!(segments(&rig), 3);

    rig.cmd('z', code::Z);
    draw_arrow(&mut rig);
    rig.key(shifted_z, redo_keys, code::Z);
    assert_eq!(segments(&rig), 3, "the new arrow replaced the redo branch");

    rig.click_label("Cancel");
    assert!(rig.rect_of("Drawing surface").is_none());
    let composer = &rig.desk().feed().unwrap().composer;
    assert!(matches!(
        composer.attach.chips(),
        [chip] if chip.id == original
            && matches!(&chip.state, State::Ready(image) if image.reference == ORIGINAL)
    ));
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn selecting_ink_deletes_a_mark_and_undo_restores_its_order() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);

    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    draw_between(&mut rig, (0.125, 0.5), (0.875, 0.5));
    rig.click_label("Ink color");
    let blue_at = rig.center_of("Blue ink").unwrap();
    assert_eq!(
        rig.script
            .handler()
            .geometry()
            .hit(blue_at)
            .map(|node| node.label()),
        Some("Blue ink"),
    );
    rig.click_label("Blue ink");
    assert!(rig.center_of("Blue ink").is_none());
    rig.key(Key::char('r'), Modifiers::NONE, code::R);
    draw_between(&mut rig, (0.25, 0.25), (0.75, 0.75));
    rig.click_label("Ink color");
    rig.click_label("Green ink");
    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    draw_between(&mut rig, (0.125, 0.875), (0.875, 0.875));
    let ink = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(instance, _)| instance.flags() & SEGMENT != 0)
            .map(|(instance, _)| instance.fill_paint())
            .collect::<Vec<_>>()
    };
    let red = Paint::Literal(Rgba::new(239, 68, 68, 255));
    let blue = Paint::Literal(Rgba::new(59, 130, 246, 255));
    let green = Paint::Literal(Rgba::new(34, 197, 94, 255));
    let original = [red, blue, blue, blue, blue, green];
    assert_eq!(ink(&rig), original);

    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    pick_mark(&mut rig, 0.5, 0.5);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    let remaining = [blue, blue, blue, blue, green];
    assert_eq!(
        ink(&rig),
        remaining,
        "the hollow rectangle misses the click"
    );
    rig.cmd('z', code::Z);
    assert_eq!(
        ink(&rig),
        original,
        "Undo restores the original stacking order"
    );
    rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    assert_eq!(ink(&rig), remaining);

    pick_mark(&mut rig, 0.25, 0.25);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.rect_of("Drawing surface").is_some());
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    assert_eq!(ink(&rig), remaining, "Escape cleared the selected mark");
    pick_mark(&mut rig, 0.25, 0.25);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    pick_mark(&mut rig, 0.5, 0.875);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    assert_eq!(segments(&rig), 0);
    rig.cmd('z', code::Z);
    assert_eq!(ink(&rig), [green], "Undo is available with no marks");
}

#[test]
fn keyboard_history_precedes_a_stroke_in_the_same_frame() {
    for (shift, expected) in [(false, 1), (true, 4)] {
        let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
        rig.cmd('l', code::L);
        rig.type_text("/draw");
        rig.enter(false);
        draw_arrow(&mut rig);
        if shift {
            rig.cmd('z', code::Z);
        }
        rig.key(Key::char('l'), Modifiers::NONE, code::L);

        let mods = if shift {
            Modifiers::META | Modifiers::SHIFT
        } else {
            Modifiers::META
        };
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('z'))
                .with_code(code::Z)
                .with_modifiers(mods),
        ));
        draw_between(&mut rig, (0.125, 0.25), (0.875, 0.25));
        assert_eq!(segments(&rig), expected, "history applies before the line");
    }
}

#[test]
fn cached_marks_follow_backing_scale_undo_and_close() {
    use ev_draw::render::Drawn;
    use std::time::{Duration, Instant};

    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    let size = (1100.0, 760.0);
    rig.script.resize(rig.window, size, 1.0);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.key(Key::char('e'), Modifiers::NONE, code::E);
    let (x, y, w, h) = rig.rect_of("Drawing surface").expect("presented sheet");
    for _ in 0..192 {
        queue_stroke(
            &mut rig,
            (x + w * 0.02, y + h * 0.05),
            (x + w * 0.98, y + h * 0.93),
        );
    }
    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    rig.click_label("Ink color");
    rig.click_label("Blue ink");
    rig.click_label("Stroke width");
    rig.click_label("Thick");
    draw_between(&mut rig, (0.125, 0.5), (0.875, 0.5));

    let cached = |rig: &mut Rig| {
        let started = Instant::now();
        loop {
            rig.pump();
            let driver = rig.script.handler();
            if driver.stats().render.images == 1 {
                let draws = driver.presenter().0.resolved_all();
                let key = draws.iter().find_map(|draw| match draw {
                    Drawn::Image(_, _, key) => Some(*key),
                    Drawn::Instance(..) => None,
                });
                assert_eq!(segments(rig), 0, "the image replaces the settled vectors");
                return key.expect("a resolved cache image");
            }
            assert!(started.elapsed() < Duration::from_secs(20), "cache wake");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let center = |rig: &Rig, key, rows_below: u32| -> [u8; 4] {
        let image = rig.images.resolve(key).expect("cached pixels");
        let (w, h) = image.size();
        let at = (((h / 2 + rows_below) * w + w / 2) * 4) as usize;
        image.pixels().unwrap().data()[at..at + 4]
            .try_into()
            .unwrap()
    };
    let first = cached(&mut rig);
    assert_eq!(center(&rig, first, 0), [59, 130, 246, 255]);
    assert_eq!(center(&rig, first, 3), [59, 130, 246, 255]);

    rig.script.resize(rig.window, size, 3.0);
    rig.pump();
    assert_eq!(rig.script.handler().stats().render.images, 0);
    assert!(rig.images.size(first).is_none());
    let vectors = segments(&rig);
    assert!(vectors > 192);
    rig.cmd('z', code::Z);
    assert_eq!(segments(&rig), vectors - 1);

    rig.script.resize(rig.window, size, 1.0);
    let next = cached(&mut rig);
    assert_ne!(next, first);
    assert_eq!(center(&rig, next, 0), [0, 0, 0, 0]);
    rig.click_label("Cancel");
    assert!(rig.images.size(next).is_none());
    assert_eq!(rig.script.handler().stats().render.images, 0);
}

#[test]
fn canvas_shapes_use_the_same_geometry_in_preview_and_png() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.script.resize(rig.window, (640.0, 420.0), 2.0);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);

    rig.click_label("Rectangle");
    assert!(rig.center_of("Drag between opposite corners").is_some());
    rig.key(Key::char('a'), Modifiers::NONE, code::A);
    rig.cmd('l', code::L);
    assert!(rig.center_of("Drag to draw an arrow").is_some());

    // the tool release and the next stroke can arrive before one build.
    let rectangle = rig.center_of("Rectangle").expect("rectangle tool");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (rectangle.x, rectangle.y)).with_button(Button::Left),
        ));
    }
    draw_between(&mut rig, (0.75, 0.875), (0.25, 0.5));
    assert_eq!(segments(&rig), 4);

    rig.key(Key::char('r'), Modifiers::NONE, code::R);
    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    draw_between(&mut rig, (0.125, 0.25), (0.875, 0.25));
    assert_eq!(segments(&rig), 5);

    rig.key(Key::char('e'), Modifiers::NONE, code::E);
    draw_between(&mut rig, (0.9375, 0.375), (0.75, 0.375));
    assert_eq!(segments(&rig), 5, "a flat ellipse is rejected");
    draw_between(&mut rig, (0.9375, 0.4375), (0.75, 0.3125));
    assert!((21..=97).contains(&segments(&rig)));

    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    rig.click_label("Ink color");
    rig.click_label("Blue ink");
    rig.click_label("Stroke width");
    // the brush release and the next stroke can arrive before one build.
    let at = rig.center_of("Thick").expect("stroke width option");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (at.x, at.y)).with_button(Button::Left),
        ));
    }
    draw_between(&mut rig, (0.125, 0.9375), (0.875, 0.9375));
    rig.cmd('z', code::Z);
    rig.click_label("Ink color");
    rig.click_label("Green ink");
    rig.click_label("Stroke width");
    rig.click_label("Thin");
    rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    let blue = Paint::Literal(Rgba::new(59, 130, 246, 255));
    assert!(
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .any(|(instance, _)| {
                instance.flags() & SEGMENT != 0 && instance.fill_paint() == blue
            })
    );

    rig.click_label("Attach drawing");
    rig.settle("the source accepted the drawing", |desk| {
        desk.feed()
            .is_some_and(|feed| !feed.composer.attach.is_empty())
    });
    let pixels = drawing_pixels(&bus);
    let pixel = |x: usize, y: usize| &pixels[(y * 1024 + x) * 4..][..4];
    assert_eq!(pixel(512, 160), &[239, 68, 68, 255]);
    assert_eq!(pixel(512, 163), &[255; 4]);
    assert_eq!(pixel(512, 320), &[239, 68, 68, 255]);
    assert_eq!(pixel(256, 440), &[239, 68, 68, 255]);
    assert_eq!(pixel(512, 440), &[255; 4]);
    assert_eq!(pixel(864, 200), &[239, 68, 68, 255]);
    assert_eq!(pixel(960, 240), &[239, 68, 68, 255]);
    assert_eq!(pixel(864, 240), &[255; 4]);
    assert_eq!(pixel(768, 200), &[255; 4]);
    assert_eq!(pixel(512, 600), &[59, 130, 246, 255]);
    assert_eq!(pixel(512, 603), &[59, 130, 246, 255]);
    assert_eq!(pixel(512, 606), &[255; 4]);
}

#[test]
#[allow(clippy::too_many_lines)] // one undo history covers moving and editing the same label
fn a_multiline_label_can_move_and_edit_as_separate_undo_steps() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(900.0, 640.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);

    let ink = Paint::Literal(Rgba::new(239, 68, 68, 255));
    let glyphs = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(instance, _)| instance.glyph != 0 && instance.fill_paint() == ink)
            .map(|(instance, slot)| {
                let rect = instance.rect();
                (rect.x + slot.offset[0], rect.y + slot.offset[1])
            })
            .collect::<Vec<_>>()
    };
    let wait_for_ink = |rig: &mut Rig, expected: usize| {
        use std::time::{Duration, Instant};

        let started = Instant::now();
        loop {
            rig.pump();
            let ink = glyphs(rig);
            if ink.len() == expected {
                return ink;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "canvas ink never appeared"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    rig.key(Key::char('l'), Modifiers::NONE, code::L);
    draw_between(&mut rig, (0.2, 0.8), (0.8, 0.8));
    rig.key(Key::char('t'), Modifiers::NONE, code::T);
    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let at = (x + w * 0.25, y + h * 0.25);
    queue_stroke(&mut rig, at, at);
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('e')).with_text("e\u{301}"),
    ));
    rig.send(Event::Text(
        TextEvent::Compose {
            text: "候".into(),
            selection: (1, 1),
            replacement: None,
        },
        Time::default(),
    ));
    rig.send(Event::Text(TextEvent::Commit("\n".into()), Time::default()));
    rig.script.host_mut().clipboard = Some("界".into());
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('v'))
            .with_code(code::V)
            .with_modifiers(Modifiers::META),
    ));
    // a range counts in the text the input method was last shown, and it
    // holds whole characters: the accented letter is two units.
    rig.pump();
    let ended_before = rig.script.window(rig.window).unwrap().composition_ends();
    rig.send(Event::Text(
        TextEvent::CommitReplacing {
            text: "界".repeat(200),
            range: (0, 2),
        },
        Time::default(),
    ));
    rig.pump();
    assert!(rig.center_of("Label text exceeds 512 bytes").is_some());
    assert_eq!(
        rig.script.window(rig.window).unwrap().composition_ends(),
        ended_before + 1,
        "a rejected replacement ends the native mark before publication"
    );
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("e\u{301}\n界"),
        "placement, typing, IME and paste can arrive in one batch"
    );
    rig.type_text(&"界".repeat(200));
    assert!(rig.center_of("Label text exceeds 512 bytes").is_some());
    rig.enter(false);
    let original = wait_for_ink(&mut rig, 2);
    assert!(original[0].1 < original[1].1, "explicit line break");

    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    draw_between(&mut rig, (0.256, 0.26), (0.257, 0.261));
    assert_eq!(glyphs(&rig), original, "click drift cannot move a label");
    draw_between(&mut rig, (0.256, 0.26), (0.54, 0.55));
    let moved = glyphs(&rig);
    assert_eq!(moved.len(), 2);
    assert!(moved[0].0 > original[0].0 && moved[0].1 > original[0].1);
    assert_eq!(segments(&rig), 1, "the neighboring stroke remains");

    rig.key(Key::char('t'), Modifiers::NONE, code::T);
    pick_mark(&mut rig, 0.54, 0.55);
    rig.enter(false);
    assert_eq!(
        glyphs(&rig),
        moved,
        "an unchanged reopen preserves geometry"
    );

    pick_mark(&mut rig, 0.54, 0.55);
    rig.cmd('a', code::A);
    rig.type_text("X");
    rig.enter(false);
    let edited = wait_for_ink(&mut rig, 1);

    rig.cmd('z', code::Z);
    assert_eq!(glyphs(&rig), moved, "undo edit");
    rig.cmd('z', code::Z);
    assert_eq!(glyphs(&rig), original, "undo move");
    for _ in 0..2 {
        rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    }
    assert_eq!(glyphs(&rig), edited, "redo move and edit");

    rig.click_label("Attach drawing");
    rig.settle("the source accepted the drawing", |desk| {
        desk.feed()
            .is_some_and(|feed| !feed.composer.attach.is_empty())
    });
    let pixels = drawing_pixels(&bus);
    let pixel = |x: usize, y: usize| &pixels[(y * 1024 + x) * 4..][..4];
    assert_eq!(pixel(257, 169), &[255; 4], "old label position stays blank");
    assert_eq!(pixel(555, 356), &[239, 68, 68, 255], "moved label");
    assert_eq!(pixel(512, 512), &[239, 68, 68, 255], "original stroke");
}

#[test]
fn a_label_stays_reachable_at_the_bottom_corner() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.click_label("Text");
    assert!(rig.center_of("Text size").is_some());
    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let at = (x + w * 0.998, y + h * 0.998);
    queue_stroke(&mut rig, at, at);
    rig.send(Event::Text(
        TextEvent::Commit("Edge".into()),
        Time::default(),
    ));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_modifiers(Modifiers::META),
    ));
    rig.pump();
    assert!(
        rig.center_of("Label").is_none(),
        "queued Cmd+Enter places it"
    );
    pick_mark(&mut rig, 0.994, 0.987);
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("Edge"));

    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Label").is_none());
    assert!(rig.center_of("Drawing surface").is_some());

    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let at = (x + w * 0.5, y + h * 0.5);
    queue_stroke(&mut rig, at, at);
    rig.send(Event::Text(
        TextEvent::Compose {
            text: "候".into(),
            selection: (1, 1),
            replacement: None,
        },
        Time::default(),
    ));
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    pick_mark(&mut rig, 0.1, 0.1);
    assert!(
        rig.center_of("Label").is_none(),
        "a composition forwarded before Tab cannot keep the label open"
    );
}

/// Holds preview preparation for the first source-size raster of this glyph.
/// Apply has a separate export worker, which can still rasterize the same key.
struct HeldLabelRaster {
    ui: ThreadId,
    entered: mpsc::Sender<GlyphKey>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Shaper for HeldLabelRaster {
    fn font(&self, family: &str, weight: u16, italic: bool) -> FontId {
        FixedShaper.font(family, weight, italic)
    }

    fn register(&self, bytes: &'static [u8]) -> Result<(), FontError> {
        FixedShaper.register(bytes)
    }

    fn metrics(&self, font: FontId) -> FontMetrics {
        FixedShaper.metrics(font)
    }

    fn shape(&self, text: &str, runs: &[StyleRun], out: &mut Vec<ShapedGlyph>) {
        FixedShaper.shape(text, runs, out);
    }

    fn rasterize(&self, key: GlyphKey, out: &mut Bitmap) {
        // Medium canvas text uses 32 source pixels. The editor uses a
        // different device-size key, and runs on the scripted UI thread.
        if key.glyph == u32::from('界') && key.size_q == 32 * 4 && thread::current().id() != self.ui
        {
            let release = self.release.lock().unwrap().take();
            if let Some(release) = release {
                self.entered.send(key).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(20));
            }
        }
        FixedShaper.rasterize(key, out);
    }
}

#[test]
fn apply_exports_a_cold_label_before_its_preview_and_ignores_its_late_reply() {
    let (entered, preview_started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let shaper = Arc::new(HeldLabelRaster {
        ui: thread::current().id(),
        entered,
        release: Mutex::new(Some(held)),
    });
    let (mut rig, bus) =
        Rig::with_bus_and_shaper(&journal_titled("Canvas", &[("hi", "hello")]), shaper);
    // On unwind, release the worker before the rig drops its runtime.
    let release = release;
    let open = |rig: &mut Rig| {
        rig.cmd('l', code::L);
        rig.type_text("/draw");
        rig.enter(false);
    };
    open(&mut rig);
    rig.click_label("Text");
    pick_mark(&mut rig, 0.25, 0.25);
    rig.type_text("界");
    rig.enter(false);
    let cold_key = preview_started
        .recv_timeout(Duration::from_secs(20))
        .expect("the cold preview entered the worker");
    assert!(rig.atlas.glyph_if_ready(cold_key).is_none());

    let red = [239, 68, 68, 255];
    let label_ink = Paint::Literal(Rgba::new(red[0], red[1], red[2], red[3]));
    let has_label_ink = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .any(|(instance, _)| instance.glyph != 0 && instance.fill_paint() == label_ink)
    };
    assert!(!has_label_ink(&rig), "the committed label has not painted");

    rig.click_label("Attach drawing");
    rig.settle("Apply uploads and closes while preview is held", |desk| {
        desk.feed()
            .is_some_and(|feed| matches!(feed.composer.attach.chips(), [chip] if matches!(chip.state, State::Ready(_))))
    });
    assert!(rig.center_of("Drawing surface").is_none());
    assert!(
        drawing_pixels(&bus).as_chunks::<4>().0.contains(&red),
        "the PNG contains the label ink despite the held preview"
    );

    open(&mut rig);
    draw_between(&mut rig, (0.5, 0.5), (0.75, 0.75));
    let strokes = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(instance, _)| instance.flags() & SEGMENT != 0)
            .collect::<Vec<_>>()
    };
    let before = strokes(&rig);
    assert_eq!(before.len(), 3, "a different drawing is open");

    // Witness the real worker reply. Preserve unrelated mail and
    // deliver it all through the regular UI path. The arrow-only canvas
    // cannot have produced its own glyph reply.
    let inbox = Arc::clone(rig.desk().inbox());
    release.send(()).unwrap();
    let started = Instant::now();
    let mut queued = Vec::new();
    loop {
        if let Some(mail) = inbox.pop() {
            let old_reply = matches!(&mail, Mail::Canvas(..));
            queued.push(mail);
            if old_reply {
                break;
            }
        } else {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the old preview replied"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
    let quiet = ev_host::Waker::new(Arc::default(), Arc::new(|| {}));
    for mail in queued {
        inbox.push(mail, &quiet);
    }
    rig.nudge();
    assert!(!inbox.waiting(), "the old reply was consumed");
    assert!(
        rig.atlas.glyph_if_ready(cold_key).is_none(),
        "the closed canvas retired the job before it could install the glyph"
    );
    assert!(rig.center_of("Drawing surface").is_some());
    assert_eq!(strokes(&rig), before);
    assert!(
        !has_label_ink(&rig),
        "the old label cannot appear in this canvas"
    );
    assert_eq!(
        bus.uploads().len(),
        1,
        "the old glyph reply cannot complete Apply"
    );
}

fn drawing_pixels(bus: &Bus) -> Vec<u8> {
    let (_, image) = bus.last_upload().expect("the drawing PNG");
    let mut png = png::Decoder::new(std::io::Cursor::new(&*image.bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; png.output_buffer_size().unwrap()];
    let frame = png.next_frame(&mut pixels).unwrap();
    assert_eq!((frame.width, frame.height), (1024, 640));
    pixels
}

#[test]
fn freehand_keeps_the_bend_on_preview_export_and_redo() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.resize(640.0, 420.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.click_label("Freehand");

    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let point = |u, v| (x + w * u, y + h * v);
    for (kind, at) in [
        (PointerKind::Down, point(0.25, 0.25)),
        (PointerKind::Moved, point(0.25, 0.75)),
        (PointerKind::Moved, point(0.5, 0.75)),
    ] {
        rig.send(Event::Pointer(
            Pointer::new(kind, at).with_button(Button::Left),
        ));
    }
    rig.pump();
    assert_eq!(
        segments(&rig),
        2,
        "two edges are already visible while dragging"
    );

    let outside = point(1.125, 0.9375);
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, outside).with_button(Button::Left),
    ));
    rig.pump();
    assert_eq!(segments(&rig), 3, "release outside ends at the sheet edge");

    rig.cmd('z', code::Z);
    assert_eq!(segments(&rig), 0, "one undo removes the entire stroke");
    rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    assert_eq!(segments(&rig), 3);

    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    pick_mark(&mut rig, 0.375, 0.75);
    rig.key(Key::Backspace, Modifiers::NONE, code::BACKSPACE);
    assert_eq!(segments(&rig), 0);
    rig.cmd('z', code::Z);
    rig.click_label("Attach drawing");
    rig.settle("the stroke uploads", |desk| {
        desk.feed()
            .is_some_and(|feed| !feed.composer.attach.is_empty())
    });
    let pixels = drawing_pixels(&bus);
    let pixel = |x: usize, y: usize| &pixels[(y * 1024 + x) * 4..][..4];
    let red = &[239, 68, 68, 255];
    assert_eq!(pixel(256, 320), red);
    assert_eq!(pixel(896, 552), red);
    assert_eq!(pixel(1023, 576), red);
    assert_eq!(
        pixel(1023, 600),
        &[255; 4],
        "exit is clipped, not bent along the edge"
    );
    assert_eq!(
        pixel(512, 320),
        &[255; 4],
        "the bend is not a diagonal chord"
    );
}

#[test]
fn freehand_cancels_a_live_stroke_on_capture_loss() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.key(Key::char('p'), Modifiers::NONE, code::P);

    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let start = (x + w * 0.25, y + h * 0.25);
    let end = (x + w * 0.75, y + h * 0.75);
    for lost in [
        Event::Focus(false),
        Event::Pointer(Pointer::new(PointerKind::Left, end)),
        Event::Pointer(Pointer::new(PointerKind::Moved, end)),
    ] {
        for (kind, at) in [(PointerKind::Down, start), (PointerKind::Moved, end)] {
            rig.send(Event::Pointer(
                Pointer::new(kind, at).with_button(Button::Left),
            ));
        }
        rig.pump();
        assert_eq!(segments(&rig), 1);
        rig.send(lost);
        rig.pump();
        assert_eq!(segments(&rig), 0);
        rig.send(Event::Pointer(
            Pointer::new(PointerKind::Up, end).with_button(Button::Left),
        ));
        rig.send(Event::Focus(true));
        rig.pump();
        assert_eq!(
            segments(&rig),
            0,
            "late release did not commit a canceled mark"
        );
    }
    draw_arrow(&mut rig);
    assert_eq!(segments(&rig), 1, "the next stroke still works");
}

#[test]
fn long_freehand_uses_the_settled_layer_when_its_backing_fits() {
    use std::time::{Duration, Instant};

    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    let size = (1100.0, 760.0);
    rig.script.resize(rig.window, size, 3.0);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.key(Key::char('p'), Modifiers::NONE, code::P);
    let (x, y, width, height) = rig.rect_of("Drawing surface").unwrap();
    let point = |index: u16| {
        let u = 0.2 + 0.6 * f32::from(index) / 600.0;
        let v = if index.is_multiple_of(2) { 0.4 } else { 0.6 };
        (x + width * u, y + height * v)
    };
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Down, point(0)).with_button(Button::Left),
    ));
    for i in 1..600 {
        rig.send(Event::Pointer(
            Pointer::new(PointerKind::Moved, point(i)).with_button(Button::Left),
        ));
    }
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, point(600)).with_button(Button::Left),
    ));
    rig.pump();
    assert_eq!(segments(&rig), 600, "large backing uses bounded vectors");

    rig.script.resize(rig.window, size, 1.0);
    let started = Instant::now();
    while rig.script.handler().stats().render.images == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "settled stroke arrived"
        );
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(segments(&rig), 0, "the warmed raster replaces the vectors");

    rig.script.resize(rig.window, size, 3.0);
    rig.pump();
    assert_eq!(
        segments(&rig),
        600,
        "resize restores the same vector geometry"
    );
    rig.cmd('z', code::Z);
    assert_eq!(segments(&rig), 0);
}

/// The red glyphs of placed labels (drawn from source-size bitmaps,
/// `placed`) or of the label editor's text, as window points.
fn red_glyphs(rig: &Rig, placed: bool) -> Vec<(f32, f32)> {
    glyphs_in(rig, RED, placed)
}

const RED: [u8; 4] = [239, 68, 68, 255];
const BLUE: [u8; 4] = [59, 130, 246, 255];

/// Like [`red_glyphs`], in the ink `rgba`.
fn glyphs_in(rig: &Rig, [r, g, b, a]: [u8; 4], placed: bool) -> Vec<(f32, f32)> {
    let ink = Paint::Literal(Rgba::new(r, g, b, a));
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(instance, _)| {
            instance.glyph != 0
                && instance.fill_paint() == ink
                && (instance.flags() & GLYPH_IMAGE != 0) == placed
        })
        .map(|(instance, slot)| {
            let rect = instance.rect();
            (rect.x + slot.offset[0], rect.y + slot.offset[1])
        })
        .collect()
}

fn label_ink(rig: &Rig) -> Vec<(f32, f32)> {
    red_glyphs(rig, true)
}

/// Pumps until `count` placed label glyphs show.
fn wait_for_label_ink(rig: &mut Rig, count: usize) -> Vec<(f32, f32)> {
    let started = Instant::now();
    loop {
        rig.pump();
        let ink = label_ink(rig);
        if ink.len() == count {
            return ink;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "expected {count} label glyphs, saw {}",
            ink.len()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// A blank canvas with the Text tool: where a click at `(u, v)` of the
/// sheet lands, after the click opened its editor.
fn open_label_at(rig: &mut Rig, across: f32, down: f32) -> (f32, f32) {
    rig.resize(900.0, 640.0);
    rig.cmd('l', code::L);
    rig.type_text("/draw");
    rig.enter(false);
    rig.key(Key::char('t'), Modifiers::NONE, code::T);
    let (left, top, width, height) = rig.rect_of("Drawing surface").unwrap();
    let at = (left + width * across, top + height * down);
    rig.click(at.0, at.1);
    at
}

#[test]
fn the_text_tool_edits_a_label_in_place_and_enter_places_it_there() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    let at = open_label_at(&mut rig, 0.25, 0.3);
    let (fx, fy, _, _) = rig.rect_of("Label").expect("an editor on the sheet");
    // the field's text starts at the click: its edge is the padding and
    // the hairline before it
    assert!((fx + 4.0 - at.0).abs() <= 1.0, "editor x {fx} for {at:?}");
    assert!((fy + 4.0 - at.1).abs() <= 1.0, "editor y {fy} for {at:?}");
    for gone in ["Discard label", "Done", "⌘↵ Done · Esc Discard"] {
        assert!(rig.center_of(gone).is_none(), "{gone} is gone");
    }
    rig.type_text("Hi");
    rig.pump();
    assert!(label_ink(&rig).is_empty(), "typing places nothing yet");
    let typed = red_glyphs(&rig, false);
    assert_eq!(typed.len(), 2, "the text shows in the label's ink");
    rig.enter(false);
    assert!(rig.center_of("Label").is_none(), "Enter closed the editor");
    assert!(red_glyphs(&rig, false).is_empty(), "nor its text");
    let placed = wait_for_label_ink(&mut rig, 2);
    for (editor, label) in typed.iter().zip(&placed) {
        // the same glyphs, rastered at another size: a pixel or two apart
        assert!(
            (editor.0 - label.0).abs() <= 3.0 && (editor.1 - label.1).abs() <= 3.0,
            "typed at {editor:?}, placed at {label:?}"
        );
    }
    for &(x, y) in &placed {
        assert!(
            x >= at.0 - 1.0 && x < at.0 + 80.0,
            "glyph x {x} near {at:?}"
        );
        assert!(
            y >= at.1 - 1.0 && y < at.1 + 40.0,
            "glyph y {y} near {at:?}"
        );
    }

    rig.cmd('z', code::Z);
    assert!(label_ink(&rig).is_empty(), "undo removes the label");
    rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    assert_eq!(wait_for_label_ink(&mut rig, 2), placed, "redo puts it back");

    // a click on the label reopens it in place, with its text
    rig.click(placed[0].0 + 2.0, placed[0].1 + 4.0);
    let (rx, ry, _, _) = rig.rect_of("Label").expect("the label reopened");
    assert!((rx - fx).abs() <= 1.0 && (ry - fy).abs() <= 1.0);
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("Hi"));
    assert!(label_ink(&rig).is_empty(), "the editor stands in for it");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(wait_for_label_ink(&mut rig, 2), placed, "Escape kept it");
}

#[test]
fn escape_or_an_empty_label_places_nothing_and_a_click_elsewhere_places_it() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    open_label_at(&mut rig, 0.25, 0.3);
    rig.type_text("Gone");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Label").is_none(), "Escape discards");
    assert!(
        rig.center_of("Drawing surface").is_some(),
        "and keeps the canvas"
    );
    rig.pump();
    assert!(label_ink(&rig).is_empty(), "no label was placed");

    pick_mark(&mut rig, 0.5, 0.5);
    assert!(rig.center_of("Label").is_some());
    rig.enter(false);
    assert!(rig.center_of("Label").is_none(), "an empty label closes");
    rig.pump();
    assert!(label_ink(&rig).is_empty(), "and leaves no mark");

    pick_mark(&mut rig, 0.25, 0.3);
    rig.type_text("Kept");
    pick_mark(&mut rig, 0.7, 0.7);
    assert!(
        rig.center_of("Label").is_none(),
        "a click elsewhere places it"
    );
    wait_for_label_ink(&mut rig, 4);

    pick_mark(&mut rig, 0.6, 0.2);
    rig.type_text("Two");
    rig.click_label("Arrow");
    assert!(rig.center_of("Label").is_none(), "another tool places it");
    wait_for_label_ink(&mut rig, 7);
    rig.cmd('z', code::Z);
    assert_eq!(
        wait_for_label_ink(&mut rig, 4).len(),
        4,
        "the empty label left no undo step of its own"
    );
}

#[test]
fn a_click_on_the_dim_around_the_canvas_is_escape() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    open_label_at(&mut rig, 0.25, 0.3);
    rig.type_text("Gone");
    rig.click(4.0, 4.0);
    assert!(
        rig.center_of("Label").is_none(),
        "the dim discards the label"
    );
    assert!(rig.center_of("Drawing surface").is_some(), "like Escape");
    rig.pump();
    assert!(label_ink(&rig).is_empty(), "no label was placed");

    rig.key(Key::char('a'), Modifiers::NONE, code::A);
    draw_arrow(&mut rig);
    assert_eq!(segments(&rig), 3);
    // a press on the panel released on the dim is no click, nor the reverse
    let (px, py, _, _) = rig.rect_of("Drawing panel").expect("the panel");
    rig.drag_text(Point::new(px + 4.0, py + 4.0), Point::new(4.0, 4.0));
    rig.drag_text(Point::new(4.0, 4.0), Point::new(px + 4.0, py + 4.0));
    assert!(
        rig.center_of("Drawing surface").is_some(),
        "a drag dismisses nothing"
    );

    rig.key(Key::char('v'), Modifiers::NONE, code::V);
    pick_mark(&mut rig, 0.5, 0.5);
    rig.click(4.0, 4.0);
    assert!(
        rig.center_of("Drawing surface").is_some(),
        "the first click clears the selection, as Escape does"
    );
    rig.click(4.0, 4.0);
    assert!(
        rig.center_of("Drawing surface").is_none(),
        "the next closes it"
    );
    assert!(
        rig.desk()
            .feed()
            .is_some_and(|feed| feed.composer.attach.is_empty()),
        "nothing was attached"
    );
}

#[test]
fn a_new_ink_alone_restyles_a_reopened_label_with_one_undo_step() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("Canvas", &[("hi", "hello")]));
    let at = open_label_at(&mut rig, 0.25, 0.3);
    rig.type_text("Hi");
    rig.enter(false);
    let placed = wait_for_label_ink(&mut rig, 2);

    rig.click(at.0 + 2.0, at.1 + 4.0);
    assert!(rig.center_of("Label").is_some(), "the label reopened");
    rig.click_label("Ink color");
    rig.click_label("Blue ink");
    rig.pump();
    assert!(rig.center_of("Label").is_some(), "a new ink keeps it open");
    assert_eq!(
        glyphs_in(&rig, BLUE, false).len(),
        2,
        "the editor previews it"
    );
    rig.enter(false);
    assert!(rig.center_of("Label").is_none());
    let started = Instant::now();
    while glyphs_in(&rig, BLUE, true).len() != 2 {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the label turned blue"
        );
        rig.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert!(label_ink(&rig).is_empty(), "no red copy stays");
    assert_eq!(glyphs_in(&rig, BLUE, true), placed, "same text, same place");

    rig.cmd('z', code::Z);
    assert_eq!(
        wait_for_label_ink(&mut rig, 2),
        placed,
        "undo brings red back"
    );
    assert!(glyphs_in(&rig, BLUE, true).is_empty(), "no blue copy stays");
    rig.key(Key::char('Z'), Modifiers::META | Modifiers::SHIFT, code::Z);
    rig.pump();
    assert!(label_ink(&rig).is_empty(), "redo is blue again");

    rig.click_label("Attach drawing");
    rig.settle("the drawing was attached", |desk| {
        desk.feed()
            .is_some_and(|feed| !feed.composer.attach.is_empty())
    });
    let pixels = drawing_pixels(&bus);
    assert!(
        pixels.as_chunks::<4>().0.contains(&BLUE),
        "the PNG has the blue label"
    );
    assert!(!pixels.as_chunks::<4>().0.contains(&RED), "and no red one");
}

/// Types `ab` and holds `候` as marked text in the open label editor.
fn hold_preedit(rig: &mut Rig) {
    rig.type_text("ab");
    rig.send(Event::Text(
        TextEvent::Compose {
            text: "候".into(),
            selection: (1, 1),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
}

fn commit_preedit(rig: &mut Rig) {
    rig.send(Event::Text(TextEvent::Commit("候".into()), Time::default()));
}

#[test]
fn a_click_elsewhere_while_composing_waits_for_the_input_method() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    open_label_at(&mut rig, 0.25, 0.3);
    hold_preedit(&mut rig);
    pick_mark(&mut rig, 0.7, 0.7);
    assert!(rig.center_of("Label").is_some(), "the editor waits");
    assert!(
        label_ink(&rig).is_empty(),
        "nothing placed from marked text"
    );
    commit_preedit(&mut rig);
    rig.pump();
    assert!(rig.center_of("Label").is_none(), "the commit places it");
    wait_for_label_ink(&mut rig, 3);

    // a cancel places what was committed before it
    pick_mark(&mut rig, 0.25, 0.6);
    hold_preedit(&mut rig);
    pick_mark(&mut rig, 0.7, 0.2);
    assert!(rig.center_of("Label").is_some());
    rig.send(Event::Text(
        TextEvent::Compose {
            text: String::new(),
            selection: (0, 0),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
    assert!(rig.center_of("Label").is_none(), "the cancel places it");
    wait_for_label_ink(&mut rig, 5);
}

#[test]
fn a_click_and_the_commit_in_one_batch_place_the_whole_label() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    open_label_at(&mut rig, 0.25, 0.3);
    hold_preedit(&mut rig);
    let (x, y, w, h) = rig.rect_of("Drawing surface").unwrap();
    let elsewhere = (x + w * 0.7, y + h * 0.7);
    queue_stroke(&mut rig, elsewhere, elsewhere);
    commit_preedit(&mut rig);
    rig.pump();
    assert!(rig.center_of("Label").is_none());
    wait_for_label_ink(&mut rig, 3);
}

#[test]
fn another_tool_while_composing_waits_for_the_input_method() {
    let mut rig = Rig::with_journal(&journal_titled("Canvas", &[("hi", "hello")]));
    let at = open_label_at(&mut rig, 0.25, 0.3);
    rig.type_text("Hi");
    rig.enter(false);
    wait_for_label_ink(&mut rig, 2);

    // reopen it, hold more text, then pick another tool
    rig.click(at.0 + 2.0, at.1 + 4.0);
    hold_preedit(&mut rig);
    rig.click_label("Arrow");
    assert!(rig.center_of("Label").is_some(), "the editor waits");
    assert!(
        label_ink(&rig).is_empty(),
        "the old label stays hidden, not replaced"
    );
    commit_preedit(&mut rig);
    rig.pump();
    assert!(rig.center_of("Label").is_none(), "the commit places it");
    wait_for_label_ink(&mut rig, 5);
    rig.cmd('z', code::Z);
    assert_eq!(wait_for_label_ink(&mut rig, 2).len(), 2, "one undo step");
}
