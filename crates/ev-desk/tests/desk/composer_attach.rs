//! Images above the composer's box, headless: a pasted or dropped image
//! becomes a chip that is prepared off the UI thread, uploaded with its
//! progress, and carried by the message. A chip that failed retries, a
//! chip that was removed ignores its late answer, a message does not go
//! while a chip is not ready, and a send that fails keeps the text and
//! the chips.

use crate::common;

use common::{Bus, Rig, png};
use ev_desk::chrome::attach::State;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};
use ev_live::{Command, SessionKey};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn calm_session() -> String {
    // a finished turn: nothing runs, nothing waits
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let mut events: Vec<serde_json::Value> = text
        .lines()
        .take(10)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    events[0]["session"]["incarnation"] = "fixture-life".into();
    events
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn paste(rig: &mut Rig, bytes: Vec<u8>) {
    rig.script.host_mut().clipboard_image = Some(bytes);
    rig.cmd('l', code::L);
    rig.cmd('v', code::V);
}

fn chips(rig: &mut Rig) -> Vec<(String, State)> {
    let feed = rig.desk().feed().expect("feed");
    let chips = feed.composer.attach.chips();
    chips
        .iter()
        .map(|c| (c.name.clone(), c.state.clone()))
        .collect()
}

fn details(rig: &mut Rig) -> Vec<String> {
    let feed = rig.desk().feed().expect("feed");
    let chips = feed.composer.attach.chips();
    chips.iter().map(|c| c.detail.clone()).collect()
}

fn settle_chips(rig: &mut Rig, what: &str, done: impl Fn(&[(String, State)]) -> bool) {
    rig.settle(what, |desk| {
        desk.feed().is_some_and(|f| {
            let chips: Vec<_> = f
                .composer
                .attach
                .chips()
                .iter()
                .map(|c| (c.name.clone(), c.state.clone()))
                .collect();
            done(&chips)
        })
    });
}

fn all_ready(chips: &[(String, State)]) -> bool {
    !chips.is_empty() && chips.iter().all(|(_, s)| matches!(s, State::Ready(_)))
}

/// Pumps until `n` uploads reached the source: the worker prepared the
/// image and a frame started its upload.
fn entered(rig: &mut Rig, bus: &Bus, n: usize) {
    rig.settle(&format!("{n} uploads entered"), |_| {
        bus.uploads_entered() >= n
    });
}

fn the_chip(rig: &mut Rig) -> u64 {
    rig.desk().feed().expect("feed").composer.attach.chips()[0].id
}

fn notice(rig: &mut Rig) -> Option<String> {
    let feed = rig.desk().feed().expect("feed");
    feed.composer.notice().map(str::to_owned)
}

fn text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned()
}

/// Types `words` and presses Enter.
fn send(rig: &mut Rig, words: &str) {
    rig.type_text(words);
    rig.enter(false);
}

fn submits(bus: &Bus) -> Vec<(String, Vec<String>)> {
    bus.sent()
        .into_iter()
        .filter_map(|c| match c {
            Command::Submit {
                text, attachments, ..
            }
            | Command::Steer {
                text, attachments, ..
            }
            | Command::PlanQueue {
                text, attachments, ..
            } => Some((text, attachments.into_iter().map(|a| a.reference).collect())),
            _ => None,
        })
        .collect()
}

#[test]
fn image_paste_burst_keeps_chip_order_while_uploads_wait() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    bus.hold_uploads(true);
    let first = png(8, 8);
    let second = png(20, 12);
    let sizes = [first.len(), second.len()];
    rig.queue_paste(None, Some(first));
    rig.queue_paste(None, Some(second));
    rig.queue_paste(Some("caption"), Some(png(4, 4)));
    assert!(rig.script.frame(rig.window));
    assert_eq!(text(&mut rig), "caption");
    assert_eq!(
        chips(&mut rig),
        [
            ("Screenshot 1".into(), State::Preparing),
            ("Screenshot 2".into(), State::Preparing),
        ]
    );
    settle_chips(&mut rig, "both uploads show progress", |chips| {
        chips.len() == 2
            && chips
                .iter()
                .all(|(_, state)| matches!(state, State::Uploading(1..=99)))
    });
    bus.hold_uploads(false);
    settle_chips(&mut rig, "both pastes ready", all_ready);
    rig.nudge();
    let ready = rig.desk().feed().unwrap().composer.attach.ready().unwrap();
    assert_eq!(ready.len(), 2);
    for (index, (image, size)) in ready.iter().zip(sizes).enumerate() {
        assert_eq!(image.name, format!("Screenshot {}", index + 1));
        assert_eq!(image.size, size as u64);
    }
    assert_eq!(bus.uploads_entered(), 2);
}

