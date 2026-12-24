use crate::common::{Bus, Rig, png};
use ev_desk::chrome::attach::State;
use ev_desk::keys::{Action, PaneAction};
use ev_desk::panes::Resource;
use ev_desk::record::{Drafts, ForkIntent, Records};
use ev_host::{Host as _, code};
use ev_live::{ForkRequest, Forked, RequestError, SessionKey};

const JOURNAL: &str = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl");

fn rig(dir: &std::path::Path) -> (Rig, Bus) {
    let mut events: Vec<serde_json::Value> = JOURNAL
        .lines()
        .take(10)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    events[0]["session"]["incarnation"] = "fixture-life".into();
    let idle = events
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (mut rig, bus) = Rig::with_fork_records(&idle, dir);
    ready(&mut rig);
    rig.cmd('l', code::L);
    (rig, bus)
}

/// Waits for the cut, and for the saved forks to be read: until then the
/// window refuses a new one.
fn ready(rig: &mut Rig) {
    rig.settle("recorded cut", |desk| {
        !desk.fork_busy() && desk.feed().is_some_and(|f| f.facts().fork_seq().is_some())
    });
}

fn called(rig: &mut Rig, bus: &Bus, index: usize) -> ForkRequest {
    rig.settle("fork request arrived", |_| {
        bus.forks.lock().unwrap().len() > index
    });
    bus.forks.lock().unwrap()[index].1.clone()
}

fn confirm(bus: &Bus, index: usize, first_input: Result<(), RequestError>) -> SessionKey {
    let mut calls = bus.forks.lock().unwrap();
    let (source, request, tx) = &mut calls[index];
    let target = SessionKey::new(&source.machine, &request.target);
    tx.take()
        .unwrap()
        .send(Ok(Forked {
            target: target.clone(),
            incarnation: Some("fork-life".into()),
            first_input,
        }))
        .unwrap();
    target
}

fn submit(rig: &mut Rig, text: &str) {
    rig.type_text(text);
    rig.enter(false);
}

#[test]
fn exact_fork_labels_the_box_and_sends_an_idle_request_at_the_latest_cut() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    assert_eq!(rig.desk().feed().unwrap().facts().fork_seq(), Some(9));
    rig.type_text("/fork");
    rig.nudge();
    let mode = ev_desk::theme::role::MODE_FORK;
    let mode_ink = ev_draw::color::Paint::indexed(mode);
    let painted = |rig: &Rig| {
        crate::common::ink::glyphs_in(rig, ev_draw::geom::Rect::new(0., 0., 2000., 2000.))
            .contains(&mode_ink)
    };
    assert!(painted(&rig));
    rig.cmd('a', code::A);
    rig.type_text("/forked");
    rig.nudge();
    assert!(!painted(&rig));
    rig.cmd('a', code::A);
    rig.type_text("/fork");
    let next_turn = JOURNAL
        .lines()
        .skip(10)
        .take(7)
        .collect::<Vec<_>>()
        .join("\n");
    bus.append(&next_turn);
    let cut = 16;
    rig.settle("new recorded cut", |desk| {
        desk.feed().unwrap().facts().fork_seq() == Some(cut)
    });
    let source = rig.desk().active_key().unwrap().clone();
    rig.enter(false);
    let request = called(&mut rig, &bus, 0);
    assert_eq!(bus.forks.lock().unwrap()[0].0, source);
    assert_eq!(request.seq, cut);
    assert!(request.input.is_none());
    let records = Records::new(dir.path()).fork_intents();
    assert!(records.join(format!("{}.json", request.target)).is_file());
    let target = confirm(&bus, 0, Ok(()));
    rig.settle("fork placed on the right", |desk| {
        desk.tabs().find(&target).is_some()
    });
    assert_eq!(rig.desk().active_key(), Some(&target));
    rig.type_text("next message");
    rig.settle("cleared source draft", |desk| {
        desk.tabs().find(&target).is_some()
            && desk
                .tabs()
                .get(desk.tabs().find(&source).unwrap())
                .unwrap()
                .data
                .composer
                .field
                .text()
                .is_empty()
    });
    let desk = rig.desk();
    let resource = Resource::Session(
        desk.tabs()
            .get(desk.tabs().find(&target).unwrap())
            .unwrap()
            .serial,
    );
    let source_tab = desk.tabs().get(desk.tabs().find(&source).unwrap()).unwrap();
    assert_eq!(
        desk.panes().panes()[0].selected(),
        Some(Resource::Session(source_tab.serial))
    );
    assert_eq!(desk.panes().panes()[1].selected(), Some(resource));
    assert_eq!(source_tab.data.composer.field.text(), "");
    assert_eq!(desk.active_key(), Some(&target));
    assert_eq!(desk.feed().unwrap().composer.field.text(), "next message");
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

