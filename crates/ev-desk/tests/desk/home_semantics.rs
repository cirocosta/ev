//! What a screen reader sees of Home's composer (#1937): the message, the
//! attached sources keyed by pill id, and Start; published only when it
//! changes, cleared when Home is not shown, and acted on through the same
//! operations as the visible composer.

use std::sync::Arc;

use crate::common::{Rig, calm, key_of};
use ev_desk::home_semantics::{MESSAGE, SOURCES, START};
use ev_host::{Event, SemanticAction, SemanticNode, SemanticRole, Semantics};

fn home() -> Rig {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.pump();
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig
}

fn semantics(rig: &Rig) -> Option<Arc<Semantics>> {
    rig.script
        .window(rig.window)
        .and_then(|w| w.semantics().cloned())
}

fn said(rig: &Rig) -> Vec<String> {
    rig.script
        .window(rig.window)
        .map(|w| w.announcements().to_vec())
        .unwrap_or_default()
}

fn updates(rig: &Rig) -> u32 {
    rig.script
        .window(rig.window)
        .map_or(0, ev_host::ScriptWindow::semantics_updates)
}

/// The items of the sources list.
fn sources(snapshot: &Semantics) -> Vec<&SemanticNode> {
    let list = snapshot
        .nodes
        .iter()
        .position(|n| n.key == SOURCES)
        .expect("the sources list");
    snapshot
        .nodes
        .iter()
        .filter(|n| n.parent == Some(list))
        .collect()
}

fn ask(rig: &mut Rig, key: u64, action: SemanticAction) {
    rig.send(Event::Semantic { key, action });
    rig.pump();
    rig.pump();
}

#[test]
fn home_lists_two_same_label_sources_apart_and_removes_only_the_second() {
    let mut rig = home();
    rig.type_text("fix @gh:a/core and @gh:b/core ");
    rig.pump();
    let snapshot = semantics(&rig).expect("Home published a snapshot");
    let message = &snapshot.nodes[0];
    assert_eq!(
        (message.key, message.role),
        (MESSAGE, SemanticRole::TextArea)
    );
    assert!(
        snapshot
            .nodes
            .iter()
            .any(|n| n.key == START && n.role == SemanticRole::Button)
    );
    let items = sources(&snapshot);
    assert_eq!(items.len(), 2, "{items:#?}");
    // the same label, told apart by target and by key
    assert_eq!(items[0].label, items[1].label);
    assert_ne!(items[0].key, items[1].key);
    assert!(items[0].value.contains("a/core"), "{}", items[0].value);
    assert!(items[1].value.contains("b/core"), "{}", items[1].value);
    assert!(
        items
            .iter()
            .all(|i| i.actions == [SemanticAction::Edit, SemanticAction::Remove])
    );
    let (first, second) = (items[0].key, items[1].key);
    // Edit opens the second's editor, and the snapshot puts focus there
    ask(&mut rig, second, SemanticAction::Edit);
    let snapshot = semantics(&rig).unwrap();
    let focused: Vec<u64> = snapshot
        .nodes
        .iter()
        .filter(|n| n.focused)
        .map(|n| n.key)
        .collect();
    assert_eq!(focused, [second]);
    // Remove takes only the second; the first keeps its key, and focus
    // goes back to the message
    ask(&mut rig, second, SemanticAction::Remove);
    let snapshot = semantics(&rig).unwrap();
    let items = sources(&snapshot);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, first);
    assert!(items[0].value.contains("a/core"));
    let focused: Vec<u64> = snapshot
        .nodes
        .iter()
        .filter(|n| n.focused)
        .map(|n| n.key)
        .collect();
    assert_eq!(focused, [MESSAGE]);
    assert!(!snapshot.nodes[0].value.contains("b/core"));
}

#[test]
fn a_new_source_is_announced_once_and_idle_frames_publish_nothing() {
    let mut rig = home();
    rig.type_text("see @gh:a/core ");
    rig.pump();
    assert_eq!(said(&rig), ["Attached core"]);
    let before = updates(&rig);
    for _ in 0..20 {
        rig.nudge();
    }
    assert_eq!(updates(&rig), before, "no snapshot on an idle frame");
    // more words: a new snapshot, but the source is not said again
    rig.type_text("now");
    rig.pump();
    let snapshot = semantics(&rig).unwrap();
    assert!(updates(&rig) > before);
    assert_eq!(said(&rig), ["Attached core"], "said once");
    assert!(snapshot.nodes[0].value.ends_with("now"));
}