#[test]
fn same_frame_pastes_hold_the_message_until_an_explicit_retry() {
    for enter_first in [false, true] {
        let (mut rig, bus) = Rig::with_bus(&calm_session());
        rig.cmd('l', code::L);
        rig.type_text("look here");
        bus.hold_uploads(true);
        let enter =
            || Event::Key(KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN));
        if enter_first {
            rig.send(enter());
        }
        rig.queue_paste(None, Some(png(64, 32)));
        rig.queue_paste(Some(" together"), Some(png(4, 4)));
        rig.queue_paste(None, Some(png(32, 16)));
        if !enter_first {
            rig.send(enter());
        }
        assert!(rig.script.frame(rig.window));
        assert!(!rig.desk().feed().unwrap().composer.sending());
        assert_eq!(text(&mut rig), "look here together");
        assert_eq!(chips(&mut rig).len(), 2);
        assert_eq!(
            notice(&mut rig).as_deref(),
            Some("Screenshot 1 is still uploading")
        );
        entered(&mut rig, &bus, 2);
        bus.hold_uploads(false);
        settle_chips(&mut rig, "both images ready", all_ready);
        assert_eq!(submits(&bus), []);
        rig.enter(false);
        rig.settle("the full message went", |_| !submits(&bus).is_empty());
        let sent = submits(&bus);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "look here together");
        assert_eq!(sent[0].1.len(), 2);
        assert_eq!(bus.uploads_entered(), 2);
    }
}

#[test]
fn same_frame_pastes_hold_a_queued_message_when_one_upload_fails() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("queue this");
    bus.refuse_upload_of("Screenshot 2", "disk full");
    rig.queue_paste(None, Some(png(64, 32)));
    rig.queue_paste(None, Some(png(32, 16)));
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    settle_chips(&mut rig, "the second upload failed", |chips| {
        matches!(chips, [(_, State::Ready(_)), (_, State::Failed(_))])
    });
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert_eq!(text(&mut rig), "queue this");
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Screenshot 2 did not upload. Retry it or remove it.")
    );
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn a_paste_in_the_same_frame_as_enter_blocks_a_bang_command() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let draft = "!printf hi";
    rig.cmd('l', code::L);
    rig.type_text(draft);
    rig.queue_paste(None, Some(png(64, 32)));
    rig.queue_paste(None, Some(png(32, 16)));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.pump();
    assert_eq!(chips(&mut rig).len(), 2);
    assert_eq!(text(&mut rig), draft);
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Remove the attachments before running a shell command.")
    );
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn restored_reference_needs_the_same_live_incarnation_without_upload() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let key = rig.desk().active_key().unwrap().clone();
    let binding = rig.desk().hub().submit_binding(&key);
    let incarnation = binding.incarnation().expect("live fixture").to_owned();
    let attachment = ev_protocol::Attachment {
        reference: "a".repeat(64),
        name: "saved.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    };
    let saved = ev_desk::record::workbench::SavedChip {
        name: "saved.png".into(),
        attachment: Some(attachment.clone()),
        incarnation: Some(incarnation),
        path: None,
    };
    rig.desk().feed().unwrap().composer.attach.restore(&[saved]);
    rig.cmd('l', code::L);
    send(&mut rig, "saved image");
    rig.settle("saved image sent", |_| !bus.sent().is_empty());
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { attachments, .. } if attachments.as_slice() == std::slice::from_ref(&attachment))
    );
    assert_eq!(bus.uploads().len(), 0);

    let (mut replaced, bus) = Rig::with_bus(&calm_session());
    let saved = ev_desk::record::workbench::SavedChip {
        name: "old.png".into(),
        attachment: Some(attachment),
        incarnation: Some("other-life".into()),
        path: None,
    };
    replaced
        .desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&[saved]);
    replaced.cmd('l', code::L);
    send(&mut replaced, "keep image");
    let chips = &replaced.desk().feed().unwrap().composer.attach;
    assert!(
        matches!(&chips.chips()[0].state, State::Failed(why) if why.contains("cannot be verified"))
    );
    assert!(!chips.chips()[0].can_retry());
    assert_eq!(bus.uploads().len(), 0);
}