#[test]
fn a_fork_with_a_prompt_hands_off_only_after_first_input_succeeds() {
    for succeeds in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (mut rig, bus) = rig(dir.path());
        let source = rig.desk().active_key().unwrap().clone();
        let composer = rig.script.handler().focused_node_id().unwrap();
        submit(&mut rig, "/fork first prompt");
        assert!(called(&mut rig, &bus, 0).input.is_none());

        let target = confirm(&bus, 0, Ok(()));
        let first = called(&mut rig, &bus, 1);
        assert!(first.created);
        assert_eq!(first.input.unwrap().text, "first prompt");
        let desk = rig.desk();
        let target_tab = desk.tabs().get(desk.tabs().find(&target).unwrap()).unwrap();
        assert_eq!(
            desk.panes().panes()[1].selected(),
            Some(Resource::Session(target_tab.serial))
        );
        assert_eq!(
            desk.active_key(),
            Some(&source),
            "create-only acknowledgement must not take focus"
        );
        assert_eq!(rig.script.handler().focused_node_id(), Some(composer));

        let reply = if succeeds {
            Ok(())
        } else {
            Err(RequestError::Uncertain("lost reply".into()))
        };
        confirm(&bus, 1, reply);
        rig.settle("first input settled", |desk| !desk.fork_busy());
        if succeeds {
            assert_eq!(rig.desk().active_key(), Some(&target));
            rig.type_text("next message");
            assert_eq!(
                rig.desk().feed().unwrap().composer.field.text(),
                "next message"
            );
        } else {
            assert_eq!(rig.desk().active_key(), Some(&source));
            assert_eq!(rig.script.handler().focused_node_id(), Some(composer));
            assert_eq!(
                rig.desk().feed().unwrap().composer.field.text(),
                "/fork first prompt"
            );
        }
    }
}

#[test]
fn attachment_edits_disarm_fork_handoff_without_changing_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let source = rig.desk().active_key().unwrap().clone();
    submit(&mut rig, "/fork");
    called(&mut rig, &bus, 0);
    let composer = rig.script.handler().focused_node_id().unwrap();
    let revision = rig.desk().feed().unwrap().composer.field.revision();
    rig.desk().stage_chips(&[(
        "later.png",
        State::Ready(ev_protocol::Attachment::default()),
        false,
    )]);
    let chip = rig.desk().feed().unwrap().composer.attach.chips()[0].id;
    rig.desk().remove_attachment(chip);
    rig.nudge();
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.revision(),
        revision
    );
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer));

    let target = confirm(&bus, 0, Ok(()));
    rig.settle("fork placed and finished", |desk| {
        desk.tabs().find(&target).is_some() && !desk.fork_busy()
    });
    assert_eq!(rig.desk().active_key(), Some(&source));
    assert_eq!(rig.script.handler().focused_node_id(), Some(composer));
}

#[test]
fn a_fork_does_not_take_focus_from_find_in_the_source_pane() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let source = rig.desk().active_key().unwrap().clone();
    submit(&mut rig, "/fork");
    called(&mut rig, &bus, 0);
    let composer = rig.script.handler().focused_node_id().unwrap();
    rig.cmd('f', code::F);
    let find = rig.script.handler().focused_node_id().unwrap();
    assert_ne!(find, composer);
    assert!(rig.desk().feed().unwrap().searching());
    assert_eq!(rig.desk().active_key(), Some(&source));

    let target = confirm(&bus, 0, Ok(()));
    rig.settle("fork placed and finished", |desk| {
        desk.tabs().find(&target).is_some() && !desk.fork_busy()
    });
    assert_eq!(rig.desk().active_key(), Some(&source));
    assert_eq!(rig.script.handler().focused_node_id(), Some(find));
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "");
}

#[test]
fn fork_rejects_a_source_without_an_observed_incarnation() {
    let dir = tempfile::tempdir().unwrap();
    let idle = JOURNAL.lines().take(10).collect::<Vec<_>>().join("\n");
    let (mut rig, bus) = Rig::with_fork_records(&idle, dir.path());
    ready(&mut rig);
    rig.cmd('l', code::L);
    submit(&mut rig, "/fork keep this draft");
    let composer = &rig.desk().feed().unwrap().composer;
    assert!(
        composer
            .notice()
            .unwrap()
            .contains("source session identity is unavailable")
    );
    assert_eq!(composer.field.text(), "/fork keep this draft");
    assert!(bus.forks.lock().unwrap().is_empty());
    assert_eq!(
        ForkIntent::load_all(&Records::new(dir.path()).fork_intents()).len(),
        0
    );
}

