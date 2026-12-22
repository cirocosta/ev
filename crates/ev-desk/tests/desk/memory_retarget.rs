//! Rebinding leaves old answers behind and preserves visible user intent.

use crate::common::{machine, memory_cache, memory_retarget as world};
use ev_desk::chrome::memory::CONNECTION_WARNING;
use ev_live::{MemoryAnswer, MemoryRequest, RequestError};

fn ready() -> (crate::common::Rig, world::Server) {
    let (mut rig, server) = world::page();
    server.bind().ready();
    let (endpoint, list) = server.list();
    assert_eq!(endpoint, 0);
    world::listed(&mut rig, list, world::facts("old fact"));
    (rig, server)
}

fn moved(rig: &mut crate::common::Rig, server: &world::Server) -> world::ListAnswer {
    server.select(1);
    rig.click_label("Refresh");
    let bound = server.bind();
    assert_eq!(bound.endpoint, 1);
    bound.ready();
    machine::published(rig, |snap| snap.refreshed >= 1);
    let (endpoint, list) = server.list();
    assert_eq!(endpoint, 1, "the replacement listing uses the new endpoint");
    list
}

#[test]
fn initial_unknown_then_same_endpoint_refresh_keeps_the_pending_write() {
    let (mut rig, server) = world::page();
    let initial = server.bind();
    // the first health report adds the Host section above the editor.
    // paint it before taking the click coordinates, without resolving memory.
    machine::published(&mut rig, |snap| snap.polled);
    rig.click_label("Remember something");
    rig.type_text("kept draft");
    assert_eq!(rig.desk().machine_memory_field(), Some("kept draft"));
    rig.enter(false);
    assert!(
        rig.rect_of("Saving").is_some(),
        "write queued before binding"
    );
    rig.click_label("Refresh");
    let check = server.bind();
    assert_eq!(check.endpoint, 0);
    check.ready();
    machine::published(&mut rig, |snap| snap.refreshed == 1);
    assert!(rig.rect_of(CONNECTION_WARNING).is_none());
    initial.ready();
    let (endpoint, list) = server.list();
    assert_eq!(endpoint, 0);
    world::listed(&mut rig, list, world::facts("old fact"));
    let write = server.write();
    assert_eq!(write.endpoint, 0);
    assert_eq!(rig.desk().machine_memory_field(), Some("kept draft"));
    assert!(
        rig.rect_of(CONNECTION_WARNING).is_none(),
        "generation zero is the same actual endpoint"
    );
    write
        .answer
        .send(Err(RequestError::new("keep the input")))
        .expect("write waits");
    world::answer_consumed(&mut rig);
    assert_eq!(rig.desk().machine_memory_field(), Some("kept draft"));
}

#[test]
fn a_moved_endpoint_keeps_the_orphaned_editor_and_rejects_old_stream_and_write() {
    let (mut rig, server) = ready();
    let (_, old_stream) = server.stream();
    rig.click_label("old fact");
    assert_eq!(rig.desk().machine_memory_field(), Some("old fact"));
    rig.cmd('a', ev_host::code::A);
    rig.type_text("unsent edit");
    assert_eq!(rig.desk().machine_memory_field(), Some("unsent edit"));
    rig.enter(false);
    assert!(rig.rect_of("Saving").is_some(), "the edit dispatched");
    let old_write = server.write();
    assert_eq!(old_write.endpoint, 0);
    let list = moved(&mut rig, &server);
    world::listed(&mut rig, list, vec![]);
    let (_, new_stream) = server.stream();
    assert_eq!(rig.desk().machine_memory_field(), Some("unsent edit"));
    assert!(
        rig.rect_of("Editing a fact not in the current report. Your text is kept.")
            .is_some()
    );
    assert!(rig.rect_of(CONNECTION_WARNING).is_some());
    crate::common::slots::wait(
        &rig.desk().memory_panel_slot().expect("new watch"),
        |snap| snap.listed,
    );
    // cancellation is proved by the old receiver closing, not a delay
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(10), old_stream.closed())
            .await
            .expect("old stream canceled");
    });
    assert!(
        old_stream
            .send(ev_protocol::Version {
                seq: 10,
                fact: world::facts("late old fact").remove(0),
                ..ev_protocol::Version::default()
            })
            .is_err()
    );
    rig.nudge();
    old_write
        .answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            world::facts("old saved").remove(0),
        ))))
        .expect("dispatched old write survives");
    world::answer_consumed(&mut rig);
    assert_eq!(
        rig.desk().machine_memory_field(),
        Some("unsent edit"),
        "old success cannot close the new binding's editor"
    );
    assert!(rig.rect_of(CONNECTION_WARNING).is_some());
    rig.enter(false);
    let missing = server.write();
    assert_eq!(missing.endpoint, 1);
    assert!(
        matches!(&missing.request, MemoryRequest::Change { id, change } if id == "f" && change.text.as_deref() == Some("unsent edit")),
        "save retains the original target: {:?}",
        missing.request
    );
    missing
        .answer
        .send(Err(RequestError::new("fact not found")))
        .expect("new write waits");
    world::answer_consumed(&mut rig);
    assert_eq!(rig.desk().machine_memory_field(), Some("unsent edit"));
    assert!(rig.rect_of("Could not save: fact not found").is_some());
    assert!(!new_stream.is_closed());
}