#[test]
fn a_refused_start_names_the_reference_once_and_keep_as_text_clears_it() {
    let mut rig = home();
    rig.type_text("look at @gh:nope please");
    rig.pump();
    let snapshot = semantics(&rig).unwrap();
    let items = sources(&snapshot);
    assert_eq!(items.len(), 1, "{items:#?}");
    let broken = items[0];
    assert_eq!(broken.label, "@gh:nope");
    assert!(
        broken.value.starts_with("not attached, blocks Start"),
        "{}",
        broken.value
    );
    assert_eq!(broken.actions, [SemanticAction::KeepAsText]);
    let key = broken.key;
    // Start, as a reader presses it: refused, the reason said once, the
    // draft intact
    ask(&mut rig, START, SemanticAction::Press);
    let refusals: Vec<String> = said(&rig)
        .into_iter()
        .filter(|s| s.starts_with("Start needs a fix: @gh:nope"))
        .collect();
    assert_eq!(refusals.len(), 1, "{:?}", said(&rig));
    assert_eq!(rig.desk().start_page(), Some("home"));
    assert_eq!(rig.desk().start_message(), Some("look at @gh:nope please"));
    let before = said(&rig).len();
    rig.type_text("!");
    rig.pump();
    assert_eq!(said(&rig).len(), before, "said once");
    // Keep as text, as Escape on the token: nothing blocks Start now
    ask(&mut rig, key, SemanticAction::KeepAsText);
    let snapshot = semantics(&rig).unwrap();
    assert_eq!(sources(&snapshot).len(), 0);
    assert_eq!(rig.desk().home_broken().0, 0);
}

#[test]
fn another_tab_clears_the_snapshot_and_drops_its_actions() {
    let mut rig = home();
    rig.type_text("fix @gh:a/core ");
    rig.pump();
    let pill = sources(&semantics(&rig).unwrap())[0].key;
    let session = key_of(&rig, 0);
    rig.desk().open_session(&session);
    rig.pump();
    rig.pump();
    assert!(semantics(&rig).is_none(), "only the active page is exposed");
    // an action that arrives for the hidden Home does nothing to it
    ask(&mut rig, pill, SemanticAction::Remove);
    rig.desk().run(ev_desk::keys::Action::NewSession);
    rig.pump();
    rig.pump();
    let snapshot = semantics(&rig).expect("Home is back");
    let items = sources(&snapshot);
    assert_eq!(items.len(), 1, "the stale Remove was dropped");
    assert_eq!(items[0].key, pill, "the pill keeps its key");
}

#[test]
fn coming_back_to_home_does_not_announce_its_sources_again() {
    let mut rig = home();
    rig.type_text("fix @gh:a/core ");
    rig.pump();
    let attached = |rig: &Rig| {
        said(rig)
            .iter()
            .filter(|s| s.starts_with("Attached"))
            .count()
    };
    assert_eq!(attached(&rig), 1);
    let session = key_of(&rig, 0);
    rig.desk().open_session(&session);
    rig.pump();
    rig.pump();
    rig.desk().run(ev_desk::keys::Action::NewSession);
    rig.pump();
    rig.pump();
    assert!(semantics(&rig).is_some(), "Home is back");
    assert_eq!(
        attached(&rig),
        1,
        "the kept pill was said once: {:?}",
        said(&rig)
    );
    // a source attached after coming back is still said
    rig.type_text("and @gh:b/lib ");
    rig.pump();
    assert_eq!(attached(&rig), 2, "{:?}", said(&rig));
}

#[test]
fn start_is_disabled_for_the_reader_until_the_draft_can_start() {
    let start = |rig: &Rig| {
        semantics(rig)
            .and_then(|s| s.nodes.iter().find(|n| n.key == START).cloned())
            .expect("Start is listed")
    };
    let mut rig = home();
    assert!(!start(&rig).enabled, "an empty draft cannot start");
    rig.type_text("fix the build");
    rig.pump();
    assert!(start(&rig).enabled, "words can start");
    rig.type_text(" @gh:nope");
    rig.pump();
    assert!(
        !start(&rig).enabled,
        "a reference that does not read blocks it"
    );
}