#[test]
fn restored_image_without_owner_cannot_be_sent_to_a_reused_session() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let attachment = ev_protocol::Attachment {
        reference: "a".repeat(64),
        name: "old.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    };
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&[ev_desk::record::workbench::SavedChip {
            name: "old.png".into(),
            attachment: Some(attachment),
            incarnation: None,
            path: None,
        }]);
    submit(&mut rig, "/fork keep this draft");
    let composer = &rig.desk().feed().unwrap().composer;
    assert!(composer.notice().unwrap().contains("no verified owner"));
    assert_eq!(composer.field.text(), "/fork keep this draft");
    assert!(bus.forks.lock().unwrap().is_empty());
}

#[test]
fn restored_image_without_owner_cannot_enter_an_ordinary_input() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let attachment = ev_protocol::Attachment {
        reference: "b".repeat(64),
        name: "old.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    };
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .attach
        .restore(&[ev_desk::record::workbench::SavedChip {
            name: "old.png".into(),
            attachment: Some(attachment),
            incarnation: None,
            path: None,
        }]);
    submit(&mut rig, "keep this draft");
    let composer = &rig.desk().feed().unwrap().composer;
    assert!(composer.notice().unwrap().contains("no verified owner"));
    assert_eq!(composer.field.text(), "keep this draft");
    assert_eq!(bus.sent().len(), 0);
}

#[test]
fn image_only_fork_checkpoints_creation_and_retries_frozen_input_after_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let source = rig.desk().active_key().unwrap().clone();
    let right = SessionKey::new("alpha", "right-draft");
    rig.desk().open_session(&right);
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("keep right ");
    rig.desk().open_session(&source);
    rig.nudge();
    rig.cmd('l', code::L);
    assert_eq!(rig.desk().active_key(), Some(&source));
    let raw = png(32, 16);
    let attachment = ev_protocol::Attachment {
        reference: "a".repeat(64),
        name: "Screenshot 1".into(),
        mime: "image/png".into(),
        size: raw.len() as u64,
        width: 32,
        height: 16,
    };
    rig.desk()
        .stage_chips(&[(&attachment.name, State::Ready(attachment.clone()), false)]);
    bus.set_blob_for(source.clone(), &attachment.reference, raw.clone());
    submit(&mut rig, "/fork");
    let create = called(&mut rig, &bus, 0);
    assert!(create.input.is_none());
    let records = Records::new(dir.path()).fork_intents();
    assert_eq!(
        std::fs::read(records.join(&create.target).join("0.blob")).unwrap(),
        raw
    );
    rig.type_text(" a later edit");
    rig.desk().open_session(&right);
    rig.desk().focus_composer();
    rig.nudge();
    let target = confirm(&bus, 0, Ok(()));
    let first = called(&mut rig, &bus, 1);
    assert!(first.created);
    assert_eq!(first.source_incarnation.as_deref(), Some("fixture-life"));
    assert_eq!(first.incarnation.as_deref(), Some("fork-life"));
    assert_eq!(first.target, create.target);
    let input = first.input.as_ref().unwrap();
    assert_eq!(input.text, "");
    assert_eq!(input.images[0].attachment, attachment);
    assert_eq!(&*input.images[0].bytes, raw.as_slice());
    let saved = ForkIntent::load_all(&records).pop().unwrap().1.unwrap();
    assert!(saved.created);
    assert_eq!(saved.source_incarnation.as_deref(), Some("fixture-life"));
    assert_eq!(saved.incarnation.as_deref(), Some("fork-life"));
    assert_eq!(saved.input.as_deref(), Some(input.id.as_str()));
    assert_eq!(rig.desk().active_key(), Some(&right));
    assert!(rig.desk().tabs().find(&target).is_some());
    rig.type_text("typing");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "keep right typing"
    );
    confirm(&bus, 1, Err(RequestError::Uncertain("lost reply".into())));
    rig.settle(
        "the first-input failure was applied to the background source composer",
        |desk| {
            let tabs = desk.tabs();
            tabs.find(&source)
                .and_then(|index| tabs.get(index))
                .and_then(|tab| tab.data.composer.notice())
                .is_some_and(|notice| notice.contains("Retry saved fork input"))
        },
    );
    assert_eq!(rig.desk().active_key(), Some(&right));
    rig.desk().open_session(&source);
    rig.nudge();
    rig.click_label("Retry saved fork input");
    let retry = called(&mut rig, &bus, 2);
    assert_eq!(first, retry);
    let placement = |rig: &mut Rig| {
        let desk = rig.desk();
        let serial = desk
            .tabs()
            .get(desk.tabs().find(&target).unwrap())
            .unwrap()
            .serial;
        desk.panes().placement(Resource::Session(serial)).unwrap()
    };
    let placed = placement(&mut rig);
    confirm(&bus, 2, Ok(()));
    rig.settle("retry settled", |desk| {
        desk.feed().unwrap().composer.attach.is_empty()
    });
    assert_eq!(placement(&mut rig), placed);
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "/fork a later edit"
    );
    assert_eq!(bus.forks.lock().unwrap().len(), 3);
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