#[test]
fn a_destroyed_owner_cannot_reuse_an_old_mutation_callback() {
    let (mut rig, server) = ready();
    rig.click_label("Remember something");
    rig.type_text("old input");
    rig.enter(false);
    let old = server.write();
    rig.click_label("Back to app");
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, world::facts("old fact"));
    rig.click_label("Remember something");
    rig.type_text("new input");
    rig.enter(false);
    let new = server.write();
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            world::facts("old input").remove(0),
        ))))
        .expect("old write is alive");
    world::answer_consumed(&mut rig);
    assert_eq!(rig.desk().machine_memory_field(), Some("new input"));
    new.answer
        .send(Err(RequestError::new("keep new input")))
        .expect("new write waits");
    world::answer_consumed(&mut rig);
    assert_eq!(rig.desk().machine_memory_field(), Some("new input"));
}

#[test]
fn a_pending_forget_keeps_a_global_uncertainty_warning_when_its_row_disappears() {
    let (mut rig, server) = ready();
    let (x, y, _, h) = rig.rect_of("old fact").expect("fact row");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (x + 4.0, y + h / 2.0),
    )));
    rig.pump();
    rig.click_label("Forget");
    let old = server.write();
    assert!(
        matches!(&old.request, MemoryRequest::Change { id, change } if id == "f" && change.forgotten == Some(true))
    );
    let list = moved(&mut rig, &server);
    world::listed(&mut rig, list, vec![]);
    assert!(
        rig.rect_of(CONNECTION_WARNING).is_some(),
        "no fact row is needed for the warning"
    );
    let mut forgotten = world::facts("old fact").remove(0);
    forgotten.forgotten = true;
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(forgotten))))
        .expect("old forget is alive");
    world::answer_consumed(&mut rig);
    assert!(rig.rect_of(CONNECTION_WARNING).is_some());
    assert!(
        rig.rect_of("Undo").is_none(),
        "old success cannot offer Undo on the new endpoint"
    );
}

#[test]
fn a_failed_refresh_binding_ends_the_button_and_keeps_last_memory() {
    let (mut rig, server) = ready();
    rig.click_label("Refresh");
    server.bind().fail("could not bind this machine");
    machine::published(&mut rig, |snap| snap.refreshed == 1);
    assert!(rig.rect_of("Refresh").is_some());
    assert!(rig.rect_of("Refreshing\u{2026}").is_none());
    assert!(rig.rect_of("could not bind this machine").is_some());
    assert!(rig.rect_of("old fact").is_some());
    assert!(rig.rect_of(CONNECTION_WARNING).is_none());
}

/// A retained Details panel must compare the endpoint of its replacement watch.
#[test]
fn a_details_draft_survives_a_route_move_while_its_watch_is_hidden() {
    let (mut rig, server) = world::details();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![memory_cache::fact("f", "old fact")]);
    rig.click_label("old fact");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("retained Details draft");
    rig.enter(false);
    let old = server.write();
    assert_eq!(old.endpoint, 0);
    rig.desk().toggle_details();
    rig.nudge();
    assert!(rig.desk().memory_panel_slot().is_none());
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    let list = moved(&mut rig, &server);
    world::listed(&mut rig, list, vec![]);
    rig.desk().close_machine_page();
    rig.desk().show_details();
    rig.nudge();
    let bound = server.bind();
    assert_eq!(bound.endpoint, 1);
    bound.ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "retained Details draft"),
        ))))
        .expect("old write survives hide");
    world::answer_consumed(&mut rig);
    let key = ev_live::SessionKey::new("alpha", "fixture");
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("retained Details draft")
    );
    assert!(rig.rect_of(CONNECTION_WARNING).is_some());
}