#[test]
fn restored_image_waits_for_a_matching_owner_without_rechecking_each_frame() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let attachment = ev_protocol::Attachment {
        reference: "a".repeat(64),
        name: "saved.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    };
    let saved = ev_desk::record::workbench::SavedChip {
        name: "saved.png".into(),
        attachment: Some(attachment.clone()),
        incarnation: Some("later-life".into()),
        path: None,
    };
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(std::slice::from_ref(&saved));
    rig.desk().set_settings_open(true);
    rig.nudge();
    let before = rig.desk().hub().submit_binding_count();
    for _ in 0..8 {
        rig.nudge();
    }
    bus.append(r#"{"seq":11,"time":"2026-10-18T10:05:00Z","type":"message","message":{"role":"assistant","text":"new row"}}"#);
    rig.settle("unrelated row published", |desk| {
        desk.feed().unwrap().slot().load().seq == 11
    });
    rig.nudge();
    assert_eq!(
        rig.desk().hub().submit_binding_count(),
        before,
        "hidden frames and unrelated rows must not recheck the owner"
    );
    assert_eq!(
        rig.desk().feed().unwrap().composer.attach.saved(),
        vec![saved]
    );
    assert_eq!(bus.uploads().len(), 0);
    assert_eq!(bus.sent().len(), 0);

    // A new replay for the same session eventually supplies the recorded
    // incarnation. Its live route can bind the still-ready reference.
    let journal = calm_session().replace("fixture-life", "later-life");
    let (origin, _retire) = ev_live::DirectoryRoute::staged();
    let mut signals = vec![
        ev_live::Signal::Reset,
        ev_live::Signal::Connected,
        ev_live::Signal::FollowOrigin(std::sync::Arc::new(origin)),
        ev_live::Signal::Lineage("fixture".into()),
    ];
    signals.extend(
        journal
            .lines()
            .map(|line| ev_live::Signal::Event(Box::new(serde_json::from_str(line).unwrap()))),
    );
    signals.push(ev_live::Signal::Event(Box::new(
        serde_json::from_value(
            serde_json::json!({"seq":0,"time":"2026-10-18T12:00:00Z","type":"live",
            "live":{"status":{"activity":""},"controller":"","text":""}}),
        )
        .unwrap(),
    )));
    let previous = rig.desk().feed().unwrap().slot().load();
    bus.later.lock().unwrap().extend(signals);
    rig.settle("matching owner published", |desk| {
        desk.feed().is_some_and(|feed| {
            let snap = feed.slot().load();
            snap.status == ev_live::Status::Live && !previous.same_source(&snap)
        })
    });
    rig.nudge();
    assert_eq!(rig.desk().hub().submit_binding_count(), before + 1);
    rig.desk().set_settings_open(false);
    rig.nudge();
    rig.cmd('l', code::L);
    send(&mut rig, "saved image");
    rig.settle("saved image sent", |_| !bus.sent().is_empty());
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { attachments, .. }
        if attachments == &[attachment])
    );
    assert_eq!(bus.uploads().len(), 0);
}

#[test]
fn ready_paste_keeps_its_incarnation_when_saved_after_route_retirement() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(32, 16));
    settle_chips(&mut rig, "the image is ready", all_ready);
    let before = rig.desk().feed().unwrap().composer.attach.saved();
    assert!(before[0].incarnation.is_some());
    assert!(before[0].path.is_none());

    bus.retire_follow();
    let saved = rig.desk().feed().unwrap().composer.attach.saved();
    assert_eq!(saved, before);

    let (mut reopened, bus) = Rig::with_bus(&calm_session());
    reopened
        .desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&saved);
    reopened.cmd('l', code::L);
    send(&mut reopened, "use saved image");
    reopened.settle("saved image sent after owner verification", |_| {
        !bus.sent().is_empty()
    });
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { attachments, .. }
        if attachments == &[saved[0].attachment.clone().unwrap()])
    );
    assert_eq!(bus.uploads().len(), 0);
}