#[test]
fn fork_placement_follows_a_moved_source_or_opens_in_the_background_if_closed() {
    for close_source in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut rig, bus) = rig(dir.path());
        let source = rig.desk().active_key().unwrap().clone();
        let keyboard = SessionKey::new("alpha", "keyboard-target");
        rig.desk().open_session(&keyboard);
        rig.nudge();
        rig.desk().open_session(&source);
        rig.nudge();
        rig.cmd('l', code::L);
        submit(&mut rig, "/fork");
        called(&mut rig, &bus, 0);

        let old_pane = rig.desk().panes().command();
        let index = rig.desk().tabs().find(&source).unwrap();
        if close_source {
            rig.desk().close_tab(index);
        } else {
            rig.desk().run(Action::Pane(PaneAction::Beside));
        }
        rig.desk().open_session(&keyboard);
        rig.nudge();
        rig.cmd('l', code::L);
        rig.type_text("keep ");
        assert_eq!(rig.desk().panes().command(), old_pane);
        let target = confirm(&bus, 0, Ok(()));
        rig.settle("fork opened", |desk| desk.tabs().find(&target).is_some());
        let desk = rig.desk();
        let resource = |key| {
            Resource::Session(
                desk.tabs()
                    .get(desk.tabs().find(key).unwrap())
                    .unwrap()
                    .serial,
            )
        };
        let panes = desk.panes();
        assert_eq!(panes.command(), old_pane);
        assert_eq!(panes.panes()[0].selected(), Some(resource(&keyboard)));
        if close_source {
            assert_eq!(panes.panes().len(), 1);
            assert_eq!(panes.placement(resource(&target)), Some(old_pane));
        } else {
            assert_eq!(
                panes.placement(resource(&source)),
                Some(panes.panes()[1].id())
            );
            assert_eq!(
                panes.panes().len(),
                3,
                "fork belongs to the right of the moved source"
            );
            assert_eq!(panes.panes()[2].selected(), Some(resource(&target)));
        }
        rig.type_text("typing");
        assert_eq!(rig.desk().active_key(), Some(&keyboard));
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            "keep typing"
        );
    }
}

#[test]
fn invalid_saved_first_input_never_dispatches_and_preserves_a_confirmed_target() {
    for created in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut before, _) = rig(dir.path());
        let source = before.desk().active_key().unwrap().clone();
        drop(before);
        let records = Records::new(dir.path()).fork_intents();
        let target = ev_client::new_input_id();
        let input = ev_client::new_input_id();
        let mut intent =
            ForkIntent::new(&source.machine, &source.id, 9, &target, Some(&input), "   ");
        intent.created = created;
        if created {
            intent.incarnation = Some("fork-life".into());
        }
        intent.save(&records).unwrap();
        let target = SessionKey::new(&source.machine, &target);
        let (mut after, bus) = rig(dir.path());
        let label = if created {
            "Retry saved fork input"
        } else {
            "Retry saved fork"
        };
        after.until_shown(label);
        assert!(
            after.rect_of(label).unwrap().0 > after.composer_rect().x,
            "the row stands on the composer's column"
        );
        after.click_label(label);
        after.settle("validation or dispatch", |desk| {
            !bus.forks.lock().unwrap().is_empty()
                || desk
                    .feed()
                    .unwrap()
                    .composer
                    .notice()
                    .is_some_and(|text| text.contains("invalid first input"))
        });
        assert!(
            bus.forks.lock().unwrap().is_empty(),
            "invalid saved input dispatched for created={created}"
        );
        let desk = after.desk();
        assert_eq!(desk.tabs().find(&target).is_some(), created);
        assert_eq!(desk.active_key(), Some(&source));
        assert_eq!(
            desk.feed()
                .unwrap()
                .composer
                .notice()
                .unwrap()
                .contains("Fork created"),
            created
        );
        assert!(intent.path(&records).is_file());
    }
}

#[test]
fn same_frame_pastes_hold_the_fork_before_it_freezes_the_input() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    bus.hold_uploads(true);
    rig.type_text("/fork look here");
    rig.queue_paste(None, Some(png(64, 32)));
    rig.queue_paste(None, Some(png(32, 16)));
    rig.enter(false);
    let composer = &rig.desk().feed().unwrap().composer;
    assert_eq!(composer.attach.chips().len(), 2);
    assert_eq!(composer.field.text(), "/fork look here");
    assert_eq!(composer.notice(), Some("Screenshot 1 is still uploading"));
    assert!(bus.forks.lock().unwrap().is_empty());
    bus.hold_uploads(false);
    crate::common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn an_enter_followed_by_a_replacement_fork_paste_cannot_send_to_the_source() {
    use ev_host::{Event, Key, KeyEvent, KeyState, TextEvent, Time};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    rig.type_text("ordinary draft");
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    rig.send(Event::Text(
        TextEvent::CommitReplacing {
            text: "/fork private prompt".into(),
            range: (0, 14),
        },
        Time::default(),
    ));
    rig.pump();
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "/fork private prompt"
    );
    // The source is controlled by another client, so an erroneous ordinary send
    // would at least arm a takeover.
    assert!(!rig.desk().feed().unwrap().composer.confirming());
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
    assert!(bus.forks.lock().unwrap().is_empty());
}