#[test]
fn a_details_reopen_waits_for_its_binding_then_accepts_the_same_endpoint_answer() {
    let (mut rig, server) = world::details();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![memory_cache::fact("f", "old fact")]);
    rig.click_label("old fact");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("saved Details draft");
    rig.enter(false);
    let old = server.write();
    rig.desk().toggle_details();
    rig.nudge();
    rig.desk().show_details();
    rig.nudge();
    let fresh = server.bind();
    assert_eq!(fresh.endpoint, 0);
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "saved Details draft"),
        ))))
        .expect("old write waits");
    world::answer_consumed(&mut rig);
    let key = ev_live::SessionKey::new("alpha", "fixture");
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("saved Details draft"),
        "unknown route cannot settle retained input"
    );
    fresh.ready();
    let (_, list) = server.list();
    world::listed(
        &mut rig,
        list,
        vec![memory_cache::fact("f", "saved Details draft")],
    );
    assert_eq!(
        rig.desk().details_memory_field(&key),
        None,
        "same actual route settles normally"
    );
    assert!(rig.rect_of(CONNECTION_WARNING).is_none());
}

fn details_ready() -> (crate::common::Rig, world::Server) {
    let (mut rig, server) = world::details();
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![memory_cache::fact("f", "old fact")]);
    (rig, server)
}

fn details_write(rig: &mut crate::common::Rig, server: &world::Server) -> world::Write {
    rig.click_label("old fact");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("same editor draft");
    rig.enter(false);
    server.write()
}

#[test]
fn a_buffered_same_route_success_cannot_settle_the_newer_send_from_that_editor() {
    let (mut rig, server) = details_ready();
    let old = details_write(&mut rig, &server);
    rig.desk().toggle_details();
    rig.nudge();
    rig.desk().show_details();
    rig.nudge();
    let fresh = server.bind();
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "same editor draft"),
        ))))
        .expect("old write waits");
    world::answer_consumed(&mut rig);
    rig.enter(false); // the same editor generation, a new exact send ticket
    assert!(rig.rect_of("Saving").is_some());
    fresh.ready();
    let current = server.write();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![memory_cache::fact("f", "old fact")]);
    let key = ev_live::SessionKey::new("alpha", "fixture");
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("same editor draft")
    );
    assert!(
        rig.rect_of("Saving").is_some(),
        "old success cannot clear the newer Saving owner"
    );
    current
        .answer
        .send(Err(RequestError::new("new save refused")))
        .expect("new write waits");
    world::answer_consumed(&mut rig);
    assert!(rig.rect_of("Could not save: new save refused").is_some());
}

#[test]
fn a_failed_reopen_retires_old_outcomes_and_keeps_its_notice_after_recovery() {
    let (mut rig, server) = details_ready();
    let old = details_write(&mut rig, &server);
    rig.desk().toggle_details();
    rig.nudge();
    rig.desk().show_details();
    rig.nudge();
    let fresh = server.bind();
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "same editor draft"),
        ))))
        .expect("old write waits");
    world::answer_consumed(&mut rig);
    fresh.fail("reopen binding refused");
    crate::common::slots::wait(
        &rig.desk().memory_panel_slot().expect("reopened watch"),
        |snap| snap.error.is_some(),
    );
    rig.nudge();
    let key = ev_live::SessionKey::new("alpha", "fixture");
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("same editor draft")
    );
    assert!(rig.rect_of("Saving").is_none());
    let warning = "The memory connection could not be verified while edits were in flight. Previous changes may have applied. Your input is kept; check before trying again.";
    assert!(rig.rect_of(warning).is_some());
    server.bind().ready(); // automatic recovery to the same endpoint
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("same editor draft")
    );
    assert!(
        rig.rect_of(warning).is_some(),
        "retired success cannot replay after recovery"
    );
}