#[test]
fn restored_reference_does_not_rebind_after_route_retirement() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let key = rig.desk().active_key().unwrap().clone();
    let incarnation = rig
        .desk()
        .hub()
        .submit_binding(&key)
        .incarnation()
        .unwrap()
        .to_owned();
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&[ev_desk::record::workbench::SavedChip {
            name: "saved.png".into(),
            attachment: Some(ev_protocol::Attachment {
                reference: "a".repeat(64),
                name: "saved.png".into(),
                mime: "image/png".into(),
                ..Default::default()
            }),
            incarnation: Some(incarnation),
            path: Some("/tmp/saved.png".into()),
        }]);
    rig.nudge();
    let revision = rig.desk().feed().unwrap().composer.attach.saved_revision();
    bus.retire_follow();
    rig.cmd('l', code::L);
    send(&mut rig, "keep image");
    assert_eq!(bus.sent().len(), 0);
    assert!(matches!(
        &rig.desk().feed().unwrap().composer.attach.chips()[0].state,
        State::Failed(_)
    ));
    assert!(rig.desk().feed().unwrap().composer.attach.saved_revision() > revision);
    let saved = rig.desk().feed().unwrap().composer.attach.saved();
    assert!(saved[0].attachment.is_none());
    assert_eq!(saved[0].path.as_deref(), Some("/tmp/saved.png"));
    let mut restored = ev_desk::chrome::attach::Attachments::default();
    restored.restore(&saved);
    assert!(matches!(restored.chips()[0].state, State::Checking));
}

#[test]
fn retiring_a_route_while_a_paste_is_preparing_prevents_upload() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.queue_paste(None, Some(png(32, 16)));
    // Preparation starts after the frame drains the inbox. Retire the
    // machine before the next frame can process its result.
    assert!(rig.script.frame(rig.window));
    assert_eq!(chips(&mut rig)[0].1, State::Preparing);
    bus.retire_follow();
    settle_chips(
        &mut rig,
        "the paste stayed local",
        |chips| matches!(&chips[0].1, State::Failed(why) if why.contains("owner changed")),
    );
    assert!(rig.desk().feed().unwrap().composer.attach.chips()[0].can_retry());
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn a_pasted_image_becomes_a_chip_that_uploads_and_is_ready() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let raw = png(64, 32);
    paste(&mut rig, raw.clone());
    // the chip exists at once, before the worker has answered
    assert_eq!(chips(&mut rig).len(), 1);
    assert_eq!(chips(&mut rig)[0].0, "Screenshot 1");
    settle_chips(&mut rig, "the image is ready", all_ready);
    rig.nudge();
    let images = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved_all()
        .into_iter()
        .filter_map(|draw| match draw {
            ev_draw::render::Drawn::Image(image, slot, _) => Some((image, slot)),
            ev_draw::render::Drawn::Instance(..) => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 1, "the composer presents its ready thumbnail");
    let (image, slot) = images[0];
    assert_eq!(
        slot.clip,
        [image.rect.x, image.rect.y, image.rect.w, image.rect.h],
        "the thumbnail keeps its full geometry and a real scissor"
    );
    // a small PNG goes as it is
    assert_eq!(
        bus.uploads(),
        vec![("Screenshot 1".to_owned(), "image/png".to_owned(), raw.len())]
    );
    assert_eq!(details(&mut rig), vec![format!("{} B", raw.len())]);
    // the next paste is the next number
    paste(&mut rig, png(8, 8));
    assert_eq!(chips(&mut rig)[1].0, "Screenshot 2");
}

#[test]
fn a_large_image_goes_scaled_to_2048_pixels() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(4096, 1024));
    settle_chips(&mut rig, "the image is ready", all_ready);
    let State::Ready(attachment) = chips(&mut rig).remove(0).1 else {
        panic!("ready");
    };
    assert_eq!(bus.uploads().len(), 1);
    assert_eq!(
        usize::try_from(attachment.size).expect("a size"),
        bus.uploads()[0].2
    );
    assert!(bus.uploads()[0].2 < (8 << 20));
}