fn lose_creation(rig: &mut Rig, bus: &Bus) {
    bus.forks.lock().unwrap()[0]
        .2
        .take()
        .unwrap()
        .send(Err(RequestError::Uncertain(
            "lost creation response".into(),
        )))
        .unwrap();
    rig.settle("creation uncertainty", |desk| {
        desk.feed()
            .unwrap()
            .composer
            .notice()
            .is_some_and(|text| text.contains("creation was not confirmed"))
    });
}

#[test]
fn lost_creation_requires_review_before_discard_and_keeps_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    submit(&mut rig, "/fork keep this draft");
    let create = called(&mut rig, &bus, 0);
    lose_creation(&mut rig, &bus);
    let records = Records::new(dir.path()).fork_intents();
    let intent = ForkIntent::load_all(&records).pop().unwrap().1.unwrap();
    assert!(intent.creation_attempted);
    assert_eq!(intent.target, create.target);
    rig.click_label("Review unresolved fork");
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .notice()
            .unwrap()
            .contains("may have been created")
    );
    assert!(intent.path(&records).exists());
    assert_eq!(bus.forks.lock().unwrap().len(), 1);
    rig.until_shown("Discard saved fork");
    rig.click_label("Discard saved fork");
    rig.settle_frame("saved fork discarded", |_| !intent.path(&records).exists());
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "/fork keep this draft"
    );
    assert_eq!(bus.forks.lock().unwrap().len(), 1);
}

#[test]
fn lost_creation_keeps_frozen_image_bytes_for_review() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let source = rig.desk().active_key().unwrap().clone();
    let raw = png(32, 16);
    let attachment = ev_protocol::Attachment {
        reference: "c".repeat(64),
        name: "photo.png".into(),
        mime: "image/png".into(),
        size: raw.len() as u64,
        width: 32,
        height: 16,
    };
    rig.desk()
        .stage_chips(&[(&attachment.name, State::Ready(attachment.clone()), false)]);
    bus.set_blob_for(source, &attachment.reference, raw.clone());
    submit(&mut rig, "/fork");
    let create = called(&mut rig, &bus, 0);
    lose_creation(&mut rig, &bus);
    let records = Records::new(dir.path()).fork_intents();
    rig.click_label("Review unresolved fork");
    assert_eq!(
        std::fs::read(records.join(&create.target).join("0.blob")).unwrap(),
        raw
    );
    assert!(
        ForkIntent::load_all(&records)[0]
            .1
            .as_ref()
            .unwrap()
            .creation_attempted
    );
    assert_eq!(bus.forks.lock().unwrap().len(), 1);
    assert_eq!(rig.desk().feed().unwrap().composer.attach.chips().len(), 1);
}