#[test]
fn repeated_reopen_keeps_each_dispatch_origin_before_any_comparison() {
    let (mut rig, server) = details_ready();
    let first = details_write(&mut rig, &server);
    rig.desk().toggle_details();
    rig.nudge();
    server.select(1);
    rig.desk().show_details();
    rig.nudge();
    let intermediate = server.bind();
    rig.enter(false);
    intermediate.ready();
    let second = server.write();
    assert_eq!(second.endpoint, 1);
    let (endpoint, canceled_list) = server.list();
    assert_eq!(endpoint, 1);
    // B dispatched before the UI compared its capability; hide it immediately
    rig.desk().toggle_details();
    rig.nudge();
    server.select(0);
    rig.desk().show_details();
    rig.nudge();
    server.bind().ready();
    let (endpoint, list) = server.list();
    assert_eq!(endpoint, 0);
    world::listed(&mut rig, list, vec![]);
    assert!(canceled_list.is_closed());
    first
        .answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "same editor draft"),
        ))))
        .expect("first dispatched write survives");
    world::answer_consumed(&mut rig);
    second
        .answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            memory_cache::fact("f", "same editor draft"),
        ))))
        .expect("second dispatched write survives");
    world::answer_consumed(&mut rig);
    let key = ev_live::SessionKey::new("alpha", "fixture");
    assert_eq!(
        rig.desk().details_memory_field(&key),
        Some("same editor draft")
    );
    assert!(
        rig.rect_of(CONNECTION_WARNING).is_some(),
        "the intermediate B write remains uncertain on A"
    );
}

fn undo_is_a_label(rig: &crate::common::Rig) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|node| node.label() == "Undo")
        .all(|node| node.role() != ev_ui::Role::Button)
}

#[test]
fn completed_undo_is_disabled_during_pending_and_failed_route_verification() {
    let (mut rig, server) = details_ready();
    let (x, y, _, h) = rig.rect_of("old fact").expect("fact row");
    rig.send(ev_host::Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (x + 4.0, y + h / 2.0),
    )));
    rig.pump();
    rig.click_label("Forget");
    let forget = server.write();
    let mut fact = memory_cache::fact("f", "old fact");
    fact.forgotten = true;
    forget
        .answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(fact))))
        .expect("forget waits");
    world::answer_consumed(&mut rig);
    assert!(rig.rect_of("Undo").is_some());
    rig.desk().toggle_details();
    rig.nudge();
    rig.desk().show_details();
    rig.nudge();
    let fresh = server.bind();
    assert!(undo_is_a_label(&rig));
    rig.click_label("Undo");
    assert!(
        server.no_write(),
        "pending verification cannot restore on either endpoint"
    );
    fresh.fail("binding refused");
    crate::common::slots::wait(&rig.desk().memory_panel_slot().expect("watch"), |snap| {
        snap.error.is_some()
    });
    rig.nudge();
    assert!(undo_is_a_label(&rig));
    rig.click_label("Undo");
    assert!(
        server.no_write(),
        "failed verification cannot restore on either endpoint"
    );
    server.bind().ready();
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    assert!(
        !undo_is_a_label(&rig),
        "same endpoint restores the unexpired affordance"
    );
    rig.click_label("Undo");
    let undo = server.write();
    assert_eq!(undo.endpoint, 0);
    assert!(
        matches!(undo.request, MemoryRequest::Change { ref change, .. } if change.forgotten == Some(false))
    );
    undo.answer
        .send(Err(RequestError::new("keep forgotten")))
        .expect("Undo waits");
    world::answer_consumed(&mut rig);
}

#[test]
fn an_old_answer_in_the_refresh_completion_frame_cannot_close_the_draft() {
    let (mut rig, server) = ready();
    rig.click_label("old fact");
    rig.cmd('a', ev_host::code::A);
    rig.type_text("retained completion-frame draft");
    rig.enter(false);
    let old = server.write();
    server.select(1);
    rig.click_label("Refresh");
    server.bind().ready();
    let health = rig.desk().machine_page_slot().expect("machine watch");
    crate::common::slots::wait(&health, |snap| snap.refreshed == 1);
    // both completion and old memory answer wait for the very same UI frame
    old.answer
        .send(Ok(MemoryAnswer::Fact(std::sync::Arc::new(
            world::facts("retained completion-frame draft").remove(0),
        ))))
        .expect("old write survives");
    world::answer_consumed(&mut rig);
    let (_, list) = server.list();
    world::listed(&mut rig, list, vec![]);
    assert_eq!(
        rig.desk().machine_memory_field(),
        Some("retained completion-frame draft")
    );
    assert!(rig.rect_of(CONNECTION_WARNING).is_some());
}
