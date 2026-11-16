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
    rig.click_label("Remember something");
    rig.type_text("kept draft");
    rig.enter(false);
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
    memory_cache::wait(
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