#[test]
fn unresolved_fork_restores_its_draft_after_restart_only_into_an_empty_composer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut before, bus) = rig(dir.path());
    let source = before.desk().active_key().unwrap().clone();
    let raw = png(32, 16);
    let attachment = ev_protocol::Attachment {
        reference: "d".repeat(64),
        name: "photo.png".into(),
        mime: "image/png".into(),
        size: raw.len() as u64,
        width: 32,
        height: 16,
    };
    before
        .desk()
        .stage_chips(&[(&attachment.name, State::Ready(attachment.clone()), false)]);
    bus.set_blob_for(source, &attachment.reference, raw.clone());
    submit(&mut before, "/fork original prompt");
    called(&mut before, &bus, 0);
    lose_creation(&mut before, &bus);
    let records = Records::new(dir.path()).fork_intents();
    let frozen = ForkIntent::load_all(&records).pop().unwrap().1.unwrap();
    drop(before);

    let (mut after, bus) = rig(dir.path());
    after.until_shown("Review unresolved fork");
    // The ordinary workbench record restored the original chip. Clear
    // that copy so only the saved fork can supply the image again.
    after.click_label("Remove");
    after.desk().focus_composer();
    after.nudge();
    after.cmd('a', code::A);
    after.type_text("new unrelated draft");
    after.click_label("Review unresolved fork");
    after.until_shown("Restore saved draft");
    after.click_label("Restore saved draft");
    assert_eq!(
        after.desk().feed().unwrap().composer.field.text(),
        "new unrelated draft"
    );
    assert!(after.desk().feed().unwrap().composer.attach.is_empty());
    assert!(frozen.path(&records).exists());

    after.desk().focus_composer();
    after.nudge();
    after.cmd('a', code::A);
    after.key(
        ev_host::Key::Backspace,
        ev_host::Modifiers::NONE,
        code::BACKSPACE,
    );
    after.click_label("Restore saved draft");
    after.settle("the restored photo is ready to retry", |desk| {
        desk.feed().is_some_and(|feed| {
            let chips = feed.composer.attach.chips();
            chips.len() == 1 && matches!(chips[0].state, State::Failed(_))
        })
    });
    let composer = &after.desk().feed().unwrap().composer;
    assert_eq!(composer.field.text(), "original prompt");
    assert_eq!(composer.attach.chips()[0].name, "photo.png");
    assert!(frozen.path(&records).exists());
    assert!(bus.forks.lock().unwrap().is_empty());
    assert_eq!(bus.sent().len(), 0);
    assert_eq!(bus.uploads().len(), 0);
    after.click_label("Discard saved fork");
    assert!(
        frozen.path(&records).exists(),
        "saved photo cannot be deleted while the chip still needs it"
    );
    after.click_label("Retry");
    after.settle("the restored photo uploads only after retry", |desk| {
        desk.feed()
            .is_some_and(|feed| matches!(feed.composer.attach.chips()[0].state, State::Ready(_)))
    });
    let (_, uploaded) = bus.last_upload().unwrap();
    let prepared = ev_raster::prepare::prepare(&raw).unwrap();
    assert_eq!(&*uploaded.bytes, &*prepared.bytes);
    assert_eq!(
        after.desk().feed().unwrap().composer.field.text(),
        "original prompt"
    );
    assert!(bus.forks.lock().unwrap().is_empty());
    assert_eq!(bus.sent().len(), 0);
}

#[test]
fn unresolved_fork_does_not_restore_into_a_replacement_session() {
    let dir = tempfile::tempdir().unwrap();
    let (mut before, _bus) = rig(dir.path());
    let source = before.desk().active_key().unwrap().clone();
    let mut intent = ForkIntent::new(
        &source.machine,
        &source.id,
        1,
        &"c".repeat(32),
        Some(&"d".repeat(32)),
        "old prompt",
    );
    intent.creation_attempted = true;
    intent.source_incarnation = Some("another-life".into());
    let records = Records::new(dir.path()).fork_intents();
    std::fs::create_dir_all(&records).unwrap();
    intent.save(&records).unwrap();
    drop(before);
    let (mut after, bus) = rig(dir.path());
    after.until_shown("Review unresolved fork");
    after.click_label("Review unresolved fork");
    after.until_shown("Restore saved draft");
    after.click_label("Restore saved draft");
    assert_eq!(after.desk().feed().unwrap().composer.field.text(), "");
    assert!(intent.path(&records).exists());
    assert!(bus.forks.lock().unwrap().is_empty());
    assert_eq!(bus.uploads().len(), 0);
}

#[test]
fn restart_keeps_unconfirmed_creation_for_review_without_sending() {
    let dir = tempfile::tempdir().unwrap();
    let (mut before, bus) = rig(dir.path());
    submit(&mut before, "/fork original prompt");
    called(&mut before, &bus, 0);
    lose_creation(&mut before, &bus);
    let records = Records::new(dir.path()).fork_intents();
    let frozen = ForkIntent::load_all(&records).pop().unwrap().1.unwrap();
    drop(before);
    let (mut after, bus) = rig(dir.path());
    after.until_shown("Review unresolved fork");
    after.click_label("Review unresolved fork");
    assert!(bus.forks.lock().unwrap().is_empty());
    assert!(frozen.path(&records).exists());
    assert_eq!(
        after.desk().feed().unwrap().composer.field.text(),
        "/fork original prompt"
    );
}

#[test]
fn unsent_review_comments_block_forking_without_consuming_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let source = rig.desk().active_key().unwrap().clone();
    let reviews = Records::new(dir.path()).reviews();
    std::fs::create_dir_all(&reviews).unwrap();
    std::fs::write(
        Drafts::path(&reviews, &source.machine, &source.id),
        br#"{"comments":[{"text":"not sent"}]}"#,
    )
    .unwrap();
    submit(&mut rig, "/fork alternative");
    rig.settle("review refusal", |desk| {
        desk.feed()
            .unwrap()
            .composer
            .notice()
            .is_some_and(|text| text.contains("Remove review comments"))
    });
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "/fork alternative"
    );
    assert!(bus.forks.lock().unwrap().is_empty());
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