#[test]
fn dropped_files_attach_when_they_are_images_and_the_rest_say_why_not() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let before = rig.composer_rect();
    let dir = tempfile::tempdir().expect("dir");
    let (image, other) = (dir.path().join("shot.png"), dir.path().join("notes.txt"));
    std::fs::write(&image, png(32, 32)).expect("image");
    std::fs::write(&other, "words").expect("text");
    rig.send(Event::FilesDropped {
        position: (600.0, 700.0),
        paths: vec![image, other],
    });
    rig.pump();
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Only images can be attached")
    );
    settle_chips(&mut rig, "the image is ready", all_ready);
    assert_eq!(chips(&mut rig).len(), 1);
    assert_eq!(chips(&mut rig)[0].0, "shot.png");
    rig.until_shown("Only images can be attached");
    assert_eq!(
        rig.composer_rect(),
        before,
        "attachment chip and composer notice"
    );
    assert_eq!(bus.uploads()[0].0, "shot.png");
}

#[test]
fn a_chip_shows_the_progress_of_its_upload() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold_uploads(true);
    paste(&mut rig, png(64, 64));
    // the source took half of the bytes and waits
    settle_chips(&mut rig, "half is sent", |c| {
        c.first().is_some_and(|(_, s)| *s == State::Uploading(50))
    });
    assert_eq!(details(&mut rig), vec!["50%"]);
    bus.hold_uploads(false);
    settle_chips(&mut rig, "the image is ready", all_ready);
}

#[test]
fn a_failed_upload_says_why_refuses_the_message_and_goes_through_on_retry() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.refuse_upload("disk full");
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the upload failed", |c| {
        c.first()
            .is_some_and(|(_, s)| matches!(s, State::Failed(_)))
    });
    assert_eq!(chips(&mut rig)[0].1, State::Failed("disk full".into()));
    assert_eq!(details(&mut rig), vec!["Failed"]);
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Could not upload Screenshot 1: disk full")
    );
    // the message waits, and says which image
    send(&mut rig, "look");
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Screenshot 1 did not upload. Retry it or remove it.")
    );
    assert_eq!(text(&mut rig), "look");
    assert_eq!(submits(&bus).len(), 0);
    // the retry uploads the prepared image again
    let id = the_chip(&mut rig);
    rig.desk().retry_attachment(id);
    settle_chips(&mut rig, "the retry is ready", all_ready);
    assert_eq!(bus.uploads().len(), 1);
    rig.enter(false);
    rig.settle("the message went", |_| submits(&bus).len() == 1);
    assert_eq!(
        submits(&bus)[0],
        ("look".to_owned(), vec!["blob-1".to_owned()])
    );
}

#[test]
fn goal_with_an_image_keeps_the_draft_until_the_image_is_removed() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    rig.type_text("/goal review this");
    rig.enter(false);
    assert_eq!(text(&mut rig), "review this");
    assert_eq!(chips(&mut rig).len(), 1);
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some(
            "Goals cannot include photos. Remove the photos to set a goal, or send them in a message."
        )
    );
    common::barrier::nothing_was_sent(&mut rig, &bus);
    let id = the_chip(&mut rig);
    rig.desk().remove_attachment(id);
    rig.enter(false);
    rig.settle("the goal is set after removing the image", |_| {
        bus.sent().len() == 2
    });
    assert!(matches!(&bus.sent()[1], Command::Goal(_)));
}

#[test]
fn an_image_that_cannot_be_read_fails_with_the_reason_and_retries_from_the_start() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, b"not a picture".to_vec());
    settle_chips(&mut rig, "the preparation failed", |c| {
        c.first()
            .is_some_and(|(_, s)| matches!(s, State::Failed(_)))
    });
    assert_eq!(
        chips(&mut rig)[0].1,
        State::Failed("This is not an image".into())
    );
    assert_eq!(notice(&mut rig).as_deref(), Some("This is not an image"));
    assert_eq!(bus.uploads().len(), 0);
    // a retry prepares again: the same words, and still no upload
    let id = the_chip(&mut rig);
    let before = rig.desk().attachments_consumed();
    rig.desk().retry_attachment(id);
    rig.settle("the retry was answered", |desk| {
        desk.attachments_consumed() > before
    });
    assert!(matches!(chips(&mut rig)[0].1, State::Failed(_)));
    // removing it leaves the box free to send
    rig.desk().remove_attachment(id);
    assert_eq!(chips(&mut rig).len(), 0);
}

#[test]
fn the_late_answer_of_a_removed_chip_changes_nothing() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    // the removed image's upload ends in failure: if its answer reached
    // the chip that took its place, that chip would fail
    bus.refuse_upload_of("Screenshot 1", "gone");
    bus.hold_uploads(true);
    paste(&mut rig, png(64, 64));
    entered(&mut rig, &bus, 1);
    let first = the_chip(&mut rig);
    rig.desk().remove_attachment(first);
    assert_eq!(chips(&mut rig).len(), 0);
    // another image takes the place; the removed one's answer is still coming
    paste(&mut rig, png(48, 48));
    entered(&mut rig, &bus, 2);
    bus.hold_uploads(false);
    // every mail of both images is consumed before anything is asserted:
    // the removed image has its preparation, its half of the bytes and its
    // failure (3), the other its preparation, two progress steps and its
    // end (4)
    rig.settle("the mail of both images was consumed", |desk| {
        desk.attachments_consumed() >= 7
    });
    let now = chips(&mut rig);
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].0, "Screenshot 2");
    // the chip holds what the source recorded for its own upload, and the
    // removed image's failure touched neither the chip nor the box
    let State::Ready(attachment) = &now[0].1 else {
        panic!("ready, not {:?}", now[0].1);
    };
    assert_eq!(attachment.reference, "blob-1");
    assert_eq!(bus.uploads().len(), 1);
    assert_eq!(bus.uploads()[0].0, "Screenshot 2");
    assert_eq!(notice(&mut rig), None);
}

#[test]
fn a_message_waits_for_an_image_that_is_still_uploading() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold_uploads(true);
    paste(&mut rig, png(64, 64));
    entered(&mut rig, &bus, 1);
    send(&mut rig, "hold on");
    assert_eq!(
        notice(&mut rig).as_deref(),
        Some("Screenshot 1 is still uploading")
    );
    assert_eq!(text(&mut rig), "hold on");
    assert_eq!(submits(&bus).len(), 0);
    bus.hold_uploads(false);
    settle_chips(&mut rig, "the image is ready", all_ready);
    rig.enter(false);
    rig.settle("the message went", |_| submits(&bus).len() == 1);
}

#[test]
fn an_accepted_message_carries_its_images_and_takes_them_from_the_box() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    send(&mut rig, "what is this");
    rig.settle("the message went", |_| submits(&bus).len() == 1);
    assert_eq!(
        submits(&bus)[0],
        ("what is this".to_owned(), vec!["blob-1".to_owned()])
    );
    rig.settle("the box is empty", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.is_empty() && f.composer.attach.is_empty())
    });
}

#[test]
fn images_attached_while_a_send_waits_stay_after_it_is_accepted() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    bus.hold(true);
    send(&mut rig, "first");
    bus.await_entered(1);
    paste(&mut rig, png(32, 32));
    bus.hold(false);
    rig.settle("the message went", |_| submits(&bus).len() == 1);
    rig.settle("the sent image left", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.attach.chips().len() == 1 && !f.composer.sending())
    });
    assert_eq!(chips(&mut rig)[0].0, "Screenshot 2");
}

#[test]
fn a_failed_send_keeps_the_text_and_the_images_and_the_retry_carries_them() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    bus.refuse("the server is down");
    send(&mut rig, "keep me");
    rig.settle("the send failed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.error().is_some() && !f.composer.sending())
    });
    assert_eq!(text(&mut rig), "keep me");
    assert!(all_ready(&chips(&mut rig)));
    let first = bus.sent().len();
    assert_eq!(first, 1);
    let Command::PlanQueue { id: failed, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    // unchanged, the retry reuses the input id; with another image it is
    // a new message
    rig.enter(false);
    rig.settle("the retry went", |_| bus.sent().len() == 2);
    let Command::PlanQueue { id: again, .. } = bus.sent().remove(1) else {
        panic!("a submit");
    };
    assert_eq!(again, failed);
}