/// Hovers the message whose row is `id` and clicks its control `label`.
fn click_control(rig: &mut Rig, id: u64, label: &str) {
    let rect = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .row_rect(id)
        .expect("a rect");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (rect.x + 200.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
    let at = rig.center_of(label).unwrap_or_else(|| panic!("{label}"));
    rig.click(at.x, at.y);
}

/// The id of the first row of the first message of `role`.
fn message_row(rig: &mut Rig, role: ev_live::row::model::Role) -> u64 {
    rig.desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, ev_live::RowBody::Text(t) if t.role == role))
        .expect("a message")
        .id
        .0
}

#[test]
fn a_message_fork_button_forks_after_its_turn_and_leaves_the_draft() {
    use ev_live::row::model::Role;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    let next_turn = JOURNAL
        .lines()
        .skip(10)
        .take(7)
        .collect::<Vec<_>>()
        .join("\n");
    bus.append(&next_turn);
    rig.settle("the second turn", |desk| {
        desk.feed().unwrap().facts().fork_seq() == Some(16)
    });
    rig.type_text("keep me");
    let source = rig.desk().active_key().unwrap().clone();
    // the first turn's prompt forks after that turn, not at the latest
    let prompt = message_row(&mut rig, Role::User);
    click_control(&mut rig, prompt, "Fork from this turn");
    let request = called(&mut rig, &bus, 0);
    assert_eq!(bus.forks.lock().unwrap()[0].0, source);
    assert_eq!(request.seq, 9, "the first turn ends at its answer");
    assert!(request.input.is_none(), "the draft is not the fork's input");
    let target = confirm(&bus, 0, Ok(()));
    rig.settle("the fork opened", |desk| {
        desk.tabs().find(&target).is_some()
    });
    let record = Records::new(dir.path())
        .fork_intents()
        .join(format!("{}.json", request.target));
    rig.settle("the fork finished", |desk| !desk.fork_busy());
    assert!(!record.exists());
    assert_eq!(rig.desk().active_key(), Some(&source));
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "keep me");
    // an answer forks at its own message
    let answer = message_row(&mut rig, Role::Answer);
    click_control(&mut rig, answer, "Fork from this answer");
    let request = called(&mut rig, &bus, 1);
    assert_eq!(request.seq, 9);
    assert_eq!(bus.sent(), [] as [ev_live::Command; 0]);
}

/// The id of the first row of the message of `role` whose text holds
/// `needle`.
fn message_with(rig: &mut Rig, role: ev_live::row::model::Role, needle: &str) -> u64 {
    rig.desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, ev_live::RowBody::Text(t) if t.role == role && t.text.contains(needle)))
        .unwrap_or_else(|| panic!("a message with {needle}"))
        .id
        .0
}

#[test]
fn an_earlier_answer_forks_before_its_turns_prompt_button_would() {
    use ev_live::row::model::Role;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    // a turn with an answer, a call, and a later answer
    bus.append(concat!(
        r#"{"seq":11,"time":"2026-10-18T10:06:32Z","type":"input","input":{"id":"i2","text":"second","mode":"queue"}}"#, "\n",
        r#"{"seq":12,"time":"2026-10-18T10:06:32Z","type":"turn.start","turn_start":{"id":"t2"}}"#, "\n",
        r#"{"seq":13,"time":"2026-10-18T10:06:32Z","type":"message","message":{"role":"user","text":"second","input":"i2"}}"#, "\n",
        r#"{"seq":14,"time":"2026-10-18T10:06:35Z","type":"message","message":{"role":"assistant","text":"Looking first.","tool_calls":[{"id":"c2","name":"read_file","arguments":{"path":"/w/a.go"}}]}}"#, "\n",
        r#"{"seq":15,"time":"2026-10-18T10:06:36Z","type":"message","message":{"role":"tool","text":"package a","tool_call_id":"c2"}}"#, "\n",
        r#"{"seq":16,"time":"2026-10-18T10:06:40Z","type":"message","message":{"role":"assistant","text":"Done later."}}"#, "\n",
        r#"{"seq":17,"time":"2026-10-18T10:06:40Z","type":"turn.end","turn_end":{"id":"t2","status":"done","usage":{"input_tokens":200,"output_tokens":20}}}"#,
    ));
    rig.settle("the second turn", |desk| {
        desk.feed().unwrap().facts().fork_seq() == Some(16)
    });
    // the earlier answer cuts at its own message
    let early = message_with(&mut rig, Role::Answer, "Looking first.");
    click_control(&mut rig, early, "Fork from this answer");
    assert_eq!(called(&mut rig, &bus, 0).seq, 14);
    confirm(&bus, 0, Ok(()));
    rig.settle("the fork finished", |desk| !desk.fork_busy());
    // the turn's prompt cuts after everything the turn said
    let prompt = message_with(&mut rig, Role::User, "second");
    click_control(&mut rig, prompt, "Fork from this turn");
    assert_eq!(called(&mut rig, &bus, 1).seq, 16);
}