#[test]
fn a_send_whose_outcome_is_unknown_keeps_the_text_and_the_images() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    bus.hold(true);
    bus.refuse("the server is down");
    send(&mut rig, "maybe");
    bus.await_entered(1);
    // 64 later commands finish first: the hub drops the send's outcome
    let key = SessionKey::new("alpha", "fixture");
    for _ in 0..64 {
        rig.desk().hub().request(
            &key,
            Command::Interrupt {
                turn: String::new(),
                take_control: false,
            },
        );
    }
    bus.hold(false);
    let requests = rig.desk().hub().requests();
    while requests.load().pending(&key) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.settle("the send is decided", |desk| {
        desk.feed().is_some_and(|f| !f.composer.sending())
    });
    let error = rig
        .desk()
        .feed()
        .expect("feed")
        .composer
        .error()
        .map(str::to_owned)
        .expect("an error");
    assert!(error.contains("unknown"), "{error}");
    assert_eq!(text(&mut rig), "maybe");
    assert!(all_ready(&chips(&mut rig)));
}

#[test]
fn an_image_alone_is_a_message() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    rig.enter(false);
    rig.settle("the message went", |_| submits(&bus).len() == 1);
    assert_eq!(submits(&bus)[0], (String::new(), vec!["blob-1".to_owned()]));
}

#[test]
fn the_retry_and_remove_buttons_of_a_chip_work_by_click() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.refuse_upload("disk full");
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the upload failed", |c| {
        c.first()
            .is_some_and(|(_, s)| matches!(s, State::Failed(_)))
    });
    rig.click_label("Retry");
    settle_chips(&mut rig, "the retry is ready", all_ready);
    rig.click_label("Remove");
    assert_eq!(chips(&mut rig).len(), 0);
}

#[test]
fn refused_configure_after_claim_preserves_both_drafts_and_attachment() {
    use std::sync::atomic::Ordering;
    let (mut rig, bus) = Rig::with_control(&calm_session(), "terminal-1");
    rig.settle("other controller", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "attachment ready", all_ready);
    rig.cmd('l', code::L);
    rig.type_text("/effort ");
    rig.settle("efforts loaded", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.click_label("high");
    rig.cmd('l', code::L);
    rig.type_text("first draft");
    rig.enter(false);
    assert!(rig.desk().feed().unwrap().composer.confirming());
    bus.hold(true);
    rig.enter(false);
    bus.await_entered(1);
    bus.hold(false);
    let started = std::time::Instant::now();
    while bus.sent().is_empty() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(bus.sent(), [Command::Claim]);
    bus.hold(true);
    rig.settle("configure waits", |_| {
        bus.entered.load(Ordering::SeqCst) >= 2
    });
    bus.refuse("settings refused");
    rig.cmd('l', code::L);
    rig.cmd('a', code::A);
    rig.type_text("second draft");
    assert_eq!(text(&mut rig), "second draft");
    bus.hold(false);
    rig.settle("configure refused", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.error().is_some() && !f.composer.sending())
    });
    assert!(
        matches!(&bus.sent()[..], [Command::Claim, Command::Configure { effort, .. }] if effort == "high")
    );
    assert_eq!(text(&mut rig), "first draft\nsecond draft");
    assert_eq!(rig.desk().feed().unwrap().composer.staged.effort, "high");
    let ready = rig.desk().feed().unwrap().composer.attach.ready().unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].reference, "blob-1");
    assert_eq!(submits(&bus), []);
}

#[test]
fn the_chips_of_a_send_in_flight_cannot_be_removed_or_retried() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    // a staged pick makes a Configure go first, so the Submit is built
    // later from what the send captured
    rig.cmd('l', code::L);
    rig.type_text("/effort ");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig.click_label("high");
    rig.pump();
    bus.hold(true);
    let edit = rig.center_of("Edit image Screenshot 1").unwrap();
    let edit = (edit.x, edit.y);
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Down, edit).with_button(Button::Left),
    ));
    rig.pump();
    rig.cmd('l', code::L);
    send(&mut rig, "with a pick");
    bus.await_entered(1);
    // no button to click, and the window's own call finds it locked
    let id = the_chip(&mut rig);
    assert!(rig.center_of("Remove").is_none());
    assert!(rig.center_of("Edit image Screenshot 1").is_none());
    rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, edit).with_button(Button::Left),
    ));
    rig.pump();
    assert!(rig.center_of("Drawing surface").is_none());
    rig.desk().remove_attachment(id);
    assert_eq!(chips(&mut rig).len(), 1, "the image still goes with it");
    bus.hold(false);
    rig.settle("the message went", |_| submits(&bus).len() == 1);
    assert_eq!(submits(&bus)[0].1, vec!["blob-1".to_owned()]);
    rig.settle("the sent image left", |desk| {
        desk.feed().is_some_and(|f| f.composer.attach.is_empty())
    });
}

#[test]
fn files_dropped_on_home_attach_locally_without_changing_the_covered_session() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let dir = tempfile::tempdir().expect("dir");
    let image = dir.path().join("shot.png");
    std::fs::write(&image, png(32, 32)).expect("image");
    rig.desk().open_home();
    rig.pump();
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig.send(Event::FilesDropped {
        position: (600.0, 400.0),
        paths: vec![image],
    });
    rig.pump();
    rig.settle("Home prepares the dropped image locally", |desk| {
        desk.home_chips()
            .first()
            .is_some_and(|chip| chip.state == State::Local)
    });
    assert_eq!(chips(&mut rig).len(), 0);
    assert_eq!(notice(&mut rig), None);
    assert_eq!(bus.uploads_entered(), 0);
}

#[test]
fn closing_a_tab_releases_the_thumbnails_of_its_chips() {
    let (mut rig, _bus) = Rig::with_bus(&calm_session());
    let before = rig.images.stats().entries;
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    assert_eq!(rig.images.stats().entries, before + 1, "a thumbnail");
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(rig.images.stats().entries, before, "the thumbnail left");
}

#[test]
fn a_pasted_image_past_the_size_cap_fails_with_the_old_words() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let size = usize::try_from(ev_desk::chrome::attach::MAX_FILE).expect("a size") + 1;
    paste(&mut rig, vec![0; size]);
    settle_chips(&mut rig, "the image failed", |c| {
        c.first()
            .is_some_and(|(_, s)| matches!(s, State::Failed(_)))
    });
    assert_eq!(
        chips(&mut rig)[0].1,
        State::Failed("This image is too large to send".into())
    );
    assert_eq!(bus.uploads().len(), 0);
}

#[test]
fn the_answer_form_says_the_images_are_kept() {
    let text = std::fs::read_to_string(format!("{FIXTURES}/question.jsonl")).expect("fixture");
    let mut events: Vec<serde_json::Value> = text
        .lines()
        .take(6)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    events[0]["session"]["incarnation"] = "fixture-life".into();
    let journal = events
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (mut rig, _bus) = Rig::with_bus(&journal);
    rig.click_label("Message mode");
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    rig.click_label("Question waiting \u{b7} Resume answering");
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    // no text, one image: the form still says the message is kept
    assert!(rig.center_of("Message draft preserved").is_some());
    assert_eq!(chips(&mut rig).len(), 1);
}

#[test]
fn a_retry_with_another_image_is_a_new_message_with_its_own_input_id() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    paste(&mut rig, png(64, 64));
    settle_chips(&mut rig, "the image is ready", all_ready);
    bus.refuse("the server is down");
    send(&mut rig, "same words");
    rig.settle("the send failed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.error().is_some() && !f.composer.sending())
    });
    let Command::PlanQueue { id: failed, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    // the same text, with one more image: not a retry of what failed
    paste(&mut rig, png(32, 32));
    settle_chips(&mut rig, "both images are ready", |c| {
        c.len() == 2 && all_ready(c)
    });
    rig.enter(false);
    rig.settle("the second send went", |_| bus.sent().len() == 2);
    let Command::PlanQueue {
        id: second,
        attachments,
        ..
    } = bus.sent().remove(1)
    else {
        panic!("a submit");
    };
    assert_eq!(attachments.len(), 2);
    assert_ne!(second, failed, "another message has its own input id");
}