/// Clicks control `label` of the message whose row is `id` in single
/// frames, so no frame after the click drains the replies it asked for.
fn click_control_in_frames(rig: &mut Rig, id: u64, label: &str) {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
    let rect = rig
        .desk()
        .feed()
        .unwrap()
        .view()
        .surface()
        .row_rect(id)
        .expect("a rect");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + 200.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
    let at = rig.center_of(label).unwrap_or_else(|| panic!("{label}"));
    let press = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (at.x, at.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (at.x, at.y),
    )));
    rig.script.frame(rig.window);
    rig.send(press(PointerKind::Down));
    rig.script.frame(rig.window);
    rig.send(press(PointerKind::Up));
    rig.script.frame(rig.window);
}

/// Takes the first fork reply off the window's inbox, keeping the rest:
/// the answer of where a message cuts, held for the test.
fn hold_fork_reply(rig: &mut Rig) -> ev_desk::wiring::Mail {
    let waker = rig.script.host().waker();
    let inbox = rig.desk().inbox().clone();
    let started = std::time::Instant::now();
    let mut rest = Vec::new();
    loop {
        match inbox.pop() {
            Some(mail @ ev_desk::wiring::Mail::Fork(_)) => {
                for other in rest {
                    inbox.push(other, &waker);
                }
                return mail;
            }
            Some(other) => rest.push(other),
            None => {
                assert!(started.elapsed().as_secs() < 20, "a fork reply");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn a_message_fork_holds_the_one_slot_until_its_cut_is_known() {
    use ev_live::row::model::Role;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    // the outbox has read its saved forks: the next fork reply is the cut
    rig.settle("the outbox is loaded", |desk| !desk.fork_busy());
    let answer = message_row(&mut rig, Role::Answer);
    click_control_in_frames(&mut rig, answer, "Fork from this answer");
    let held = hold_fork_reply(&mut rig);
    // a second fork, by its button or by /fork, waits for the first
    let prompt = message_row(&mut rig, Role::User);
    click_control(&mut rig, prompt, "Fork from this turn");
    assert_eq!(
        rig.desk().feed().unwrap().composer.notice(),
        Some("Wait for the fork operation to finish.")
    );
    submit(&mut rig, "/fork");
    rig.pump();
    assert!(bus.forks.lock().unwrap().is_empty());
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(held, &waker);
    let request = called(&mut rig, &bus, 0);
    assert_eq!(request.seq, 9);
    rig.pump();
    assert_eq!(bus.forks.lock().unwrap().len(), 1, "exactly one fork");
}

#[test]
fn a_cut_that_lands_after_its_tab_closed_forks_nothing() {
    use ev_live::row::model::Role;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    // the outbox has read its saved forks: the next fork reply is the cut
    rig.settle("the outbox is loaded", |desk| !desk.fork_busy());
    let source = rig.desk().active_key().unwrap().clone();
    let answer = message_row(&mut rig, Role::Answer);
    click_control_in_frames(&mut rig, answer, "Fork from this answer");
    let held = hold_fork_reply(&mut rig);
    // the tab closes and the same session opens again in a new one
    rig.desk().run(ev_desk::keys::Action::CloseTab);
    rig.pump();
    rig.desk().open_session(&source);
    rig.nudge();
    let waker = rig.script.host().waker();
    rig.desk().inbox().push(held, &waker);
    rig.nudge();
    rig.pump();
    assert!(
        bus.forks.lock().unwrap().is_empty(),
        "the old click forks nothing"
    );
    assert!(!rig.desk().fork_busy(), "the slot is free again");
}

#[test]
fn a_message_fork_of_a_source_with_a_saved_intent_is_refused_at_once() {
    use ev_live::row::model::Role;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, bus) = rig(dir.path());
    // a saved intent: its creation was lost, so Retry is offered
    submit(&mut rig, "/fork");
    called(&mut rig, &bus, 0);
    lose_creation(&mut rig, &bus);
    rig.settle("the slot is free", |desk| !desk.fork_busy());
    assert!(rig.center_of("Review unresolved fork").is_some());
    // a message's fork of the same source is refused before it holds the
    // slot or asks where to cut, so Retry stays offered
    rig.cmd('l', code::L);
    let answer = message_row(&mut rig, Role::Answer);
    click_control_in_frames(&mut rig, answer, "Fork from this answer");
    rig.pump();
    assert!(!rig.desk().fork_busy(), "no slot is held");
    assert_eq!(
        rig.desk().feed().unwrap().composer.notice(),
        Some("Review or retry the saved fork before starting another.")
    );
    assert!(rig.center_of("Review unresolved fork").is_some());
    assert_eq!(bus.forks.lock().unwrap().len(), 1, "no second create");
}
